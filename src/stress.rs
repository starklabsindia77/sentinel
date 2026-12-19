//! Stress tests: the compiler must end every input in Ok or Err, never a panic or a hang.
//! Deterministic (fixed seeds), so a failure prints the seed and input that reproduce it.

use crate::{check_source, compile, run};
use crate::host::Host;

/// xorshift64: small, seeded, no dependency.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn below(&mut self, n: usize) -> usize {
        (self.next() % n.max(1) as u64) as usize
    }
}

/// Pieces worth splicing in: keywords, key names, odd indentation, extremes.
const SPLICES: &[&str] = &[
    "fn", "return", "uses", "let", "if", "else", "match", "ok(", "err(", "Warden", "File", "Net", "Clock",
    "Random", "warden", "file_key(warden)", "net_key(warden)", "read(", "fetch(", "now(", "roll(", "print(",
    "len(", ":", "->", "(", ")", ",", "+", "-", "*", "/", "==", "<=", "\"", "\"text\"", "#", "\t", "   ",
    "        ", "\n", "\n    ", "0", "-1", "9223372036854775807", "9223372036854775808",
    "99999999999999999999999", "Result(Int)", "Result(Result(Text))", "Bool", "Text", "Int", "true", "\u{0}",
    "é", "\r\n",
];

fn mutate(src: &str, rng: &mut Rng) -> String {
    let mut lines: Vec<String> = src.lines().map(String::from).collect();
    if lines.is_empty() {
        lines.push(String::new());
    }
    for _ in 0..1 + rng.below(4) {
        let i = rng.below(lines.len());
        match rng.below(9) {
            0 => {
                // byte flip, kept as text the way a file read would be
                let mut bytes = lines[i].clone().into_bytes();
                if !bytes.is_empty() {
                    let j = rng.below(bytes.len());
                    bytes[j] ^= 1 << rng.below(8);
                }
                lines[i] = String::from_utf8_lossy(&bytes).into_owned();
            }
            1 => {
                lines.remove(i);
                if lines.is_empty() {
                    lines.push(String::new());
                }
            }
            2 => lines.insert(i, lines[i].clone()),
            3 => {
                let j = rng.below(lines.len());
                lines.swap(i, j);
            }
            4 => lines[i] = format!("{}{}", [" ", "\t", "  ", "     ", "            "][rng.below(5)], lines[i]),
            5 => {
                let at = rng.below(lines[i].len() + 1);
                if lines[i].is_char_boundary(at) {
                    lines[i].insert_str(at, SPLICES[rng.below(SPLICES.len())]);
                }
            }
            6 => {
                // long name in place of the first identifier-ish word
                let long = "a".repeat(1 + rng.below(20_000));
                lines[i] = lines[i].replacen("a", &long, 1);
            }
            7 => {
                // wrap the rest of a line in moderate nesting
                if let Some(at) = lines[i].find("return ") {
                    let depth = 1 + rng.below(200);
                    let rest = lines[i][at + 7..].to_string();
                    lines[i] = format!("{}return {}{}{}", &lines[i][..at], "(".repeat(depth), rest, ")".repeat(depth));
                }
            }
            _ => lines[i] = lines[i].replace(|c: char| c.is_ascii_digit(), "99999999999999999999"),
        }
    }
    lines.join("\n")
}

/// Compiles (and if that works, runs `main`); any panic fails the test with the input.
fn must_not_panic(src: &str, what: &str) {
    let result = std::panic::catch_unwind(|| {
        if let Ok(wat) = compile(src, "main") {
            // Wasm that compiles must load: a load error means codegen emitted bad wasm.
            if let Err(e) = run(&wat, "main", &[], Host::default()) {
                assert!(!e.contains("expected") && !e.contains("type mismatch"), "codegen emitted invalid wasm: {e}");
            }
        } else {
            let _ = check_source(src);
        }
    });
    if result.is_err() {
        panic!("compiler panicked on {what}:\n----\n{src}\n----");
    }
}

#[test]
fn mutated_examples_never_panic() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("examples");
    let mut sources: Vec<String> = std::fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e == "sen"))
        .map(|p| std::fs::read_to_string(p).unwrap())
        .collect();
    sources.sort();
    let rounds: u64 = std::env::var("SENTINEL_FUZZ_ROUNDS").ok().and_then(|n| n.parse().ok()).unwrap_or(60);
    for seed in 1..=rounds {
        let mut rng = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
        for (n, src) in sources.iter().enumerate() {
            let mutated = mutate(src, &mut rng);
            must_not_panic(&mutated, &format!("seed {seed}, example #{n}"));
        }
    }
}

#[test]
fn random_bytes_never_panic() {
    let mut rng = Rng(0xDEAD_BEEF);
    for i in 0..2000 {
        let len = rng.below(200);
        let bytes: Vec<u8> = (0..len).map(|_| rng.next() as u8).collect();
        let src = String::from_utf8_lossy(&bytes).into_owned();
        must_not_panic(&src, &format!("random input {i}"));
    }
}

/// Deep nesting must be an Err, not a stack overflow (which would abort the whole process).
#[test]
fn deep_nesting_is_an_error_not_a_crash() {
    let n = 100_000;
    let cases = [
        format!("fn main() -> Int:\n    return {}1{}\n", "(".repeat(n), ")".repeat(n)),
        format!("fn main() -> Int:\n    return 1{}\n", " + 1".repeat(n)),
        format!("fn main() -> Int:\n    return 1{}\n", " * 1".repeat(n)),
        format!("fn main() -> {}Int{}:\n    return 1\n", "Result(".repeat(n), ")".repeat(n)),
        format!("fn main() -> Int:\n    return {}1{}\n", "len(".repeat(n), ")".repeat(n)),
        format!("fn main() -> Int:\n{}return 1\n", (0..2_000).map(|d| format!("{}if true:\n", "    ".repeat(d + 1))).collect::<String>() + &"    ".repeat(2_001)),
    ];
    for src in &cases {
        must_not_panic(src, &format!("deep input starting {:?}", &src[..40]));
        assert!(compile(src, "main").is_err(), "deep input should be rejected: {:?}", &src[..40]);
    }
    // Ordinary long chains still work below the limit.
    let src = format!("fn main() -> Int:\n    return 1{}\n", " + 1".repeat(150));
    assert_eq!(crate::compile_and_run(&src, "main", &[]), Ok(151));
}
