mod parser;
mod typeck;
mod codegen;
mod host;
mod fmt;
mod program;
#[cfg(test)]
mod oracle;
#[cfg(test)]
mod stress;

pub use host::{Host, DEFAULT_FUEL, DEFAULT_MEMORY, DEFAULT_OUTPUT, MAX_MEMORY_MIB, MAX_OUTPUT_KIB};
pub use program::{CallError, CompileError, Export, Outcome, Program, Value};


use parser::Parser;
use wasmtime::{Config, Engine, Instance, Linker, Module, OptLevel, Store, Trap, Val, WasmBacktrace};


#[derive(Debug, PartialEq)]
enum Token {
    Keyword(String),
    Ident(String),
    Int(i64),
    Str(String),
    Symbol(char),
    Arrow,
    Compare(String),
    Newline,
    Indent,
    Dedent,
}

/// The longest program the compiler takes, so untrusted source can't use up the host's memory.
const MAX_SOURCE: usize = 512 << 10;

/// Compiling recurses to `MAX_DEPTH` (parser) and running uses up to 512 KiB of stack, and past the
/// end of a stack the whole process dies. A host app's threads can be smaller than that, so
/// both happen on a thread of our own. A panic ends that thread and comes back as an Err too.
const STACK: usize = 8 << 20;

fn on_own_stack<T: Send>(work: impl FnOnce() -> T + Send) -> Result<T, String> {
    std::thread::scope(|scope| {
        let thread = std::thread::Builder::new().stack_size(STACK).spawn_scoped(scope, work);
        let thread = thread.map_err(|e| format!("cannot start a thread: {e}"))?;
        thread.join().map_err(|_| "internal error in Sentinel; please report it".to_string())
    })
}

/// Characters that make source look different from what it does: control characters (a lone carriage
/// return can hide a line), other line breaks, and the marks that reorder text (CVE-2021-42574).
fn hidden(c: char) -> bool {
    (c.is_control() && c != '\t') || matches!(c, '\u{2028}' | '\u{2029}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}')
}

/// Each token comes with the line it is on, so later stages can say where an error is.
fn lex(source: &str) -> Result<Vec<(Token, usize)>, String> {
    if source.len() > MAX_SOURCE {
        return Err(format!("the program is {} bytes long, and the limit is {MAX_SOURCE}", source.len()));
    }
    let mut tokens = Vec::new();
    let mut last_line = 1;
    let mut indents: Vec<usize> = vec![0];

    for (index, line) in source.lines().enumerate() {
        let line_no = index + 1;
        last_line = line_no;
        let trimmed = line.trim_start_matches(' ');

        if let Some(c) = line.chars().find(|&c| hidden(c)) {
            return Err(format!("line {line_no}: hidden character U+{:04X} is not allowed, even in a comment or string", c as u32));
        }
        // Blank and comment-only lines do not change indentation.
        let text = line.trim_start();
        if text.is_empty() || text.starts_with('#') {
            continue;
        }
        // A tab would look like indentation but count as none.
        if trimmed.starts_with('\t') {
            return Err(format!("line {line_no}: indent with spaces, not tabs"));
        }

        let width = line.len() - trimmed.len();
        let current = *indents.last().unwrap();

        if width > current {
            indents.push(width);
            tokens.push((Token::Indent, line_no));
        } else if width < current {
            while *indents.last().unwrap() > width {
                indents.pop();
                tokens.push((Token::Dedent, line_no));
            }
            if *indents.last().unwrap() != width {
                return Err(format!(
                    "line {}: indentation does not match any outer level",
                    line_no
                ));
            }
        }

        let mut line_tokens = Vec::new();
        lex_line(trimmed, line_no, &mut line_tokens)?;
        line_tokens.push(Token::Newline);
        tokens.extend(line_tokens.into_iter().map(|t| (t, line_no)));
    }

    // Close any blocks still open at the end of the file.
    while indents.len() > 1 {
        indents.pop();
        tokens.push((Token::Dedent, last_line));
    }

    Ok(tokens)
}

fn lex_line(line: &str, line_no: usize, tokens: &mut Vec<Token>) -> Result<(), String> {
    let chars: Vec<char> = line.chars().collect();
    let mut i = 0;

    while i < chars.len() {
        let c = chars[i];

        if c == '#' {
            break; // comment runs to end of line
        } else if c == ' ' || c == '\t' {
            i += 1;
        } else if c.is_ascii_alphabetic() || c == '_' {
            let start = i;
            while i < chars.len() && (chars[i].is_ascii_alphanumeric() || chars[i] == '_') {
                i += 1;
            }
            let word: String = chars[start..i].iter().collect();
            if is_keyword(&word) {
                tokens.push(Token::Keyword(word));
            } else {
                tokens.push(Token::Ident(word));
            }
        } else if c.is_ascii_digit() {
            let start = i;
            while i < chars.len() && chars[i].is_ascii_digit() {
                i += 1;
            }
            let digits: String = chars[start..i].iter().collect();
            let value: i64 = digits
                .parse()
                .map_err(|_| format!("line {}: number too large: {}", line_no, digits))?;
            tokens.push(Token::Int(value));
        } else if c == '"' {
            let mut text = String::new();
            i += 1;
            loop {
                match chars.get(i) {
                    None => return Err(format!("line {}: string is not closed", line_no)),
                    Some('"') => break,
                    Some('\\') => {
                        text.push(match chars.get(i + 1) {
                            Some('n') => '\n',
                            Some('"') => '"',
                            Some('\\') => '\\',
                            _ => return Err(format!("line {}: unknown escape in string (use \\n, \\\" or \\\\)", line_no)),
                        });
                        i += 1;
                    }
                    Some(&ch) => text.push(ch),
                }
                i += 1;
            }
            i += 1;
            tokens.push(Token::Str(text));
        } else if c == '-' && i + 1 < chars.len() && chars[i + 1] == '>' {
            tokens.push(Token::Arrow);
            i += 2;
        } else if "=!<>".contains(c) && i + 1 < chars.len() && chars[i + 1] == '=' {
            tokens.push(Token::Compare(format!("{}=", c)));
            i += 2;
        } else if c == '<' || c == '>' {
            tokens.push(Token::Compare(c.to_string()));
            i += 1;
        } else if "():,=+-*/%.[]".contains(c) {
            tokens.push(Token::Symbol(c));
            i += 1;
        } else {
            return Err(format!("line {}: unexpected character '{}'", line_no, c));
        }
    }

    Ok(())
}

fn is_keyword(word: &str) -> bool {
    matches!(word, "export" | "fn" | "return" | "uses" | "let" | "if" | "else" | "match" | "for" | "in" | "break" | "record" | "true" | "false" | "and" | "or" | "not")
}

/// The standard library, in Sentinel; see the top of the file.
const STD: &str = include_str!("std.sen");

/// Adds the standard library's functions, except any the program defines itself.
fn with_std(functions: &mut Vec<parser::Function>, records: &[parser::Record]) -> Result<(), String> {
    let (std, _) = Parser::new(lex(STD)?).parse_program().map_err(|e| format!("std.sen: {e}"))?;
    let taken = |name: &str| functions.iter().any(|f| f.name == name) || records.iter().any(|r| r.name == name);
    let missing: Vec<_> = std.into_iter().filter(|f| !taken(&f.name)).collect();
    functions.extend(missing);
    Ok(())
}

/// Lex, parse and type-check a program, with the standard library added.
type Checked = (Vec<parser::Function>, Vec<parser::Record>, Vec<std::collections::HashMap<String, String>>);
fn check(source: &str) -> Result<Checked, String> {
    // Lex, parse and type errors start with `line N:`, which says where they are.
    let (mut functions, records) = Parser::new(lex(source)?).parse_program()?;
    with_std(&mut functions, &records)?;
    let locals = typeck::check_program(&functions, &records)?;
    Ok((functions, records, locals))
}

/// Lex, parse, type-check and generate wasm text for the function `name`.
fn compile(source: &str, name: &str) -> Result<String, String> {
    let (functions, records, locals) = check(source)?;
    if !functions.iter().any(|f| f.name == name) {
        return Err(format!("codegen: no function named '{}'", name));
    }
    codegen::module_to_wat(&functions, &records, &locals, name).map_err(|e| format!("codegen: {}", e))
}

/// Instantiate `wat` against `host` and call its export `name` with i64 args.
/// Traps, including a key the host refuses, come back as Err.
#[allow(dead_code)] // used by tests
fn run(wat: &str, name: &str, args: &[i64], host: Host) -> Result<i64, String> {
    run_with_output(wat, name, args, host).map(|(result, _)| result)
}

/// Like `run`, but also returns what the program printed.
fn run_with_output(wat: &str, name: &str, args: &[i64], host: Host) -> Result<(i64, String), String> {
    let started = std::time::Instant::now();
    let (engine, module) = load(wat)?;
    call(&engine, &module, name, args, host, started)
}

/// Compiles a module once, for `call` to run any number of times.
fn load(wat: &str) -> Result<(Engine, Module), String> {
    let rt = |e: wasmtime::Error| format!("runtime: {:#}", e);
    let fuel = bench("SENTINEL_BENCH_NO_FUEL").is_none();
    let mut config = Config::new();
    // One function at a time: on every core at once, hostile source took several times the memory.
    config.parallel_compilation(false);
    config.consume_fuel(fuel);
    // Checked `*` uses `i64.mul_wide_s` (see CHECKED_MUL in codegen); on by default, stated here.
    config.wasm_wide_arithmetic(true);
    if let Some(level) = bench("SENTINEL_BENCH_OPT") {
        config.cranelift_opt_level(match level.as_str() {
            "none" => OptLevel::None,
            "size" => OptLevel::SpeedAndSize,
            _ => OptLevel::Speed,
        });
    }
    // Cranelift inlining stays off: with the checks inline (codegen) it no longer speeds up loops
    // and slows fib, while it costs compile time, recursion depth and the function a fuel error names.
    if bench("SENTINEL_BENCH_INLINE").is_some() {
        config.compiler_inlining(wasmtime::Inlining::Yes);
    }
    let engine = Engine::new(&config).map_err(rt)?;
    if let Some(path) = bench("SENTINEL_BENCH_DUMP") {
        std::fs::write(path, wat).map_err(|e| e.to_string())?;
    }
    let cwasm = bench("SENTINEL_BENCH_CWASM").filter(|path| std::path::Path::new(path).exists());
    let module = match (cwasm, bench("SENTINEL_BENCH_LOAD")) {
        // SAFETY: dev-only; the file was written by `serialize` below, by this same build and config.
        (Some(path), _) => unsafe { Module::deserialize_file(&engine, path) },
        (None, Some(path)) => Module::from_file(&engine, path),
        (None, None) => Module::new(&engine, wat),
    }
    .map_err(rt)?;
    if let Some(path) = bench("SENTINEL_BENCH_CWASM").filter(|path| !std::path::Path::new(path).exists()) {
        std::fs::write(path, module.serialize().map_err(rt)?).map_err(|e| e.to_string())?;
    }
    Ok((engine, module))
}

/// Runs `name` in a fresh instance of a module from `load`, with its own store and limits.
fn call(engine: &Engine, module: &Module, name: &str, args: &[i64], host: Host, started: std::time::Instant) -> Result<(i64, String), String> {
    let compiled = started.elapsed();
    let (mut store, instance) = instantiate(engine, module, host)?;
    let params: Vec<Val> = args.iter().map(|&a| Val::I64(a)).collect();
    let instantiated = started.elapsed();
    let result = invoke(&mut store, &instance, name, &params)?;
    if bench("SENTINEL_BENCH_TIMES").is_some() {
        let ms = |d: std::time::Duration| d.as_secs_f64() * 1e3;
        let total = started.elapsed();
        let max_fuel = store.data().max_fuel;
        let used = if bench("SENTINEL_BENCH_NO_FUEL").is_none() { max_fuel - store.get_fuel().unwrap_or(0) } else { 0 };
        eprintln!("wasmtime-compile {:.2} ms, instantiate {:.2} ms, run {:.2} ms, fuel {}", ms(compiled), ms(instantiated - compiled), ms(total - instantiated), used);
    }
    // The CLI shows only what the program printed, so a main may return anything, or nothing.
    let result = match result {
        Some(Val::I64(n)) => n,
        Some(Val::I32(n)) => i64::from(n),
        _ => 0,
    };
    Ok((result, store.into_data().out))
}

/// A fresh store and instance for one call, with the host's keys and limits: nothing a call
/// made, no key and no memory, is there for the next one.
fn instantiate(engine: &Engine, module: &Module, mut host: Host) -> Result<(Store<Host>, Instance), String> {
    let rt = |e: wasmtime::Error| format!("runtime: {:#}", e);
    let mut linker = Linker::new(engine);
    host::link(&mut linker).map_err(rt)?;
    host.start();
    let max_fuel = host.max_fuel;
    let mut store = Store::new(engine, host);
    store.limiter(|host| host);
    if bench("SENTINEL_BENCH_NO_FUEL").is_none() {
        store.set_fuel(max_fuel).map_err(rt)?;
    }
    let instance = linker.instantiate(&mut store, module).map_err(|e| runtime_error(e, max_fuel, None))?;
    Ok((store, instance))
}

/// Calls the module's export `name`; its result, if it returns one. A trap comes back as Err.
fn invoke(store: &mut Store<Host>, instance: &Instance, name: &str, params: &[Val]) -> Result<Option<Val>, String> {
    let func = instance
        .get_func(&mut *store, name)
        .ok_or_else(|| format!("runtime: no export named '{}'", name))?;
    let mut results = vec![Val::I64(0); func.ty(&*store).results().len()];
    if let Err(e) = func.call(&mut *store, params, &mut results) {
        let max_fuel = store.data().max_fuel;
        return Err(runtime_error(e, max_fuel, trapped_in(instance, store)));
    }
    Ok(results.pop())
}

/// The function an arithmetic trap stopped, from the Text the module put in `rt.where` right
/// before trapping (see `$rt.overflow` in codegen), or None if it set none (it starts at -1).
fn trapped_in(instance: &Instance, store: &mut Store<Host>) -> Option<String> {
    let at = instance.get_global(&mut *store, "rt.where")?.get(&mut *store).i32()? as u32 as usize;
    let data = instance.get_memory(&mut *store, "rt.memory")?.data(&*store);
    let len = u32::from_le_bytes(data.get(at..at + 4)?.try_into().ok()?) as usize;
    let name = data.get(at + 4..at + 4 + len)?;
    Some(String::from_utf8_lossy(name).into_owned())
}

/// A trap's root cause is the host's message, without the wasm backtrace. A limit the
/// program hit, or an arithmetic error, also says which function it was in: `named` when the
/// module recorded it, else the innermost frame of the backtrace.
fn runtime_error(e: wasmtime::Error, max_fuel: u64, named: Option<String>) -> String {
    let what = match e.downcast_ref::<Trap>() {
        Some(Trap::OutOfFuel) => format!("program ran out of fuel (limit {max_fuel}; raise it with --max-fuel)"),
        // from + - * (see $rt.overflow) and from MIN / -1
        Some(Trap::IntegerOverflow) => "integer overflow".to_string(),
        Some(Trap::IntegerDivisionByZero) => "division by zero (div(a, b) returns a Result instead)".to_string(),
        _ => return format!("runtime: {}", e.root_cause()),
    };
    // Frames run innermost first; skip the runtime's own helpers (`rt.alloc`, ...).
    let function = named.or_else(|| {
        let trace = e.downcast_ref::<WasmBacktrace>()?;
        trace.frames().iter().filter_map(|frame| frame.func_name()).find(|name| !name.starts_with("rt.")).map(String::from)
    });
    match function {
        Some(name) => format!("runtime: in function '{name}': {what}"),
        None => format!("runtime: {what}"),
    }
}

#[allow(dead_code)] // used by tests
fn compile_and_run(source: &str, name: &str, args: &[i64]) -> Result<i64, String> {
    compile_and_run_with(source, name, args, Host::default())
}

#[allow(dead_code)] // used by tests
fn compile_and_run_with(source: &str, name: &str, args: &[i64], host: Host) -> Result<i64, String> {
    run(&compile(source, name)?, name, args, host)
}

fn compile_and_run_output(source: &str, name: &str, args: &[i64], host: Host) -> Result<(i64, String), String> {
    let started = std::time::Instant::now();
    let wat = compile(source, name)?;
    if bench("SENTINEL_BENCH_TIMES").is_some() {
        eprintln!("sentinel-compile {:.2} ms", started.elapsed().as_secs_f64() * 1e3);
    }
    run_with_output(&wat, name, args, host)
}

/// Dev-only switches for bench/run.py, read only in a `--features bench` build; shipped builds
/// ignore every SENTINEL_BENCH_* variable, so none of them can weaken a real run.
fn bench(var: &str) -> Option<String> {
    if cfg!(feature = "bench") { std::env::var(var).ok() } else { None }
}

#[allow(dead_code)] // used by tests
fn check_source(source: &str) -> Result<usize, String> {
    let tokens = lex(source)?;
    let (mut functions, records) = Parser::new(tokens).parse_program()?;
    let count = functions.len();
    with_std(&mut functions, &records)?;
    typeck::check_program(&functions, &records)?;
    Ok(count)
}

const USAGE: &str = "usage: sentinel run <file.sen> [--allow-file <path>]... [--allow-clock] [--allow-random]\n                    [--max-fuel <n>] [--max-memory <MiB>] [--max-output <KiB>] [-- <arg>...]\n       sentinel fmt <file.sen> [--write | --check]";

/// A limit flag's value: a whole number up to `max`, so scaling it to bytes can't overflow.
fn number(value: Option<&String>, max: u64) -> Result<u64, String> {
    value.and_then(|v| v.parse().ok()).filter(|n| *n <= max).ok_or_else(|| USAGE.to_string())
}

/// `sentinel run app.sen [flags] [-- args]`: compile and run `main`, return what it printed.
/// Keys come only from flags: without one, the host refuses that kind of key. Values after `--`
/// reach main as a `List(Text)` and never grant anything.
pub fn cli(args: &[String]) -> Result<String, String> {
    if args.first().is_some_and(|c| c == "fmt") {
        return fmt::cli(&args[1..]);
    }
    let [cmd, file, flags @ ..] = args else { return Err(USAGE.to_string()) };
    if cmd != "run" {
        return Err(USAGE.to_string());
    }
    let mut host = Host::default();
    let (flags, program_args) = match flags.iter().position(|f| f == "--") {
        Some(i) => (&flags[..i], &flags[i + 1..]),
        None => (flags, &[][..]),
    };
    host.args = program_args.to_vec();
    let mut flags = flags.iter();
    while let Some(flag) = flags.next() {
        match flag.as_str() {
            // repeatable: a File key covers every allowed file, and every file inside an allowed directory
            "--allow-file" => host.files.push(flags.next().ok_or(USAGE)?.into()),
            "--allow-clock" => host.clock = true,
            "--allow-random" => host.random = true,
            "--max-fuel" => host.max_fuel = number(flags.next(), u64::MAX)?,
            "--max-memory" => host.max_memory = (number(flags.next(), host::MAX_MEMORY_MIB)? as usize) << 20,
            "--max-output" => host.max_output = (number(flags.next(), host::MAX_OUTPUT_KIB)? as usize) << 10,
            _ => return Err(USAGE.to_string()),
        }
    }
    let source = std::fs::read_to_string(file).map_err(|e| format!("cannot read {}: {}", file, e))?;
    on_own_stack(|| compile_and_run_output(&source, "main", &[], host))?.map(|(_, out)| out)
}

#[cfg(test)]
mod tests {
    use super::{check_source, cli, compile_and_run, compile_and_run_output, compile_and_run_with, run};
    use crate::host::Host;

    const ADD_TWICE: &str = "fn double(a: Int) -> Int:\n    return a * 2\n\nfn add_twice(a: Int, b: Int) -> Int:\n    return double(a) + double(b)\n";

    #[test]
    fn calls_between_functions_run() {
        assert_eq!(compile_and_run(ADD_TWICE, "add_twice", &[3, 4]), Ok(14));
        assert_eq!(compile_and_run(ADD_TWICE, "double", &[5]), Ok(10));
    }

    #[test]
    fn call_chains_run() {
        let src = "fn inc(a: Int, b: Int) -> Int:\n    return a + b\n\nfn twice(a: Int, b: Int) -> Int:\n    return inc(inc(a, b), b)\n\nfn top(a: Int, b: Int) -> Int:\n    return twice(a, b) * twice(b, a)\n";
        assert_eq!(compile_and_run(src, "twice", &[1, 10]), Ok(21));
        assert_eq!(compile_and_run(src, "top", &[1, 10]), Ok(21 * 12));
    }

    fn notes() -> std::path::PathBuf {
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/notes.txt")
    }

    #[test]
    fn allowed_file_is_read() {
        let src = format!("{READ_NOTE}fn main(warden: Warden) -> Int uses File:\n    let file = file_key(warden)\n    return read_note(file)\n");
        let len = std::fs::metadata(notes()).unwrap().len() as i64;
        assert_eq!(compile_and_run_with(&src, "main", &[], Host::allowing_file(notes())), Ok(len));
    }

    #[test]
    fn missing_allowed_file_is_an_err_value() {
        let src = "fn main(warden: Warden) -> Int uses File:\n    match read(file_key(warden), \"examples/no_such_file.txt\"):\n        ok(text):\n            return 1\n        err(e):\n            print(e)\n            return 2\n";
        let missing = Host::allowing_file(notes().with_file_name("no_such_file.txt"));
        assert_eq!(compile_and_run_output(src, "main", &[], missing), Ok((2, "file not found\n".to_string())));
    }

    #[test]
    fn file_key_fails_when_host_grants_no_file() {
        let src = format!("{READ_NOTE}fn main(warden: Warden) -> Int uses File:\n    return read_note(file_key(warden))\n");
        let err = compile_and_run(&src, "main", &[]).unwrap_err();
        assert!(err.contains("grants no File access"), "{err}");
    }

    #[test]
    fn net_key_is_refused_at_runtime() {
        let src = "fn main(warden: Warden) -> Int uses Net:\n    return fetch(net_key(warden))\n";
        let err = compile_and_run(src, "main", &[]).unwrap_err();
        assert!(err.contains("grants no Net access"), "{err}");
    }

    #[test]
    fn clock_and_random_keys_work() {
        let src = "fn main(warden: Warden) -> Int uses Clock, Random:\n    let die = roll(random_key(warden))\n    if now(clock_key(warden)) > 1700000000:\n        return die\n    return 0\n";
        let both = || Host::default().allow_clock().allow_random();
        let die = compile_and_run_with(src, "main", &[], both()).unwrap();
        assert!((1..=6).contains(&die), "{die}");
        // deny by default: each key kind needs its own grant
        let err = compile_and_run_with(src, "main", &[], Host::default().allow_clock()).unwrap_err();
        assert!(err.contains("grants no Random access"), "{err}");
        let err = compile_and_run_with(src, "main", &[], Host::default().allow_random()).unwrap_err();
        assert!(err.contains("grants no Clock access"), "{err}");
    }

    // Hand-written wasm, so the type checker is bypassed: the host still checks every handle.
    fn call_read_with(handle: i32) -> Result<i64, String> {
        let wat = format!(
            "(module (import \"sentinel\" \"clock_key\" (func $clock_key (param i32) (result i32)))\n\
             (import \"sentinel\" \"read\" (func $read (param i32 i32) (result i32)))\n\
             (func (export \"f\") (result i64) i32.const 0 call $clock_key drop i32.const {handle} i32.const 0 call $read i64.extend_i32_u))"
        );
        run(&wat, "f", &[], Host::allowing_file(notes()).allow_clock())
    }

    #[test]
    fn forged_and_wrong_kind_handles_fail() {
        assert!(call_read_with(0).unwrap_err().contains("handle 0 is not a File key")); // the Warden
        assert!(call_read_with(1).unwrap_err().contains("handle 1 is not a File key")); // a Clock key
        assert!(call_read_with(99).unwrap_err().contains("handle 99 is not a File key")); // never issued
        assert!(call_read_with(-1).unwrap_err().contains("is not a File key"));
    }

    #[test]
    fn recursive_factorial_runs() {
        let src = "fn fact(n: Int) -> Int:\n    if n <= 1:\n        return 1\n    let rest = fact(n - 1)\n    return n * rest\n";
        assert_eq!(compile_and_run(src, "fact", &[5]), Ok(120));
        assert_eq!(compile_and_run(src, "fact", &[10]), Ok(3628800));
    }

    // Returns the file's length, or 0 if it can't be read.
    const READ_NOTE: &str = "fn read_note(file: File) -> Int uses File:\n    match read(file, \"examples/notes.txt\"):\n        ok(text):\n            return len(text)\n        err(e):\n            return 0\n\n";

    #[test]
    fn passing_a_held_key_is_allowed() {
        let src = format!("{READ_NOTE}fn main(warden: Warden) -> Int uses File:\n    return read_note(file_key(warden))\n");
        assert!(check_source(&src).is_ok());
    }

    #[test]
    fn key_use_must_be_listed() {
        assert!(check_source("fn peek(file: File) -> Int:\n    return read(file, \"examples/notes.txt\")\n").is_err());
    }

    #[test]
    fn int_is_not_a_key() {
        let src = format!("{READ_NOTE}fn main(warden: Warden) -> Int uses File:\n    return read_note(42)\n");
        assert!(check_source(&src).is_err());
    }

    #[test]
    fn only_main_gets_warden() {
        assert!(check_source("fn helper(warden: Warden) -> Int uses File:\n    return read(file_key(warden), \"examples/notes.txt\")\n").is_err());
    }

    #[test]
    fn caller_must_list_callee_keys() {
        let src = "fn ping(net: Net) -> Int uses Net:\n    return fetch(net)\n\nfn main(warden: Warden) -> Int uses File:\n    return ping(net_key(warden))\n";
        assert!(check_source(src).is_err());
    }

    #[test]
    fn argument_count_is_checked() {
        let src = format!("{READ_NOTE}fn main(warden: Warden) -> Int uses File:\n    return read_note()\n");
        assert!(check_source(&src).is_err());
    }

    const AREA: &str = "fn area(w: Int, h: Int) -> Int:\n    let a = w * h\n    let b: Int = a + 1\n    return b\n";

    #[test]
    fn let_bindings_are_accepted() {
        assert!(check_source(AREA).is_ok());
    }

    #[test]
    fn let_annotation_must_match() {
        assert!(check_source("fn f(a: Int) -> Int uses File:\n    let x: File = a\n    return 1\n").is_err());
    }

    #[test]
    fn let_redeclaration_is_rejected() {
        assert!(check_source("fn f(a: Int) -> Int:\n    let x = a\n    let x = 2\n    return x\n").is_err());
        assert!(check_source("fn f(a: Int) -> Int:\n    let a = 1\n    return a\n").is_err());
    }

    #[test]
    fn use_before_let_is_rejected() {
        assert!(check_source("fn f(a: Int) -> Int:\n    let x = y + 1\n    let y = 2\n    return x\n").is_err());
        assert!(check_source("fn f(a: Int) -> Int:\n    let x = x + 1\n    return x\n").is_err());
    }

    #[test]
    fn let_can_hold_a_key_from_the_warden() {
        let src = format!("{READ_NOTE}fn main(warden: Warden) -> Int uses File:\n    let f = file_key(warden)\n    return read_note(f)\n");
        assert!(check_source(&src).is_ok());
    }

    #[test]
    fn let_does_not_bypass_key_rules() {
        // Minting a key still needs it in uses.
        let src = format!("{READ_NOTE}fn main(warden: Warden) -> Int:\n    let f = file_key(warden)\n    return 0\n");
        assert!(check_source(&src).is_err());
        // A key cannot be invented from an Int.
        let src = format!("{READ_NOTE}fn main(warden: Warden) -> Int uses File:\n    let f: File = 42\n    return read_note(f)\n");
        assert!(check_source(&src).is_err());
        // Passing a let-held key to a callee still needs the callee's keys in uses.
        let src = "fn ping(net: Net) -> Int uses Net:\n    return fetch(net)\n\nfn main(warden: Warden) -> Int uses File:\n    let n = net_key(warden)\n    return ping(n)\n";
        assert!(check_source(src).is_err());
    }

    #[test]
    fn let_compiles_and_runs() {
        let tokens = super::lex(AREA).unwrap();
        let functions = super::Parser::new(tokens).parse_program().unwrap().0;
        let locals = super::typeck::check_program(&functions, &[]).unwrap();
        let wat = super::codegen::to_wat(&functions[0], &locals[0]).unwrap();
        assert_eq!(super::run(&wat, "area", &[6, 7], Host::default()).unwrap(), 43);
    }

    const MAX: &str = "fn max(a: Int, b: Int) -> Int:\n    if a > b:\n        return a\n    else:\n        return b\n";

    fn compile(src: &str) -> String {
        let functions = super::Parser::new(super::lex(src).unwrap()).parse_program().unwrap().0;
        let locals = super::typeck::check_program(&functions, &[]).unwrap();
        super::codegen::to_wat(&functions[0], &locals[0]).unwrap()
    }

    fn call<P: wasmtime::WasmParams, R: wasmtime::WasmResults>(wat: &str, name: &str, args: P) -> R {
        let engine = wasmtime::Engine::default();
        let module = wasmtime::Module::new(&engine, wat).unwrap();
        let mut linker = wasmtime::Linker::new(&engine);
        crate::host::link(&mut linker).unwrap();
        let mut store = wasmtime::Store::new(&engine, Host::default());
        let instance = linker.instantiate(&mut store, &module).unwrap();
        let func = instance.get_typed_func::<P, R>(&mut store, name).unwrap();
        func.call(&mut store, args).unwrap()
    }

    #[test]
    fn max_runs_both_branches() {
        let wat = compile(MAX);
        assert_eq!(super::run(&wat, "max", &[7, 5], Host::default()), Ok(7));
        assert_eq!(super::run(&wat, "max", &[2, 9], Host::default()), Ok(9));
    }

    #[test]
    fn bool_return_runs() {
        let wat = compile("fn is_zero(a: Int) -> Bool:\n    return a == 0\n");
        assert_eq!(call::<i64, i32>(&wat, "is_zero", 0), 1);
        assert_eq!(call::<i64, i32>(&wat, "is_zero", 3), 0);
    }

    #[test]
    fn bool_param_and_all_comparisons_run() {
        let wat = compile("fn flip(b: Bool) -> Bool:\n    if b:\n        return false\n    return true\n");
        assert_eq!(call::<i32, i32>(&wat, "flip", 1), 0);
        assert_eq!(call::<i32, i32>(&wat, "flip", 0), 1);
        for (op, a, b, want) in [("==", 2, 2, 1), ("!=", 2, 2, 0), ("<", -1, 0, 1), ("<=", 3, 2, 0), (">=", 2, 2, 1), (">", 1, 2, 0)] {
            let wat = compile(&format!("fn f(a: Int, b: Int) -> Bool:\n    return a {op} b\n"));
            assert_eq!(call::<(i64, i64), i32>(&wat, "f", (a, b)), want, "{a} {op} {b}");
        }
    }

    #[test]
    fn comparison_binds_looser_than_arithmetic() {
        let wat = compile("fn f(a: Int, b: Int) -> Bool:\n    return a + 1 == b * 2\n");
        assert_eq!(call::<(i64, i64), i32>(&wat, "f", (3, 2)), 1);
    }

    #[test]
    fn if_and_bool_programs_are_accepted() {
        assert!(check_source(MAX).is_ok());
        assert!(check_source("fn f(a: Int) -> Int:\n    if a < 0:\n        return 0\n    return a\n").is_ok());
        assert!(check_source("fn t() -> Bool:\n    return true\n").is_ok());
    }

    #[test]
    fn if_without_else_must_not_be_the_only_return() {
        assert!(check_source("fn f(a: Int) -> Int:\n    if a > 0:\n        return a\n").is_err());
        assert!(check_source("fn f(a: Int) -> Int:\n    if a > 0:\n        return a\n    else:\n        if a < 0:\n            return 0\n").is_err());
    }

    #[test]
    fn condition_must_be_bool() {
        assert!(check_source("fn f(a: Int) -> Int:\n    if a:\n        return 1\n    return 0\n").is_err());
    }

    #[test]
    fn comparisons_need_ints() {
        assert!(check_source("fn f(a: Bool) -> Bool:\n    return a == true\n").is_err());
        assert!(check_source("fn f(a: Int) -> Int:\n    return a < 1\n").is_err());
        assert!(check_source("fn f(a: Bool) -> Int:\n    return a + 1\n").is_err());
    }

    #[test]
    fn branch_types_must_match_return_type() {
        assert!(check_source("fn f(a: Int) -> Int:\n    if a > 0:\n        return true\n    return a\n").is_err());
    }

    #[test]
    fn key_rules_apply_inside_branches() {
        assert!(check_source("fn f(file: File, a: Int) -> Int:\n    if a > 0:\n        return read(file, \"examples/notes.txt\")\n    return 0\n").is_err());
        assert!(check_source("fn f(file: File, a: Int) -> Result(Text) uses File:\n    if a > 0:\n        return err(\"no\")\n    else:\n        return read(file, \"examples/notes.txt\")\n").is_ok());
        assert!(check_source("fn f(net: Net) -> Int uses Net:\n    if fetch(net) > 0:\n        return 1\n    return 0\n").is_ok());
        assert!(check_source("fn f(net: Net) -> Int:\n    if fetch(net) > 0:\n        return 1\n    return 0\n").is_err());
    }

    #[test]
    fn let_in_branch_ends_with_branch() {
        let src = "fn f(a: Int) -> Int:\n    if a > 0:\n        let x = 1\n    return x\n";
        assert!(check_source(src).is_err());
    }

    #[test]
    fn same_let_name_in_two_branches_is_rejected() {
        let src = "fn f(a: Int) -> Int:\n    if a > 0:\n        let x = 1\n        return x\n    else:\n        let x = 2\n        return x\n";
        assert!(check_source(src).is_err());
    }

    #[test]
    fn bool_let_and_let_in_branch_run() {
        let wat = compile("fn f(a: Int) -> Int:\n    let big = a > 10\n    if big:\n        let y = a * 2\n        return y\n    return a\n");
        assert_eq!(call::<i64, i64>(&wat, "f", 20), 40);
        assert_eq!(call::<i64, i64>(&wat, "f", 3), 3);
    } 
    #[test]
    fn text_type_rules() {
        assert!(check_source("fn f(t: Text) -> Text:\n    return t + \"!\"\n").is_ok());
        assert!(check_source("fn f(t: Text) -> Bool:\n    return t == \"a\"\n").is_ok());
        assert!(check_source("fn f(t: Text) -> Int:\n    print(t)\n    return len(t)\n").is_ok()); // print needs no key
        assert!(check_source("fn f(t: Text) -> Text:\n    return t + 1\n").is_err());
        assert!(check_source("fn f(t: Text) -> Bool:\n    return t < \"a\"\n").is_err());
        assert!(check_source("fn f(t: Text) -> Text:\n    return t - t\n").is_err());
        assert!(check_source("fn f(t: Text) -> Int:\n    let x = print(t)\n    return 0\n").is_err());
        assert!(check_source("fn f(t: Text) -> Int:\n    t\n    return 0\n").is_err());
        assert!(check_source("fn f(t: Text) -> Int uses File:\n    return read(t, t)\n").is_err()); // Text is not a key
        assert!(check_source("fn f() -> Text:\n    return \"open\n").is_err());
        assert!(check_source("fn f() -> Text:\n    return \"bad \\q\"\n").is_err());
    }

    #[test]
    fn result_type_rules() {
        let ok = |src: &str| check_source(src).map(|_| ()).map_err(|e| format!("{e}\n{src}"));
        let arms = "    match r:\n        ok(v):\n            return v\n        err(e):\n            return 0\n";
        ok(&format!("fn f(r: Result(Int)) -> Int:\n{arms}")).unwrap();
        ok("fn f(a: Int) -> Result(Int):\n    if a > 0:\n        return ok(a)\n    return err(\"not positive\")\n").unwrap();
        ok("fn f() -> Int:\n    let r: Result(Bool) = err(\"x\")\n    let s = ok(true)\n    return 0\n").unwrap();
        ok("fn g(r: Result(Text)) -> Int:\n    return 0\n\nfn f() -> Int:\n    return g(err(\"x\"))\n").unwrap();
        // err needs a known Result type, and always carries Text.
        assert!(ok("fn f() -> Int:\n    let r = err(\"x\")\n    return 0\n").is_err());
        assert!(ok("fn f() -> Result(Int):\n    return err(1)\n").is_err());
        // Payloads are Int, Bool or Text, and ok(v) must match the declared type.
        assert!(ok("fn f(r: Result(File)) -> Int:\n    return 0\n").is_err());
        assert!(ok("fn f(file: File) -> Int:\n    let r = ok(file)\n    return 0\n").is_err());
        assert!(ok("fn f() -> Result(Int):\n    return ok(\"text\")\n").is_err());
        // match needs a Result and both arms, in order; the names are scoped to their arm.
        assert!(ok(&format!("fn f(r: Int) -> Int:\n{arms}")).is_err());
        assert!(ok("fn f(r: Result(Int)) -> Int:\n    match r:\n        ok(v):\n            return v\n    return 0\n").is_err());
        assert!(ok("fn f(r: Result(Int)) -> Int:\n    match r:\n        err(e):\n            return 0\n        ok(v):\n            return v\n").is_err());
        assert!(ok("fn f(r: Result(Int)) -> Int:\n    match r:\n        ok(v):\n            let x = 1\n        err(e):\n            let y = e\n    return v\n").is_err());
        assert!(ok("fn f(r: Result(Int)) -> Int:\n    match r:\n        ok(v):\n            return e\n        err(e):\n            return 0\n").is_err());
        assert!(ok("fn f(r: Result(Int), v: Int) -> Int:\n    match r:\n        ok(v):\n            return v\n        err(e):\n            return 0\n").is_err());
        // A match returns only if both arms do.
        assert!(ok("fn f(r: Result(Int)) -> Int:\n    match r:\n        ok(v):\n            return v\n        err(e):\n            print(e)\n").is_err());
        assert!(ok("fn ok(a: Int) -> Int:\n    return a\n").is_err());
    }

    #[test]
    fn for_loop_rules() {
        let ok = |src: &str| check_source(src).map(|_| ()).map_err(|e| format!("{e}\n{src}"));
        ok("fn f(n: Int) -> Int:\n    for i in range(0, n):\n        print(\"x\")\n    return n\n").unwrap();
        // Bounds are Int; only range(start, end) is a loop; there is no while.
        assert!(ok("fn f() -> Int:\n    for i in range(0, true):\n        print(\"x\")\n    return 0\n").is_err());
        assert!(ok("fn f(t: Text) -> Int:\n    for i in range(t, 3):\n        print(\"x\")\n    return 0\n").is_err());
        assert!(ok("fn f() -> Int:\n    for i in count(3):\n        print(\"x\")\n    return 0\n").is_err());
        assert!(ok("fn f() -> Int:\n    while true:\n        print(\"x\")\n    return 0\n").is_err());
        // The counter is scoped to the body, unique in the function, and not visible in its own bounds.
        assert!(ok("fn f() -> Int:\n    for i in range(0, 3):\n        print(\"x\")\n    return i\n").is_err());
        assert!(ok("fn f(i: Int) -> Int:\n    for i in range(0, 3):\n        print(\"x\")\n    return 0\n").is_err());
        assert!(ok("fn f() -> Int:\n    for i in range(0, i):\n        print(\"x\")\n    return 0\n").is_err());
        // A loop may run zero times, so a return inside it does not cover every path.
        assert!(ok("fn f() -> Int:\n    for i in range(0, 3):\n        return i\n").is_err());
        // Key rules still apply inside the body.
        assert!(ok("fn f(warden: Warden) -> Int:\n    for i in range(0, 3):\n        let k = file_key(warden)\n    return 0\n").is_err());
        assert_eq!(compile_and_run("fn f(a: Int, b: Int) -> Int:\n    for i in range(a, b):\n        if i * 3 > 10:\n            return i\n    return 0 - 1\n", "f", &[0, 100]), Ok(4));
        assert_eq!(compile_and_run("fn f(a: Int, b: Int) -> Int:\n    for i in range(a, b):\n        return i\n    return 0 - 1\n", "f", &[7, 7]), Ok(-1));
        assert_eq!(compile_and_run("fn f(a: Int, b: Int) -> Int:\n    for i in range(a, b):\n        return i\n    return 0 - 1\n", "f", &[9223372036854775806, 9223372036854775807]), Ok(9223372036854775806));
    }

    #[test]
    fn list_rules() {
        let ok = |src: &str| check_source(src).map(|_| ()).map_err(|e| format!("{e}\n{src}"));
        ok("fn f(xs: List(Text)) -> Text:\n    return xs[len(xs) - 1]\n").unwrap();
        ok("fn f() -> List(Bool):\n    return []\n").unwrap();
        ok("fn f() -> Int:\n    let xs: List(Int) = []\n    return len(xs)\n").unwrap();
        // Items share one type, an empty list needs a known type, and indexes are Int.
        assert!(ok("fn f() -> Int:\n    let xs = [1, true]\n    return 0\n").is_err());
        assert!(ok("fn f() -> Int:\n    let xs = []\n    return 0\n").is_err());
        assert!(ok("fn f(xs: List(Int)) -> Int:\n    return xs[true]\n").is_err());
        assert!(ok("fn f(xs: List(Int)) -> Text:\n    return xs[0]\n").is_err());
        assert!(ok("fn f(n: Int) -> Int:\n    return n[0]\n").is_err());
        // A Result can hold a list. No lists of lists or Results, and no ==, + or print on a list.
        ok("fn f() -> Result(List(Int)):\n    return ok([])\n").unwrap();
        ok("fn f() -> Int:\n    let r = ok([1])\n    return 0\n").unwrap();
        assert!(ok("fn f(xs: List(List(Int))) -> Int:\n    return 0\n").unwrap_err().contains("put the inner List in a record"));
        assert!(ok("fn f() -> Int:\n    let xs = [[1]]\n    return 0\n").unwrap_err().contains("put the inner List in a record"));
        assert!(ok("fn f(xs: List(List(Int))) -> Int:\n    return 0\n").is_err());
        assert!(ok("fn f(xs: List(Result(Int))) -> Int:\n    return 0\n").is_err());
        assert!(ok("fn f() -> Int:\n    let xs = [ok(1)]\n    return 0\n").is_err());
        assert!(ok("fn f(a: List(Int), b: List(Int)) -> Bool:\n    return a == b\n").is_err());
        assert!(ok("fn f(a: List(Int)) -> Int:\n    let b = a + a\n    return 0\n").is_err());
        assert!(ok("fn f(a: List(Text)) -> Int:\n    print(a)\n    return 0\n").is_err());
        let src = "fn f(i: Int) -> Int:\n    let xs = [10, 20, 30]\n    return xs[i]\n";
        assert_eq!(compile_and_run(src, "f", &[2]), Ok(30));
        // Out of range on either side traps instead of reading next to the list.
        for i in [3, -1, i64::MIN, 4294967296] {
            let err = compile_and_run(src, "f", &[i]).unwrap_err();
            assert!(err.contains("unreachable"), "index {i}: {err}");
        }
        let texts = "fn f(i: Int) -> Int:\n    let xs = [\"a\", \"bcd\"]\n    let flags = [false, true]\n    if flags[i]:\n        return len(xs[i])\n    return 0\n";
        assert_eq!(compile_and_run(texts, "f", &[1]), Ok(3));
        assert_eq!(compile_and_run(texts, "f", &[0]), Ok(0));
    }

    #[test]
    fn operators_group_and_bind_as_documented() {
        let int = |expr: &str| compile_and_run(&format!("fn f(a: Int, b: Int) -> Int:\n    return {expr}\n"), "f", &[7, -2]).unwrap_or_else(|e| panic!("{expr}: {e}"));
        for (expr, want) in [
            ("(1 + 2) * 3", 9), ("1 + 2 * 3", 7), ("2 * (3 + 4) * 5", 70), ("10 - (3 - 1)", 8), ("((((5))))", 5),
            ("-1", -1), ("-a", -7), ("--a", 7), ("-(a + b)", -5), ("3 - -2", 5), ("-a * b", 14), ("a * -b", 14), ("-9223372036854775807 - 1", i64::MIN),
            ("a % 3", 1), ("-a % 3", -1), ("a % b", 1), ("-a % b", -1), ("a / 3 * 3 + a % 3", 7), ("1 + a % 4 * 2", 7), ("a % 4 % 2", 1), ("[4, 5, 6][-b]", 6), ("-[4, 5][1]", -5),
        ] {
            assert_eq!(int(expr), want, "{expr}");
        }
        let bool = |expr: &str| compile_and_run(&format!("fn f(a: Int, b: Int) -> Int:\n    let t = true\n    let n = false\n    if {expr}:\n        return 1\n    return 0\n"), "f", &[7, -2]).unwrap_or_else(|e| panic!("{expr}: {e}")) == 1;
        for (expr, want) in [
            ("t and n", false), ("t and t", true), ("n or t", true), ("n or n", false), ("not n", true), ("not not t", true),
            // and binds tighter than or, not looser than both but looser than a comparison
            ("t or t and n", true), ("(t or t) and n", false), ("not n and n", false), ("not (n and n)", true), ("not a == 7", false), ("not a < b and t", true),
            ("a > 0 and b < 0 and a + b == 5", true), ("a < 0 or b > 0 or a % 2 == 1", true), ("n or not n", true),
        ] {
            assert_eq!(bool(expr), want, "{expr}");
        }
    }

    #[test]
    fn and_or_skip_the_right_side_when_the_left_settles_it() {
        // Each right side would stop the program if it ran.
        let src = "fn f(i: Int) -> Int:\n    let xs = [10, 20]\n    if i < len(xs) and xs[i] == 20:\n        return 1\n    if i == 9 or 1 / (i - 9) == 5:\n        return 2\n    return 3\n";
        assert_eq!([1, 0, 2, 9].map(|i| compile_and_run(src, "f", &[i])), [Ok(1), Ok(3), Ok(3), Ok(2)]);
        // Text built on a right side that may not run is still freed with its loop pass.
        let text = "fn f(n: Int) -> Int:\n    let hits = 0\n    for i in range(0, n):\n        if i % 2 == 0 and len(\"ab\" + \"cd\") == 4:\n            hits = hits + 1\n    return hits\n";
        let mut host = Host::default();
        host.max_memory = 1 << 16;
        assert_eq!(compile_and_run_with(text, "f", &[100_000], host), Ok(50_000));
    }

    #[test]
    fn remainder_and_negation_stop_only_where_they_must() {
        let src = "fn rem(a: Int, b: Int) -> Int:\n    return a % b\n\nfn neg(a: Int, b: Int) -> Int:\n    return -a\n";
        assert_eq!(compile_and_run(src, "rem", &[i64::MIN, -1]), Ok(0));
        assert_eq!(compile_and_run(src, "rem", &[i64::MIN, i64::MAX]), Ok(-1));
        assert!(compile_and_run(src, "rem", &[5, 0]).unwrap_err().starts_with("runtime: in function 'rem': division by zero"));
        assert_eq!(compile_and_run(src, "neg", &[i64::MAX, 0]), Ok(-i64::MAX));
        assert_eq!(compile_and_run(src, "neg", &[i64::MIN, 0]), Err("runtime: in function 'neg': integer overflow".into()));
    }

    #[test]
    fn else_if_chains_run_the_first_branch_that_holds() {
        let src = "fn f(n: Int) -> Int:\n    if n > 90:\n        return 1\n    else if n > 80:\n        return 2\n    else if n > 70:\n        return 3\n    else:\n        return 4\n";
        assert_eq!([95, 85, 75, 5].map(|n| compile_and_run(src, "f", &[n]).unwrap()), [1, 2, 3, 4]);
        // Without a last else, not every path returns.
        let open = src.replace("    else:\n        return 4\n", "");
        assert!(check_source(&open).unwrap_err().contains("not every path returns"));
    }

    #[test]
    fn main_may_return_anything_or_nothing() {
        for (returns, last) in [("", ""), (" -> Bool", "    return true\n"), (" -> Text", "    return \"x\"\n"), (" -> Int", "    return 3\n")] {
            let src = format!("fn main(){returns}:\n    print(\"hi\")\n{last}");
            assert_eq!(compile_and_run_output(&src, "main", &[], Host::default()).unwrap().1, "hi\n", "{src}");
        }
    }

    /// Each message names what was written, not Rust debug output, and says how to fix it.
    #[test]
    fn errors_are_readable_and_give_a_hint() {
        let cases = [
            ("fn f() -> Int\n    return 1\n", "line 1: expected ':' at the end of the line: a line that opens a block ends with ':'"),
            ("fn f() -> Int:\n    return 1 2\n", "line 2: expected the end of the line, found 2"),
            ("fn (a: Int) -> Int:\n    return a\n", "line 1: expected a name, found '('"),
            ("fn f() -> Int:\n    for i in 3:\n        return 1\n    return 0\n", "line 2: for needs range(start, end), found 3"),
            ("fn f() -> Int:\n    return )\n", "line 2: expected a value, found ')'"),
            ("fn g() -> Result(Int):\n    return ok(1)\n\nfn f() -> Int:\n    match g():\n        err(e):\n            return 0\n", "line 6: match needs an ok(name) arm here (ok first, then err), found 'err'"),
            ("fn f(a: Int) -> Int:\n    if a > 0:\n        return a\n", "not every path returns: end it with a return"),
            ("fn f(a: Int) -> Int:\n    if a:\n        return 1\n    return 0\n", "if condition must be Bool, found Int (compare it, e.g. x > 0)"),
            ("fn f(a: Int) -> Int:\n    a + 1\n    return a\n", "only a call can stand on its own line: keep a value with let, or return it"),
            ("fn f() -> Bool:\n    return \"a\" < 1\n", "operator '<' needs Int operands, found Text and Int (Text compares only with == and !=)"),
            ("fn f() -> Int:\n    return \"a\" * 2\n", "operator '*' needs Int operands, found Text and Int (only + joins two Text values)"),
            ("fn f(a: Int) -> Int:\n    if a > 0:\n        return 1\n    elif a < 0:\n        return 2\n    return 0\n", "line 4: there is no elif: write 'else if'"),
            ("fn f(a: Int) -> Bool:\n    return a and true\n", "operator 'and' needs Bool operands, found Int and Bool (compare them, e.g. x > 0)"),
            ("fn f(a: Int) -> Bool:\n    return not a\n", "operator 'not' needs a Bool, found Int (compare it, e.g. x == 0)"),
            ("fn f(a: Int) -> Bool:\n    return 1 < a < 3\n", "line 2: expected the end of the line, found '<'"),
            ("fn f() -> Int:\n    return (1 + 2\n", "line 2: expected ')', found the end of the line"),
            ("fn f() -> Int:\n    return g()\n", "unknown function 'g': no fn by that name in this file"),
            ("fn g(c: Clock) -> Int uses Clock:\n    return now(c)\n\nfn f(c: Clock) -> Int:\n    return g(c)\n", "'g' needs the Clock key, which this function does not list in uses (add uses Clock after its return type)"),
            ("fn f(c: Clock) -> Int:\n    return now(c)\n", "'now' needs the Clock key, which this function does not list in uses (add uses Clock after its return type)"),
        ];
        for (src, want) in cases {
            let err = check_source(src).unwrap_err();
            assert!(err.contains(want), "{src:?}\n got: {err}\nwant: {want}");
            assert!(!err.contains("Some(") && !err.contains("Symbol("), "debug output in {err}");
        }
    }

    #[test]
    fn record_rules() {
        let ok = |src: &str| check_source(src).map(|_| ()).map_err(|e| format!("{e}\n{src}"));
        let point = "record P:\n    x: Int\n    ok: Bool\n\n";
        ok(&format!("{point}fn f(p: P) -> Bool:\n    return p.ok\n")).unwrap();
        ok(&format!("{point}fn f() -> P:\n    return P(1, true)\n")).unwrap();
        // Fields are given in order with matching types, and must exist.
        assert!(ok(&format!("{point}fn f() -> P:\n    return P(true, 1)\n")).is_err());
        assert!(ok(&format!("{point}fn f() -> P:\n    return P(1)\n")).is_err());
        assert!(ok(&format!("{point}fn f(p: P) -> Int:\n    return p.z\n")).is_err());
        assert!(ok(&format!("{point}fn f(p: P) -> Int:\n    return p.ok\n")).is_err());
        assert!(ok("fn f(n: Int) -> Int:\n    return n.x\n").is_err());
        // Names are unique across records, functions and built-ins; fields are unique in a record.
        assert!(ok(&format!("{point}{point}fn f() -> Int:\n    return 0\n")).is_err());
        assert!(ok(&format!("{point}fn P() -> Int:\n    return 0\n")).is_err());
        assert!(ok("record Int:\n    x: Int\n\nfn f() -> Int:\n    return 0\n").is_err());
        assert!(ok("record R:\n    x: Int\n    x: Bool\n\nfn f() -> Int:\n    return 0\n").is_err());
        // Records go in records, Lists and Results, keep their own type there, and have no ==.
        ok(&format!("{point}record Q:\n    p: P\n    ps: List(P)\n\nfn f(q: Q) -> Int:\n    return q.p.x + q.ps[0].x\n")).unwrap();
        ok(&format!("{point}fn f() -> Result(List(P)):\n    return ok([P(1, true)])\n")).unwrap();
        let q = "record Q:\n    x: Int\n    ok: Bool\n\n";
        assert!(ok(&format!("{point}{q}fn f() -> List(P):\n    return [Q(1, true)]\n")).unwrap_err().contains("expected List(P), found List(Q)"));
        assert!(ok(&format!("{point}{q}fn f() -> Int:\n    return len([P(1, true), Q(1, true)])\n")).unwrap_err().contains("must all be P, found Q"));
        assert!(ok(&format!("{point}{q}fn f() -> Result(P):\n    return ok(Q(1, true))\n")).is_err());
        // A field's record is declared above, so no record can hold itself, directly or in a circle.
        let rejects = |src: &str, want: &str| {
            let err = ok(&format!("{src}\nfn f() -> Int:\n    return 0\n")).unwrap_err();
            assert!(err.contains(want), "{err}");
        };
        rejects("record R:\n    r: R\n", "cannot contain itself");
        rejects("record R:\n    rs: List(R)\n", "cannot contain itself");
        rejects("record A:\n    b: B\n\nrecord B:\n    a: List(A)\n", "'B', which must be declared above it");
        rejects("record R:\n    r: Result(Int)\n", "a record field can hold");
        rejects("record R:\n    r: Nope\n", "a record field can hold");
        // 32 records deep is the limit; List(..) around one doesn't get past it.
        let chain = |n: usize| (1..n).fold("record R0:\n    n: Int\n".to_string(), |s, i| format!("{s}\nrecord R{i}:\n    r: List(R{})\n", i - 1));
        ok(&format!("{}\nfn f() -> Int:\n    return 0\n", chain(32))).unwrap();
        rejects(&chain(33), "nests records more than 32 deep");
        assert!(ok(&format!("{point}fn f(a: P, b: P) -> Bool:\n    return a == b\n")).is_err());
        let src = format!("record T:\n    a: Int\n    s: Text\n    b: Bool\n\nfn make(n: Int) -> T:\n    return T(n, \"abc\", n > 0)\n\nfn f(n: Int) -> Int:\n    let t = make(n)\n    if t.b:\n        return t.a + len(t.s) + len(make(0).s)\n    return t.a\n");
        assert_eq!(compile_and_run(&src, "f", &[5]), Ok(11));
        assert_eq!(compile_and_run(&src, "f", &[-2]), Ok(-2));
    }

    /// Nested data lives in the same freed-in-bulk memory as Text, so check nothing dangles or leaks.
    #[test]
    fn nested_data_outlives_what_made_it_and_is_freed_with_its_pass() {
        let src = "record Item:\n    name: Text\n    cents: Int\n    paid: Bool\n\nrecord Order:\n    first: Item\n    items: List(Item)\n    tags: List(Text)\n\n\
            fn item(n: Int) -> Item:\n    return Item(\"item\" + \"-x\", n * 100, n % 2 == 0)\n\n\
            fn order(n: Int) -> Order:\n    let i = item(n)\n    return Order(i, [i, item(n + 1), Item(\"last\", 7, true)], [i.name, \"b\"])\n\n\
            fn find(o: Order, cents: Int) -> Result(Item):\n    for i in range(0, len(o.items)):\n        if o.items[i].cents == cents:\n            return ok(o.items[i])\n    return err(\"none\")\n\n\
            fn total(o: Order) -> Int:\n    let t = 0\n    for i in range(0, len(o.items)):\n        if o.items[i].paid:\n            t = t + o.items[i].cents\n    return t\n\n";
        let run = |body: &str, n: i64| {
            let mut host = Host::default();
            host.max_memory = 1 << 16;
            compile_and_run_with(&format!("{src}fn f(n: Int) -> Int:\n{body}"), "f", &[n], host)
        };
        assert_eq!(run("    return total(order(n))\n", 4), Ok(407));
        assert_eq!(run("    return len(order(n).items[0].name + order(n).tags[1] + order(n).first.name)\n", 4), Ok(13));
        assert_eq!(run("    match find(order(4), n):\n        ok(i):\n            return i.cents + len(i.name)\n        err(e):\n            return -len(e)\n", 500), Ok(506));
        assert_eq!(run("    match find(order(4), n):\n        ok(i):\n            return i.cents + len(i.name)\n        err(e):\n            return -len(e)\n", 1), Ok(-4));
        assert!(run("    return order(1).items[n].cents\n", 3).is_err());
        // 100,000 orders fit in one 64 KiB page, because each pass frees its own.
        assert_eq!(run("    let t = 0\n    for i in range(0, n):\n        let o = order(i)\n        t = t + len(o.items) + len(o.items[1].name)\n    return t\n", 100_000), Ok(900_000));
        // One kept from an inner pass is whole after later passes have reused the memory around it.
        assert_eq!(run("    let kept = item(1)\n    for i in range(0, n):\n        let o = order(i)\n        if i == 3:\n            kept = o.items[1]\n    let junk = order(9)\n    return kept.cents + len(kept.name)\n", 20), Ok(406));
    }

    #[test]
    fn std_helpers() {
        let run = |body: &str| compile_and_run(&format!("fn f(a: Int) -> Int:\n{body}"), "f", &[3]);
        assert_eq!(run("    return abs(0 - a) + min(a, 9) + max(a, 9) + clamp(a, 5, 8)\n"), Ok(3 + 3 + 9 + 5));
        assert_eq!(run("    if contains([1, 2, 3], a):\n        if contains_text([\"x\"], \"y\"):\n            return 2\n        return 1\n    return 0\n"), Ok(1));
        assert_eq!(run("    if contains([], a):\n        return 1\n    return 0\n"), Ok(0));
        // A program's own function replaces the standard one of the same name.
        let own = "fn max(a: Int, b: Int) -> Int:\n    return 42\n\nfn f(a: Int) -> Int:\n    return max(a, 1)\n";
        assert_eq!(compile_and_run(own, "f", &[3]), Ok(42));
        // The key-using helper is held to the usual rules: callers must list File.
        let err = check_source("fn f(file: File) -> Text:\n    return read_or(file, \"notes.txt\", \"none\")\n").unwrap_err();
        assert!(err.contains("'read_or' needs the File key"), "{err}");
        assert!(check_source("fn f(file: File) -> Text uses File:\n    return read_or(file, \"notes.txt\", \"none\")\n").is_ok());
        assert!(check_source("fn f() -> Text uses File:\n    return read_or(3, \"notes.txt\", \"none\")\n").is_err());
    }

    #[test]
    fn errors_say_which_line() {
        let err = check_source("fn f(a: Int) -> Int:\n    let x = a\n    return y\n").unwrap_err();
        assert_eq!(err, "line 3: unknown name 'y': declare it with let, or take it as a parameter");
        let err = check_source("fn f(a: Int) -> Int:\n    let x = a\n    return (x\n").unwrap_err();
        assert!(err.starts_with("line 3: expected ')', found the end of the line"), "{err}");
        let err = check_source("fn f(a: Int) -> Int:\n    if a > 0:\n        return a\n").unwrap_err();
        assert!(err.starts_with("line 1: function 'f' declares a return type"), "{err}");
    }

    #[test]
    fn runs_add() {
        let src = "fn add(a: Int, b: Int) -> Int:\n    return a + b\n";
        assert_eq!(compile_and_run(src, "add", &[7, 5]), Ok(12));
    }

    #[test]
    fn runs_mix() {
        let src = "fn mix(a: Int, b: Int) -> Int:\n    return a * 2 - b\n";
        assert_eq!(compile_and_run(src, "mix", &[7, 5]), Ok(9));
    }

    #[test]
    fn runs_three_args() {
        let src = "fn sum3(a: Int, b: Int, c: Int) -> Int:\n    return a + b * c\n";
        assert_eq!(compile_and_run(src, "sum3", &[1, 2, 3]), Ok(7));
    }

    #[test]
    fn wrong_name_is_err() {
        let src = "fn add(a: Int, b: Int) -> Int:\n    return a + b\n";
        assert!(compile_and_run(src, "nope", &[1, 2]).is_err());
    }

    #[test]
    fn division_by_zero_traps_as_err() {
        let src = "fn quot(a: Int, b: Int) -> Int:\n    return a / b\n";
        let err = compile_and_run(src, "quot", &[1, 0]).unwrap_err();
        assert_eq!(err, "runtime: in function 'quot': division by zero (div(a, b) returns a Result instead)");
        assert_eq!(compile_and_run(src, "quot", &[i64::MIN, -1]), Err("runtime: in function 'quot': integer overflow".into()));
        assert_eq!(compile_and_run(src, "quot", &[i64::MIN, 1]), Ok(i64::MIN));
    }

    #[test]
    fn overflow_traps_instead_of_wrapping() {
        let ops = [("add", '+'), ("sub", '-'), ("mul", '*')];
        let src: String = ops.iter().map(|(name, op)| format!("fn {name}(a: Int, b: Int) -> Int:\n    return a {op} b\n\n")).collect();
        let overflow = |name: &str| Err(format!("runtime: in function '{name}': integer overflow"));
        let (max, min) = (i64::MAX, i64::MIN);
        for (name, a, b) in [("add", max, 1), ("add", min, -1), ("sub", min, 1), ("sub", max, -1), ("sub", 0, min), ("mul", max, 2), ("mul", min, -1), ("mul", -1, min), ("mul", 1 << 32, 1 << 32)] {
            assert_eq!(compile_and_run(&src, name, &[a, b]), overflow(name), "{name}({a}, {b})");
        }
        // The edges themselves are fine.
        for (name, a, b, want) in [("add", max, 0, max), ("add", min, max, -1), ("sub", min, -1, min + 1), ("sub", -1, max, min), ("mul", min, 1, min), ("mul", -1, max, -max), ("mul", 0, min, 0), ("mul", 1 << 31, 1 << 31, 1 << 62), ("mul", -3, 7, -21)] {
            assert_eq!(compile_and_run(&src, name, &[a, b]), Ok(want), "{name}({a}, {b})");
        }
        // `*` at the edges of the 128-bit product's high half: MIN, MAX, -1, 0, 2^31, 2^32, sqrt(MAX).
        let s = 3037000499; // the largest n with n * n <= MAX
        for (a, b) in [(max, max), (min, min), (min, 2), (2, min), (max, -2), (-max, 2), (1 << 32, 1 << 31), (-(1 << 32), -(1 << 31)), (s + 1, s + 1), (-(s + 1), s + 1), (1 << 62, 2), (-(1 << 62), -2), (1 << 61, 4), (u32::MAX as i64, u32::MAX as i64)] {
            assert_eq!(compile_and_run(&src, "mul", &[a, b]), overflow("mul"), "mul({a}, {b})");
        }
        for (a, b, want) in [(min, 0, 0), (min, 1, min), (1, min, min), (max, -1, -max), (-1, -1, 1), (0, 0, 0), (-1, 0, 0), (s, s, s * s), (-s, s, -s * s), (s, s + 1, s * (s + 1)), (-(1 << 32), 1 << 31, min), (1 << 31, -(1 << 32), min), (-(1 << 62), 2, min), (1 << 62, -2, min), ((1 << 31) - 1, (1 << 31) - 1, ((1 << 31) - 1) * ((1 << 31) - 1)), (-(1 << 61), 4, min), (max / 2, 2, max - 1)] {
            assert_eq!(compile_and_run(&src, "mul", &[a, b]), Ok(want), "mul({a}, {b})");
        }
        // The error names the function that trapped, not its caller (from rt.where, so this holds
        // even if Cranelift inlines the callee: SENTINEL_BENCH_INLINE).
        let inlined = "fn double(n: Int) -> Int:\n    return n * 2\n\nfn half(n: Int, d: Int) -> Int:\n    return n / d\n\nfn f(a: Int, d: Int) -> Int:\n    return half(a, d) + double(a)\n";
        assert_eq!(compile_and_run(inlined, "f", &[max, 1]), overflow("double"));
        assert_eq!(compile_and_run(inlined, "f", &[min, -1]), overflow("half"));
        assert_eq!(compile_and_run(inlined, "f", &[1, 0]), Err("runtime: in function 'half': division by zero (div(a, b) returns a Result instead)".into()));
        assert_eq!(compile_and_run(inlined, "f", &[5, 2]), Ok(12));
        // Nested checked operations keep their operands apart.
        let nested = "fn f(a: Int, b: Int) -> Int:\n    return a + b - a * b + b * b - a - b * a\n";
        assert_eq!(compile_and_run(nested, "f", &[7, 3]), Ok(-30));
    }

    /// How many overflow checks and list bounds checks the compiled `name` still holds.
    fn checks_in(src: &str, name: &str) -> (usize, usize) {
        let wat = super::compile(src, name).unwrap();
        let start = wat.find(&format!("(func ${name} ")).unwrap();
        let body = &wat[start..];
        let body = &body[..body[1..].find("\n  (func ").map_or(body.len(), |end| end + 1)];
        (body.matches("call $rt.overflow").count(), body.matches("i64.le_u\n    if\n    unreachable").count())
    }

    #[test]
    fn checks_the_compiler_proves_safe_are_dropped_and_no_others() {
        // A counter's range comes from its bounds: i * i and i + 7 fit, the running total may not.
        let squares = "fn f() -> Int:\n    let t = 0\n    for i in range(0, 100):\n        let sq = i * i\n        let k = sq + 7\n        t = t + k\n    return t\n";
        assert_eq!(checks_in(squares, "f"), (1, 0));
        assert_eq!(compile_and_run(squares, "f", &[]), Ok(328350 + 700));
        // At the very edge: 3037000499^2 fits in i64 and 3037000500^2 does not.
        let edge = |lo: i64, hi: i64| format!("fn f() -> Int:\n    let t = 0\n    for i in range({lo}, {hi}):\n        t = i * i\n    return t\n");
        let s: i64 = 3037000499;
        assert_eq!(checks_in(&edge(s - 1, s + 1), "f"), (0, 0));
        assert_eq!(compile_and_run(&edge(s - 1, s + 1), "f", &[]), Ok(s * s));
        assert_eq!(checks_in(&edge(s, s + 2), "f"), (1, 0));
        assert_eq!(compile_and_run(&edge(s, s + 2), "f", &[]), Err("runtime: in function 'f': integer overflow".into()));
        // The same near MAX: i + 1 fits only while i < MAX.
        let top = |hi: &str| format!("fn f() -> Int:\n    let t = 0\n    for i in range(9223372036854775805, {hi}):\n        t = i + 1\n    return t\n");
        assert_eq!(checks_in(&top("9223372036854775807"), "f"), (0, 0));
        assert_eq!(compile_and_run(&top("9223372036854775807"), "f", &[]), Ok(i64::MAX));
        // A bound that is assigned anywhere in the function tells nothing, so the check stays.
        let moved = format!("fn f() -> Int:\n    let n = {}\n    let t = 0\n    for i in range({}, n):\n        n = 0\n        t = i * i\n    return t\n", s + 1, s);
        assert_eq!(checks_in(&moved, "f"), (1, 0));
        let moved = moved.replace("    let n = 3037000500\n", "    let n = 3037000501\n");
        assert_eq!(compile_and_run(&moved, "f", &[]), Err("runtime: in function 'f': integer overflow".into()));
        // A parameter is unknown, so is anything built from it.
        assert_eq!(checks_in("fn f(a: Int) -> Int:\n    let b = a + 1\n    return b * 2\n", "f"), (2, 0));
        // The counter can't be assigned at all, so its range can't be broken that way.
        assert!(check_source("fn f() -> Int:\n    for i in range(0, 3):\n        i = 9223372036854775807\n    return 0\n").is_err());

        // a - a / m * m (a remainder) can never overflow, whatever a is; near misses keep their checks.
        let rem = "fn f(a: Int) -> Int:\n    return a - a / 7 * 7\n";
        assert_eq!(checks_in(rem, "f"), (0, 0));
        for a in [i64::MIN, i64::MIN + 1, -8, -7, -1, 0, 1, 6, 7, i64::MAX - 1, i64::MAX] {
            assert_eq!(compile_and_run(rem, "f", &[a]), Ok(a % 7), "{a}");
        }
        for near in ["a - a / 7 * 8", "a - a / 8 * 7", "a + a / 7 * 7", "a - a / 7 * 7 * 1"] {
            assert!(checks_in(&format!("fn f(a: Int) -> Int:\n    return {near}\n"), "f").0 > 0, "{near}");
        }
        assert_eq!(compile_and_run("fn f(a: Int) -> Int:\n    return a - a / 7 * 8\n", "f", &[i64::MIN]), Err("runtime: in function 'f': integer overflow".into()));

        // xs[i] for i in range(0, len(xs)) is always in bounds while xs stays the same list.
        let list = |start: &str, end: &str, body: &str| format!("fn numbers() -> List(Int):\n    return [5, 6, 7]\n\nfn f() -> Int:\n    let xs = numbers()\n    let ys = [1]\n    let t = 0\n    for i in range({start}, {end}):\n{body}        t = t + xs[i]\n    return t\n");
        assert_eq!(checks_in(&list("0", "len(xs)", ""), "f"), (1, 0));
        assert_eq!(compile_and_run(&list("0", "len(xs)", ""), "f", &[]), Ok(18));
        assert_eq!(checks_in(&list("1", "len(xs)", ""), "f"), (1, 0));
        // Kept: the list reassigned in the loop, a bound past the end, a start below 0, another list.
        for (start, end, body) in [("0", "len(xs)", "        xs = ys\n"), ("0", "len(xs) + 1", ""), ("0 - 1", "len(xs)", ""), ("0", "len(ys)", ""), ("0", "3", "")] {
            assert_eq!(checks_in(&list(start, end, body), "f").1, 1, "range({start}, {end}) with {body:?}");
        }
        for (start, end, body) in [("0", "len(xs)", "        xs = ys\n"), ("0", "len(xs) + 1", ""), ("0 - 1", "len(xs)", "")] {
            let err = compile_and_run(&list(start, end, body), "f", &[]).unwrap_err();
            assert!(err.contains("unreachable"), "range({start}, {end}) with {body:?}: {err}");
        }
        // Reassigned in a nested loop counts too; xs[i + 1] is not the counter.
        let nested = list("0", "len(xs)", "        for j in range(0, 1):\n            xs = ys\n");
        assert_eq!(checks_in(&nested, "f").1, 1);
        assert!(compile_and_run(&nested, "f", &[]).unwrap_err().contains("unreachable"));
        let next = list("0", "len(xs)", "").replace("xs[i]", "xs[i + 1]");
        assert_eq!(checks_in(&next, "f").1, 1);
        assert!(compile_and_run(&next, "f", &[]).unwrap_err().contains("unreachable"));
        // An index proven to lie inside a list literal that is never reassigned.
        let words = "fn f(n: Int) -> Int:\n    let ws = [10, 20, 30, 40, 50]\n    let t = 0\n    for k in range(0, n):\n        t = t + ws[k - k / 5 * 5]\n    return t\n";
        assert_eq!(checks_in(words, "f"), (1, 0));
        assert_eq!(compile_and_run(words, "f", &[7]), Ok(150 + 30));
        // ... but not one that may be negative, nor one into a list that gets reassigned.
        assert_eq!(checks_in(&words.replace("ws[k - k / 5 * 5]", "ws[n - n / 5 * 5]"), "f").1, 1);
        assert!(compile_and_run(&words.replace("ws[k - k / 5 * 5]", "ws[n - n / 5 * 5]").replace("range(0, n)", "range(0, 1)"), "f", &[-3]).unwrap_err().contains("unreachable"));
        assert_eq!(checks_in(&words.replace("        t = t", "        ws = [1]\n        t = t"), "f").1, 1);
    }

    #[test]
    fn guards_narrow_names_that_never_change() {
        let f = |body: &str| format!("fn f(n: Int) -> Int:\n{body}");
        let overflow = Err("runtime: in function 'f': integer overflow".to_string());
        // After `if n < 2: return ...`, n >= 2, so n - 1 - 1 can't overflow.
        let early = f("    if n < 2:\n        return n\n    return n - 1 - 1\n");
        assert_eq!(checks_in(&early, "f"), (0, 0));
        for n in [i64::MIN, -1, 1, 2, i64::MAX] {
            assert_eq!(compile_and_run(&early, "f", &[n]), Ok(if n < 2 { n } else { n - 2 }), "{n}");
        }
        // Inside the branch the test holds, and in an else it fails.
        assert_eq!(checks_in(&f("    if n >= 2:\n        return n - 2\n    return 0\n"), "f"), (0, 0));
        assert_eq!(checks_in(&f("    if n < 2:\n        return n + 1\n    else:\n        return n - 2\n"), "f"), (0, 0));
        // The wrong branch: after `if n > 2: return`, n <= 2, and n - 1 may still overflow.
        let wrong = f("    if n > 2:\n        return n\n    return n - 1\n");
        assert_eq!(checks_in(&wrong, "f"), (1, 0));
        assert_eq!(compile_and_run(&wrong, "f", &[i64::MIN]), overflow);
        // A then-branch that doesn't return tells nothing about the code after the if.
        let falls = f("    let t = 0\n    if n < 2:\n        t = 1\n    return n - 1 + t\n");
        assert_eq!(checks_in(&falls, "f"), (2, 0));
        assert_eq!(compile_and_run(&falls, "f", &[i64::MIN]), overflow);
        // A name that is assigned anywhere is never narrowed.
        // (A parameter can't be assigned at all.)
        assert!(check_source(&f("    if n < 2:\n        return 0\n    n = 0 - 9223372036854775807 - 1\n    return n - 1\n")).is_err());
        let assigned = f("    let m = n\n    if m < 2:\n        return 0\n    for i in range(0, 1):\n        m = 0 - 9223372036854775807 - 1\n    return m - 1\n");
        assert_eq!(compile_and_run(&assigned, "f", &[5]), overflow);
        assert_eq!(checks_in(&assigned, "f"), (1, 0));
        // A never-assigned let is narrowed like a parameter.
        assert_eq!(checks_in(&f("    let m = n\n    if m < 2:\n        return 0\n    return m - 2\n"), "f"), (0, 0));
        // The narrowing ends with the block it was made in.
        let nested = "fn f(n: Int, c: Int) -> Int:\n    if c > 0:\n        if n < 2:\n            return 0\n        return n - 1\n    return n - 1\n";
        assert_eq!(checks_in(nested, "f"), (1, 0));
        assert_eq!(compile_and_run(nested, "f", &[i64::MIN, 0]), overflow);
        assert_eq!(compile_and_run(nested, "f", &[i64::MIN, 1]), Ok(0));
        // At the i64 edges: n <= MAX - 2 lets n + 2 through but not n + 3; n >= MIN + 1 lets n - 1 through.
        let top = |add: i64| f(&format!("    if n > 9223372036854775805:\n        return 0\n    return n + {add}\n"));
        assert_eq!(checks_in(&top(2), "f"), (0, 0));
        assert_eq!(compile_and_run(&top(2), "f", &[i64::MAX - 2]), Ok(i64::MAX));
        assert_eq!(checks_in(&top(3), "f"), (1, 0));
        assert_eq!(compile_and_run(&top(3), "f", &[i64::MAX - 2]), overflow);
        let bottom = |bound: &str| f(&format!("    if n < {bound}:\n        return 0\n    return n - 1\n"));
        assert_eq!(checks_in(&bottom("0 - 9223372036854775807"), "f"), (0, 0));
        assert_eq!(compile_and_run(&bottom("0 - 9223372036854775807"), "f", &[i64::MIN + 1]), Ok(i64::MIN));
        assert_eq!(checks_in(&bottom("0 - 9223372036854775807 - 1"), "f"), (1, 0));
        assert_eq!(compile_and_run(&bottom("0 - 9223372036854775807 - 1"), "f", &[i64::MIN]), overflow);
        // Both sides of a comparison can be names; `==` pins one to the other's range.
        assert_eq!(checks_in("fn f(a: Int, b: Int) -> Int:\n    if b > 9:\n        return 0\n    if a > b:\n        return 0\n    return a + 9223372036854775798\n", "f"), (0, 0));
        assert_eq!(checks_in(&f("    if n == 5:\n        return n * n\n    return 0\n"), "f"), (0, 0));
        assert_eq!(checks_in(&f("    if n != 5:\n        return 0\n    return n * n\n"), "f"), (0, 0));
        assert_eq!(checks_in(&f("    if n != 5:\n        return n * n\n    return 0\n"), "f"), (1, 0));
        // A loop counter, or a let made in the pass, is narrowed for the rest of that pass.
        let pass = "fn f(n: Int) -> Int:\n    let t = 0\n    for i in range(0 - 3, n):\n        let k = i\n        if k > 5:\n            return t\n        t = k + 9223372036854775802\n    return t\n";
        assert_eq!(checks_in(pass, "f"), (0, 0));
        assert_eq!(compile_and_run(pass, "f", &[3]), Ok(i64::MAX - 3));
        assert_eq!(compile_and_run(pass, "f", &[100]), Ok(i64::MAX));
    }

    #[test]
    fn fib_like_recursion_becomes_a_loop_only_when_provably_the_same() {
        let looped = |src: &str| super::compile(src, "f").unwrap().contains("loop $rt.again");
        let fib = |guard: &str, base: &str, a: i64, b: i64| format!("fn f(n: Int) -> Int:\n    if {guard}:\n        return {base}\n    return f(n - {a}) + f(n - {b})\n");
        // fib itself: one call and a loop, with only the two checked additions left.
        let plain = fib("n < 2", "n", 1, 2);
        assert!(looped(&plain));
        assert_eq!(checks_in(&plain, "f"), (2, 0));
        for (n, want) in [(i64::MIN, Ok(i64::MIN)), (-3, Ok(-3)), (0, Ok(0)), (1, Ok(1)), (2, Ok(1)), (10, Ok(55)), (30, Ok(832040))] {
            assert_eq!(compile_and_run(&plain, "f", &[n]), want, "fib({n})");
        }
        // Overflow still traps: 2^62 + 2^62 is past MAX.
        let big = fib("n < 2", "4611686018427387904", 1, 2);
        assert!(looped(&big));
        assert_eq!(compile_and_run(&big, "f", &[1]), Ok(1 << 62));
        assert_eq!(compile_and_run(&big, "f", &[2]), Err("runtime: in function 'f': integer overflow".into()));
        // Other guards and steps that still never reach a negative base.
        assert!(looped(&fib("n <= 1", "n", 1, 2)));
        assert!(looped(&fib("n < 3", "n", 3, 1)));
        assert!(looped(&fib("n < 1", "1", 1, 1)));
        // Kept as two calls: a base that can be negative (f(1) = f(0) + f(-1) = -1 here), another
        // shape, another operator, another function called, a key.
        let negative = fib("n < 1", "n", 1, 2);
        assert!(!looped(&negative));
        assert_eq!(compile_and_run(&negative, "f", &[1]), Ok(-1));
        assert!(!looped(&fib("n < 2", "n", 1, 3)));
        assert!(!looped(&fib("n > 2", "n", 1, 2)));
        assert!(!looped(&fib("n < 2", "n - 1", 1, 2)));
        assert!(!looped(&plain.replace(") + f(", ") - f(")));
        assert!(!looped(&plain.replace(") + f(", ") * f(")));
        assert!(!looped(&plain.replace("f(n - 1) +", "f(n + 1) +")));
        assert!(!looped(&format!("fn g(n: Int) -> Int:\n    return n\n\n{}", plain.replace("+ f(", "+ g("))));
        assert!(!looped("fn f(n: Int) -> Int uses Clock:\n    if n < 2:\n        return n\n    return f(n - 1) + f(n - 2)\n"));
    }

    #[test]
    fn code_that_takes_no_memory_skips_the_heap_mark() {
        let heap = |src: &str, name: &str| {
            let wat = super::compile(src, name).unwrap();
            let start = wat.find(&format!("(func ${name} ")).unwrap();
            let body = &wat[start..];
            body[..body[1..].find("\n  (func ").map_or(body.len(), |end| end + 1)].matches("$rt.heap").count()
        };
        // Int-only code, and calls to functions that free what they take, never touch the mark.
        let fib = "fn fib(n: Int) -> Int:\n    if n < 2:\n        return n\n    return fib(n - 1) + fib(n - 2)\n";
        assert_eq!(heap(fib, "fib"), 0);
        let counted = "fn size(t: Text) -> Int:\n    return len(t + t)\n\nfn f() -> Int:\n    let total = 0\n    for i in range(0, 10):\n        for j in range(0, 10):\n            total = total + size(\"ab\")\n    return total\n";
        assert_eq!(heap(counted, "f"), 0);
        assert_eq!(compile_and_run(counted, "f", &[]), Ok(400));
        // `size` takes memory for its join, so it still saves and restores the mark.
        assert!(heap(counted, "size") > 0);
        // A loop that builds Text resets the mark after every pass, and a call returning Text takes memory.
        let built = "fn f() -> Int:\n    for i in range(0, 10):\n        let t = \"a\" + \"b\"\n    return 0\n";
        assert!(heap(built, "f") > 0);
        let word = "fn word() -> Text:\n    return \"ab\"\n\nfn f() -> Int:\n    for i in range(0, 10):\n        let t = word()\n    return 0\n";
        assert!(heap(word, "f") > 0);
        // So do loops that make a list, a record, a Result, or call read.
        for take in ["let xs = [i]", "let r = div(i, 2)", "let r = ok(i)"] {
            assert!(heap(&format!("fn f() -> Int:\n    for i in range(0, 10):\n        {take}\n    return 0\n"), "f") > 0, "{take}");
        }
    }

    #[test]
    fn div_returns_err_instead_of_trapping() {
        // Returns the quotient, or 1000 + the length of the err message.
        let src = "fn f(a: Int, b: Int) -> Int:\n    match div(a, b):\n        ok(q):\n            return q\n        err(e):\n            return 1000 + len(e)\n";
        assert_eq!(compile_and_run(src, "f", &[-7, 2]), Ok(-3));
        assert_eq!(compile_and_run(src, "f", &[5, 0]), Ok(1000 + "division by zero".len() as i64));
        assert_eq!(compile_and_run(src, "f", &[i64::MIN, -1]), Ok(1000 + "division overflow".len() as i64));
        assert_eq!(compile_and_run(src, "f", &[i64::MIN, 1]), Ok(i64::MIN));
        assert!(check_source("fn f() -> Int:\n    return div(1, 2)\n").is_err()); // a Result, not an Int
        assert!(check_source("fn f() -> Result(Int):\n    return div(1, true)\n").is_err());
        assert!(check_source("fn f() -> Result(Int):\n    return div(1)\n").is_err());
        assert!(check_source("fn div(a: Int, b: Int) -> Int:\n    return 0\n").is_err());
    }

    /// Runs every examples/*.sen. Header lines say what to check:
    /// `# expect: name(1, 2) = 3` compiles and runs it; `# reject: text` needs an error containing text,
    /// from the type checker or from running `main`; `# prints: line` lines are what running `main` prints.
    #[test]
    fn examples_behave_as_their_headers_say() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("examples");
        let mut checked = 0;
        for entry in std::fs::read_dir(&dir).unwrap() {
            let path = entry.unwrap().path();
            if path.extension().is_none_or(|e| e != "sen") {
                continue;
            }
            let file = path.file_name().unwrap().to_string_lossy();
            // Checked as formatted, so formatting provably keeps every header passing; CI's fmt --check keeps the files formatted.
            let src = crate::fmt::format(&std::fs::read_to_string(&path).unwrap()).unwrap_or_else(|e| panic!("{file}: {e}"));
            let mut checks = 0;
            // `# allow-file: notes.txt shelf` lets this example's File key read examples/notes.txt and
            // anything in examples/shelf. Paths stay relative, as on the command line, so messages are stable.
            let allowed: Vec<_> = src.lines().filter_map(|l| l.strip_prefix("# allow-file: ")).flat_map(str::split_whitespace).map(|f| std::path::Path::new("examples").join(f)).collect();
            // `# args: a b` are the values after `--`.
            let program_args: Vec<String> = src.lines().filter_map(|l| l.strip_prefix("# args: ")).flat_map(str::split_whitespace).map(String::from).collect();
            // `# allow-clock` / `# allow-random` grant those keys, like the CLI flags.
            let host = || {
                let mut h = Host::default();
                h.files = allowed.clone();
                h.args = program_args.clone();
                h.clock = src.lines().any(|l| l == "# allow-clock");
                h.random = src.lines().any(|l| l == "# allow-random");
                h
            };
            for line in src.lines() {
                if let Some(rest) = line.strip_prefix("# expect: ") {
                    let (call, want) = rest.split_once(" = ").unwrap();
                    let (name, args) = call.trim_end_matches(')').split_once('(').unwrap();
                    let args: Vec<i64> = args.split(',').filter(|a| !a.trim().is_empty()).map(|a| a.trim().parse().unwrap()).collect();
                    assert_eq!(compile_and_run_with(&src, name, &args, host()), Ok(want.parse().unwrap()), "{file}: {rest}");
                    checks += 1;
                } else if let Some(text) = line.strip_prefix("# reject: ") {
                    // Rejected by the type checker, or else at runtime when main runs.
                    let err = check_source(&src)
                        .err()
                        .or_else(|| compile_and_run_with(&src, "main", &[], host()).err())
                        .unwrap_or_else(|| panic!("{file} should be rejected"));
                    assert!(err.contains(text), "{file}: error {err:?} does not mention {text:?}");
                    checks += 1;
                }
            }
            let prints: Vec<&str> = src.lines().filter_map(|l| l.strip_prefix("# prints:")).map(|l| l.strip_prefix(' ').unwrap_or(l)).collect();
            if !prints.is_empty() {
                let (_, out) = compile_and_run_output(&src, "main", &[], host()).unwrap_or_else(|e| panic!("{file}: {e}"));
                assert_eq!(out.lines().collect::<Vec<_>>(), prints, "{file}: printed output");
                checks += 1;
            }
            assert!(checks > 0, "{file} has no # expect:, # reject: or # prints: line");
            checked += 1;
        }
        assert!(checked > 0, "no examples found");
    }

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|a| a.to_string()).collect()
    }

    #[test]
    fn cli_runs_with_allow_file_and_refuses_without() {
        let out = cli(&args(&["run", "examples/read_allowed_file.sen", "--allow-file", "examples/notes.txt"])).unwrap();
        assert!(out.starts_with("Sentinel notes:"), "{}", out);
        let err = cli(&args(&["run", "examples/read_allowed_file.sen"])).unwrap_err();
        assert_eq!(err, "runtime: this host grants no File access");
        // Clock and Random are deny-by-default too, and flags may come in any order.
        let err = cli(&args(&["run", "examples/roll_granted.sen"])).unwrap_err();
        assert_eq!(err, "runtime: this host grants no Random access");
        assert!(cli(&args(&["run", "examples/roll_granted.sen", "--allow-clock", "--allow-random"])).is_ok());
        let out = cli(&args(&["run", "examples/read_allowed_file.sen", "--allow-random", "--allow-file", "examples/notes.txt"])).unwrap();
        assert!(out.starts_with("Sentinel notes:"), "{}", out);
    }

    #[test]
    fn cli_allows_several_files_and_passes_args() {
        let two = ["run", "examples/read_two_files.sen", "--allow-file", "examples/notes.txt", "--allow-file", "examples/shelf/a.txt"];
        let out = cli(&args(&two)).unwrap();
        assert!(out.starts_with("Sentinel notes:") && out.contains("first book"), "{out}");
        // with only one of them allowed, the other read is a handled err naming what is covered
        let out = cli(&args(&two[..4])).unwrap();
        assert!(out.contains("could not read: path 'examples/shelf/a.txt' is not covered by this File key, which covers only: examples/notes.txt"), "{out}");
        // values after `--` reach main, flags may still come first, and they grant nothing
        let out = cli(&args(&["run", "examples/main_args.sen", "--max-fuel", "1000000", "--", "--allow-file", "x"])).unwrap();
        assert_eq!(out, "hello, --allow-file\nhello, x\n");
        assert_eq!(cli(&args(&["run", "examples/main_args.sen"])).unwrap(), "");
        // old main(warden) programs ignore any values
        assert_eq!(cli(&args(&["run", "examples/hello.sen", "--", "a"])), cli(&args(&["run", "examples/hello.sen"])));
    }

    #[test]
    fn limits_stop_runaway_programs() {
        // Fuel: the flag sets the limit, and the error names the function that was running. (Wasmtime
        // charges 16385 fuel to copy a module's data in, before any function runs, and every module
        // that has a check holds data: the function names that rt.where points at.)
        let err = cli(&args(&["run", "examples/reject_runaway_fib.sen", "--max-fuel", "100000"])).unwrap_err();
        assert_eq!(err, "runtime: in function 'fib': program ran out of fuel (limit 100000; raise it with --max-fuel)");
        assert!(cli(&args(&["run", "examples/hello.sen", "--max-fuel", "1000000"])).is_ok());
        // Memory: doubling a Text 20 times needs over 1 MiB.
        let grow = "fn grow(t: Text, n: Int) -> Text:\n    if n == 0:\n        return t\n    return grow(t + t, n - 1)\n\nfn main() -> Int:\n    return len(grow(\"ab\", 20))\n";
        let small = || {
            let mut host = Host::default();
            host.max_memory = 1 << 20;
            host
        };
        assert_eq!(compile_and_run_with(grow, "main", &[], small()), Err("runtime: program ran out of memory (limit 1 MiB; raise it with --max-memory)".into()));
        assert_eq!(compile_and_run_with(grow, "main", &[], Host::default()), Ok(2 << 20));
        // Output: 100 lines of 10 bytes is over 1 KiB.
        let chatty = "fn main() -> Int:\n    for i in range(0, 100):\n        print(\"0123456789\")\n    return 0\n";
        let mut quiet = Host::default();
        quiet.max_output = 1 << 10;
        assert_eq!(compile_and_run_with(chatty, "main", &[], quiet), Err("runtime: program printed more than 1 KiB (raise it with --max-output)".into()));
        assert_eq!(compile_and_run_output(chatty, "main", &[], Host::default()).unwrap().1.len(), 1100);
        // Limit values must be whole numbers in range.
        for bad in [&["--max-fuel", "lots"][..], &["--max-memory", "5000"], &["--max-output", "-1"], &["--max-fuel"]] {
            let err = cli(&args(&[&["run", "examples/hello.sen"][..], bad].concat())).unwrap_err();
            assert!(err.starts_with("usage:"), "{bad:?}: {err}");
        }
    }

    #[test]
    fn loops_and_int_calls_free_their_memory() {
        let tight = || {
            let mut host = Host::default();
            host.max_memory = 1 << 20;
            host
        };
        // 100k passes of ~90 bytes each is ~9 MB in all, far past 1 MiB unless each pass is freed.
        let looped = "fn main() -> Int:\n    for i in range(0, 100000):\n        let t = \"pass \" + \"of a loop that builds Text \" + \"each time\"\n    return 0\n";
        assert_eq!(compile_and_run_with(looped, "main", &[], tight()), Ok(0));
        // An Int-returning call frees its Text when it returns: 8000 calls of ~200 bytes, outside any loop.
        let called = "fn size() -> Int:\n    let t = \"some Text that is dropped as soon as \" + \"this call returns, so a deep recursion that calls it \" + \"at every level does not keep it\"\n    return len(t)\n\nfn walk(n: Int) -> Int:\n    let k = size()\n    if n == 0:\n        return k\n    return walk(n - 1)\n\nfn main() -> Int:\n    return walk(8000)\n";
        assert_eq!(compile_and_run_with(called, "main", &[], tight()), Ok(121));
        // A Text that escapes through a result, or that a later pass reads, is never freed early.
        let kept = "fn word(i: Int) -> Text:\n    let a = \"ab\" + \"cd\"\n    return a + \"ef\"\n\nfn main() -> Int:\n    let first = word(0)\n    for i in range(0, 1000):\n        let w = word(i)\n        if w != first:\n            return 1\n    if first == \"abcdef\":\n        return 0\n    return 2\n";
        assert_eq!(compile_and_run_with(kept, "main", &[], tight()), Ok(0));
    }

    #[test]
    fn only_the_entry_function_is_exported() {
        // An embedder can't call read_note itself and hand it any File handle it likes.
        let src = format!("{READ_NOTE}fn peek(n: Int) -> Int:\n    return n + 1\n\nfn main(warden: Warden) -> Int uses File:\n    return read_note(file_key(warden)) + peek(0)\n");
        let wat = super::compile(&src, "main").unwrap();
        let module = wasmtime::Module::new(&wasmtime::Engine::default(), &wat).unwrap();
        let exports: Vec<&str> = module.exports().map(|e| e.name()).collect();
        assert_eq!(exports, ["rt.memory", "rt.where", "rt.alloc", "main"]);
        for inner in ["peek", "read_note"] {
            assert_eq!(run(&wat, inner, &[0], Host::allowing_file(notes())), Err(format!("runtime: no export named '{inner}'")));
        }
        assert!(run(&wat, "main", &[], Host::allowing_file(notes())).is_ok());
    }

    #[test]
    fn cli_rejects_bad_args_and_bad_programs() {
        assert!(cli(&args(&[])).unwrap_err().starts_with("usage:"));
        assert!(cli(&args(&["run", "a.sen", "--allow-net", "x"])).unwrap_err().starts_with("usage:"));
        assert!(cli(&args(&["run", "a.sen", "--allow-file"])).unwrap_err().starts_with("usage:"));
        assert!(cli(&args(&["run", "examples/no_such.sen"])).unwrap_err().starts_with("cannot read"));
        // main may take only what the host fills in; the old read(file) says what to write instead.
        let err = check_source("fn main(warden: Warden, n: Int) -> Int:\n    return n\n").unwrap_err();
        assert!(err.contains("main's parameters can only be 'warden: Warden' and 'args: List(Text)'"), "{err}");
        let err = check_source("fn main(warden: Warden) -> Int uses File:\n    let r = read(file_key(warden))\n    return 0\n").unwrap_err();
        assert!(err.contains("write read(file, \"path/to/file\")"), "{err}");
        let err = cli(&args(&["run", "examples/plugin_phones_home.sen", "--allow-file", "examples/notes.txt"])).unwrap_err();
        assert!(err.contains("needs the Net key"), "{}", err);
    }
}
