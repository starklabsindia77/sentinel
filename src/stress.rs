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
    "é", "\r\n", "break", "x = ", "for i in range(0, 3):",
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
            // Mutants of the runaway-fib example would each burn the default 4 billion fuel.
            let mut host = Host::default();
            host.max_fuel = 50_000_000;
            if let Err(e) = run(&wat, "main", &[], host) {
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
        format!("fn main() -> Int:\n    return len({}1{})\n", "[".repeat(n), "]".repeat(n)),
        format!("fn main() -> Int:\n    let xs = [1]\n    return xs{}\n", "[0]".repeat(n)),
        format!("fn main() -> Int:\n{}return 1\n", (0..2_000).map(|d| format!("{}for i{d} in range(0, 1):\n", "    ".repeat(d + 1))).collect::<String>() + &"    ".repeat(2_001)),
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

/// Programs that try to get or use a key they were not given must fail, at type check or in the host.
#[test]
fn key_bypass_attempts_are_rejected() {
    let main_file = "fn main(warden: Warden) -> Int uses File:\n";
    let cases: &[(&str, String)] = &[
        ("expected File, found Int", format!("fn steal(f: File) -> Int uses File:\n    return 0\n\n{main_file}    return steal(0)\n")),
        ("expected File, found Int", format!("{main_file}    let f: File = 1\n    return 0\n")),
        ("needs Int operands", format!("{main_file}    let f = file_key(warden) + 1\n    return 0\n")),
        ("needs Int operands", "fn main(warden: Warden) -> Bool uses File:\n    return file_key(warden) == file_key(warden)\n".into()),
        ("expected Int, found File", format!("{main_file}    return file_key(warden)\n")),
        ("expected Text, found File", format!("{main_file}    print(file_key(warden))\n    return 0\n")),
        ("not 'File'", "fn main(warden: Warden) -> Result(File) uses File:\n    return ok(file_key(warden))\n".into()),
        ("not 'Warden'", format!("fn h(r: Result(Warden)) -> Int uses File:\n    return 0\n\n{main_file}    return h(ok(warden))\n")),
        ("not Warden", format!("{main_file}    match ok(warden):\n        ok(w):\n            return 0\n        err(e):\n            return 1\n")),
        ("only 'main' may receive a Warden", "fn h(w: Warden) -> Int:\n    return 0\n\nfn main(warden: Warden) -> Int:\n    let w = warden\n    return h(w)\n".into()),
        ("may not return a Warden", "fn h() -> Warden:\n    return h()\n\nfn g() -> Int uses File:\n    let f = file_key(h())\n    return 0\n\nfn main(warden: Warden) -> Int:\n    return 0\n".into()),
        ("may not return a Warden", "fn main(warden: Warden) -> Warden:\n    return warden\n".into()),
        ("not a key type", "fn h() -> Int uses Warden:\n    return 0\n\nfn main(warden: Warden) -> Int:\n    return h()\n".into()),
        ("expected Warden, found Int", format!("fn h(warden: Int) -> Int uses File:\n    let f = file_key(warden)\n    return 0\n\n{main_file}    return h(0)\n")),
        ("already declared", format!("{main_file}    let warden = 5\n    return 0\n")),
        ("built-in name", "fn file_key(w: Int) -> Int:\n    return w\n\nfn main(warden: Warden) -> Int:\n    return file_key(3)\n".into()),
        ("built-in name", format!("fn fetch(f: File) -> Int uses File:\n    return 7\n\n{main_file}    return fetch(file_key(warden))\n")),
        ("defined twice", "fn main(warden: Warden) -> Int:\n    return 0\n\nfn main(warden: Warden) -> Int uses File:\n    return 1\n".into()),
        ("expected Net, found File", "fn main(warden: Warden) -> Int uses File, Net:\n    return fetch(file_key(warden))\n".into()),
        ("expected Clock, found Random", "fn main(warden: Warden) -> Int uses Clock, Random:\n    return now(random_key(warden))\n".into()),
        // a key listed nowhere up a call chain or through recursion
        ("needs the Net key", "fn c(n: Net) -> Int uses Net:\n    return fetch(n)\n\nfn b(n: Net) -> Int:\n    return c(n)\n\nfn main(warden: Warden) -> Int uses Net:\n    return b(net_key(warden))\n".into()),
        ("needs the File key", "fn r(f: File, n: Int) -> Int:\n    if n == 0:\n        let t = read(f)\n        return 0\n    return r(f, n - 1)\n\nfn main(warden: Warden) -> Int uses File:\n    return r(file_key(warden), 3)\n".into()),
        ("needs the File key", "fn main(warden: Warden) -> Int:\n    let f = file_key(warden)\n    return 0\n".into()),
        // a key can't go in a List, by type, literal, or mixed in with Ints, and an item is never a key
        ("List can hold Int, Bool or Text, not 'File'", format!("fn h(l: List(File)) -> Int uses File:\n    return 0\n\n{main_file}    return 0\n")),
        ("List can hold Int, Bool or Text, not 'Warden'", "fn main(warden: Warden) -> List(Warden):\n    return [warden]\n".into()),
        ("not File", format!("{main_file}    let l = [file_key(warden)]\n    return 0\n")),
        ("not Warden", format!("{main_file}    let l = [warden]\n    return len(l)\n")),
        ("must all be Int, found File", format!("{main_file}    let l = [1, file_key(warden)]\n    return 0\n")),
        ("expected File, found Int", format!("{main_file}    let l = [3]\n    let t = read(l[0])\n    return 0\n")),
        ("expected Text or a List, found File", format!("{main_file}    return len(file_key(warden))\n")),
        ("only a List can be indexed, found File", format!("{main_file}    let f = file_key(warden)\n    return f[0]\n")),
        // a record field can't be a key, and a record or its fields never pass for one
        ("not 'Warden'", "record Box:\n    w: Warden\n\nfn main(warden: Warden) -> Int:\n    return 0\n".into()),
        ("not 'List(Int)'", format!("record Box:\n    l: List(Int)\n\n{main_file}    return 0\n")),
        ("expected Int, found File", format!("record Box:\n    n: Int\n\n{main_file}    let b = Box(file_key(warden))\n    return 0\n")),
        ("expected File, found Int", format!("record Box:\n    n: Int\n\n{main_file}    let t = read(Box(1).n)\n    return 0\n")),
        ("expected File, found Record", format!("record Box:\n    n: Int\n\n{main_file}    let t = read(Box(1))\n    return 0\n")),
        ("only a record has fields, found File", format!("{main_file}    return file_key(warden).n\n")),
        ("built-in name and cannot be a record", format!("record File:\n    n: Int\n\n{main_file}    return 0\n")),
        ("built-in name and cannot be a record", "record file_key:\n    n: Int\n\nfn main(warden: Warden) -> Int:\n    return 0\n".into()),
        ("expected Int, found File", format!("{main_file}    let q = div(file_key(warden), 1)\n    return 0\n")),
        // standard helpers get no exemption, and replacing one doesn't skip the key rules
        ("'read_or' needs the File key", "fn main(warden: Warden) -> Int:\n    let t = read_or(file_key(warden), \"x\")\n    return 0\n".into()),
        ("'read' needs the File key", "fn read_or(f: File, t: Text) -> Text:\n    let r = read(f)\n    return t\n\nfn main(warden: Warden) -> Int:\n    return 0\n".into()),
        // a key made or used inside a loop body still needs uses; a loop counter is never a key
        ("needs the File key", "fn main(warden: Warden) -> Int:\n    for i in range(0, 2):\n        let f = file_key(warden)\n    return 0\n".into()),
        ("expected File, found Int", format!("{main_file}    for i in range(0, 2):\n        let t = read(i)\n    return 0\n")),
        // assignment can never move, swap or forge a key: a name holding a key keeps that key
        ("key can never be reassigned", "fn main(warden: Warden) -> Int uses File, Clock:\n    let c = clock_key(warden)\n    c = file_key(warden)\n    return now(c)\n".into()),
        ("key can never be reassigned", "fn main(warden: Warden) -> Int uses File, Net:\n    let a = file_key(warden)\n    let b = net_key(warden)\n    let t = a\n    a = b\n    b = t\n    return 0\n".into()),
        ("key can never be reassigned", "fn h(f: File) -> Int uses File:\n    f = f\n    return 0\n\nfn main(warden: Warden) -> Int:\n    return 0\n".into()),
        ("Warden key, and a key can never be reassigned", "fn main(warden: Warden) -> Int:\n    warden = warden\n    return 0\n".into()),
        ("key can never be reassigned", format!("{main_file}    let f = file_key(warden)\n    for i in range(0, 2):\n        f = file_key(warden)\n    return 0\n")),
        ("needs Int, found File", format!("{main_file}    let n = 0\n    n = file_key(warden)\n    return n\n")),
        ("needs Text, found Clock", "fn main(warden: Warden) -> Int uses Clock:\n    let t = \"x\"\n    t = clock_key(warden)\n    return 0\n".into()),
        ("ok(...) can hold Int, Bool or Text", format!("{main_file}    let r = ok(1)\n    r = ok(file_key(warden))\n    return 0\n")),
        ("needs the File key", "fn main(warden: Warden) -> Int:\n    let n = 0\n    n = len(read_or(file_key(warden), \"x\"))\n    return n\n".into()),
        ("unknown name 'f'", format!("{main_file}    f = file_key(warden)\n    return 0\n")),
        // passes the type checker; the host still refuses Net
        ("grants no Net access", "fn main(warden: Warden) -> Int uses Net:\n    return fetch(net_key(warden))\n".into()),
    ];
    for (want, src) in cases {
        let err = check_source(src)
            .err()
            .or_else(|| crate::compile_and_run_with(src, "main", &[], Host::allowing_file("examples/notes.txt")).err())
            .unwrap_or_else(|| panic!("should be rejected:\n{src}"));
        assert!(err.contains(want), "error {err:?} does not mention {want:?} for:\n{src}");
    }
}

/// A hand-written module against the host imports, for what Sentinel source cannot express.
fn host_module(alloc_body: &str, exports_memory: bool, main_body: &str) -> String {
    let memory = if exports_memory { r#"(memory (export "rt.memory") 1)"# } else { "(memory 1)" };
    format!(
        r#"(module
  (import "sentinel" "file_key" (func $file_key (param i32) (result i32)))
  (import "sentinel" "net_key" (func $net_key (param i32) (result i32)))
  (import "sentinel" "clock_key" (func $clock_key (param i32) (result i32)))
  (import "sentinel" "random_key" (func $random_key (param i32) (result i32)))
  (import "sentinel" "read" (func $read (param i32) (result i32)))
  (import "sentinel" "print" (func $print (param i32)))
  (import "sentinel" "fetch" (func $fetch (param i32) (result i64)))
  (import "sentinel" "now" (func $now (param i32) (result i64)))
  (import "sentinel" "roll" (func $roll (param i32) (result i64)))
  {memory}
  (func (export "rt.alloc") (param $n i32) (result i32) {alloc_body})
  (func (export "main") (result i64) {main_body}))"#
    )
}

/// Bad handles, bad Text pointers and lengths, and a hostile allocator give clean errors, never a panic.
#[test]
fn host_boundary_rejects_bad_input() {
    let good_alloc = "i32.const 1024";
    let file = || Host::allowing_file("examples/notes.txt").allow_clock().allow_random();
    let cases: &[(&str, &str, bool, &str, &str)] = &[
        // (alloc body, main body, exports memory, file host?, expected error)
        (good_alloc, "i32.const 99 call $read drop i64.const 0", true, "file", "handle 99 is not a File key"),
        (good_alloc, "i32.const -1 call $read drop i64.const 0", true, "file", "handle -1 is not a File key"),
        (good_alloc, "i32.const 0x80000000 call $read drop i64.const 0", true, "file", "is not a File key"),
        (good_alloc, "i32.const 0 call $read drop i64.const 0", true, "file", "handle 0 is not a File key"),
        (good_alloc, "i32.const 0 call $now", true, "file", "handle 0 is not a Clock key"),
        (good_alloc, "i32.const 0 call $clock_key call $roll", true, "file", "is not a Random key"),
        (good_alloc, "i32.const 0 call $file_key call $file_key drop i64.const 0", true, "file", "handle 1 is not a Warden"),
        (good_alloc, "i32.const 7 call $clock_key drop i64.const 0", true, "file", "handle 7 is not a Warden"),
        (good_alloc, "i32.const 0 call $file_key drop i64.const 0", true, "none", "grants no File access"),
        (good_alloc, "i32.const 0 call $net_key drop i64.const 0", true, "file", "grants no Net access"),
        (good_alloc, "i32.const 0 call $clock_key drop i64.const 0", true, "none", "grants no Clock access"),
        (good_alloc, "i32.const 0 call $random_key drop i64.const 0", true, "none", "grants no Random access"),
        (good_alloc, "i32.const 0 call $fetch", true, "file", "is not a Net key"),
        // Text pointers and lengths outside memory
        (good_alloc, "i32.const 65534 call $print i64.const 0", true, "file", "is not a Text in memory"),
        (good_alloc, "i32.const -1 call $print i64.const 0", true, "file", "is not a Text in memory"),
        (good_alloc, "i32.const 0 i32.const -1 i32.store i32.const 0 call $print i64.const 0", true, "file", "is not a Text in memory"),
        (good_alloc, "i32.const 0 i32.const 65533 i32.store i32.const 0 call $print i64.const 0", true, "file", "is not a Text in memory"),
        (good_alloc, "i32.const 0 call $print i64.const 0", false, "file", "exports no memory"),
        // an allocator that lies or fails
        ("i32.const 70000", "i32.const 0 call $file_key call $read drop i64.const 0", true, "file", "out of bounds"),
        ("i32.const -4", "i32.const 0 call $file_key call $read drop i64.const 0", true, "file", "out of bounds"),
        ("unreachable", "i32.const 0 call $file_key call $read drop i64.const 0", true, "file", "unreachable"),
    ];
    for (alloc, body, mem, host, want) in cases {
        let wat = host_module(alloc, *mem, body);
        let host = if *host == "file" { file() } else { Host::default() };
        let err = run(&wat, "main", &[], host).expect_err(body);
        assert!(err.contains(want), "{body}: error {err:?} does not mention {want:?}");
    }
    // A Text exactly filling memory is fine.
    let wat = host_module(good_alloc, true, "i32.const 0 i32.const 65532 i32.store i32.const 0 call $print i64.const 0");
    assert_eq!(run(&wat, "main", &[], file()), Ok(0));
}

/// The runtime's bump allocator: sizes that would wrap or pass 4 GiB trap instead of handing out
/// memory that overlaps live values.
#[test]
fn huge_allocations_trap() {
    let wat = compile("fn main() -> Int:\n    return 0\n", "main").unwrap();
    let probe = |body: &str| {
        let module = format!("{}  (func (export \"probe\") (result i64) {body}))\n", wat.trim_end().strip_suffix(')').unwrap());
        // No memory limit below wasm32's own 4 GiB, so the allocator's checks are what stop it.
        let mut host = Host::default();
        host.max_memory = 4 << 30;
        run(&module, "probe", &[], host)
    };
    // -1 is 4 GiB - 1 as an unsigned size: the heap pointer would wrap back below live data.
    let err = probe("i32.const 8 call $rt.alloc drop i32.const -1 call $rt.alloc drop i64.const 0").unwrap_err();
    assert!(err.contains("unreachable"), "{err}");
    let err = probe("i32.const 0x7ffffff0 call $rt.alloc drop i32.const 0x7ffffff0 call $rt.alloc drop i64.const 0").unwrap_err();
    assert!(err.contains("unreachable"), "{err}");
    // Ordinary allocations never overlap.
    assert_eq!(probe("i32.const 8 call $rt.alloc i32.const 8 call $rt.alloc i32.sub i64.extend_i32_s"), Ok(-8));
}
