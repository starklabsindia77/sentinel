use crate::parser::{Expr, Function, Stmt};

pub fn to_wat(function: &Function) -> Result<String, String> {
    let mut params = String::new();
    for param in &function.params {
        let ty = wasm_type(&param.ty)
            .map_err(|ty| format!("parameter '{}' has type {}, which is not compiled yet", param.name, ty))?;
        params.push_str(&format!(" (param ${} {})", param.name, ty));
    }
    let result = match &function.return_type {
        Some(ty) => format!(" (result {})", wasm_type(ty).map_err(|ty| format!("return type {} is not compiled yet", ty))?),
        None => String::new(),
    };

    let mut body = String::new();
    emit_block(&function.body, &mut body)?;
    // Wasm cannot see that every path returned (the type checker guarantees it), so
    // mark the fall-through after an if/else as unreachable to satisfy validation.
    if function.return_type.is_some() {
        body.push_str("unreachable\n    ");
    }

    Ok(format!(
        "(module\n  (func (export \"{}\"){}{}\n    {}  )\n)\n",
        function.name, params, result, body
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

fn emit_block(stmts: &[Stmt], out: &mut String) -> Result<(), String> {
    for stmt in stmts {
        match stmt {
            Stmt::Return(expr) => {
                emit_expr(expr, out)?;
                out.push_str("return\n    ");
            }
            Stmt::If { cond, then_body, else_body } => {
                emit_expr(cond, out)?;
                out.push_str("if\n    ");
                emit_block(then_body, out)?;
                out.push_str("else\n    ");
                emit_block(else_body, out)?;
                out.push_str("end\n    ");
            }
        }
    }
    Ok(())
}

fn emit_expr(expr: &Expr, out: &mut String) -> Result<(), String> {
    match expr {
        Expr::Int(n) => out.push_str(&format!("i64.const {}\n    ", n)),
        Expr::Bool(b) => out.push_str(&format!("i32.const {}\n    ", *b as i32)),
        Expr::Var(name) => out.push_str(&format!("local.get ${}\n    ", name)),
        Expr::Compare { op, left, right } => {
            emit_expr(left, out)?;
            emit_expr(right, out)?;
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