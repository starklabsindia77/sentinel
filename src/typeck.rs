use std::collections::HashMap;

/// How each name in a function was made, so an assignment to one that can't be assigned says why.
type Kinds = HashMap<String, &'static str>;

use crate::parser::{Expr, Function, Record, Stmt, StmtKind};

#[derive(PartialEq, Clone, Copy)]
enum Type<'a> {
    Int,
    Bool,
    Text,
    Result(Payload<'a>),
    List(Item<'a>),
    /// A program's record type, by name.
    Record(&'a str),
    Warden,
    File,
    Net,
    Clock,
    Random,
}

/// What a List can hold. Keys are left out here and in `Payload`, and a record field holds only a
/// `Payload` too, so no List, Result or record can smuggle one, however deep the data goes.
#[derive(PartialEq, Clone, Copy)]
enum Item<'a> {
    Int,
    Bool,
    Text,
    Record(&'a str),
}

/// What a Result can hold when it is ok, and what a record field can hold.
#[derive(PartialEq, Clone, Copy)]
enum Payload<'a> {
    Item(Item<'a>),
    List(Item<'a>),
}

/// Types print as they are written in a program, in messages and for codegen.
impl std::fmt::Debug for Type<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Type::Int => f.write_str("Int"),
            Type::Bool => f.write_str("Bool"),
            Type::Text => f.write_str("Text"),
            Type::Result(payload) => write!(f, "Result({:?})", payload.ty()),
            Type::List(item) => write!(f, "List({:?})", item.ty()),
            Type::Record(name) => f.write_str(name),
            Type::Warden => f.write_str("Warden"),
            Type::File => f.write_str("File"),
            Type::Net => f.write_str("Net"),
            Type::Clock => f.write_str("Clock"),
            Type::Random => f.write_str("Random"),
        }
    }
}

impl<'a> Item<'a> {
    fn of(ty: Type<'a>) -> Option<Self> {
        match ty {
            Type::Int => Some(Item::Int),
            Type::Bool => Some(Item::Bool),
            Type::Text => Some(Item::Text),
            Type::Record(name) => Some(Item::Record(name)),
            _ => None,
        }
    }

    fn ty(self) -> Type<'a> {
        match self {
            Item::Int => Type::Int,
            Item::Bool => Type::Bool,
            Item::Text => Type::Text,
            Item::Record(name) => Type::Record(name),
        }
    }
}

impl<'a> Payload<'a> {
    fn of(ty: Type<'a>) -> Option<Self> {
        match ty {
            Type::List(item) => Some(Payload::List(item)),
            other => Item::of(other).map(Payload::Item),
        }
    }

    fn ty(self) -> Type<'a> {
        match self {
            Payload::Item(item) => item.ty(),
            Payload::List(item) => Type::List(item),
        }
    }
}

impl Type<'_> {
    fn is_key(self) -> bool {
        matches!(self, Type::File | Type::Net | Type::Clock | Type::Random)
    }
}

const LIST_HOLDS: &str = "can hold Int, Bool, Text or a record";
const HOLDS: &str = "can hold Int, Bool, Text, a record or a List";

/// The type written `name`, which may be or hold one of `records`.
fn type_named<'a>(name: &str, records: &'a [Record]) -> Result<Type<'a>, String> {
    if let Some(record) = records.iter().find(|record| record.name == name) {
        return Ok(Type::Record(&record.name));
    }
    let inside = |prefix: &str| name.strip_prefix(prefix).and_then(|rest| rest.strip_suffix(')'));
    match name {
        "Int" => Ok(Type::Int),
        "Bool" => Ok(Type::Bool),
        "Text" => Ok(Type::Text),
        "Warden" => Ok(Type::Warden),
        "File" => Ok(Type::File),
        "Net" => Ok(Type::Net),
        "Clock" => Ok(Type::Clock),
        "Random" => Ok(Type::Random),
        _ => {
            if let Some(inner) = inside("Result(") {
                let payload = type_named(inner, records).ok().and_then(Payload::of);
                payload.map(Type::Result).ok_or_else(|| format!("Result {HOLDS}, not '{inner}'"))
            } else if let Some(inner) = inside("List(") {
                let item = type_named(inner, records).ok().and_then(Item::of);
                item.map(Type::List).ok_or_else(|| format!("List {LIST_HOLDS}, not '{inner}'{}", wrap_hint(inner)))
            } else {
                Err(format!("unknown type '{name}'"))
            }
        }
    }
}

fn wrap_hint(inner: &str) -> &'static str {
    if inner.starts_with("List(") { " (put the inner List in a record)" } else { "" }
}

/// A built-in type, never one of the program's records.
fn type_from_name(name: &str) -> Result<Type<'static>, String> {
    type_named(name, &[])
}

/// How many records may sit inside each other. With no record inside itself, this bounds how deep
/// any value goes, so the host can copy one in or out without running out of stack.
const MAX_RECORD_DEPTH: usize = 32;

/// Every function and record in the program, by name.
struct Table<'a> {
    functions: HashMap<&'a str, &'a Function>,
    records: &'a [Record],
}

impl<'a> Table<'a> {
    fn record(&self, name: &str) -> Option<&'a Record> {
        self.records.iter().find(|record| record.name == name)
    }

    fn ty(&self, name: &str) -> Result<Type<'a>, String> {
        type_named(name, self.records)
    }
}

struct Builtin {
    needs: Option<Type<'static>>,
    params: Vec<Type<'static>>,
    returns: Option<Type<'static>>,
}

fn builtin(name: &str) -> Option<Builtin> {
    let key = |needs: Type<'static>, param: Type<'static>, returns: Type<'static>| Some(Builtin { needs: Some(needs), params: vec![param], returns: Some(returns) });
    match name {
        // print needs no key: its output goes only to the host.
        "print" => Some(Builtin { needs: None, params: vec![Type::Text], returns: None }),
        "len" => Some(Builtin { needs: None, params: vec![Type::Text], returns: Some(Type::Int) }),
        // Division the program can handle: a zero divisor or an overflow is an err, not a trap.
        "div" => Some(Builtin { needs: None, params: vec![Type::Int, Type::Int], returns: Some(Type::Result(Payload::Item(Item::Int))) }),
        // read(file, path): the host checks path against what the File key covers.
        "read" => Some(Builtin { needs: Some(Type::File), params: vec![Type::File, Type::Text], returns: Some(Type::Result(Payload::Item(Item::Text))) }),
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
    let mut depths: Vec<usize> = Vec::new();
    for (index, record) in records.iter().enumerate() {
        let at = |e: String| format!("line {}: {}", record.line, e);
        if reserved(&record.name) || type_from_name(&record.name).is_ok() || record.name == "Result" || record.name == "List" {
            return Err(at(format!("'{}' is a built-in name and cannot be a record", record.name)));
        }
        if records[..index].iter().any(|other| other.name == record.name) || functions.iter().any(|f| f.name == record.name) {
            return Err(at(format!("'{}' is defined twice", record.name)));
        }
        let mut depth = 1;
        for (place, field) in record.fields.iter().enumerate() {
            if record.fields[..place].iter().any(|other| other.name == field.name) {
                return Err(at(format!("record '{}' has field '{}' twice", record.name, field.name)));
            }
            // Only records above this one can be fields, so none can hold itself, even through others.
            let inner = field.ty.strip_prefix("List(").and_then(|rest| rest.strip_suffix(')')).unwrap_or(&field.ty);
            if inner == record.name {
                return Err(at(format!("record '{}' cannot contain itself", record.name)));
            }
            if records[index..].iter().any(|later| later.name == inner) {
                return Err(at(format!("record '{}' uses '{inner}', which must be declared above it", record.name)));
            }
            // Same rule as Result, so a record can never carry a key or the Warden.
            if type_named(&field.ty, &records[..index]).ok().and_then(Payload::of).is_none() {
                let hint = field.ty.strip_prefix("List(").map_or("", wrap_hint);
                return Err(at(format!("a record field {HOLDS}, not '{}'{hint}", field.ty)));
            }
            if let Some(above) = records[..index].iter().position(|above| above.name == inner) {
                depth = depth.max(depths[above] + 1);
            }
        }
        if depth > MAX_RECORD_DEPTH {
            return Err(at(format!("record '{}' nests records more than {MAX_RECORD_DEPTH} deep", record.name)));
        }
        depths.push(depth);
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
        if function.name == "main" && ty != Type::Warden && ty != Type::List(Item::Text) {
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

    Ok(declared.into_iter().map(|(name, ty)| (name, format!("{ty:?}"))).collect())
}

/// Checks a block and reports whether every path through it returns.
/// `scope` is what this block can see (a `let` inside an if branch ends with the branch);
/// `declared` is every name in the function with its type, since wasm locals are function-wide and can't repeat;
/// `kinds` says how each was made. `in_loop` is whether a `break` here has a loop to leave.
#[allow(clippy::too_many_arguments)]
fn check_block<'a>(
    body: &[Stmt],
    return_type: Option<Type<'a>>,
    mut scope: HashMap<String, Type<'a>>,
    declared: &mut HashMap<String, Type<'a>>,
    kinds: &mut Kinds,
    in_loop: bool,
    uses: &[Type<'a>],
    table: &Table<'a>,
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
                let mut arm = |name: &String, ty: Type<'a>, body: &[Stmt]| -> Result<bool, String> {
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

fn type_of<'a>(
    expr: &Expr,
    scope: &HashMap<String, Type<'a>>,
    uses: &[Type<'a>],
    table: &Table<'a>,
) -> Result<Type<'a>, String> {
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
            let item_type = Item::of(first).ok_or_else(|| format!("a List {LIST_HOLDS}, not {first:?}{}", wrap_hint(&format!("{first:?}"))))?;
            for item in &items[1..] {
                let found = type_of(item, scope, uses, table)?;
                if found != first {
                    return Err(format!("list items must all be {:?}, found {:?}", first, found));
                }
            }
            Ok(Type::List(item_type))
        }
        Expr::Index { list, index } => {
            let item = match type_of(list, scope, uses, table)? {
                Type::List(item) => item,
                other => return Err(format!("only a List can be indexed, found {:?}", other)),
            };
            let found = type_of(index, scope, uses, table)?;
            if found != Type::Int {
                return Err(format!("a list index must be Int, found {:?}", found));
            }
            Ok(item.ty())
        }
        Expr::Field { value, field } => match type_of(value, scope, uses, table)? {
            Type::Record(name) => match table.record(name).and_then(|r| r.fields.iter().find(|f| &f.name == field)) {
                Some(found) => table.ty(&found.ty),
                None => Err(format!("record '{name}' has no field '{field}'")),
            },
            other => Err(format!("only a record has fields, found {:?}", other)),
        },
    }
}

/// Like `type_of`, but `err(..)`, `[]` and `ok([])` take their type from what is expected here.
fn type_with<'a>(
    expr: &Expr,
    expected: Option<Type<'a>>,
    scope: &HashMap<String, Type<'a>>,
    uses: &[Type<'a>],
    table: &Table<'a>,
) -> Result<Type<'a>, String> {
    match (expr, expected) {
        (Expr::Call { name, args }, Some(result @ Type::Result(_))) if name == "err" => {
            check_args(name, &[Type::Text], args, scope, uses, table)?;
            Ok(result)
        }
        (Expr::Call { name, args }, Some(Type::Result(payload))) if name == "ok" && args.len() == 1 => {
            ok_type(type_with(&args[0], Some(payload.ty()), scope, uses, table)?)
        }
        (Expr::List(items), Some(list @ Type::List(_))) if items.is_empty() => Ok(list),
        _ => type_of(expr, scope, uses, table),
    }
}

/// The type of `ok(value)`.
fn ok_type(value: Type) -> Result<Type, String> {
    Payload::of(value).map(Type::Result).ok_or_else(|| format!("ok(...) {HOLDS}, not {value:?}"))
}

/// The type a call returns, or None for one that returns nothing.
fn call_type<'a>(
    name: &str,
    args: &[Expr],
    scope: &HashMap<String, Type<'a>>,
    uses: &[Type<'a>],
    table: &Table<'a>,
) -> Result<Option<Type<'a>>, String> {
    if name == "ok" {
        if args.len() != 1 {
            return Err(format!("'ok' takes 1 argument(s), got {}", args.len()));
        }
        return ok_type(type_of(&args[0], scope, uses, table)?).map(Some);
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

    if let Some(record) = table.record(name) {
        let mut field_types = Vec::new();
        for field in &record.fields {
            field_types.push(table.ty(&field.ty)?);
        }
        check_args(name, &field_types, args, scope, uses, table)?;
        return Ok(Some(Type::Record(&record.name)));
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

fn check_args<'a>(
    name: &str,
    params: &[Type<'a>],
    args: &[Expr],
    scope: &HashMap<String, Type<'a>>,
    uses: &[Type<'a>],
    table: &Table<'a>,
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