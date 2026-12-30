//! A second opinion on the compiler: random well-typed programs run both as wasm and in a plain
//! interpreter over the same syntax tree, and must agree on the result, the output and the error.
//! The interpreter has no optimisations, no memory to manage and no shared code with codegen, so a
//! check dropped wrongly, memory freed too early or a wrong instruction shows up as a difference.
//! `SENTINEL_FUZZ_ROUNDS` and `SENTINEL_FUZZ_SEED` run more programs, or others.

use std::collections::HashMap;
use std::rc::Rc;

use crate::parser::{Expr, Function, Record, Stmt, StmtKind};
use crate::stress::Rng;
use crate::{CallError, Host, Program, Value};

#[derive(Clone, Debug)]
enum V {
    Int(i64),
    Bool(bool),
    Text(Rc<str>),
    List(Rc<Vec<V>>),
    Record(Rc<Vec<(String, V)>>),
    Result(Rc<Result<V, V>>),
}

enum Stop {
    Return(Option<V>),
    Break,
    Trap(String),
    /// Too long or too big to be worth comparing.
    Budget,
}

struct Interp<'a> {
    functions: &'a [Function],
    records: &'a [Record],
    out: String,
    steps: usize,
}

type Scope = HashMap<String, V>;

impl Interp<'_> {
    fn call(&mut self, name: &str, args: Vec<V>) -> Result<Option<V>, Stop> {
        let functions = self.functions;
        if let Some(f) = functions.iter().find(|f| f.name == name) {
            let mut scope: Scope = f.params.iter().map(|p| p.name.clone()).zip(args).collect();
            return match self.block(&f.body, &mut scope, name) {
                Ok(()) => Ok(None),
                Err(Stop::Return(v)) => Ok(v),
                Err(other) => Err(other),
            };
        }
        if let Some(r) = self.records.iter().find(|r| r.name == name) {
            return Ok(Some(V::Record(Rc::new(r.fields.iter().map(|f| f.name.clone()).zip(args).collect()))));
        }
        let text = |s: &str| V::Text(s.into());
        Ok(Some(match (name, args.as_slice()) {
            ("len", [V::Text(t)]) => V::Int(t.len() as i64),
            ("len", [V::List(l)]) => V::Int(l.len() as i64),
            ("ok", [v]) => V::Result(Rc::new(Ok(v.clone()))),
            ("err", [v]) => V::Result(Rc::new(Err(v.clone()))),
            ("div", [V::Int(_), V::Int(0)]) => V::Result(Rc::new(Err(text("division by zero")))),
            ("div", [V::Int(a), V::Int(b)]) => V::Result(Rc::new(a.checked_div(*b).map(V::Int).ok_or(text("division overflow")))),
            ("print", [V::Text(t)]) => {
                self.out.push_str(t);
                self.out.push('\n');
                return Ok(None);
            }
            other => panic!("the interpreter has no {other:?}"),
        }))
    }

    fn eval(&mut self, e: &Expr, scope: &Scope, name: &str) -> Result<V, Stop> {
        self.steps += 1;
        if self.steps > 100_000 {
            return Err(Stop::Budget);
        }
        let trap = |what: &str| Stop::Trap(format!("runtime: in function '{name}': {what}"));
        Ok(match e {
            Expr::Int(n) => V::Int(*n),
            Expr::Bool(b) => V::Bool(*b),
            Expr::Str(s) => V::Text(s.as_str().into()),
            Expr::Var(x) => scope[x].clone(),
            Expr::Binary { op, left, right } => match (self.eval(left, scope, name)?, self.eval(right, scope, name)?) {
                (V::Text(a), V::Text(b)) if a.len() + b.len() > 10_000 => return Err(Stop::Budget),
                (V::Text(a), V::Text(b)) => V::Text(format!("{a}{b}").into()),
                (V::Int(_), V::Int(0)) if matches!(op, '/' | '%') => return Err(trap("division by zero (div(a, b) returns a Result instead)")),
                (V::Int(a), V::Int(b)) => {
                    let (a, b) = (i128::from(a), i128::from(b));
                    let exact = match op { '+' => a + b, '-' => a - b, '*' => a * b, '/' => a / b, '%' => a % b, _ => panic!("{op}") };
                    V::Int(i64::try_from(exact).map_err(|_| trap("integer overflow"))?)
                }
                other => panic!("{other:?}"),
            },
            Expr::Compare { op, left, right } => match (self.eval(left, scope, name)?, self.eval(right, scope, name)?) {
                (V::Text(a), V::Text(b)) => V::Bool((a == b) == (op == "==")),
                (V::Int(a), V::Int(b)) => V::Bool(match op.as_str() { "==" => a == b, "!=" => a != b, "<" => a < b, "<=" => a <= b, ">" => a > b, ">=" => a >= b, _ => panic!("{op}") }),
                other => panic!("{other:?}"),
            },
            Expr::Logic { op, left, right } => match self.eval(left, scope, name)? {
                V::Bool(a) if a == (*op == "or") => V::Bool(a),
                _ => self.eval(right, scope, name)?,
            },
            Expr::Not(value) => match self.eval(value, scope, name)? { V::Bool(b) => V::Bool(!b), other => panic!("{other:?}") },
            Expr::List(items) => V::List(Rc::new(items.iter().map(|i| self.eval(i, scope, name)).collect::<Result<_, _>>()?)),
            Expr::Index { list, index } => match (self.eval(list, scope, name)?, self.eval(index, scope, name)?) {
                (V::List(l), V::Int(i)) => usize::try_from(i).ok().and_then(|i| l.get(i).cloned()).ok_or(Stop::Trap("unreachable".into()))?,
                other => panic!("{other:?}"),
            },
            Expr::Field { value, field } => match self.eval(value, scope, name)? {
                V::Record(fields) => fields.iter().find(|(n, _)| n == field).unwrap().1.clone(),
                other => panic!("{other:?}"),
            },
            Expr::Call { name: callee, args } => {
                let args = args.iter().map(|a| self.eval(a, scope, name)).collect::<Result<_, _>>()?;
                self.call(callee, args)?.unwrap_or(V::Int(0))
            }
        })
    }

    fn block(&mut self, stmts: &[Stmt], scope: &mut Scope, name: &str) -> Result<(), Stop> {
        for stmt in stmts {
            match &stmt.kind {
                StmtKind::Let { name: x, value, .. } | StmtKind::Assign { name: x, value } => {
                    let v = self.eval(value, scope, name)?;
                    scope.insert(x.clone(), v);
                }
                StmtKind::Return(value) => return Err(Stop::Return(Some(self.eval(value, scope, name)?))),
                StmtKind::Expr(value) => { self.eval(value, scope, name)?; }
                StmtKind::Break => return Err(Stop::Break),
                StmtKind::If { cond, then_body, else_body } => {
                    let V::Bool(yes) = self.eval(cond, scope, name)? else { panic!() };
                    self.block(if yes { then_body } else { else_body }, scope, name)?;
                }
                StmtKind::Match { value, ok_name, ok_body, err_name, err_body } => {
                    let V::Result(r) = self.eval(value, scope, name)? else { panic!() };
                    let (x, v, body) = match &*r { Ok(v) => (ok_name, v, ok_body), Err(v) => (err_name, v, err_body) };
                    scope.insert(x.clone(), v.clone());
                    self.block(body, scope, name)?;
                }
                StmtKind::For { var, start, end, body } => {
                    let (V::Int(start), V::Int(end)) = (self.eval(start, scope, name)?, self.eval(end, scope, name)?) else { panic!() };
                    for i in start..end {
                        self.steps += 1;
                        scope.insert(var.clone(), V::Int(i));
                        match self.block(body, scope, name) {
                            Err(Stop::Break) => break,
                            other => other?,
                        }
                    }
                }
            }
        }
        Ok(())
    }
}

fn to_value(v: &V) -> Value {
    match v {
        V::Int(n) => Value::Int(*n),
        V::Bool(b) => Value::Bool(*b),
        V::Text(t) => Value::Text(t.to_string()),
        V::List(l) => Value::List(l.iter().map(to_value).collect()),
        V::Record(r) => Value::Record(r.iter().map(|(n, v)| (n.clone(), to_value(v))).collect()),
        V::Result(_) => panic!("an export can't return a Result"),
    }
}

fn from_value(v: &Value) -> V {
    match v {
        Value::Int(n) => V::Int(*n),
        Value::Bool(b) => V::Bool(*b),
        Value::Text(t) => V::Text(t.as_str().into()),
        Value::List(l) => V::List(Rc::new(l.iter().map(from_value).collect())),
        Value::Record(r) => V::Record(Rc::new(r.iter().map(|(n, v)| (n.clone(), from_value(v))).collect())),
    }
}

const RECORDS: &str = "record P:\n    n: Int\n    t: Text\n    b: Bool\n\nrecord Q:\n    p: P\n    ps: List(P)\n    ns: List(Int)\n    ts: List(Text)\n\n";
/// Every type a generated name can have; the last three can't cross to the host.
const TYPES: &[&str] = &["Int", "Int", "Int", "Text", "Bool", "P", "Q", "List(Int)", "List(Text)", "List(P)", "List(Q)", "List(Bool)", "Result(Int)", "Result(P)", "Result(List(P))"];
const INTS: &[&str] = &["0", "1", "2", "3", "-1", "7", "10", "3037000500", "-3037000500", "4611686018427387904", "9223372036854775807", "-9223372036854775807"];

struct Name {
    name: String,
    ty: &'static str,
    /// Made by `let`, so it can be assigned.
    open: bool,
}

struct Gen {
    rng: Rng,
    scope: Vec<Name>,
    /// Earlier functions, the only ones a body may call: name, parameter types, return type.
    functions: Vec<(String, Vec<&'static str>, &'static str)>,
    next: usize,
    loops: usize,
    returns: &'static str,
    out: String,
}

impl Gen {
    fn pick<T: Copy>(&mut self, items: &[T]) -> T {
        items[self.rng.below(items.len())]
    }

    fn fresh(&mut self, prefix: &str) -> String {
        self.next += 1;
        format!("{prefix}{}", self.next)
    }

    fn known(&mut self, ty: &str, open: bool) -> Option<String> {
        let names: Vec<_> = self.scope.iter().filter(|n| n.ty == ty && (n.open || !open)).map(|n| n.name.clone()).collect();
        (!names.is_empty()).then(|| names[self.rng.below(names.len())].clone())
    }

    fn list(&mut self, item: &'static str, depth: usize) -> String {
        let items: Vec<_> = (0..1 + self.rng.below(3)).map(|_| self.expr(item, depth)).collect();
        format!("[{}]", items.join(", "))
    }

    /// An item of a list, mostly at an index that exists if the list isn't empty.
    fn item(&mut self, list: &'static str, depth: usize) -> String {
        let list = self.expr(list, depth);
        let index = match self.rng.below(12) {
            0 => self.expr("Int", depth),
            1..=3 => self.known("Int", false).unwrap_or("0".into()),
            4 => format!("(len({list}) - 1)"),
            _ => "0".into(),
        };
        format!("{list}[{index}]")
    }

    fn call(&mut self, ty: &str, depth: usize) -> Option<String> {
        let fits: Vec<usize> = (0..self.functions.len()).filter(|&i| self.functions[i].2 == ty).collect();
        if fits.is_empty() { return None; }
        let (name, params, _) = self.functions[fits[self.rng.below(fits.len())]].clone();
        let args: Vec<_> = params.into_iter().map(|p| self.expr(p, depth)).collect();
        Some(format!("{name}({})", args.join(", ")))
    }

    fn expr(&mut self, ty: &'static str, depth: usize) -> String {
        // names first: most of what can go wrong needs a value to be used again later
        if self.rng.below(if depth == 0 { 6 } else { 3 }) > 0 && let Some(name) = self.known(ty, false) {
            return name;
        }
        if depth > 0 && self.rng.below(5) == 0 && let Some(call) = self.call(ty, depth - 1) {
            return call;
        }
        let d = depth.saturating_sub(1);
        match (ty, if depth == 0 { 0 } else { self.rng.below(9) }) {
            ("Int", 1..=3) => { match self.rng.below(12) {
                0 => { let op = self.pick(&["/", "%"]); format!("({} {op} {})", self.expr("Int", d), self.expr("Int", d)) }
                1..=3 => { let (op, by) = (self.pick(&["/", "%"]), self.pick(&["2", "3", "-1", "7"])); format!("({} {op} {by})", self.expr("Int", d)) }
                _ => { let op = self.pick(&["+", "-", "+", "-", "*"]); format!("({} {op} {})", self.expr("Int", d), self.expr("Int", d)) }
            } }
            ("Int", 4) => { let ty = self.pick(&["Text", "List(Int)", "List(P)", "List(Q)", "List(Text)"]); format!("len({})", self.expr(ty, d)) }
            ("Int", 5) => self.item("List(Int)", d),
            ("Int", 6) => format!("{}.n", self.expr("P", d)),
            ("Int", 7) => format!("-{}", self.expr("Int", d)),
            ("Int", 8) => { let f = self.pick(&["abs", "sum", "index_of", "clamp"]); match f {
                "abs" => format!("abs({})", self.expr("Int", d)),
                "sum" => format!("sum({})", self.expr("List(Int)", d)),
                "index_of" => format!("index_of({}, {})", self.expr("List(Int)", d), self.expr("Int", d)),
                _ => format!("clamp({}, {}, {})", self.expr("Int", d), self.expr("Int", d), self.expr("Int", d)),
            } }
            ("Int", _) => if self.rng.below(12) == 0 { self.pick(INTS).into() } else { self.pick(&INTS[..5]).into() },
            ("Bool", 1..=3) => { let op = self.pick(&["<", "<=", ">", ">=", "==", "!="]); format!("({} {op} {})", self.expr("Int", d), self.expr("Int", d)) }
            ("Bool", 4) => { let op = self.pick(&["==", "!="]); format!("({} {op} {})", self.expr("Text", d), self.expr("Text", d)) }
            ("Bool", 5 | 6) => { let op = self.pick(&["and", "or"]); format!("({} {op} {})", self.expr("Bool", d), self.expr("Bool", d)) }
            ("Bool", 7) => format!("(not {})", self.expr("Bool", d)),
            ("Bool", 8) => format!("{}.b", self.expr("P", d)),
            ("Bool", _) => self.pick(&["true", "false"]).into(),
            ("Text", 1..=3) => format!("({} + {})", self.expr("Text", d), self.expr("Text", d)),
            ("Text", 4) => self.item("List(Text)", d),
            ("Text", 5 | 6) => format!("{}.t", self.expr("P", d)),
            ("Text", 7) => format!("join({}, {})", self.expr("List(Text)", d), self.expr("Text", d)),
            ("Text", 8) => { let n = self.pick(&["0", "2", "-1"]); format!("repeat_text({}, {n})", self.expr("Text", d)) }
            ("Text", _) => self.pick(&["\"\"", "\"a\"", "\"bc\"", "\"é\\n\"", "\"hello, world\""]).into(),
            ("P", 1 | 2) => format!("{}.p", self.expr("Q", d)),
            ("P", 3 | 4) => self.item("List(P)", d),
            ("P", _) => format!("P({}, {}, {})", self.expr("Int", d), self.expr("Text", d), self.expr("Bool", d)),
            ("Q", 1 | 2) => self.item("List(Q)", d),
            ("Q", _) => format!("Q({}, {}, {}, {})", self.expr("P", d), self.expr("List(P)", d), self.expr("List(Int)", d), self.expr("List(Text)", d)),
            ("List(Int)", 1 | 2) => format!("{}.ns", self.expr("Q", d)),
            ("List(Text)", 1 | 2) => format!("{}.ts", self.expr("Q", d)),
            ("List(P)", 1 | 2) => format!("{}.ps", self.expr("Q", d)),
            ("List(Int)", _) => self.list("Int", d),
            ("List(Text)", _) => self.list("Text", d),
            ("List(P)", _) => self.list("P", d),
            ("List(Q)", _) => self.list("Q", d),
            ("List(Bool)", _) => self.list("Bool", d),
            ("Result(Int)", 1..=4) => format!("div({}, {})", self.expr("Int", d), self.expr("Int", d)),
            ("Result(Int)", _) => format!("ok({})", self.expr("Int", d)),
            ("Result(P)", _) => format!("ok({})", self.expr("P", d)),
            ("Result(List(P))", _) => format!("ok({})", self.expr("List(P)", d)),
            other => panic!("{other:?}"),
        }
    }

    fn line(&mut self, indent: usize, text: &str) {
        self.out.push_str(&format!("{}{text}\n", "    ".repeat(indent)));
    }

    fn let_(&mut self, indent: usize) {
        let ty = self.pick(TYPES);
        let name = self.fresh("v");
        let value = match self.rng.below(8) {
            0 if ty.starts_with("List(") && self.rng.below(3) == 0 => "[]".to_string(),
            0 | 1 if ty.starts_with("Result(") => format!("err({})", self.expr("Text", 1)),
            _ => self.expr(ty, 3),
        };
        self.line(indent, &format!("let {name}: {ty} = {value}"));
        self.scope.push(Name { name, ty, open: true });
    }

    /// A nested block with whatever names `with` adds, all gone again after it.
    fn inner(&mut self, indent: usize, depth: usize, with: Option<(String, &'static str)>) {
        let outer = self.scope.len();
        self.scope.extend(with.map(|(name, ty)| Name { name, ty, open: false }));
        self.block(indent, depth);
        self.scope.truncate(outer);
    }

    fn block(&mut self, indent: usize, depth: usize) {
        for _ in 0..1 + self.rng.below(4) {
            match self.rng.below(if depth == 0 { 7 } else { 14 }) {
                0 | 1 => self.let_(indent),
                2..=4 => {
                    let ty = self.pick(TYPES);
                    let Some(name) = self.known(ty, true) else { self.let_(indent); continue };
                    let value = self.expr(ty, 3);
                    self.line(indent, &format!("{name} = {value}"));
                }
                5 => { let t = self.expr("Text", 2); self.line(indent, &format!("print({t})")); }
                6 => {
                    let c = self.expr("Bool", 2);
                    self.line(indent, &format!("if {c}:"));
                    if self.loops > 0 && self.rng.below(2) == 0 {
                        self.line(indent + 1, "break");
                    } else {
                        let r = self.expr(self.returns, 2);
                        self.line(indent + 1, &format!("return {r}"));
                    }
                }
                7..=9 => {
                    let c = self.expr("Bool", 2);
                    self.line(indent, &format!("if {c}:"));
                    self.inner(indent + 1, depth - 1, None);
                    if self.rng.below(3) == 0 {
                        let c = self.expr("Bool", 2);
                        self.line(indent, &format!("else if {c}:"));
                        self.inner(indent + 1, depth - 1, None);
                    }
                    if self.rng.below(2) == 0 {
                        self.line(indent, "else:");
                        self.inner(indent + 1, depth - 1, None);
                    }
                }
                10 => {
                    let (ty, ok) = self.pick(&[("Result(Int)", "Int"), ("Result(P)", "P"), ("Result(List(P))", "List(P)")]);
                    let value = self.expr(ty, 2);
                    let (a, b) = (self.fresh("m"), self.fresh("m"));
                    self.line(indent, &format!("match {value}:"));
                    self.line(indent + 1, &format!("ok({a}):"));
                    self.inner(indent + 2, depth - 1, Some((a, ok)));
                    self.line(indent + 1, &format!("err({b}):"));
                    self.inner(indent + 2, depth - 1, Some((b, "Text")));
                }
                _ => {
                    let i = self.fresh("i");
                    let start = self.pick(&["0", "0", "0", "1", "-2", "9223372036854775805"]);
                    let end = match (start, self.known("List(P)", false), self.known("List(Int)", false)) {
                        ("9223372036854775805", ..) => "9223372036854775807".into(),
                        (_, Some(xs), _) | (_, None, Some(xs)) if self.rng.below(2) == 0 => format!("len({xs})"),
                        _ => self.pick(&["0", "2", "3", "5"]).to_string(),
                    };
                    self.line(indent, &format!("for {i} in range({start}, {end}):"));
                    self.loops += 1;
                    self.inner(indent + 1, depth - 1, Some((i, "Int")));
                    self.loops -= 1;
                }
            }
        }
    }

    fn function(&mut self, name: &str, params: Vec<&'static str>, returns: &'static str, export: bool) {
        self.scope.clear();
        self.returns = returns;
        let mut heads = Vec::new();
        for &ty in &params {
            let p = self.fresh("p");
            heads.push(format!("{p}: {ty}"));
            self.scope.push(Name { name: p, ty, open: false });
        }
        let export = if export { "export " } else { "" };
        self.line(0, &format!("{export}fn {name}({}) -> {returns}:", heads.join(", ")));
        for _ in 0..2 { self.let_(1); }
        self.block(1, 3);
        let r = self.expr(returns, 3);
        self.line(1, &format!("return {r}\n"));
        self.functions.push((name.into(), params, returns));
    }
}

fn argument(rng: &mut Rng, ty: &str) -> Value {
    let some = |rng: &mut Rng, ty: &str| Value::List((0..[0, 1, 2, 2, 3, 3][rng.below(6)]).map(|_| argument(rng, ty)).collect());
    match ty {
        "Int" => Value::Int([0, 1, 2, -1, 5, 3, 1, 0, 2, 3037000500, i64::MAX, i64::MIN][rng.below(12)]),
        "Bool" => Value::Bool(rng.below(2) == 0),
        "Text" => Value::Text(["", "x", "zoë", "hello, world"][rng.below(4)].into()),
        "P" => Value::Record(vec![("n".into(), argument(rng, "Int")), ("t".into(), argument(rng, "Text")), ("b".into(), argument(rng, "Bool"))]),
        "Q" => Value::Record(vec![("p".into(), argument(rng, "P")), ("ps".into(), some(rng, "P")), ("ns".into(), some(rng, "Int")), ("ts".into(), some(rng, "Text"))]),
        list => some(rng, &list[5..list.len() - 1]),
    }
}

/// Runs the random programs numbered `cases`; how many runs gave a value, trapped and were skipped.
fn compare(cases: std::ops::Range<u64>) -> [u64; 3] {
    let (mut values, mut traps, mut skipped) = (0u64, 0u64, 0u64);
    for case in cases {
        let rng = Rng(case.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ 0x0a_c1e);
        let mut g = Gen { rng, scope: vec![], functions: vec![], next: 0, loops: 0, returns: "Int", out: RECORDS.into() };
        for i in 0..1 + g.rng.below(3) {
            let params = (0..g.rng.below(3)).map(|_| g.pick(TYPES)).collect();
            let returns = g.pick(TYPES);
            g.function(&format!("f{i}"), params, returns, false);
        }
        // Results can't cross to the host, so not in the export
        let params: Vec<_> = (0..1 + g.rng.below(3)).map(|_| g.pick(&TYPES[..12])).collect();
        let returns = g.pick(&TYPES[..12]);
        g.function("f", params.clone(), returns, true);
        let src = g.out;
        let program = Program::compile(&src).unwrap_or_else(|e| panic!("case {case} does not compile: {e:?}\n{src}"));
        let (functions, records, _) = crate::check(&src).unwrap();
        for _ in 0..4 {
            let args: Vec<Value> = params.iter().map(|ty| argument(&mut g.rng, ty)).collect();
            let mut interp = Interp { functions: &functions, records: &records, out: String::new(), steps: 0 };
            let want = match interp.call("f", args.iter().map(from_value).collect()) {
                Ok(v) => Ok((v.as_ref().map(to_value), interp.out)),
                Err(Stop::Trap(e)) => Err(e),
                Err(Stop::Budget) => { skipped += 1; continue }
                Err(Stop::Return(_) | Stop::Break) => unreachable!(),
            };
            let got = match program.call("f", Host::default(), &args) {
                Ok(o) => Ok((o.value, o.output)),
                Err(CallError::Runtime(e)) if e.contains("unreachable") => Err("unreachable".into()),
                Err(CallError::Runtime(e)) => Err(e),
                Err(CallError::Refused(e)) => panic!("case {case} refused {args:?}: {e}\n{src}"),
            };
            assert_eq!(got, want, "case {case}: compiled (left) and interpreted (right) differ for f{args:?}:\n{src}");
            if want.is_ok() { values += 1 } else { traps += 1 }
        }
    }
    [values, traps, skipped]
}

#[test]
fn compiled_programs_agree_with_an_interpreter() {
    let env = |name: &str, default: u64| std::env::var(name).ok().and_then(|n| n.parse().ok()).unwrap_or(default);
    let (rounds, first) = (env("SENTINEL_FUZZ_ROUNDS", 400), env("SENTINEL_FUZZ_SEED", 0));
    let part = rounds.div_ceil(4);
    let counts: Vec<_> = std::thread::scope(|s| {
        let threads: Vec<_> = (0..4).map(|i| s.spawn(move || compare(first + i * part..first + (i + 1) * part))).collect();
        threads.into_iter().map(|t| t.join().expect("the difference is printed above")).collect()
    });
    let [values, traps, skipped] = [0, 1, 2].map(|i| counts.iter().map(|c| c[i]).sum::<u64>());
    assert!(values > rounds && traps * 4 > rounds, "too few useful runs: {values} values, {traps} traps, {skipped} skipped");
    println!("{values} values and {traps} traps agreed, {skipped} skipped");
}
