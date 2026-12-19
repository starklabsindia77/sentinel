use crate::parser::{Expr, Function, Stmt, StmtKind};

use crate::host::{IMPORTS, WARDEN};

// Key builtins become host imports: (name, wasm params, wasm result). Keys are i32 handles.
const BUILTINS: [(&str, &str, &str); 8] = [
    ("read", "i32", "i64"),
    ("fetch", "i32", "i64"),
    ("now", "i32", "i64"),
    ("roll", "i32", "i64"),
    ("file_key", "i32", "i32"),
    ("net_key", "i32", "i32"),
    ("clock_key", "i32", "i32"),
    ("random_key", "i32", "i32"),
];

pub fn to_wat(function: &Function) -> Result<String, String> {
    module_to_wat(std::slice::from_ref(function))
}

/// One module holding every function, each exported under its own name.
pub fn module_to_wat(functions: &[Function]) -> Result<String, String> {
    let mut module = String::from("(module\n");
    for (name, param, result) in BUILTINS {
        module.push_str(&format!(
            "  (import \"{IMPORTS}\" \"{name}\" (func ${name} (param {param}) (result {result})))\n"
        ));
    }
    for function in functions {
        module.push_str(&emit_function(function, functions)?);
    }
    module.push_str(")\n");
    Ok(module)
}

fn emit_function(function: &Function, functions: &[Function]) -> Result<String, String> {
    let mut params = String::new();
    let mut locals = String::new();
    let mut body = String::new();
    for param in &function.params {
        // The Warden is not passed in by the caller: it is always the host's handle 0 (only main has one).
        if param.ty == "Warden" {
            locals.push_str(&format!(" (local ${} i32)", param.name));
            body.push_str(&format!("i32.const {}\n    local.set ${}\n    ", WARDEN, param.name));
            continue;
        }
        let ty = wasm_type(&param.ty)
            .map_err(|ty| format!("parameter '{}' has type {}, which is not compiled yet", param.name, ty))?;
        params.push_str(&format!(" (param ${} {})", param.name, ty));
    }
    let result = match &function.return_type {
        Some(ty) => format!(" (result {})", wasm_type(ty).map_err(|ty| format!("return type {} is not compiled yet", ty))?),
        None => String::new(),
    };

    emit_block(&function.body, function, functions, &mut locals, &mut body)?;
    // Wasm cannot see that every path returned (the type checker guarantees it), so
    // mark the fall-through after an if/else as unreachable to satisfy validation.
    if function.return_type.is_some() {
        body.push_str("unreachable\n    ");
    }

    Ok(format!(
        "  (func ${name} (export \"{name}\"){}{}{}\n    {}  )\n",
        params,
        result,
        locals,
        body,
        name = function.name
    ))
}

// Bool is i32 because wasm comparisons produce i32 and `if` consumes i32, so no conversions are needed.
fn wasm_type(ty: &str) -> Result<&'static str, &str> {
    match ty {
        "Int" => Ok("i64"),
        "Bool" => Ok("i32"),
        "File" | "Net" | "Clock" | "Random" | "Warden" => Ok("i32"),
        other => Err(other),
    }
}

// Wasm locals must be declared at the top of the function, so blocks collect them into `locals`.
fn emit_block(stmts: &[Stmt], function: &Function, functions: &[Function], locals: &mut String, out: &mut String) -> Result<(), String> {
    for stmt in stmts {
        match &stmt.kind {
            StmtKind::Let { name, ty, value } => {
                let wasm_ty = match ty.as_deref() {
                    Some(t) => wasm_type(t).map_err(|t| format!("let '{}': type {} is not compiled yet", name, t))?,
                    None => guess_type(value, function, functions),
                };
                locals.push_str(&format!(" (local ${} {})", name, wasm_ty));
                emit_expr(value, functions, out)?;
                out.push_str(&format!("local.set ${}\n    ", name));
            }
            StmtKind::Return(expr) => {
                emit_expr(expr, functions, out)?;
                out.push_str("return\n    ");
            }
            StmtKind::If { cond, then_body, else_body } => {
                emit_expr(cond, functions, out)?;
                out.push_str("if\n    ");
                emit_block(then_body, function, functions, locals, out)?;
                out.push_str("else\n    ");
                emit_block(else_body, function, functions, locals, out)?;
                out.push_str("end\n    ");
            }
        }
    }
    Ok(())
}

// shortcut: an unannotated let's type is guessed from the value's shape; a let copied from another
// unannotated Bool or key let still guesses i64 and fails wasm validation. Upgrade: pass types from typeck.
fn guess_type(value: &Expr, function: &Function, functions: &[Function]) -> &'static str {
    let named = |ty: &str| wasm_type(ty).unwrap_or("i64");
    match value {
        Expr::Bool(_) | Expr::Compare { .. } => "i32",
        Expr::Var(name) => function.params.iter().find(|p| &p.name == name).map_or("i64", |p| named(&p.ty)),
        Expr::Call { name, .. } => match functions.iter().find(|f| &f.name == name) {
            Some(f) => f.return_type.as_deref().map_or("i64", named),
            None => BUILTINS.iter().find(|b| b.0 == name).map_or("i64", |b| b.2),
        },
        _ => "i64",
    }
}

fn emit_expr(expr: &Expr, functions: &[Function], out: &mut String) -> Result<(), String> {
    match expr {
        Expr::Int(n) => out.push_str(&format!("i64.const {}\n    ", n)),
        Expr::Bool(b) => out.push_str(&format!("i32.const {}\n    ", *b as i32)),
        Expr::Var(name) => out.push_str(&format!("local.get ${}\n    ", name)),
        Expr::Call { name, args } => {
            // A user function's Warden parameter is not a wasm parameter, so its argument is not pushed.
            let callee = functions.iter().find(|f| &f.name == name);
            for (index, arg) in args.iter().enumerate() {
                if callee.is_some_and(|f| f.params.get(index).is_some_and(|p| p.ty == "Warden")) {
                    continue;
                }
                emit_expr(arg, functions, out)?;
            }
            out.push_str(&format!("call ${}\n    ", name));
        }
        Expr::Compare { op, left, right } => {
            emit_expr(left, functions, out)?;
            emit_expr(right, functions, out)?;
            let instr = match op.as_str() {
                "==" => "i64.eq",
                "!=" => "i64.ne",
                "<" => "i64.lt_s",
                ">" => "i64.gt_s",
                "<=" => "i64.le_s",
                ">=" => "i64.ge_s",
                other => return Err(format!("no instruction for operator '{}'", other)),
            };
            out.push_str(instr);
            out.push_str("\n    ");
        }
        Expr::Binary { op, left, right } => {
            emit_expr(left, functions, out)?;
            emit_expr(right, functions, out)?;
            let instr = match *op {
                '+' => "i64.add",
                '-' => "i64.sub",
                '*' => "i64.mul",
                '/' => "i64.div_s",
                other => return Err(format!("no instruction for operator '{}'", other)),
            };
            out.push_str(instr);
            out.push_str("\n    ");
        }
    }
    Ok(())
}
