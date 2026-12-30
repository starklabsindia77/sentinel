//! Embedding: compile a program once, then call `main` or any `export fn` with plain values, each
//! call in a fresh store. Language hosts (the Python package) wrap this, so what may cross into a
//! program, and which keys it gets, is checked here and in `host.rs` only.

use wasmtime::{Engine, Instance, Module, Store, Val};

use crate::host::Host;

/// A value a host passes to an export or gets back from one. Keys are never values: the host
/// issues an export's key parameters itself (see `Program::call`).
#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    Int(i64),
    Bool(bool),
    Text(String),
    List(Vec<Value>),
    /// A record's fields by name, in any order.
    Record(Vec<(String, Value)>),
}

impl Value {
    fn kind(&self) -> &'static str {
        match self {
            Value::Int(_) => "Int",
            Value::Bool(_) => "Bool",
            Value::Text(_) => "Text",
            Value::List(_) => "a List",
            Value::Record(_) => "a record",
        }
    }
}

/// A program that did not compile; `line` is where, when the compiler knows.
#[derive(Debug, Clone, PartialEq)]
pub struct CompileError {
    pub line: Option<usize>,
    pub message: String,
}

impl CompileError {
    /// Splits the compiler's `line N: message` form.
    fn from(error: String) -> CompileError {
        let line = error.strip_prefix("line ").and_then(|rest| rest.split_once(": "));
        match line.and_then(|(n, message)| Some((n.parse().ok()?, message))) {
            Some((n, message)) => CompileError { line: Some(n), message: message.to_string() },
            None => CompileError { line: None, message: error },
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum CallError {
    /// Nothing ran: the function is not exported, or the arguments don't fit its parameters.
    Refused(String),
    /// The program started and stopped: a trap, a limit, or a key the host does not grant.
    Runtime(String),
}

/// A function a host may call, with its parameters and return type as written.
#[derive(Debug, Clone)]
pub struct Export {
    pub name: String,
    pub params: Vec<(String, String)>,
    pub returns: Option<String>,
}

/// What a call gave back, and what the program printed.
#[derive(Debug, Clone, PartialEq)]
pub struct Outcome {
    pub value: Option<Value>,
    pub output: String,
}

pub struct Program {
    engine: Engine,
    module: Module,
    exports: Vec<Export>,
    /// Each record's name and its fields' names and types, in order.
    records: Vec<(String, Vec<(String, String)>)>,
}

fn is_key(ty: &str) -> bool {
    matches!(ty, "File" | "Net" | "Clock" | "Random")
}

impl Program {
    /// Compiles `source`. Only `main` and the functions marked `export fn` can be called.
    pub fn compile(source: &str) -> Result<Program, CompileError> {
        crate::on_own_stack(|| Program::compile_here(source)).map_err(CompileError::from)?
    }

    fn compile_here(source: &str) -> Result<Program, CompileError> {
        let (functions, records, locals) = crate::check(source).map_err(CompileError::from)?;
        let exports: Vec<Export> = functions
            .iter()
            .filter(|f| f.exported || f.name == "main")
            .map(|f| Export {
                name: f.name.clone(),
                params: f.params.iter().map(|p| (p.name.clone(), p.ty.clone())).collect(),
                returns: f.return_type.clone(),
            })
            .collect();
        if exports.is_empty() {
            return Err(CompileError::from("nothing to call: write main, or mark a function 'export fn'".to_string()));
        }
        let wat = crate::codegen::module_to_wat(&functions, &records, &locals, "main").map_err(|e| CompileError::from(format!("codegen: {e}")))?;
        let (engine, module) = crate::load(&wat).map_err(CompileError::from)?;
        let records = records.iter().map(|r| (r.name.clone(), r.fields.iter().map(|f| (f.name.clone(), f.ty.clone())).collect())).collect();
        Ok(Program { engine, module, exports, records })
    }

    pub fn exports(&self) -> &[Export] {
        &self.exports
    }

    /// Calls `name` with `args`, one per parameter that is not a key, in a fresh store from `host`.
    /// The host fills every key parameter with a handle it issues for this call (or refuses, as
    /// `file_key` would), and main's Warden and `args` as `sentinel run` does.
    pub fn call(&self, name: &str, host: Host, args: &[Value]) -> Result<Outcome, CallError> {
        crate::on_own_stack(|| self.call_here(name, host, args)).map_err(CallError::Runtime)?
    }

    fn call_here(&self, name: &str, host: Host, args: &[Value]) -> Result<Outcome, CallError> {
        let Some(export) = self.exports.iter().find(|e| e.name == name) else {
            let names: Vec<_> = self.exports.iter().map(|e| e.name.as_str()).collect();
            return Err(CallError::Refused(format!("'{name}' is not exported (callable: {}); mark it 'export fn' to call it", names.join(", "))));
        };
        let main = name == "main";
        let given: Vec<_> = export.params.iter().filter(|(_, ty)| !main && !is_key(ty)).collect();
        if args.len() != given.len() {
            let wanted: Vec<_> = given.iter().map(|(n, ty)| format!("{n}: {ty}")).collect();
            let how = if main { " (main's Warden and command-line values come from the host)" } else { " (keys are not arguments: the host issues them)" };
            return Err(CallError::Refused(format!("'{name}' takes {} argument(s) ({}), not {}{how}", given.len(), wanted.join(", "), args.len())));
        }
        let max_result = host.max_memory;
        let (mut store, instance) = crate::instantiate(&self.engine, &self.module, host).map_err(CallError::Runtime)?;
        let mut params = Vec::new();
        let mut args = args.iter();
        // main's parameters never reach wasm: the module sets the Warden and fetches `args` itself.
        for (param, ty) in export.params.iter().filter(|_| !main) {
            if is_key(ty) {
                params.push(Val::I32(-1)); // granted below, once every value fits
                continue;
            }
            let value = args.next().expect("counted above");
            let cell = self.cell(&mut store, &instance, ty, value).map_err(|e| match e {
                CallError::Refused(e) => CallError::Refused(format!("argument '{param}' of '{name}': {e}")),
                runtime => runtime,
            })?;
            params.push(if ty == "Int" { Val::I64(cell as i64) } else { Val::I32(cell as u32 as i32) });
        }
        for (slot, (_, ty)) in params.iter_mut().zip(export.params.iter().filter(|_| !main)) {
            if is_key(ty) {
                *slot = Val::I32(store.data_mut().grant_for_export(ty).map_err(|e| CallError::Runtime(format!("runtime: {e}")))?);
            }
        }
        let result = crate::invoke(&mut store, &instance, name, &params).map_err(CallError::Runtime)?;
        let value = match (&export.returns, result) {
            (Some(ty), Some(raw)) => {
                let raw = raw.i64().map(|n| n as u64).or_else(|| raw.i32().map(|n| n as u32 as u64)).unwrap_or(0);
                let memory = instance.get_memory(&mut store, "rt.memory").ok_or_else(|| CallError::Runtime("runtime: module exports no memory".into()))?;
                Some(self.read(memory.data(&store), ty, raw, &mut { max_result })?)
            }
            _ => None,
        };
        Ok(Outcome { value, output: store.into_data().out })
    }

    /// Writes `value` as a parameter or a List or record cell of type `ty`: an Int or Bool as
    /// itself, anything else as a pointer into fresh memory from the module's own allocator.
    fn cell(&self, store: &mut Store<Host>, instance: &Instance, ty: &str, value: &Value) -> Result<u64, CallError> {
        let wrong = || CallError::Refused(format!("expected {ty}, got {}", value.kind()));
        match (ty, value) {
            ("Int", Value::Int(n)) => Ok(*n as u64),
            ("Bool", Value::Bool(b)) => Ok(u64::from(*b)),
            ("Text", Value::Text(text)) => put(store, instance, &[&len(text.len())?.to_le_bytes()[..], text.as_bytes()].concat()),
            (list, Value::List(items)) if list.starts_with("List(") => {
                let inner = &list[5..list.len() - 1];
                let mut bytes = len(items.len())?.to_le_bytes().to_vec();
                for item in items {
                    bytes.extend(self.cell(store, instance, inner, item)?.to_le_bytes());
                }
                put(store, instance, &bytes)
            }
            (record, Value::Record(given)) => {
                let (_, fields) = self.records.iter().find(|(name, _)| name == record).ok_or_else(wrong)?;
                let names = |list: Vec<&String>| list.iter().map(|n| n.as_str()).collect::<Vec<_>>().join(", ");
                let mismatch = || CallError::Refused(format!(
                    "record {record} has fields {}, got {}",
                    names(fields.iter().map(|f| &f.0).collect()),
                    names(given.iter().map(|g| &g.0).collect())
                ));
                if given.len() != fields.len() {
                    return Err(mismatch());
                }
                let mut bytes = len(fields.len())?.to_le_bytes().to_vec();
                for (field, field_ty) in fields {
                    let (_, value) = given.iter().find(|(name, _)| name == field).ok_or_else(mismatch)?;
                    let cell = self.cell(store, instance, field_ty, value).map_err(|e| match e {
                        CallError::Refused(e) => CallError::Refused(format!("field '{field}': {e}")),
                        runtime => runtime,
                    })?;
                    bytes.extend(cell.to_le_bytes());
                }
                put(store, instance, &bytes)
            }
            _ => Err(wrong()),
        }
    }

    /// The value of type `ty` that `raw` is (an Int or Bool, or a pointer), read from `data` with
    /// every access bounds-checked. `left` is how many more bytes may be copied: one Text or List can
    /// sit in a result many times over, and each use is copied, so a result could otherwise be far
    /// bigger than the memory it came from.
    fn read(&self, data: &[u8], ty: &str, raw: u64, left: &mut usize) -> Result<Value, CallError> {
        let bad = || CallError::Runtime(format!("runtime: the result is not a {ty} in memory"));
        let word = |at: usize| data.get(at..at + 4).map(|b| u32::from_le_bytes(b.try_into().unwrap()) as usize).ok_or_else(bad);
        let cell = |at: usize| data.get(at..at + 8).map(|b| u64::from_le_bytes(b.try_into().unwrap())).ok_or_else(bad);
        let mut take = |bytes: usize| {
            *left = left.checked_sub(bytes).ok_or_else(|| CallError::Runtime("runtime: the result is bigger than the memory limit once copied out".into()))?;
            Ok::<_, CallError>(())
        };
        let at = raw as u32 as usize;
        match ty {
            "Int" => Ok(Value::Int(raw as i64)),
            "Bool" => Ok(Value::Bool(raw as u32 != 0)),
            "Text" => {
                let len = word(at)?;
                take(len)?;
                let bytes = data.get(at + 4..at + 4 + len).ok_or_else(bad)?;
                Ok(Value::Text(String::from_utf8_lossy(bytes).into_owned()))
            }
            list if list.starts_with("List(") => {
                let inner = &list[5..list.len() - 1];
                let len = word(at)?;
                take(8 * len)?;
                (0..len).map(|i| self.read(data, inner, cell(at + 4 + 8 * i)?, left)).collect::<Result<_, _>>().map(Value::List)
            }
            record => {
                let (_, fields) = self.records.iter().find(|(name, _)| name == record).ok_or_else(bad)?;
                take(fields.iter().map(|(field, _)| 8 + field.len()).sum())?;
                let values = fields.iter().enumerate().map(|(i, (field, field_ty))| Ok((field.clone(), self.read(data, field_ty, cell(at + 4 + 8 * i)?, left)?)));
                values.collect::<Result<_, _>>().map(Value::Record)
            }
        }
    }
}

/// A length as the 4-byte count wasm32 memory holds.
fn len(n: usize) -> Result<u32, CallError> {
    u32::try_from(n).ok().filter(|&n| n < i32::MAX as u32).ok_or_else(|| CallError::Runtime("runtime: value too large for wasm memory".into()))
}

/// Copies `bytes` into fresh memory from the module's allocator, which stops at the memory limit.
fn put(store: &mut Store<Host>, instance: &Instance, bytes: &[u8]) -> Result<u64, CallError> {
    let rt = |e: wasmtime::Error| CallError::Runtime(format!("runtime: {}", e.root_cause()));
    let n = len(bytes.len())? as i32;
    let alloc = instance.get_typed_func::<i32, i32>(&mut *store, "rt.alloc").map_err(rt)?;
    let ptr = alloc.call(&mut *store, n).map_err(rt)?;
    let memory = instance.get_memory(&mut *store, "rt.memory").ok_or_else(|| CallError::Runtime("runtime: module exports no memory".into()))?;
    memory.write(&mut *store, ptr as u32 as usize, bytes).map_err(|e| CallError::Runtime(format!("runtime: {e}")))?;
    Ok(u64::from(ptr as u32))
}

#[cfg(test)]
mod tests {
    use super::{CallError, CompileError, Program, Value};
    use crate::host::Host;

    const PLUGIN: &str = "record Score:\n    name: Text\n    points: Int\n    passed: Bool\n\n\
        export fn grade(name: Text, marks: List(Int)) -> Score:\n    let total = 0\n    for i in range(0, len(marks)):\n        total = total + marks[i]\n    return Score(name, total, total >= 50)\n\n\
        export fn shout(s: Score) -> Text:\n    print(\"shouting\")\n    return s.name + \"!\"\n\n\
        export fn names(a: Text, b: Text) -> List(Text):\n    return [a, b, a + b]\n\n\
        export fn flip(b: Bool) -> Bool:\n    if b:\n        return false\n    return true\n\n\
        export fn spin(n: Int) -> Int:\n    let total = 0\n    for i in range(0, n):\n        total = total + 1\n    return total\n\n\
        export fn talk(n: Int):\n    for i in range(0, n):\n        print(\"hello\")\n\n\
        fn main(warden: Warden, args: List(Text)) -> Int:\n    print(\"args: \" + args[0])\n    return 0\n";

    fn text(s: &str) -> Value {
        Value::Text(s.into())
    }

    #[test]
    fn values_cross_both_ways() {
        let p = Program::compile(PLUGIN).unwrap();
        let names: Vec<_> = p.exports().iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, ["grade", "shout", "names", "flip", "spin", "talk", "main"]);
        let score = |name: &str, points, passed| Value::Record(vec![("name".into(), text(name)), ("points".into(), Value::Int(points)), ("passed".into(), Value::Bool(passed))]);
        let out = p.call("grade", Host::default(), &[text("ada"), Value::List(vec![Value::Int(30), Value::Int(25)])]).unwrap();
        assert_eq!(out.value, Some(score("ada", 55, true)));
        // A record's fields may come in any order; a Text may be any UTF-8.
        let given = Value::Record(vec![("passed".into(), Value::Bool(false)), ("points".into(), Value::Int(1)), ("name".into(), text("zoë"))]);
        let out = p.call("shout", Host::default(), &[given]).unwrap();
        assert_eq!((out.value, out.output.as_str()), (Some(text("zoë!")), "shouting\n"));
        assert_eq!(p.call("names", Host::default(), &[text("a"), text("")]).unwrap().value, Some(Value::List(vec![text("a"), text(""), text("a")])));
        assert_eq!(p.call("flip", Host::default(), &[Value::Bool(true)]).unwrap().value, Some(Value::Bool(false)));
        assert_eq!(p.call("grade", Host::default(), &[text(""), Value::List(vec![Value::Int(i64::MIN)])]).unwrap().value, Some(score("", i64::MIN, false)));
        // main gets its Warden and command-line values from the host, as with `sentinel run`.
        let mut host = Host::default();
        host.args = vec!["x".into()];
        assert_eq!(p.call("main", host, &[]).unwrap(), super::Outcome { value: Some(Value::Int(0)), output: "args: x\n".into() });
        assert_eq!(p.call("talk", Host::default(), &[Value::Int(2)]).unwrap().value, None);
    }

    const ORDERS: &str = "record Item:\n    name: Text\n    cents: Int\n\nrecord Order:\n    first: Item\n    items: List(Item)\n    notes: List(Text)\n\n\
        export fn same(orders: List(Order)) -> List(Order):\n    return orders\n\n\
        export fn total(o: Order) -> Int:\n    let t = o.first.cents\n    for i in range(0, len(o.items)):\n        t = t + o.items[i].cents\n    return t\n";

    #[test]
    fn nested_values_cross_both_ways() {
        let p = Program::compile(ORDERS).unwrap();
        let item = |name: &str, cents| Value::Record(vec![("name".into(), text(name)), ("cents".into(), Value::Int(cents))]);
        let order = |items: Vec<Value>| Value::Record(vec![("first".into(), item("zoë", -1)), ("items".into(), Value::List(items)), ("notes".into(), Value::List(vec![text(""), text("n")]))]);
        let orders = Value::List(vec![order(vec![]), order(vec![item("a", i64::MIN), item("", i64::MAX)])]);
        assert_eq!(p.call("same", Host::default(), std::slice::from_ref(&orders)).unwrap().value, Some(orders));
        assert_eq!(p.call("total", Host::default(), &[order(vec![item("a", 5), item("b", 7)])]).unwrap().value, Some(Value::Int(11)));
        // A wrong value deep inside is refused too.
        match p.call("total", Host::default(), &[order(vec![item("a", 5), text("b")])]) {
            Err(CallError::Refused(e)) => assert!(e.contains("argument 'o' of 'total'") && e.contains("field 'items'") && e.contains("Item"), "{e}"),
            other => panic!("{other:?}"),
        }
    }

    /// Each record holds the one below twice, so 31 small records spell out 2^30 when copied.
    #[test]
    fn a_result_that_blows_up_when_copied_is_stopped() {
        let mut src = "record R0:\n    n: Int\n\n".to_string();
        let mut body = "    let r0 = R0(1)\n".to_string();
        for i in 1..31 {
            src += &format!("record R{i}:\n    a: R{0}\n    b: R{0}\n\n", i - 1);
            body += &format!("    let r{i} = R{i}(r{0}, r{0})\n", i - 1);
        }
        let p = Program::compile(&format!("{src}export fn f() -> R30:\n{body}    return r30\n\nexport fn g() -> List(Text):\n    let t = \"0123456789abcdef\"\n    for i in range(0, 14):\n        t = t + t\n    return [t, t, t, t, t, t, t, t]\n")).unwrap();
        for name in ["f", "g"] {
            let mut host = Host::default();
            host.max_memory = 1 << 20;
            match p.call(name, host, &[]) {
                Err(CallError::Runtime(e)) => assert!(e.contains("bigger than the memory limit"), "{e}"),
                other => panic!("{name}: {}", if other.is_ok() { "copied out" } else { "refused" }),
            }
        }
    }

    #[test]
    fn bad_values_are_refused_before_anything_runs() {
        let p = Program::compile(PLUGIN).unwrap();
        let refused = |name: &str, args: &[Value]| match p.call(name, Host::default(), args) {
            Err(CallError::Refused(e)) => e,
            other => panic!("{other:?}"),
        };
        assert_eq!(refused("grade", &[text("a"), Value::List(vec![text("1")])]), "argument 'marks' of 'grade': expected Int, got Text");
        assert_eq!(refused("shout", &[Value::Record(vec![("name".into(), text("a"))])]), "argument 's' of 'shout': record Score has fields name, points, passed, got name");
        let wrong_field = Value::Record(vec![("name".into(), text("a")), ("points".into(), Value::Int(1)), ("pass".into(), Value::Bool(true))]);
        assert!(refused("shout", &[wrong_field]).contains("got name, points, pass"));
        let wrong_type = Value::Record(vec![("name".into(), Value::Int(1)), ("points".into(), Value::Int(1)), ("passed".into(), Value::Bool(true))]);
        assert_eq!(refused("shout", &[wrong_type]), "argument 's' of 'shout': field 'name': expected Text, got Int");
        assert!(refused("main", &[text("x")]).contains("come from the host"));
        assert!(refused("flip", &[]).contains("takes 1 argument(s) (b: Bool), not 0"));
    }

    #[test]
    fn limits_hold_per_call() {
        let p = Program::compile(PLUGIN).unwrap();
        let mut host = Host::default();
        host.max_fuel = 100_000;
        let err = p.call("spin", host, &[Value::Int(1_000_000)]).unwrap_err();
        assert_eq!(err, CallError::Runtime("runtime: in function 'spin': program ran out of fuel (limit 100000; raise it with --max-fuel)".into()));
        let mut host = Host::default();
        host.max_output = 10;
        assert!(matches!(p.call("talk", host, &[Value::Int(5)]), Err(CallError::Runtime(e)) if e.contains("printed more than")));
        // A huge argument is copied in by the program's own allocator, so the memory limit stops it.
        let mut host = Host::default();
        host.max_memory = 2 << 20;
        let big = text(&"x".repeat(4 << 20));
        assert!(matches!(p.call("names", host, &[big.clone(), text("")]), Err(CallError::Runtime(e)) if e.contains("ran out of memory")));
        // The same program, next call, default limits: fine again.
        assert!(p.call("names", Host::default(), &[big, text("")]).is_ok());
    }

    #[test]
    fn compile_errors_carry_their_line() {
        let err = Program::compile("fn main() -> Int:\n    return 1 +\n").err().unwrap();
        assert_eq!(err.line, Some(2));
        assert!(!err.message.starts_with("line"), "{}", err.message);
        assert_eq!(Program::compile("").err().unwrap(), CompileError { line: None, message: "no functions found".into() });
    }
}
