use crate::parser::{Expr, Function, Stmt};

const KEY_TYPES: [&str; 5] = ["File", "Net", "Clock", "Random", "Warden"];
const KEYS_NOT_COMPILED: &str = "key operations are not compiled yet";

pub fn to_wat(function: &Function) -> Result<String, String> {
    module_to_wat(std::slice::from_ref(function))
}

/// One module holding every function, each exported under its own name.
pub fn module_to_wat(functions: &[Function]) -> Result<String, String> {
    let mut module = String::from("(module\n");
    for function in functions {
        module.push_str(&emit_function(function, functions)?);
    }
    module.push_str(")\n");
    Ok(module)
}

fn emit_function(function: &Function, functions: &[Function]) -> Result<String, String> {
    if !function.uses.is_empty() {
        return Err(KEYS_NOT_COMPILED.to_string());
    }
    let mut params = String::new();
    for param in &function.params {
        if KEY_TYPES.contains(&param.ty.as_str()) {
            return Err(KEYS_NOT_COMPILED.to_string());
        }
        let ty = wasm_type(&param.ty)
            .map_err(|ty| format!("parameter '{}' has type {}, which is not compiled yet", param.name, ty))?;
        params.push_str(&format!(" (param ${} {})", param.name, ty));
    }
    let result = match &function.return_type {
        Some(ty) => format!(" (result {})", wasm_type(ty).map_err(|ty| format!("return type {} is not compiled yet", ty))?),
        None => String::new(),
    };

    let mut locals = String::new();
    let mut body = String::new();
    emit_block(&function.body, functions, &mut locals, &mut body)?;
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
        other => Err(other),
    }
}

// Wasm locals must be declared at the top of the function, so blocks collect them into `locals`.
fn emit_block(stmts: &[Stmt], functions: &[Function], locals: &mut String, out: &mut String) -> Result<(), String> {
    for stmt in stmts {
        match stmt {
            Stmt::Let { name, ty, value } => {
                // shortcut: unannotated lets guess Bool only from literal/comparison shape; a Bool-typed
                // variable or Bool call copied into an unannotated let fails wasm validation. Upgrade: pass types from typeck.
                let wasm_ty = match ty.as_deref() {
                    Some(t) => wasm_type(t).map_err(|t| format!("let '{}': type {} is not compiled yet", name, t))?,
                    None if matches!(value, Expr::Bool(_) | Expr::Compare { .. }) => "i32",
                    None => "i64",
                };
                locals.push_str(&format!(" (local ${} {})", name, wasm_ty));
                emit_expr(value, functions, out)?;
                out.push_str(&format!("local.set ${}\n    ", name));
            }
            Stmt::Return(expr) => {
                emit_expr(expr, functions, out)?;
                out.push_str("return\n    ");
            }
            Stmt::If { cond, then_body, else_body } => {
                emit_expr(cond, functions, out)?;
                out.push_str("if\n    ");
                emit_block(then_body, functions, locals, out)?;
                out.push_str("else\n    ");
                emit_block(else_body, functions, locals, out)?;
                out.push_str("end\n    ");
            }
        }
    }
    Ok(())
}

fn emit_expr(expr: &Expr, functions: &[Function], out: &mut String) -> Result<(), String> {
    match expr {
        Expr::Int(n) => out.push_str(&format!("i64.const {}\n    ", n)),
        Expr::Bool(b) => out.push_str(&format!("i32.const {}\n    ", *b as i32)),
        Expr::Var(name) => out.push_str(&format!("local.get ${}\n    ", name)),
        Expr::Call { name, args } => {
            // Anything that is not a user function is a key builtin (read, fetch, file_key, ...).
            if !functions.iter().any(|f| &f.name == name) {
                return Err(KEYS_NOT_COMPILED.to_string());
            }
            for arg in args {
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
