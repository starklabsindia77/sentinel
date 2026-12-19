use crate::parser::{Expr, Function, Stmt};

const KEY_TYPES: [&str; 5] = ["File", "Net", "Clock", "Random", "Warden"];
const KEYS_NOT_COMPILED: &str = "codegen: key operations are not compiled yet";

pub fn to_wat(function: &Function) -> Result<String, String> {
    module_to_wat(std::slice::from_ref(function))
}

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
        if param.ty != "Int" {
            return Err(format!(
                "parameter '{}' has type {}; only Int parameters are compiled so far",
                param.name, param.ty
            ));
        }
        params.push_str(&format!(" (param ${} i64)", param.name));
    }

    let mut body = String::new();
    for stmt in &function.body {
        match stmt {
            Stmt::Return(expr) => {
                emit_expr(expr, functions, &mut body)?;
                body.push_str("return\n    ");
            }
        }
    }

    Ok(format!(
        "  (func ${name} (export \"{name}\"){} (result i64)\n    {}  )\n",
        params,
        body,
        name = function.name
    ))
}

fn emit_expr(expr: &Expr, functions: &[Function], out: &mut String) -> Result<(), String> {
    match expr {
        Expr::Int(n) => out.push_str(&format!("i64.const {}\n    ", n)),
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