use crate::parser::{Expr, Function, Stmt};

pub fn to_wat(function: &Function) -> Result<String, String> {
    let mut params = String::new();
    for param in &function.params {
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
                emit_expr(expr, &mut body)?;
                body.push_str("return\n    ");
            }
        }
    }

    Ok(format!(
        "(module\n  (func (export \"{}\"){} (result i64)\n    {}  )\n)\n",
        function.name, params, body
    ))
}

fn emit_expr(expr: &Expr, out: &mut String) -> Result<(), String> {
    match expr {
        Expr::Int(n) => out.push_str(&format!("i64.const {}\n    ", n)),
        Expr::Var(name) => out.push_str(&format!("local.get ${}\n    ", name)),
        Expr::Call { .. } => return Err("function calls are not compiled yet".to_string()),
        Expr::Binary { op, left, right } => {
            emit_expr(left, out)?;
            emit_expr(right, out)?;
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