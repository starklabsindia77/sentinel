//! Stress tests: the compiler must end every input in Ok or Err, never a panic or a hang.
//! Deterministic (fixed seeds), so a failure prints the seed and input that reproduce it.

use crate::{check_source, compile, run};
use crate::host::Host;

/// xorshift64: small, seeded, no dependency.
pub(crate) struct Rng(pub(crate) u64);

impl Rng {
    pub(crate) fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    pub(crate) fn below(&mut self, n: usize) -> usize {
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
            // Mutants of the runaway-fib example would each burn the default 20 billion fuel.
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
    // Chains and nesting together: each `f(...)` nests, then ` + 1`s stack on top of it, so the tree
    // is far taller than the parser ever was deep. This used to overflow the stack.
    let tall = |open: &str, close: &str| (1..195).fold("x".to_string(), |e, d| format!("{open}{e}{close}{}", " + 1".repeat(d)));
    let mut cases = Vec::from(cases);
    for e in [tall("f(", ")"), tall("(", ")"), tall("-(", ")"), tall("[", "][0]")] {
        cases.push(format!("fn f(x: Int) -> Int:\n    return {e}\n\nfn main() -> Int:\n    return 0\n"));
    }
    cases.extend([
        format!("fn main() -> Int:\n    return {}1\n", "-".repeat(n)),
        format!("fn f(x: {}Int{}) -> Int:\n    return 0\n", "List(".repeat(n), ")".repeat(n)),
        format!("record R:\n    x: {}Int{}\n", "Result(".repeat(n), ")".repeat(n)),
        format!("fn main() -> Bool:\n    return {}true\n", "not ".repeat(n)),
        format!("fn main() -> Bool:\n    return true{}\n", " and true".repeat(n)),
        format!("fn main() -> Bool:\n    return true{}\n", " or true and true".repeat(n)),
        format!("fn main() -> Int:\n    if true:\n        return 1\n{}    return 1\n", "    else if true:\n        return 1\n".repeat(5_000)),
    ]);
    for src in &cases {
        must_not_panic(src, &format!("deep input starting {:?}", &src[..40]));
        assert!(compile(src, "main").is_err(), "deep input should be rejected: {:?}", &src[..40]);
    }
    // Ordinary long chains still work below the limit.
    let src = format!("fn main() -> Int:\n    return 1{}\n", " + 1".repeat(150));
    assert_eq!(crate::compile_and_run(&src, "main", &[]), Ok(151));
    let src = format!("fn main() -> Int:\n    return {}1{}\n", "(".repeat(190), ")".repeat(190));
    assert_eq!(crate::compile_and_run(&src, "main", &[]), Ok(1));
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
        ("needs the File key", "fn r(f: File, n: Int) -> Int:\n    if n == 0:\n        let t = read(f, \"x\")\n        return 0\n    return r(f, n - 1)\n\nfn main(warden: Warden) -> Int uses File:\n    return r(file_key(warden), 3)\n".into()),
        ("needs the File key", "fn main(warden: Warden) -> Int:\n    let f = file_key(warden)\n    return 0\n".into()),
        // a key can't go in a List, by type, literal, or mixed in with Ints, and an item is never a key
        ("List can hold Int, Bool, Text or a record, not 'File'", format!("fn h(l: List(File)) -> Int uses File:\n    return 0\n\n{main_file}    return 0\n")),
        ("List can hold Int, Bool, Text or a record, not 'Warden'", "fn main(warden: Warden) -> List(Warden):\n    return [warden]\n".into()),
        ("not File", format!("{main_file}    let l = [file_key(warden)]\n    return 0\n")),
        ("not Warden", format!("{main_file}    let l = [warden]\n    return len(l)\n")),
        ("must all be Int, found File", format!("{main_file}    let l = [1, file_key(warden)]\n    return 0\n")),
        ("expected File, found Int", format!("{main_file}    let l = [3]\n    let t = read(l[0], \"x\")\n    return 0\n")),
        ("expected Text or a List, found File", format!("{main_file}    return len(file_key(warden))\n")),
        ("only a List can be indexed, found File", format!("{main_file}    let f = file_key(warden)\n    return f[0]\n")),
        // a record field can't be a key, and a record or its fields never pass for one
        ("not 'Warden'", "record Box:\n    w: Warden\n\nfn main(warden: Warden) -> Int:\n    return 0\n".into()),
        // nor however deep the data goes: in a List field, a record in a record, or a Result of either
        ("not 'List(File)'", format!("record Box:\n    l: List(File)\n\n{main_file}    return 0\n")),
        ("not 'Result(File)'", format!("record Box:\n    l: Result(File)\n\n{main_file}    return 0\n")),
        ("not 'Warden'", format!("record In:\n    w: Warden\n\nrecord Out:\n    i: List(In)\n\n{main_file}    return 0\n")),
        ("Result can hold", format!("fn h(r: Result(List(File))) -> Int uses File:\n    return 0\n\n{main_file}    return 0\n")),
        ("not File", format!("{main_file}    let r = ok([file_key(warden)])\n    return 0\n")),
        ("expected Int, found Warden", format!("record In:\n    n: Int\n\nrecord Out:\n    i: In\n\n{main_file}    let o = Out(In(warden))\n    return 0\n")),
        ("expected In, found File", format!("record In:\n    n: Int\n\nrecord Out:\n    i: In\n\n{main_file}    let o = Out(file_key(warden))\n    return 0\n")),
        ("expected File, found Int", format!("record In:\n    n: Int\n\nrecord Out:\n    i: List(In)\n\n{main_file}    let t = read(Out([In(1)]).i[0].n, \"x\")\n    return 0\n")),
        ("expected File, found In", format!("record In:\n    n: Int\n\n{main_file}    let t = read([In(1)][0], \"x\")\n    return 0\n")),
        ("expected Int, found File", format!("record Box:\n    n: Int\n\n{main_file}    let b = Box(file_key(warden))\n    return 0\n")),
        ("expected File, found Int", format!("record Box:\n    n: Int\n\n{main_file}    let t = read(Box(1).n, \"x\")\n    return 0\n")),
        ("expected File, found Box", format!("record Box:\n    n: Int\n\n{main_file}    let t = read(Box(1), \"x\")\n    return 0\n")),
        ("only a record has fields, found File", format!("{main_file}    return file_key(warden).n\n")),
        ("built-in name and cannot be a record", format!("record File:\n    n: Int\n\n{main_file}    return 0\n")),
        ("built-in name and cannot be a record", "record file_key:\n    n: Int\n\nfn main(warden: Warden) -> Int:\n    return 0\n".into()),
        ("expected Int, found File", format!("{main_file}    let q = div(file_key(warden), 1)\n    return 0\n")),
        // standard helpers get no exemption, and replacing one doesn't skip the key rules
        ("'read_or' needs the File key", "fn main(warden: Warden) -> Int:\n    let t = read_or(file_key(warden), \"x\", \"y\")\n    return 0\n".into()),
        ("'read' needs the File key", "fn read_or(f: File, t: Text) -> Text:\n    let r = read(f, t)\n    return t\n\nfn main(warden: Warden) -> Int:\n    return 0\n".into()),
        // a key made or used inside a loop body still needs uses; a loop counter is never a key
        ("needs the File key", "fn main(warden: Warden) -> Int:\n    for i in range(0, 2):\n        let f = file_key(warden)\n    return 0\n".into()),
        ("expected File, found Int", format!("{main_file}    for i in range(0, 2):\n        let t = read(i, \"x\")\n    return 0\n")),
        // assignment can never move, swap or forge a key: a name holding a key keeps that key
        ("key can never be reassigned", "fn main(warden: Warden) -> Int uses File, Clock:\n    let c = clock_key(warden)\n    c = file_key(warden)\n    return now(c)\n".into()),
        ("key can never be reassigned", "fn main(warden: Warden) -> Int uses File, Net:\n    let a = file_key(warden)\n    let b = net_key(warden)\n    let t = a\n    a = b\n    b = t\n    return 0\n".into()),
        ("key can never be reassigned", "fn h(f: File) -> Int uses File:\n    f = f\n    return 0\n\nfn main(warden: Warden) -> Int:\n    return 0\n".into()),
        ("Warden key, and a key can never be reassigned", "fn main(warden: Warden) -> Int:\n    warden = warden\n    return 0\n".into()),
        ("key can never be reassigned", format!("{main_file}    let f = file_key(warden)\n    for i in range(0, 2):\n        f = file_key(warden)\n    return 0\n")),
        ("needs Int, found File", format!("{main_file}    let n = 0\n    n = file_key(warden)\n    return n\n")),
        ("needs Text, found Clock", "fn main(warden: Warden) -> Int uses Clock:\n    let t = \"x\"\n    t = clock_key(warden)\n    return 0\n".into()),
        ("ok(...) can hold Int, Bool, Text, a record or a List, not File", format!("{main_file}    let r = ok(1)\n    r = ok(file_key(warden))\n    return 0\n")),
        ("needs the File key", "fn main(warden: Warden) -> Int:\n    let n = 0\n    n = len(read_or(file_key(warden), \"x\", \"y\"))\n    return n\n".into()),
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
  (import "sentinel" "read" (func $read (param i32 i32) (result i32)))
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
        (good_alloc, "i32.const 99 i32.const 0 call $read drop i64.const 0", true, "file", "handle 99 is not a File key"),
        (good_alloc, "i32.const -1 i32.const 0 call $read drop i64.const 0", true, "file", "handle -1 is not a File key"),
        (good_alloc, "i32.const 0x80000000 i32.const 0 call $read drop i64.const 0", true, "file", "is not a File key"),
        (good_alloc, "i32.const 0 i32.const 0 call $read drop i64.const 0", true, "file", "handle 0 is not a File key"),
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
        ("i32.const 70000", "i32.const 0 call $file_key i32.const 0 call $read drop i64.const 0", true, "file", "out of bounds"),
        ("i32.const -4", "i32.const 0 call $file_key i32.const 0 call $read drop i64.const 0", true, "file", "out of bounds"),
        ("unreachable", "i32.const 0 call $file_key i32.const 0 call $read drop i64.const 0", true, "file", "unreachable"),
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

/// Every way a path might escape what a File key covers. The program reads the path it is given
/// as its first argument, so each attempt goes through the real compiler, codegen and host.
#[test]
fn file_key_paths_cannot_escape() {
    let tmp = std::env::temp_dir().join(format!("sentinel-paths-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    for dir in ["allowed/sub", "allowedx"] {
        std::fs::create_dir_all(tmp.join(dir)).unwrap();
    }
    for (file, text) in [("allowed/a.txt", "A"), ("allowed/sub/b.txt", "B"), ("allowedx/c.txt", "C"), ("secret.txt", "SECRET"), ("single.txt", "ONE")] {
        std::fs::write(tmp.join(file), text).unwrap();
    }
    #[cfg(unix)]
    for (link, target) in [("allowed/out", "../secret.txt"), ("allowed/in", "a.txt"), ("allowed/up", ".."), ("allowed/dangling", "../gone.txt")] {
        std::os::unix::fs::symlink(target, tmp.join(link)).unwrap();
    }
    let reader = "fn main(warden: Warden, args: List(Text)) -> Int uses File:\n    match read(file_key(warden), args[0]):\n        ok(text):\n            print(\"ok \" + text)\n        err(e):\n            print(\"err \" + e)\n    return 0\n";
    let wat = crate::compile(reader, "main").unwrap();
    let read = |path: &str| {
        // One File key covers both an allowed directory and an allowed single file.
        let mut host = Host::allowing_file(tmp.join("allowed")).allow_file(tmp.join("single.txt")).allow_file("examples/notes.txt");
        host.args = vec![path.to_string()];
        crate::run_with_output(&wat, "main", &[], host).unwrap().1
    };
    let t = |p: &str| tmp.join(p).display().to_string();
    let notes = std::fs::read_to_string("examples/notes.txt").unwrap();
    let mut cases: Vec<(String, String)> = vec![
        // covered: a file inside the directory, through `.`, `..` that stays inside, or `//`
        (t("allowed/a.txt"), "ok A".into()),
        (t("allowed/sub/b.txt"), "ok B".into()),
        (t("allowed/sub/../a.txt"), "ok A".into()),
        (t("allowed/./sub//b.txt"), "ok B".into()),
        (t("single.txt"), "ok ONE".into()),
        // relative and absolute spellings of one allowed file are the same real path
        ("examples/notes.txt".into(), format!("ok {notes}")),
        ("./examples/../examples/notes.txt".into(), format!("ok {notes}")),
        (std::fs::canonicalize("examples/notes.txt").unwrap().display().to_string(), format!("ok {notes}")),
        // covered but missing, or not a file: an err, and nothing is read
        (t("allowed/missing.txt"), "err file not found".into()),
        (t("allowed"), "err ".into()),
        (t("single.txt/"), "err ".into()),
        (t("allowed/a.txt/"), "err ".into()),
        ("examples/notes.txt/".into(), "err ".into()),
        // refused: `..` out of the directory, a neighbour sharing its name as a prefix, the parent,
        // a sibling of the single file, paths through a file, the empty path and a NUL byte
        (t("allowed/../secret.txt"), "err path".into()),
        (t("allowed/sub/../../secret.txt"), "err path".into()),
        (t("allowedx/c.txt"), "err path".into()),
        (t("allowed/.."), "err path".into()),
        (t("secret.txt"), "err path".into()),
        (t("single.txt/../secret.txt"), "err path".into()),
        ("".into(), "err path".into()),
        (format!("{}\0/../secret.txt", t("allowed/a.txt")), "err path".into()),
        ("src/main.rs".into(), "err path".into()),
        ("examples/../src/main.rs".into(), "err path".into()),
        ("examples/".into(), "err path".into()),
        ("/etc/passwd".into(), "err path".into()),
        // a missing file outside gets the very same answer as an existing one: no existence oracle
        (t("gone.txt"), "err path".into()),
        (t("no/such/dir/x.txt"), "err path".into()),
    ];
    #[cfg(unix)]
    cases.extend([
        // symlinks are followed to their real path, which must itself be covered
        (t("allowed/out"), "err path".to_string()),
        (t("allowed/in"), "ok A".to_string()),
        (t("allowed/up/secret.txt"), "err path".to_string()),
        (t("allowed/up/allowed/a.txt"), "ok A".to_string()),
        (t("allowed/up/allowedx/c.txt"), "err path".to_string()),
        // a link inside to a missing file outside: covered by name, but never opened
        (t("allowed/dangling"), "err file not found".to_string()),
    ]);
    for (path, want) in &cases {
        let got = read(path);
        assert!(got.starts_with(want.as_str()), "read({path:?}) gave {got:?}, want {want:?}");
        assert!(!got.contains("SECRET") && !got.contains("ok C"), "read({path:?}) escaped: {got:?}");
    }
    // Where file systems differ, the answer may differ, but it is the allowed file or a refusal.
    // Case: a case-insensitive file system resolves to the allowed file's real path, a case-sensitive
    // one to a missing path. `file/..`: macOS takes it as the file's directory, Linux refuses it.
    let either = [
        ("EXAMPLES/NOTES.TXT".to_string(), format!("ok {notes}\n")),
        ("examples/Notes.txt".to_string(), format!("ok {notes}\n")),
        (t("single.txt/../allowed/a.txt"), "ok A\n".to_string()),
    ];
    for (path, allowed) in either {
        let got = read(&path);
        assert!(got == allowed || got.starts_with("err path"), "read({path:?}) gave {got:?}");
    }
    // The refusal names the path and what the key covers, so the fix is clear from the message.
    assert!(read(&t("secret.txt")).contains("is not covered by this File key, which covers only: "));
    std::fs::remove_dir_all(&tmp).unwrap();
}

/// Random programs built to trick the analysis that drops overflow and bounds checks (see `Facts`
/// in codegen): counters near the edges of i64, loop bounds and lists reassigned inside the loop,
/// remainders, and indexes just past the end. Each one must behave exactly the same, value or
/// error, whether the checks the analysis proved safe are dropped or all kept. The programs test
/// names in `if`s that return, so checks dropped on what a guard proves are compared too.
#[test]
fn dropped_checks_never_change_behaviour() {
    const LITERALS: &[&str] = &["0", "1", "2", "7", "4294967296", "2147483648", "3037000499", "3037000500", "9223372036854775807", "0 - 9223372036854775807 - 1", "0 - 1", "0 - 3037000500", "-1", "-7", "(0 - 5)"];
    const BOUNDS: &[(&str, &str)] = &[
        ("0", "5"), ("0", "len(xs)"), ("1", "len(ys)"), ("0", "len(xs) + 1"), ("0 - 1", "len(xs)"), ("0", "n"), ("a", "b"),
        ("3037000498", "3037000501"), ("9223372036854775804", "9223372036854775807"), ("0 - 9223372036854775807 - 1", "0 - 9223372036854775805"),
    ];
    // `counter` is the innermost loop's counter, the index most likely to have its check dropped.
    struct Gen<'a> { rng: &'a mut Rng, names: Vec<String>, counter: String, next: usize }
    impl Gen<'_> {
        fn pick<'b>(&mut self, items: &[&'b str]) -> &'b str { items[self.rng.below(items.len())] }
        fn atom(&mut self) -> String {
            match self.rng.below(5) {
                0 => self.pick(LITERALS).to_string(),
                1 => self.pick(&["len(xs)", "len(ys)"]).to_string(),
                _ => self.names[self.rng.below(self.names.len())].clone(),
            }
        }
        fn expr(&mut self, depth: usize) -> String {
            if depth == 0 { return self.atom(); }
            match self.rng.below(10) {
                0 => self.atom(),
                7 => format!("({})", self.expr(depth - 1)),
                8 => format!("-({})", self.expr(depth - 1)),
                9 => format!("({}) % ({})", self.expr(depth - 1), self.expr(depth - 1)),
                // a remainder, or a near miss of one: another name, another constant
                1 => {
                    let x = self.names[self.rng.below(self.names.len())].clone();
                    let y = if self.rng.below(4) == 0 { self.names[self.rng.below(self.names.len())].clone() } else { x.clone() };
                    let m = self.pick(&["1", "5", "7", "1000003"]);
                    let m2 = if self.rng.below(4) == 0 { self.pick(&["0", "2", "5", "8"]) } else { m };
                    format!("{x} - {y} / {m} * {m2}")
                }
                2 => format!("{}[{}]", self.pick(&["xs", "ys"]), self.expr(depth - 1)),
                _ => format!("{} {} {}", self.expr(depth - 1), self.pick(&["+", "-", "*", "/"]), self.expr(depth - 1)),
            }
        }
        fn body(&mut self, indent: usize, depth: usize, out: &mut String) {
            let pad = " ".repeat(indent);
            for _ in 0..1 + self.rng.below(4) {
                match self.rng.below(12) {
                    0 | 1 => { let e = self.expr(2); out.push_str(&format!("{pad}t = t + {e}\n")); }
                    2 => { let e = self.expr(2); let v = format!("v{}", self.next); self.next += 1; out.push_str(&format!("{pad}let {v} = {e}\n")); self.names.push(v); }
                    3 => { let e = self.expr(1); out.push_str(&format!("{pad}n = {e}\n")); }
                    4 => out.push_str(&format!("{pad}{}\n", self.pick(&["xs = ys", "ys = xs", "xs = [8, 6, 7]", "ys = [5]"]))),
                    5 => { let (l, r) = (self.expr(1), self.expr(1)); let and = self.pick(&["", "", " and n > 0", " or not n < 9"]); out.push_str(&format!("{pad}if {l} > {r}{and}:\n{pad}    break\n")); }
                    // guards: a return in the then- or else-branch narrows the name tested
                    9 | 10 => {
                        let x = self.names[self.rng.below(self.names.len())].clone();
                        let (cmp, e) = (self.pick(&["<", "<=", ">", ">=", "==", "!="]), self.expr(1));
                        let other = self.expr(2);
                        if self.rng.below(2) == 0 {
                            out.push_str(&format!("{pad}if {x} {cmp} {e}:\n{pad}    return t\n"));
                        } else {
                            out.push_str(&format!("{pad}if {x} {cmp} {e}:\n{pad}    t = t + {other}\n{pad}else:\n{pad}    return t\n"));
                        }
                        let e = self.expr(2);
                        out.push_str(&format!("{pad}t = {x} - 1 + {e}\n"));
                    }
                    6 if depth > 0 => {
                        let (lo, hi) = BOUNDS[self.rng.below(BOUNDS.len())];
                        let j = format!("j{}", self.next); self.next += 1;
                        out.push_str(&format!("{pad}for {j} in range({lo}, {hi}):\n"));
                        let outside = self.names.clone();
                        self.names.push(j.clone());
                        let around = std::mem::replace(&mut self.counter, j);
                        self.body(indent + 4, depth - 1, out);
                        self.counter = around;
                        self.names = outside;
                    }
                    _ => {
                        let list = self.pick(&["xs", "ys"]);
                        let i = if self.rng.below(2) == 0 { self.counter.clone() } else { self.names[self.rng.below(self.names.len())].clone() };
                        out.push_str(&format!("{pad}t = t + {list}[{i}]\n"));
                    }
                }
            }
        }
    }
    let args: &[[i64; 2]] = &[[0, 3], [i64::MIN, i64::MAX], [3037000500, -3037000500]];
    let mut rng = Rng(0x5e17_1e1_c0de);
    let (mut differed, mut programs, mut compared, mut trapped) = (0, 0, 0, 0);
    for case in 0..120 {
        let mut g = Gen { rng: &mut rng, names: vec!["a".into(), "b".into(), "n".into(), "t".into(), "i".into()], counter: "i".into(), next: 0 };
        let (lo, hi) = BOUNDS[g.rng.below(BOUNDS.len())];
        let n = g.pick(&["a", "b", "len(xs)", "3", "3037000500", "9223372036854775807"]);
        let mut src = format!("fn f(a: Int, b: Int) -> Int:\n    let xs = [3, 1, 4, 1, 5]\n    let ys = [9, 2]\n    let n = {n}\n    let t = 0\n    for i in range({lo}, {hi}):\n");
        g.body(8, 1, &mut src);
        src.push_str("    return t\n");
        let build = |keep: bool| {
            crate::codegen::KEEP_CHECKS.with(|k| k.set(keep));
            let wat = compile(&src, "f");
            crate::codegen::KEEP_CHECKS.with(|k| k.set(false));
            wat
        };
        let (Ok(fast), Ok(kept)) = (build(false), build(true)) else { continue };
        programs += 1;
        differed += (fast != kept) as usize;
        for &[a, b] in args {
            let go = |wat: &str| {
                let mut host = Host::default();
                host.max_fuel = 200_000;
                run(wat, "f", &[a, b], host)
            };
            let (x, y) = (go(&fast), go(&kept));
            // Fewer checks burn less fuel, so only a run that finished in both builds is compared.
            if [&x, &y].iter().any(|r| r.as_ref().is_err_and(|e| e.contains("ran out of fuel"))) {
                continue;
            }
            assert_eq!(x, y, "case {case}, f({a}, {b}) differs once checks are dropped:\n{src}");
            compared += 1;
            trapped += x.as_ref().is_err_and(|e| e.contains("integer overflow") || e.contains("unreachable")) as usize;
        }
    }
    // The generator must reach the analysis often enough for this test to mean something.
    assert!(programs > 100 && differed > 60 && compared > 250 && trapped > 50 && compared - trapped > 50, "{programs} programs compiled, {differed} dropped a check, {compared} runs compared, {trapped} trapped");

    // Guards, aimed at the i64 edges: a few `if`s that return (from the then- or the else-branch,
    // or not at all), then arithmetic on the names they tested, run with every pair of edge values.
    const EDGES: &[&str] = &["0", "1", "2", "3037000499", "9223372036854775806", "9223372036854775807", "0 - 1", "0 - 9223372036854775807", "0 - 9223372036854775807 - 1"];
    let values = [i64::MIN, i64::MIN + 1, -3037000500, -1, 0, 1, 2, 3037000499, i64::MAX - 1, i64::MAX];
    let (mut programs, mut differed, mut trapped, mut fine) = (0, 0, 0, 0);
    for case in 0..80 {
        let mut src = String::from("fn f(a: Int, b: Int) -> Int:\n    let c = a\n");
        let pick = |rng: &mut Rng, items: &[&'static str]| items[rng.below(items.len())];
        for z in 0..1 + rng.below(3) {
            let x = pick(&mut rng, &["a", "b", "c"]);
            let cmp = pick(&mut rng, &["<", "<=", ">", ">=", "==", "!="]);
            let e = if rng.below(4) == 0 { pick(&mut rng, &["a", "b", "c"]) } else { pick(&mut rng, EDGES) };
            let inner = (pick(&mut rng, &["<", "<=", ">", ">="]), pick(&mut rng, EDGES));
            src.push_str(&match rng.below(5) {
                // a guard nested in a branch narrows only to the end of that branch
                4 => format!("    if b {} {}:\n        if {x} {cmp} {e}:\n            return 7\n        let z{z} = {x} + 1\n", inner.0, inner.1),
                0 => format!("    if {x} {cmp} {e}:\n        return 7\n    else:\n        let z{z} = {x} + 1\n"),
                1 => format!("    if {x} {cmp} {e}:\n        let z{z} = {x} - 1\n    else:\n        return 7\n"),
                2 => format!("    if {x} {cmp} {e}:\n        let z{z} = {x} * 2\n"),
                _ => format!("    if {x} {cmp} {e}:\n        return {x} - 1\n"),
            });
            // right after the guard, where its narrowing applies
            let (op, k) = (pick(&mut rng, &["+", "-", "*"]), pick(&mut rng, &["1", "2", "3037000499"]));
            src.push_str(&format!("    let w{z} = {x} {op} {k}\n"));
        }
        let x = pick(&mut rng, &["a", "b", "c"]);
        let (op, k) = (pick(&mut rng, &["+", "-", "*"]), pick(&mut rng, &["1", "2", "3037000499"]));
        src.push_str(&format!("    return {x} {op} {k}\n"));
        let build = |keep: bool| {
            crate::codegen::KEEP_CHECKS.with(|k| k.set(keep));
            let wat = compile(&src, "f");
            crate::codegen::KEEP_CHECKS.with(|k| k.set(false));
            wat
        };
        let (Ok(fast), Ok(kept)) = (build(false), build(true)) else { panic!("case {case} does not compile:\n{src}") };
        programs += 1;
        differed += (fast != kept) as usize;
        let ((e1, fast), (e2, kept)) = (crate::load(&fast).unwrap(), crate::load(&kept).unwrap());
        let go = |e: &_, m: &_, a, b| crate::call(e, m, "f", &[a, b], Host::default(), std::time::Instant::now()).map(|(r, _)| r);
        for a in values {
            for b in values {
                let (x, y) = (go(&e1, &fast, a, b), go(&e2, &kept, a, b));
                assert_eq!(x, y, "case {case}, f({a}, {b}) differs once checks are dropped:\n{src}");
                if x.is_err() { trapped += 1 } else { fine += 1 }
            }
        }
    }
    assert!(differed > 30 && trapped > 500 && fine > 1000, "{programs} guard programs, {differed} dropped a check, {trapped} runs trapped, {fine} did not");

    // Every single guard at the edges, one function each: off-by-one narrowing shows up here.
    let shapes = ["if a {c} {e}:\n        return 7\n    return a {o} {k}", "if a {c} {e}:\n        return a {o} {k}\n    return 7",
        "if a {c} {e}:\n        return 7\n    else:\n        return a {o} {k}", "if {e} {c} a:\n        return 7\n    return a {o} {k}"];
    let edges = ["0", "1", "9223372036854775806", "9223372036854775807", "0 - 9223372036854775807", "0 - 9223372036854775807 - 1"];
    let mut grid = String::from("fn f(which: Int, a: Int) -> Int:\n");
    let mut count = 0;
    for shape in shapes {
        for c in ["<", "<=", ">", ">=", "==", "!="] {
            for e in edges {
                for (o, k) in [("+", "1"), ("+", "2"), ("-", "1"), ("-", "2")] {
                    grid.push_str(&format!("    if which == {count}:\n        return g{count}(a)\n"));
                    let body = shape.replace("{c}", c).replace("{e}", e).replace("{o}", o).replace("{k}", k);
                    grid = format!("fn g{count}(a: Int) -> Int:\n    {body}\n\n{grid}");
                    count += 1;
                }
            }
        }
    }
    grid.push_str("    return 0\n");
    let build = |keep: bool| {
        crate::codegen::KEEP_CHECKS.with(|k| k.set(keep));
        let wat = compile(&grid, "f").unwrap();
        crate::codegen::KEEP_CHECKS.with(|k| k.set(false));
        crate::load(&wat).unwrap()
    };
    let ((e1, fast), (e2, kept)) = (build(false), build(true));
    let go = |e: &_, m: &_, w, a| crate::call(e, m, "f", &[w, a], Host::default(), std::time::Instant::now()).map(|(r, _)| r);
    let mut traps = 0;
    for which in 0..count {
        for a in [i64::MIN, i64::MIN + 1, i64::MIN + 2, -1, 0, 1, 2, i64::MAX - 2, i64::MAX - 1, i64::MAX] {
            let (x, y) = (go(&e1, &fast, which, a), go(&e2, &kept, which, a));
            assert_eq!(x, y, "g{which}({a}) differs once checks are dropped:\n{grid}");
            traps += x.is_err() as usize;
        }
    }
    assert!(traps > 100, "{traps} of the edge-guard runs trapped");
}

/// Fib-like functions, some that `SelfSum` (in codegen) turns into a call and a loop and many
/// near misses, one per function in one module: each must return the same value or trap the same
/// way with and without the transform, for every argument, edges of i64 included.
#[test]
fn loops_from_recursion_never_change_behaviour() {
    let mut rng = Rng(0xf1b_5eed);
    let mut src = String::from("fn f(which: Int, n: Int) -> Int:\n");
    let mut count = 0;
    for _ in 0..240 {
        let pick = |rng: &mut Rng, items: &[&'static str]| items[rng.below(items.len())];
        let guard = pick(&mut rng, &["<", "<", "<=", "<=", ">", ">="]);
        let k = pick(&mut rng, &["0", "1", "2", "3", "4"]);
        let base = pick(&mut rng, &["n", "n", "0", "1", "7", "1152921504606846976", "4611686018427387904", "9223372036854775807"]);
        let (a, b) = (pick(&mut rng, &["1", "2", "3"]), pick(&mut rng, &["1", "2", "3"]));
        let join = pick(&mut rng, &["+", "+", "+", "+", "-", "*"]);
        src = format!("fn g{count}(n: Int) -> Int:\n    if n {guard} {k}:\n        return {base}\n    return g{count}(n - {a}) {join} g{count}(n - {b})\n\n{src}");
        src.push_str(&format!("    if which == {count}:\n        return g{count}(n)\n"));
        count += 1;
    }
    src.push_str("    return 0\n");
    let build = |keep: bool| {
        crate::codegen::KEEP_CHECKS.with(|k| k.set(keep));
        let wat = compile(&src, "f").unwrap();
        crate::codegen::KEEP_CHECKS.with(|k| k.set(false));
        wat
    };
    let (looped, plain) = (build(false), build(true));
    let transformed = looped.matches("loop $rt.again").count();
    let ((e1, looped), (e2, plain)) = (crate::load(&looped).unwrap(), crate::load(&plain).unwrap());
    let go = |e: &_, m: &_, w, n| {
        let mut host = Host::default();
        host.max_fuel = 20_000_000;
        crate::call(e, m, "f", &[w, n], host, std::time::Instant::now()).map(|(r, _)| r)
    };
    let (mut compared, mut trapped) = (0, 0);
    for which in 0..count {
        for n in [i64::MIN, -5, -1, 0, 1, 2, 3, 4, 5, 8, 13, 17, i64::MAX] {
            let (x, y) = (go(&e1, &looped, which, n), go(&e2, &plain, which, n));
            // The loop makes fewer calls, so it uses less fuel and stack: compare runs that ended in both.
            if [&x, &y].iter().any(|r| r.as_ref().is_err_and(|e| e.contains("fuel") || e.contains("stack"))) {
                continue;
            }
            assert_eq!(x, y, "g{which}({n}) differs once it is a loop:\n{src}");
            compared += 1;
            trapped += x.is_err() as usize;
        }
    }
    assert!(transformed > 40 && compared > 1500 && trapped > 100, "{transformed} functions became loops, {compared} runs compared, {trapped} trapped");
}

/// What a host (the Python package) can reach through `Program`: only main and `export fn`s,
/// never an inner function or the runtime's own exports, and never a key it made up. Every
/// export's key parameter is filled by the host's own grant for that call.
#[test]
fn exports_reach_no_inner_function_and_smuggle_no_key() {
    use crate::{CallError, Program, Value};
    let plugin = "fn inner(file: File) -> Int uses File:\n    return 7\n\n\
                  export fn size(file: File, path: Text) -> Int uses File:\n    match read(file, path):\n        ok(text):\n            return len(text)\n        err(e):\n            return 0 - 1\n\n\
                  export fn when(clock: Clock) -> Int uses Clock:\n    return now(clock)\n\n\
                  export fn call_home(net: Net) -> Int uses Net:\n    return fetch(net)\n\n\
                  export fn twice(n: Int) -> Int:\n    return n + n\n";
    let program = Program::compile(plugin).unwrap();
    let refused = |name: &str, args: &[Value]| match program.call(name, Host::default(), args) {
        Err(CallError::Refused(e)) => e,
        other => panic!("calling {name:?} should be refused, got {other:?}"),
    };
    // Unexported functions, the runtime's exports and std functions can't be called by name.
    for name in ["inner", "rt.alloc", "rt.memory", "rt.where", "rt.cell", "", "main", "TWICE", "twice ", "abs"] {
        assert!(refused(name, &[]).contains("is not exported"), "{name:?}");
    }
    // A key is never an argument: a value where the key would go is one argument too many.
    assert!(refused("size", &[Value::Int(1), Value::Text("examples/notes.txt".into())]).contains("keys are not arguments"));
    assert!(refused("when", &[Value::Int(0)]).contains("takes 0 argument"));
    // Values of the wrong type never reach the program.
    assert!(refused("twice", &[Value::Text("1".into())]).contains("expected Int, got Text"));
    assert!(refused("twice", &[Value::Bool(true)]).contains("expected Int, got Bool"));
    assert!(refused("size", &[Value::List(vec![])]).contains("expected Text, got a List"));
    // A key the host does not grant stops the call, as `file_key(warden)` would; Net never is.
    let runtime = |name: &str, host: Host, args: &[Value]| match program.call(name, host, args) {
        Err(CallError::Runtime(e)) => e,
        other => panic!("{name} should stop at runtime, got {other:?}"),
    };
    assert_eq!(runtime("size", Host::default(), &[Value::Text("examples/notes.txt".into())]), "runtime: this host grants no File access");
    assert_eq!(runtime("when", Host::default(), &[]), "runtime: this host grants no Clock access");
    assert_eq!(runtime("call_home", Host::default().allow_clock().allow_random().allow_file("examples"), &[]), "runtime: this host grants no Net access");
    // A granted File key still covers only the host's paths.
    let read = |path: &str| program.call("size", Host::allowing_file("examples/notes.txt"), &[Value::Text(path.into())]).unwrap().value;
    assert!(matches!(read("examples/notes.txt"), Some(Value::Int(n)) if n > 0));
    for outside in ["src/lib.rs", "examples/../src/lib.rs", "/etc/passwd", "examples/read_allowed_file.sen"] {
        assert_eq!(read(outside), Some(Value::Int(-1)), "{outside}");
    }
    // Nothing carries over between calls: each gets a fresh store, key table and memory.
    assert!(matches!(program.call("when", Host::default().allow_clock(), &[]).unwrap().value, Some(Value::Int(t)) if t > 0));
    assert_eq!(runtime("when", Host::default(), &[]), "runtime: this host grants no Clock access");
    // The type checker keeps the Warden and keys out of what an export takes and gives back.
    let rejected = [
        ("only main gets one", "export fn grab(warden: Warden) -> Int uses File:\n    return 1\n"),
        ("an export can return only", "export fn leak(file: File) -> File uses File:\n    return file\n"),
        ("an export can return only", "export fn maybe(n: Int) -> Result(Int):\n    return ok(n)\n"),
        ("an export's parameters can be", "export fn take(r: Result(Int)) -> Int:\n    return 1\n"),
        ("not 'File'", "export fn keys(files: List(File)) -> Int:\n    return 1\n"),
        ("only a function can be exported", "export record Box:\n    n: Int\n\nfn main() -> Int:\n    return 1\n"),
        ("nothing to call", "fn helper() -> Int:\n    return 1\n"),
    ];
    for (why, src) in rejected {
        let err = Program::compile(src).err().unwrap_or_else(|| panic!("should be rejected:\n{src}"));
        assert!(err.message.contains(why), "{:?} does not mention {why:?}", err.message);
    }
    // The wasm module itself exports nothing else either.
    let wat = compile(plugin, "twice").unwrap();
    for name in ["inner", "size", "when", "call_home", "twice"] {
        assert_eq!(wat.contains(&format!("(export \"{name}\")")), name != "inner", "{name}");
    }
}

/// Work the host does for a program must meet the limits too: each of these once hung, ran for
/// hours or used memory far past its limit.
#[test]
fn host_calls_meet_the_limits() {
    let tmp = std::env::temp_dir().join(format!("sentinel-limits-{}", std::process::id()));
    std::fs::create_dir_all(&tmp).unwrap();
    let dir = tmp.to_str().unwrap().replace('\\', "/");
    std::fs::File::create(tmp.join("huge")).unwrap().set_len(8 << 30).unwrap();
    std::fs::write(tmp.join("small"), "x").unwrap();
    // `body` runs with every key, 4 MiB of memory and enough fuel for a few hundred reads.
    let run = |body: &str| {
        let mut host = Host::allowing_file(&tmp).allow_clock().allow_random();
        host.max_memory = 4 << 20;
        host.max_fuel = 100_000_000;
        let src = format!("fn main(warden: Warden) uses File, Clock, Random:\n    let f = file_key(warden)\n{body}");
        crate::compile_and_run_output(&src, "main", &[], host).map(|(_, out)| out)
    };
    let show = |path: &str| format!("    match read(f, \"{path}\"):\n        ok(t):\n            print(\"read\")\n        err(e):\n            print(e)\n");
    let forever = |call: &str| format!("    for i in range(0, 9223372036854775807):\n        let r = {call}\n");

    assert_eq!(run(&show(&format!("{dir}/small"))).unwrap(), "read\n");
    // An 8 GiB file under a 4 MiB limit: only that much of it is ever read.
    assert!(run(&show(&format!("{dir}/huge"))).unwrap_err().contains("out of memory (limit 4 MiB"));
    // Reading a pipe with no writer would wait for ever.
    #[cfg(unix)]
    {
        assert!(std::process::Command::new("mkfifo").arg(tmp.join("pipe")).status().unwrap().success());
        assert_eq!(run(&show(&format!("{dir}/pipe"))).unwrap(), "not a regular file\n");
        assert_eq!(run(&show(&dir)).unwrap(), "not a regular file\n");
    }
    assert_eq!(run(&show(&"a/".repeat(3000))).unwrap(), "path is longer than 4096 bytes\n");
    for call in [format!("read(f, \"{dir}/small\")"), "read(f, \"/no/such\")".into(), "now(clock_key(warden))".into(), "roll(random_key(warden))".into(), "file_key(warden)".into()] {
        let started = std::time::Instant::now();
        let err = run(&forever(&call)).unwrap_err();
        assert!(err.contains("in function 'main': program ran out of fuel"), "{call}: {err}");
        assert!(started.elapsed().as_secs() < 20, "{call} ran for {:?}", started.elapsed());
    }
    let _ = std::fs::remove_dir_all(&tmp);
}

/// Another process swaps an allowed directory for a link to a secret one, over and over, while a
/// program reads through it. The secret must never come back, however the timing falls.
#[cfg(any(target_os = "macos", target_os = "linux"))]
#[test]
fn a_directory_swapped_for_a_link_never_leaks() {
    use std::sync::atomic::{AtomicBool, Ordering};
    let tmp = std::env::temp_dir().join(format!("sentinel-swap-{}", std::process::id()));
    for (dir, text) in [("allowed/sub", "fine"), ("secret", "SECRET")] {
        std::fs::create_dir_all(tmp.join(dir)).unwrap();
        std::fs::write(tmp.join(dir).join("a.txt"), text).unwrap();
    }
    std::os::unix::fs::symlink(tmp.join("secret"), tmp.join("link")).unwrap();
    let (sub, link, aside) = (tmp.join("allowed/sub"), tmp.join("link"), tmp.join("aside"));
    let done = AtomicBool::new(false);
    let mut host = Host::allowing_file(tmp.join("allowed"));
    host.start();
    let path = sub.join("a.txt");
    let (mut fine, mut refused) = (0, 0);
    std::thread::scope(|scope| {
        scope.spawn(|| {
            while !done.load(Ordering::Relaxed) {
                std::fs::rename(&sub, &aside).unwrap();
                std::fs::rename(&link, &sub).unwrap();
                std::fs::rename(&sub, &link).unwrap();
                std::fs::rename(&aside, &sub).unwrap();
            }
        });
        let started = std::time::Instant::now();
        let mut leaked = false;
        while !leaked && started.elapsed().as_secs() < 3 {
            match host.read_path(path.to_str().unwrap()) {
                Ok(bytes) if bytes == b"fine" => fine += 1,
                Ok(_) => leaked = true,
                Err(_) => refused += 1,
            }
        }
        done.store(true, Ordering::Relaxed);
        assert!(!leaked, "read a file outside the allowed directory after {fine} good reads");
    });
    assert!(fine > 0 && refused > 0, "the swap never got in the way: {fine} read, {refused} refused");
    let _ = std::fs::remove_dir_all(&tmp);
}

/// Compiling untrusted source is bounded, and source can't look different from what it does.
#[test]
fn oversized_and_misleading_source_is_rejected() {
    let rejects = |src: &str, want: &str| {
        let err = check_source(src).unwrap_err();
        assert!(err.contains(want), "{err}");
    };
    let body = |lines: usize| format!("fn main() -> Int:\n    let x = 1\n{}    return x\n", "    x = x + 1\n".repeat(lines));
    assert!(check_source(&body(3_000)).is_ok());
    rejects(&body(4_000), "function 'main' is too long");
    rejects(&"#\n".repeat(300_000), "the limit is 524288");
    for c in ['\u{202E}', '\u{2066}', '\u{2028}', '\u{1b}', '\u{0}', '\r', '\u{85}'] {
        for src in [format!("# note{c}x\nfn main():\n    print(\"a\")\n"), format!("fn main():\n    print(\"a{c}b\")\n"), format!("fn main():\n    print(\"a\") #{c}x\n")] {
            rejects(&src, &format!("hidden character U+{:04X}", c as u32));
        }
    }
    rejects("fn main():\n\tprint(\"a\")\n", "line 2: indent with spaces, not tabs");
    rejects("fn main() -> Int:\n    if true:\n        return 1\n    \treturn 2\n", "line 4: indent with spaces, not tabs");
    // Windows line endings, tabs elsewhere and other languages' text are all fine.
    assert!(check_source("fn main():\r\n    print(\"नमस्ते\tשלום\")\t# हाँ\r\n\t\r\n").is_ok());
}

/// Running off the end of a small thread's stack would kill the host process.
#[test]
fn small_host_threads_are_safe() {
    use crate::{CallError, Program, Value};
    let deep = format!("export fn f(x: Int) -> Int:\n    return {}x{}\n", "f(".repeat(190), ")".repeat(190));
    let endless = "export fn f(x: Int) -> Int:\n    return 1 + f(x + 1)\n";
    let thread = std::thread::Builder::new().stack_size(64 << 10).spawn(move || {
        assert!(Program::compile(&deep).is_ok());
        match Program::compile(endless).unwrap().call("f", Host::default(), &[Value::Int(1)]) {
            Err(CallError::Runtime(e)) => assert!(e.contains("call stack exhausted"), "{e}"),
            other => panic!("{other:?}"),
        }
    });
    thread.unwrap().join().unwrap();
}
