//! `sentinel fmt`: canonical layout for .sen source.
//!
//! Line-based: each code line is re-lexed with the compiler's own `lex_line` and printed back
//! with canonical spacing, at 4 spaces per block level. Comments are kept as written (the lexer
//! drops them, so they are copied from the source line). Before returning, the result is lexed
//! again and must give exactly the same tokens as the input, so formatting cannot change meaning.

use crate::{Token, lex, lex_line};

/// Format `source`, or fail if it does not lex (bad indentation, unclosed string, ...).
pub fn format(source: &str) -> Result<String, String> {
    let before = lex(source)?;

    // Depth of each code line, using the same indent stack as the lexer. None = blank or comment.
    let mut depths: Vec<Option<usize>> = Vec::new();
    let mut indents: Vec<usize> = vec![0];
    for line in source.lines() {
        let trimmed = line.trim_start_matches(' ');
        if trimmed.trim().is_empty() || trimmed.starts_with('#') {
            depths.push(None);
            continue;
        }
        let width = line.len() - trimmed.len();
        if width > *indents.last().unwrap() {
            indents.push(width);
        }
        while *indents.last().unwrap() > width {
            indents.pop();
        }
        depths.push(Some(indents.len() - 1));
    }

    let mut out: Vec<String> = Vec::new();
    let mut seen_code = false;
    for (i, line) in source.lines().enumerate() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            // Collapse runs of blank lines; drop them at the top of the file.
            if out.last().is_some_and(|l| !l.is_empty()) {
                out.push(String::new());
            }
            continue;
        }
        let Some(depth) = depths[i] else {
            // A comment line sits at the depth of the next code line.
            let depth = depths[i..].iter().find_map(|d| *d).unwrap_or(0);
            out.push(format!("{}{}", "    ".repeat(depth), trimmed));
            continue;
        };
        let (code, comment) = split_comment(trimmed);
        let mut tokens = Vec::new();
        lex_line(code, i + 1, &mut tokens)?;
        let mut text = format!("{}{}", "    ".repeat(depth), print_tokens(&tokens));
        if let Some(comment) = comment {
            text = format!("{} {}", text, comment.trim_end());
        }
        // One blank line before each top-level function after the first, ahead of its comments.
        if depth == 0 && seen_code {
            let mut at = out.len();
            while at > 0 && out[at - 1].starts_with('#') {
                at -= 1;
            }
            if at > 0 && !out[at - 1].is_empty() {
                out.insert(at, String::new());
            }
        }
        seen_code = true;
        out.push(text);
    }
    while out.last().is_some_and(|l| l.is_empty()) {
        out.pop();
    }
    let result = if out.is_empty() { String::new() } else { out.join("\n") + "\n" };

    let strip = |t: Vec<(Token, usize)>| t.into_iter().map(|(t, _)| t).collect::<Vec<_>>();
    if strip(lex(&result)?) != strip(before) {
        return Err("formatter bug: output would change the program; file left as is".to_string());
    }
    Ok(result)
}

/// Split a code line at a `#` that is outside any string.
fn split_comment(line: &str) -> (&str, Option<&str>) {
    let mut in_string = false;
    let mut escaped = false;
    for (i, c) in line.char_indices() {
        match c {
            _ if escaped => escaped = false,
            '\\' if in_string => escaped = true,
            '"' => in_string = !in_string,
            '#' if !in_string => return (line[..i].trim_end(), Some(&line[i..])),
            _ => {}
        }
    }
    (line, None)
}

fn print_tokens(tokens: &[Token]) -> String {
    let mut out = String::new();
    let mut prev: Option<&Token> = None;
    let mut unary = false; // the previous token was a unary minus
    for token in tokens {
        let text = match token {
            Token::Keyword(s) | Token::Ident(s) | Token::Compare(s) => s.clone(),
            Token::Int(n) => n.to_string(),
            Token::Str(s) => format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\"").replace('\n', "\\n")),
            Token::Symbol(c) => c.to_string(),
            Token::Arrow => "->".to_string(),
            Token::Newline | Token::Indent | Token::Dedent => continue,
        };
        let sym = |t: Option<&Token>, set: &str| matches!(t, Some(Token::Symbol(c)) if set.contains(*c));
        let space = match prev {
            None => false,
            _ if unary => false,
            _ if sym(prev, "([.") => false,
            _ if sym(Some(token), ")],:.") => false,
            Some(Token::Ident(_)) if sym(Some(token), "([") => false,
            _ => true,
        };
        if space {
            out.push(' ');
        }
        out.push_str(&text);
        // `-` is unary when nothing that ends a value comes before it.
        unary = matches!(token, Token::Symbol('-'))
            && !matches!(prev, Some(Token::Ident(_) | Token::Int(_) | Token::Str(_)) | Some(Token::Symbol(')' | ']')))
            && !matches!(prev, Some(Token::Keyword(k)) if k == "true" || k == "false");
        prev = Some(token);
    }
    out
}

/// `sentinel fmt <file> [--write | --check]`.
pub fn cli(args: &[String]) -> Result<String, String> {
    let (file, mode) = match args {
        [file] => (file, None),
        [file, flag] | [flag, file] if flag == "--write" || flag == "--check" => (file, Some(flag.as_str())),
        _ => return Err(crate::USAGE.to_string()),
    };
    let source = std::fs::read_to_string(file).map_err(|e| format!("cannot read {}: {}", file, e))?;
    let formatted = format(&source).map_err(|e| format!("{}: {}", file, e))?;
    match mode {
        None => Ok(formatted),
        Some("--check") if formatted != source => Err(format!("{} is not formatted (run sentinel fmt --write)", file)),
        Some("--check") => Ok(String::new()),
        _ => {
            if formatted != source {
                std::fs::write(file, &formatted).map_err(|e| format!("cannot write {}: {}", file, e))?;
            }
            Ok(String::new())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{cli, format};

    #[test]
    fn cli_checks_and_rejects_bad_args() {
        let args = |l: &[&str]| l.iter().map(|a| a.to_string()).collect::<Vec<_>>();
        assert_eq!(cli(&args(&["--check", "examples/safe_div.sen"])), Ok(String::new()));
        assert!(cli(&args(&["examples/safe_div.sen"])).unwrap().starts_with("# Plain"));
        assert!(cli(&args(&[])).unwrap_err().starts_with("usage:"));
        assert!(cli(&args(&["a.sen", "--fix"])).unwrap_err().starts_with("usage:"));
    }

    #[test]
    fn fixes_spacing_indentation_and_blank_lines() {
        let messy = "\n\n# header\nfn  f(a:Int,b :Int)->Int:   \n  let x=a+-b*( 2-1 )  # note  \n\n\n  if x>=0 :\n        return x\n  return -x\n# about g\nfn g() -> Text:\n  return \"a # not a comment \\\" \\n\"\n\n\n";
        let want = "# header\nfn f(a: Int, b: Int) -> Int:\n    let x = a + -b * (2 - 1) # note\n\n    if x >= 0:\n        return x\n    return -x\n\n# about g\nfn g() -> Text:\n    return \"a # not a comment \\\" \\n\"\n";
        assert_eq!(format(messy).unwrap(), want);
        assert_eq!(format(want).unwrap(), want);
    }

    #[test]
    fn refuses_source_that_does_not_lex() {
        assert!(format("fn f() -> Int:\n    return 1\n  return 2\n").unwrap_err().contains("indentation"));
        assert!(format("fn f() -> Text:\n    return \"open\n").is_err());
    }

    /// Every example formats to a fixed point. The examples test also checks that the formatted
    /// source still passes its headers.
    #[test]
    fn examples_format_twice_to_the_same_output() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("examples");
        for entry in std::fs::read_dir(&dir).unwrap() {
            let path = entry.unwrap().path();
            if path.extension().is_some_and(|e| e == "sen") {
                let once = format(&std::fs::read_to_string(&path).unwrap()).unwrap();
                assert_eq!(format(&once).unwrap(), once, "{}", path.display());
            }
        }
    }
}
