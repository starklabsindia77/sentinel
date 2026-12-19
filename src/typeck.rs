use std::collections::HashMap;

use crate::parser::{Expr, Function, Stmt, StmtKind};

#[derive(Debug, PartialEq, Clone, Copy)]
enum Type {
    Int,
    Bool,
    Warden,
    File,
    Net,
    Clock,
    Random,
}

impl Type {
    fn is_key(self) -> bool {
        matches!(self, Type::File | Type::Net | Type::Clock | Type::Random)
    }
}

fn type_from_name(name: &str) -> Result<Type, String> {
    match name {
        "Int" => Ok(Type::Int),
        "Bool" => Ok(Type::Bool),
        "Warden" => Ok(Type::Warden),
        "File" => Ok(Type::File),
        "Net" => Ok(Type::Net),
        "Clock" => Ok(Type::Clock),
        "Random" => Ok(Type::Random),
        other => Err(format!("unknown type '{}'", other)),
    }
}

struct Builtin {
    needs: Type,
    params: Vec<Type>,
    returns: Type,
}

fn builtin(name: &str) -> Option<Builtin> {
    match name {
        "read" => Some(Builtin { needs: Type::File, params: vec![Type::File], returns: Type::Int }),
        "fetch" => Some(Builtin { needs: Type::Net, params: vec![Type::Net], returns: Type::Int }),
        "now" => Some(Builtin { needs: Type::Clock, params: vec![Type::Clock], returns: Type::Int }),
        "roll" => Some(Builtin { needs: Type::Random, params: vec![Type::Random], returns: Type::Int }),
        "file_key" => Some(Builtin { needs: Type::File, params: vec![Type::Warden], returns: Type::File }),
        "net_key" => Some(Builtin { needs: Type::Net, params: vec![Type::Warden], returns: Type::Net }),
        "clock_key" => Some(Builtin { needs: Type::Clock, params: vec![Type::Warden], returns: Type::Clock }),
        "random_key" => Some(Builtin { needs: Type::Random, params: vec![Type::Warden], returns: Type::Random }),
        _ => None,
    }
}

pub fn check_program(functions: &[Function]) -> Result<(), String> {
    let mut table: HashMap<&str, &Function> = HashMap::new();
    for function in functions {
        if builtin(&function.name).is_some() {
            return Err(format!(
                "line {}: '{}' is a built-in name and cannot be redefined",
                function.line, function.name
            ));
        }
        if table.insert(function.name.as_str(), function).is_some() {
            return Err(format!("line {}: function '{}' is defined twice", function.line, function.name));
        }
    }

    for function in functions {
        check_function(function, &table)?;
    }
    Ok(())
}

fn check_function(function: &Function, table: &HashMap<&str, &Function>) -> Result<(), String> {
    // Signature errors point at the `fn` line; body errors at their own statement.
    let at = |e: String| format!("line {}: {}", function.line, e);
    let mut uses: Vec<Type> = Vec::new();
    for name in &function.uses {
        let ty = type_from_name(name).map_err(at)?;
        if !ty.is_key() {
            return Err(at(format!("'{}' in uses is not a key type", name)));
        }
        uses.push(ty);
    }

    let mut scope: HashMap<String, Type> = HashMap::new();
    for param in &function.params {
        let ty = type_from_name(&param.ty).map_err(at)?;
        if ty == Type::Warden && function.name != "main" {
            return Err(at(format!(
                "only 'main' may receive a Warden, but '{}' does",
                function.name
            )));
        }
        if scope.insert(param.name.clone(), ty).is_some() {
            return Err(at(format!("duplicate parameter '{}'", param.name)));
        }
    }

    let return_type = match &function.return_type {
        Some(name) => Some(type_from_name(name).map_err(at)?),
        None => None,
    };

    let mut declared: std::collections::HashSet<String> = scope.keys().cloned().collect();
    let always_returns = check_block(&function.body, return_type, scope.clone(), &mut declared, &uses, table)?;
    if return_type.is_some() && !always_returns {
        return Err(at(format!(
            "function '{}' declares a return type but not every path returns",
            function.name
        )));
    }

    Ok(())
}

/// Checks a block and reports whether every path through it returns.
/// `scope` is what this block can see (a `let` inside an if branch ends with the branch);
/// `declared` is every name in the function, since wasm locals are function-wide and can't repeat.
fn check_block(
    body: &[Stmt],
    return_type: Option<Type>,
    mut scope: HashMap<String, Type>,
    declared: &mut std::collections::HashSet<String>,
    uses: &[Type],
    table: &HashMap<&str, &Function>,
) -> Result<bool, String> {
    let mut always_returns = false;
    for stmt in body {
        let at = |e: String| format!("line {}: {}", stmt.line, e);
        match &stmt.kind {
            StmtKind::Let { name, ty, value } => {
                // Checked before the name is added, so `let a = a` is a use before declaration.
                let found = type_of(value, &scope, uses, table).map_err(at)?;
                if let Some(ty) = ty {
                    let expected = type_from_name(ty).map_err(at)?;
                    if expected != found {
                        return Err(at(format!(
                            "let '{}': expected {:?}, found {:?}",
                            name, expected, found
                        )));
                    }
                }
                if !declared.insert(name.clone()) {
                    return Err(at(format!("'{}' is already declared", name)));
                }
                scope.insert(name.clone(), found);
            }
            StmtKind::Return(expr) => {
                let found = type_of(expr, &scope, uses, table).map_err(at)?;
                match return_type {
                    Some(expected) if expected == found => {}
                    Some(expected) => {
                        return Err(at(format!(
                            "return type mismatch: expected {:?}, found {:?}",
                            expected, found
                        )));
                    }
                    None => {
                        return Err(at("function has no return type but returns a value".to_string()));
                    }
                }
                always_returns = true;
            }
            StmtKind::If { cond, then_body, else_body } => {
                let found = type_of(cond, &scope, uses, table).map_err(at)?;
                if found != Type::Bool {
                    return Err(at(format!("if condition must be Bool, found {:?}", found)));
                }
                let then_returns = check_block(then_body, return_type, scope.clone(), declared, uses, table)?;
                let else_returns = check_block(else_body, return_type, scope.clone(), declared, uses, table)?;
                if then_returns && else_returns {
                    always_returns = true;
                }
            }
        }
    }
    Ok(always_returns)
}

fn type_of(
    expr: &Expr,
    scope: &HashMap<String, Type>,
    uses: &[Type],
    table: &HashMap<&str, &Function>,
) -> Result<Type, String> {
    match expr {
        Expr::Int(_) => Ok(Type::Int),
        Expr::Bool(_) => Ok(Type::Bool),
        Expr::Compare { op, left, right } => {
            let left_type = type_of(left, scope, uses, table)?;
            let right_type = type_of(right, scope, uses, table)?;
            if left_type != Type::Int || right_type != Type::Int {
                return Err(format!("operator '{}' needs Int operands", op));
            }
            Ok(Type::Bool)
        }
        Expr::Var(name) => scope
            .get(name)
            .copied()
            .ok_or_else(|| format!("unknown name '{}'", name)),
        Expr::Binary { op, left, right } => {
            let left_type = type_of(left, scope, uses, table)?;
            let right_type = type_of(right, scope, uses, table)?;
            if left_type != Type::Int || right_type != Type::Int {
                return Err(format!("operator '{}' needs Int operands", op));
            }
            Ok(Type::Int)
        }
        Expr::Call { name, args } => {
            if let Some(call) = builtin(name) {
                if !uses.contains(&call.needs) {
                    return Err(format!(
                        "'{}' needs the {:?} key, which this function does not list in uses",
                        name, call.needs
                    ));
                }
                check_args(name, &call.params, args, scope, uses, table)?;
                return Ok(call.returns);
            }

            let callee = match table.get(name.as_str()) {
                Some(callee) => *callee,
                None => return Err(format!("unknown function '{}'", name)),
            };

            for key_name in &callee.uses {
                let key = type_from_name(key_name)?;
                if !key.is_key() {
                    return Err(format!("'{}' in uses is not a key type", key_name));
                }
                if !uses.contains(&key) {
                    return Err(format!(
                        "'{}' needs the {:?} key, which this function does not list in uses",
                        name, key
                    ));
                }
            }

            let mut param_types = Vec::new();
            for param in &callee.params {
                param_types.push(type_from_name(&param.ty)?);
            }
            check_args(name, &param_types, args, scope, uses, table)?;

            match &callee.return_type {
                Some(ret) => type_from_name(ret),
                None => Err(format!(
                    "'{}' returns nothing, so it cannot be used as a value",
                    name
                )),
            }
        }
    }
}

fn check_args(
    name: &str,
    params: &[Type],
    args: &[Expr],
    scope: &HashMap<String, Type>,
    uses: &[Type],
    table: &HashMap<&str, &Function>,
) -> Result<(), String> {
    if args.len() != params.len() {
        return Err(format!(
            "'{}' takes {} argument(s), got {}",
            name,
            params.len(),
            args.len()
        ));
    }
    for (index, (arg, expected)) in args.iter().zip(params.iter()).enumerate() {
        let found = type_of(arg, scope, uses, table)?;
        if found != *expected {
            return Err(format!(
                "argument {} of '{}': expected {:?}, found {:?}",
                index + 1,
                name,
                expected,
                found
            ));
        }
    }
    Ok(())
}