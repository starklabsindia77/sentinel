mod parser;
mod typeck;
mod codegen;


use parser::Parser;
use wasmtime::{Engine, Instance, Module, Store, Val};


#[derive(Debug, PartialEq)]
enum Token {
    Keyword(String),
    Ident(String),
    Int(i64),
    Symbol(char),
    Arrow,
    Newline,
    Indent,
    Dedent,
}

fn lex(source: &str) -> Result<Vec<Token>, String> {
    let mut tokens = Vec::new();
    let mut indents: Vec<usize> = vec![0];

    for (index, line) in source.lines().enumerate() {
        let line_no = index + 1;
        let trimmed = line.trim_start_matches(' ');

        // Blank lines do not change indentation.
        if trimmed.is_empty() {
            continue;
        }

        let width = line.len() - trimmed.len();
        let current = *indents.last().unwrap();

        if width > current {
            indents.push(width);
            tokens.push(Token::Indent);
        } else if width < current {
            while *indents.last().unwrap() > width {
                indents.pop();
                tokens.push(Token::Dedent);
            }
            if *indents.last().unwrap() != width {
                return Err(format!(
                    "line {}: indentation does not match any outer level",
                    line_no
                ));
            }
        }

        lex_line(trimmed, line_no, &mut tokens)?;
        tokens.push(Token::Newline);
    }

    // Close any blocks still open at the end of the file.
    while indents.len() > 1 {
        indents.pop();
        tokens.push(Token::Dedent);
    }

    Ok(tokens)
}

fn lex_line(line: &str, line_no: usize, tokens: &mut Vec<Token>) -> Result<(), String> {
    let chars: Vec<char> = line.chars().collect();
    let mut i = 0;

    while i < chars.len() {
        let c = chars[i];

        if c == ' ' || c == '\t' {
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
        } else if c == '-' && i + 1 < chars.len() && chars[i + 1] == '>' {
            tokens.push(Token::Arrow);
            i += 2;
        } else if "():,=+-*/.".contains(c) {
            tokens.push(Token::Symbol(c));
            i += 1;
        } else {
            return Err(format!("line {}: unexpected character '{}'", line_no, c));
        }
    }

    Ok(())
}

fn is_keyword(word: &str) -> bool {
    matches!(word, "fn" | "return" | "uses" | "let")
}

/// Lex, parse, type-check and generate wasm text for the function `name`.
fn compile(source: &str, name: &str) -> Result<String, String> {
    let tokens = lex(source).map_err(|e| format!("lex: {}", e))?;
    let functions = Parser::new(tokens)
        .parse_program()
        .map_err(|e| format!("parse: {}", e))?;
    typeck::check_program(&functions).map_err(|e| format!("type: {}", e))?;
    let function = functions
        .iter()
        .find(|f| f.name == name)
        .ok_or_else(|| format!("codegen: no function named '{}'", name))?;
    // The one codegen call: swap for codegen::module_to_wat(&functions) once it lands.
    codegen::to_wat(function).map_err(|e| format!("codegen: {}", e))
}

/// Instantiate `wat` and call its export `name` with i64 args; traps come back as Err.
fn run(wat: &str, name: &str, args: &[i64]) -> Result<i64, String> {
    let rt = |e: wasmtime::Error| format!("runtime: {}", e);
    let engine = Engine::default();
    let module = Module::new(&engine, wat).map_err(rt)?;
    let mut store = Store::new(&engine, ());
    let instance = Instance::new(&mut store, &module, &[]).map_err(rt)?;
    let func = instance
        .get_func(&mut store, name)
        .ok_or_else(|| format!("runtime: no export named '{}'", name))?;
    let params: Vec<Val> = args.iter().map(|&a| Val::I64(a)).collect();
    let mut results = [Val::I64(0)];
    func.call(&mut store, &params, &mut results).map_err(rt)?;
    results[0]
        .i64()
        .ok_or_else(|| "runtime: result is not an i64".to_string())
}

#[allow(dead_code)] // used by tests; main prints the wat between the two stages
fn compile_and_run(source: &str, name: &str, args: &[i64]) -> Result<i64, String> {
    run(&compile(source, name)?, name, args)
}

fn check_source(source: &str) -> Result<usize, String> {
    let tokens = lex(source)?;
    let functions = Parser::new(tokens).parse_program()?;
    typeck::check_program(&functions)?;
    Ok(functions.len())
}

fn report(title: &str, source: &str) {
    println!("== {}", title);
    match check_source(source) {
        Ok(count) => println!("type check ok: {} function(s)\n", count),
        Err(message) => println!("rejected: {}\n", message),
    }
}

fn run_add() {
    let source = "fn add(a: Int, b: Int) -> Int:\n    return a + b\n";
    let wat = match compile(source, "add") {
        Ok(wat) => wat,
        Err(message) => {
            println!("error: {}\n", message);
            return;
        }
    };
    println!("{}", wat);
    match run(&wat, "add", &[7, 5]) {
        Ok(result) => println!("add(7, 5) = {}\n", result),
        Err(message) => println!("{}\n", message),
    }
}

fn main() {
    report(
        "caller passes its File key to a callee, and main lists File",
        "fn read_note(file: File) -> Int uses File:\n    return read(file)\n\nfn main(warden: Warden) -> Int uses File:\n    return read_note(file_key(warden))\n",
    );
    report(
        "callee needs Net, but the caller does not list it",
        "fn ping(net: Net) -> Int uses Net:\n    return fetch(net)\n\nfn main(warden: Warden) -> Int uses File:\n    return ping(net_key(warden))\n",
    );
    report(
        "call with the wrong number of arguments",
        "fn read_note(file: File) -> Int uses File:\n    return read(file)\n\nfn main(warden: Warden) -> Int uses File:\n    return read_note()\n",
    );
    report(
        "ordinary functions calling each other",
        "fn double(a: Int) -> Int:\n    return a * 2\n\nfn add_twice(a: Int, b: Int) -> Int:\n    return double(a) + double(b)\n",
    );
    println!("== compiled and run");
    run_add();
}
#[cfg(test)]
mod tests {
    use super::{check_source, compile_and_run};

    const READ_NOTE: &str = "fn read_note(file: File) -> Int uses File:\n    return read(file)\n\n";

    #[test]
    fn passing_a_held_key_is_allowed() {
        let src = format!("{READ_NOTE}fn main(warden: Warden) -> Int uses File:\n    return read_note(file_key(warden))\n");
        assert!(check_source(&src).is_ok());
    }

    #[test]
    fn key_use_must_be_listed() {
        assert!(check_source("fn peek(file: File) -> Int:\n    return read(file)\n").is_err());
    }

    #[test]
    fn int_is_not_a_key() {
        let src = format!("{READ_NOTE}fn main(warden: Warden) -> Int uses File:\n    return read_note(42)\n");
        assert!(check_source(&src).is_err());
    }

    #[test]
    fn only_main_gets_warden() {
        assert!(check_source("fn helper(warden: Warden) -> Int uses File:\n    return read(file_key(warden))\n").is_err());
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
        let src = "fn div(a: Int, b: Int) -> Int:\n    return a / b\n";
        let err = compile_and_run(src, "div", &[1, 0]).unwrap_err();
        assert!(err.starts_with("runtime: "), "{}", err);
    }
}
