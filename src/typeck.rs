use std::collections::HashMap;

/// How each name in a function was made, so an assignment to one that can't be assigned says why.
type Kinds = HashMap<String, &'static str>;

use crate::parser::{Expr, Function, Record, Stmt, StmtKind};

#[derive(Debug, PartialEq, Clone, Copy)]
enum Type {
    Int,
    Bool,
    Text,
    Result(Payload),
    List(Payload),
    /// A program's record type, by its place in the program's list of records.
    Record(usize),
    Warden,
    File,
    Net,
    Clock,
    Random,
}

/// What a Result can hold when it is ok, and what a List or a record field can hold.
/// Keys are left out, so none of them can smuggle one.
#[derive(Debug, PartialEq, Clone, Copy)]
enum Payload {
    Int,
    Bool,
    Text,
}

impl Payload {
    fn of(ty: Type) -> Option<Payload> {
        match ty {
            Type::Int => Some(Payload::Int),
            Type::Bool => Some(Payload::Bool),
            Type::Text => Some(Payload::Text),
            _ => None,
        }
    }

    fn ty(self) -> Type {
        match self {
            Payload::Int => Type::Int,
            Payload::Bool => Type::Bool,
            Payload::Text => Type::Text,
        }
    }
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
        "Text" => Ok(Type::Text),
        "Warden" => Ok(Type::Warden),
        "File" => Ok(Type::File),
        "Net" => Ok(Type::Net),
        "Clock" => Ok(Type::Clock),
        "Random" => Ok(Type::Random),
        other => {
            let inner = |prefix: &str| other.strip_prefix(prefix).and_then(|rest| rest.strip_suffix(')'));
            let payload = |what: &str, inner: &str| {
                type_from_name(inner)
                    .ok()
                    .and_then(Payload::of)
                    .ok_or_else(|| format!("{} can hold Int, Bool or Text, not '{}'", what, inner))
            };
            if let Some(inside) = inner("Result(") {
                payload("Result", inside).map(Type::Result)
            } else if let Some(inside) = inner("List(") {
                payload("List", inside).map(Type::List)
            } else {
                Err(format!("unknown type '{}'", other))
            }
        }
    }
}

/// Every function and record in the program, by name.
struct Table<'a> {
    functions: HashMap<&'a str, &'a Function>,
    records: &'a [Record],
}

impl Table<'_> {
    fn record(&self, name: &str) -> Option<usize> {
        self.records.iter().position(|record| record.name == name)
    }

    /// A type name that may also be one of the program's records.
    fn ty(&self, name: &str) -> Result<Type, String> {
        self.record(name).map(Type::Record).map_or_else(|| type_from_name(name), Ok)
    }

    /// How codegen sees a type: records by name, everything else as it is written.
    fn name(&self, ty: Type) -> String {
        match ty {
            Type::Record(index) => self.records[index].name.clone(),
            other => format!("{:?}", other),
        }
    }
}

struct Builtin {
    needs: Option<Type>,
    params: Vec<Type>,
    returns: Option<Type>,
}

fn builtin(name: &str) -> Option<Builtin> {
    let key = |needs: Type, param: Type, returns: Type| Some(Builtin { needs: Some(needs), params: vec![param], returns: Some(returns) });
    match name {
        // print needs no key: its output goes only to the host.
        "print" => Some(Builtin { needs: None, params: vec![Type::Text], returns: None }),
        "len" => Some(Builtin { needs: None, params: vec![Type::Text], returns: Some(Type::Int) }),
        // Division the program can handle: a zero divisor or an overflow is an err, not a trap.
        "div" => Some(Builtin { needs: None, params: vec![Type::Int, Type::Int], returns: Some(Type::Result(Payload::Int)) }),
        // read(file, path): the host checks path against what the File key covers.
        "read" => Some(Builtin { needs: Some(Type::File), params: vec![Type::File, Type::Text], returns: Some(Type::Result(Payload::Text)) }),
        "fetch" => key(Type::Net, Type::Net, Type::Int),
        "now" => key(Type::Clock, Type::Clock, Type::Int),
        "roll" => key(Type::Random, Type::Random, Type::Int),
        "file_key" => key(Type::File, Type::Warden, Type::File),
        "net_key" => key(Type::Net, Type::Warden, Type::Net),
        "clock_key" => key(Type::Clock, Type::Warden, Type::Clock),
        "random_key" => key(Type::Random, Type::Warden, Type::Random),
        _ => None,
    }
}

/// On success, gives each function's parameter and local types by name (names are unique per function),
/// so codegen can pick wasm types and instructions.
pub fn check_program(functions: &[Function], records: &[Record]) -> Result<Vec<HashMap<String, String>>, String> {
    let reserved = |name: &str| builtin(name).is_some() || name == "ok" || name == "err";
    for (index, record) in records.iter().enumerate() {
        let at = |e: String| format!("line {}: {}", record.line, e);
        if reserved(&record.name) || type_from_name(&record.name).is_ok() || record.name == "Result" || record.name == "List" {
            return Err(at(format!("'{}' is a built-in name and cannot be a record", record.name)));
        }
        if records[..index].iter().any(|other| other.name == record.name) || functions.iter().any(|f| f.name == record.name) {
            return Err(at(format!("'{}' is defined twice", record.name)));
        }
        for (place, field) in record.fields.iter().enumerate() {
            if record.fields[..place].iter().any(|other| other.name == field.name) {
                return Err(at(format!("record '{}' has field '{}' twice", record.name, field.name)));
            }
            // Same rule as List and Result, so a record can never carry a key or the Warden.
            if type_from_name(&field.ty).ok().and_then(Payload::of).is_none() {
                return Err(at(format!("a record field can hold Int, Bool or Text, not '{}'", field.ty)));
            }
        }
    }
    let mut table = Table { functions: HashMap::new(), records };
    for function in functions {
        if reserved(&function.name) {
            return Err(format!(
                "line {}: '{}' is a built-in name and cannot be redefined",
                function.line, function.name
            ));
        }
        if table.functions.insert(function.name.as_str(), function).is_some() {
            return Err(format!("line {}: function '{}' is defined twice", function.line, function.name));
        }
    }

    functions.iter().map(|function| check_function(function, &table)).collect()
}

/// What a host may pass to and get back from an `export fn` other than main: plain values it can
/// copy in and out (Int, Bool, Text, a List, a record), and as parameters the keys the host issues
/// itself for the call. The host never takes a key from its caller, so none can be forged; it never
/// gets one back, and only main ever has the Warden.
fn check_export(function: &Function, table: &Table) -> Result<(), String> {
    let plain = |ty: Type| matches!(ty, Type::Int | Type::Bool | Type::Text | Type::List(_) | Type::Record(_));
    for param in &function.params {
        let ty = table.ty(&param.ty)?;
        if ty == Type::Warden {
            return Err(format!(
                "exported function '{}' may not receive a Warden: only main gets one (take the key it needs instead, like 'file: File')",
                function.name
            ));
        }
        if !plain(ty) && !ty.is_key() {
            return Err(format!(
                "exported function '{}' takes '{}: {}', but an export's parameters can be Int, Bool, Text, a List, a record or a key",
                function.name, param.name, param.ty
            ));
        }
    }
    match &function.return_type {
        Some(name) if !plain(table.ty(name)?) => Err(format!(
            "exported function '{}' returns {}, but an export can return only Int, Bool, Text, a List or a record (return the ok value, or Text saying what went wrong)",
            function.name, name
        )),
        _ => Ok(()),
    }
}

fn check_function(function: &Function, table: &Table) -> Result<HashMap<String, String>, String> {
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

    if function.exported && function.name != "main" {
        check_export(function, table).map_err(at)?;
    }

    let mut scope: HashMap<String, Type> = HashMap::new();
    let mut kinds = Kinds::new();
    for param in &function.params {
        kinds.insert(param.name.clone(), "a parameter");
        let ty = table.ty(&param.ty).map_err(at)?;
        if ty == Type::Warden && function.name != "main" {
            return Err(at(format!(
                "only 'main' may receive a Warden, but '{}' does",
                function.name
            )));
        }
        // The host fills main's parameters itself: the Warden, and the values after `--` on the command line.
        if function.name == "main" && ty != Type::Warden && ty != Type::List(Payload::Text) {
            return Err(at(format!(
                "main's parameters can only be 'warden: Warden' and 'args: List(Text)' (the command-line values after --), but '{}' is {}",
                param.name, param.ty
            )));
        }
        if scope.insert(param.name.clone(), ty).is_some() {
            return Err(at(format!("duplicate parameter '{}'", param.name)));
        }
    }

    let return_type = match &function.return_type {
        Some(name) => Some(table.ty(name).map_err(at)?),
        None => None,
    };
    // A returned Warden would reach a caller other than main: the Warden only ever lives in main.
    if return_type == Some(Type::Warden) {
        return Err(at(format!("'{}' may not return a Warden", function.name)));
    }

    let mut declared = scope.clone();
    let always_returns = check_block(&function.body, return_type, scope.clone(), &mut declared, &mut kinds, false, &uses, table)?;
    if return_type.is_some() && !always_returns {
        return Err(at(format!(
            "function '{}' declares a return type but not every path returns: end it with a return",
            function.name
        )));
    }

    Ok(declared.into_iter().map(|(name, ty)| (name, table.name(ty))).collect())
}

/// Checks a block and reports whether every path through it returns.
/// `scope` is what this block can see (a `let` inside an if branch ends with the branch);
/// `declared` is every name in the function with its type, since wasm locals are function-wide and can't repeat;
/// `kinds` says how each was made. `in_loop` is whether a `break` here has a loop to leave.
#[allow(clippy::too_many_arguments)]
fn check_block(
    body: &[Stmt],
    return_type: Option<Type>,
    mut scope: HashMap<String, Type>,
    declared: &mut HashMap<String, Type>,
    kinds: &mut Kinds,
    in_loop: bool,
    uses: &[Type],
    table: &Table,
) -> Result<bool, String> {
    let mut always_returns = false;
    for stmt in body {
        let at = |e: String| format!("line {}: {}", stmt.line, e);
        match &stmt.kind {
            StmtKind::Let { name, ty, value } => {
                // Checked before the name is added, so `let a = a` is a use before declaration.
                let expected = ty.as_deref().map(|name| table.ty(name)).transpose().map_err(at)?;
                let found = type_with(value, expected, &scope, uses, table).map_err(at)?;
                if let Some(expected) = expected {
                    if expected != found {
                        return Err(at(format!(
                            "let '{}': expected {:?}, found {:?}",
                            name, expected, found
                        )));
                    }
                }
                if declared.insert(name.clone(), found).is_some() {
                    return Err(at(format!("'{}' is already declared", name)));
                }
                kinds.insert(name.clone(), "let");
                scope.insert(name.clone(), found);
            }
            StmtKind::Assign { name, value } => {
                let Some(&ty) = scope.get(name) else {
                    return Err(at(format!("unknown name '{name}': declare it first with let {name} = ..., then assign with {name} = ...")));
                };
                // Checked before anything else: a variable holding a key keeps that one key for good.
                if ty.is_key() || ty == Type::Warden {
                    return Err(at(format!(
                        "'{name}' holds a {ty:?} key, and a key can never be reassigned: make a new let for the other key instead"
                    )));
                }
                let kind = kinds.get(name).copied().unwrap_or("let");
                if kind != "let" {
                    return Err(at(format!(
                        "'{name}' is {kind}, which cannot be assigned: only a name made with let can; copy it first with let new_{name} = {name}"
                    )));
                }
                let found = type_with(value, Some(ty), &scope, uses, table).map_err(at)?;
                if found != ty {
                    return Err(at(format!("'{name}' was declared {ty:?}, so {name} = ... needs {ty:?}, found {found:?}")));
                }
            }
            StmtKind::Break => {
                if !in_loop {
                    return Err(at("break is only allowed inside a for loop".to_string()));
                }
            }
            StmtKind::Return(expr) => {
                let found = type_with(expr, return_type, &scope, uses, table).map_err(at)?;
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
                    return Err(at(format!("if condition must be Bool, found {:?} (compare it, e.g. x > 0)", found)));
                }
                let then_returns = check_block(then_body, return_type, scope.clone(), declared, kinds, in_loop, uses, table)?;
                let else_returns = check_block(else_body, return_type, scope.clone(), declared, kinds, in_loop, uses, table)?;
                if then_returns && else_returns {
                    always_returns = true;
                }
            }
            StmtKind::Match { value, ok_name, ok_body, err_name, err_body } => {
                let payload = match type_of(value, &scope, uses, table).map_err(at)? {
                    Type::Result(payload) => payload.ty(),
                    other => return Err(at(format!("match needs a Result, found {:?}", other))),
                };
                // Each arm's name is visible only in that arm, but still unique in the function.
                let mut arm = |name: &String, ty: Type, body: &[Stmt]| -> Result<bool, String> {
                    if declared.insert(name.clone(), ty).is_some() {
                        return Err(at(format!("'{}' is already declared", name)));
                    }
                    kinds.insert(name.clone(), "a match arm's name");
                    let mut arm_scope = scope.clone();
                    arm_scope.insert(name.clone(), ty);
                    check_block(body, return_type, arm_scope, declared, kinds, in_loop, uses, table)
                };
                let ok_returns = arm(ok_name, payload, ok_body)?;
                let err_returns = arm(err_name, Type::Text, err_body)?;
                if ok_returns && err_returns {
                    always_returns = true;
                }
            }
            StmtKind::For { var, start, end, body } => {
                for bound in [start, end] {
                    let found = type_of(bound, &scope, uses, table).map_err(at)?;
                    if found != Type::Int {
                        return Err(at(format!("range bounds must be Int, found {:?}", found)));
                    }
                }
                // Like a match arm's name: visible only in the body, but unique in the function.
                if declared.insert(var.clone(), Type::Int).is_some() {
                    return Err(at(format!("'{}' is already declared", var)));
                }
                // Codegen counts on the pass count being fixed at entry, so the counter is never assigned.
                kinds.insert(var.clone(), "a loop counter");
                let mut loop_scope = scope.clone();
                loop_scope.insert(var.clone(), Type::Int);
                // The body may run zero times, so a return inside it never covers every path.
                check_block(body, return_type, loop_scope, declared, kinds, true, uses, table)?;
            }
            StmtKind::Expr(expr) => match expr {
                Expr::Call { name, args } => {
                    call_type(name, args, &scope, uses, table).map_err(at)?;
                }
                _ => return Err(at("only a call can stand on its own line: keep a value with let, or return it".to_string())),
            },
        }
    }
    Ok(always_returns)
}

fn type_of(
    expr: &Expr,
    scope: &HashMap<String, Type>,
    uses: &[Type],
    table: &Table,
) -> Result<Type, String> {
    match expr {
        Expr::Int(_) => Ok(Type::Int),
        Expr::Bool(_) => Ok(Type::Bool),
        Expr::Str(_) => Ok(Type::Text),
        Expr::Compare { op, left, right } => {
            let left_type = type_of(left, scope, uses, table)?;
            let right_type = type_of(right, scope, uses, table)?;
            let text_eq = left_type == Type::Text && right_type == Type::Text && (op == "==" || op == "!=");
            if !text_eq && (left_type != Type::Int || right_type != Type::Int) {
                return Err(format!("operator '{}' needs Int operands, found {:?} and {:?} (Text compares only with == and !=)", op, left_type, right_type));
            }
            Ok(Type::Bool)
        }
        Expr::Logic { op, left, right } => {
            let left_type = type_of(left, scope, uses, table)?;
            let right_type = type_of(right, scope, uses, table)?;
            if left_type != Type::Bool || right_type != Type::Bool {
                return Err(format!("operator '{}' needs Bool operands, found {:?} and {:?} (compare them, e.g. x > 0)", op, left_type, right_type));
            }
            Ok(Type::Bool)
        }
        Expr::Not(value) => match type_of(value, scope, uses, table)? {
            Type::Bool => Ok(Type::Bool),
            other => Err(format!("operator 'not' needs a Bool, found {:?} (compare it, e.g. x == 0)", other)),
        },
        Expr::Var(name) => scope
            .get(name)
            .copied()
            .ok_or_else(|| format!("unknown name '{}': declare it with let, or take it as a parameter", name)),
        Expr::Binary { op, left, right } => {
            let left_type = type_of(left, scope, uses, table)?;
            let right_type = type_of(right, scope, uses, table)?;
            if *op == '+' && left_type == Type::Text && right_type == Type::Text {
                return Ok(Type::Text);
            }
            if left_type != Type::Int || right_type != Type::Int {
                return Err(format!("operator '{}' needs Int operands, found {:?} and {:?} (only + joins two Text values)", op, left_type, right_type));
            }
            Ok(Type::Int)
        }
        Expr::Call { name, args } => call_type(name, args, scope, uses, table)?
            .ok_or_else(|| format!("'{}' returns nothing, so it cannot be used as a value", name)),
        Expr::List(items) => {
            let first = match items.first() {
                Some(item) => type_of(item, scope, uses, table)?,
                None => return Err("an empty list [] needs a known type: return it, give the let a type, or pass it as an argument".to_string()),
            };
            let payload = Payload::of(first).ok_or_else(|| format!("a List can hold Int, Bool or Text, not {:?}", first))?;
            for item in &items[1..] {
                let found = type_of(item, scope, uses, table)?;
                if found != first {
                    return Err(format!("list items must all be {:?}, found {:?}", first, found));
                }
            }
            Ok(Type::List(payload))
        }
        Expr::Index { list, index } => {
            let payload = match type_of(list, scope, uses, table)? {
                Type::List(payload) => payload,
                other => return Err(format!("only a List can be indexed, found {:?}", other)),
            };
            let found = type_of(index, scope, uses, table)?;
            if found != Type::Int {
                return Err(format!("a list index must be Int, found {:?}", found));
            }
            Ok(payload.ty())
        }
        Expr::Field { value, field } => match type_of(value, scope, uses, table)? {
            Type::Record(index) => {
                let record = &table.records[index];
                match record.fields.iter().find(|f| &f.name == field) {
                    Some(found) => table.ty(&found.ty),
                    None => Err(format!("record '{}' has no field '{}'", record.name, field)),
                }
            }
            other => Err(format!("only a record has fields, found {:?}", other)),
        },
    }
}

/// Like `type_of`, but `err(..)` takes its Result type from what is expected here.
fn type_with(
    expr: &Expr,
    expected: Option<Type>,
    scope: &HashMap<String, Type>,
    uses: &[Type],
    table: &Table,
) -> Result<Type, String> {
    match (expr, expected) {
        (Expr::Call { name, args }, Some(result @ Type::Result(_))) if name == "err" => {
            check_args(name, &[Type::Text], args, scope, uses, table)?;
            Ok(result)
        }
        (Expr::List(items), Some(list @ Type::List(_))) if items.is_empty() => Ok(list),
        _ => type_of(expr, scope, uses, table),
    }
}

/// The type a call returns, or None for one that returns nothing.
fn call_type(
    name: &str,
    args: &[Expr],
    scope: &HashMap<String, Type>,
    uses: &[Type],
    table: &Table,
) -> Result<Option<Type>, String> {
    if name == "ok" {
        if args.len() != 1 {
            return Err(format!("'ok' takes 1 argument(s), got {}", args.len()));
        }
        let found = type_of(&args[0], scope, uses, table)?;
        return match Payload::of(found) {
            Some(payload) => Ok(Some(Type::Result(payload))),
            None => Err(format!("ok(...) can hold Int, Bool or Text, not {:?}", found)),
        };
    }
    if name == "err" {
        return Err("err(...) needs a known Result type: return it, give the let a type, or pass it as an argument".to_string());
    }
    if name == "len" {
        if args.len() != 1 {
            return Err(format!("'len' takes 1 argument(s), got {}", args.len()));
        }
        return match type_of(&args[0], scope, uses, table)? {
            Type::Text | Type::List(_) => Ok(Some(Type::Int)),
            other => Err(format!("argument 1 of 'len': expected Text or a List, found {:?}", other)),
        };
    }
    if let Some(call) = builtin(name) {
        if let Some(needs) = call.needs.filter(|needs| !uses.contains(needs)) {
            return Err(format!(
                "'{}' needs the {:?} key, which this function does not list in uses (add uses {:?} after its return type)",
                name, needs, needs
            ));
        }
        check_args(name, &call.params, args, scope, uses, table)?;
        return Ok(call.returns);
    }

    if let Some(index) = table.record(name) {
        let mut field_types = Vec::new();
        for field in &table.records[index].fields {
            field_types.push(table.ty(&field.ty)?);
        }
        check_args(name, &field_types, args, scope, uses, table)?;
        return Ok(Some(Type::Record(index)));
    }

    let callee = match table.functions.get(name) {
        Some(callee) => *callee,
        None => return Err(format!("unknown function '{}': no fn by that name in this file", name)),
    };

    for key_name in &callee.uses {
        let key = type_from_name(key_name)?;
        if !key.is_key() {
            return Err(format!("'{}' in uses is not a key type", key_name));
        }
        if !uses.contains(&key) {
            return Err(format!(
                "'{}' needs the {:?} key, which this function does not list in uses (add uses {:?} after its return type)",
                name, key, key
            ));
        }
    }

    let mut param_types = Vec::new();
    for param in &callee.params {
        param_types.push(table.ty(&param.ty)?);
    }
    check_args(name, &param_types, args, scope, uses, table)?;

    callee.return_type.as_deref().map(|name| table.ty(name)).transpose()
}

fn check_args(
    name: &str,
    params: &[Type],
    args: &[Expr],
    scope: &HashMap<String, Type>,
    uses: &[Type],
    table: &Table,
) -> Result<(), String> {
    if args.len() != params.len() {
        // The one signature that changed: say what to write.
        let hint = if name == "read" { " (write read(file, \"path/to/file\"): the path must be one the host allows)" } else { "" };
        return Err(format!(
            "'{}' takes {} argument(s), got {}{}",
            name,
            params.len(),
            args.len(),
            hint
        ));
    }
    for (index, (arg, expected)) in args.iter().zip(params.iter()).enumerate() {
        let found = type_with(arg, Some(*expected), scope, uses, table)?;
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