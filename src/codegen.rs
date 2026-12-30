use std::collections::{HashMap, HashSet};

use crate::parser::{Expr, Function, Record, Stmt, StmtKind};

use crate::host::{IMPORTS, WARDEN};

// Key builtins and print become host imports: (name, wasm params, wasm result or "" for none).
// Keys are i32 handles; Text and Result are i32 pointers.
const BUILTINS: [(&str, &str, &str); 9] = [
    ("read", "i32 i32", "i32"),
    ("fetch", "i32", "i64"),
    ("now", "i32", "i64"),
    ("roll", "i32", "i64"),
    ("file_key", "i32", "i32"),
    ("net_key", "i32", "i32"),
    ("clock_key", "i32", "i32"),
    ("random_key", "i32", "i32"),
    ("print", "i32", ""),
];

/// Helpers every module carries. Names hold a `.`, which Sentinel names can't, so they never clash.
/// A Text is a pointer to `[len: i32][bytes]` in linear memory; a Result is a pointer to a
/// 12-byte cell `[tag: i32][payload: 8 bytes]`, tag 0 for ok and 1 for err (payload is Text).
/// A List is a pointer to `[len: i32][item: 8 bytes]...`; i32 items (Bool, Text) are widened to i64.
/// A record is laid out like a List of its fields, in order; field offsets are known when compiling.
// Memory is a bump allocator, freed by resetting `$rt.heap` to a mark. Nothing is mutated after it
// is built, and assignment only targets a function's own locals, so a value made during a call can
// only escape through the call's result, and one made during a loop pass only through the pass
// assigning it to a name declared outside the loop. A call whose result holds no pointer (see
// `frees`), and every pass of a `for` loop that assigns no pointer outward (see `assigns_outward`),
// therefore give back everything they allocated when they end.
// shortcut: a call returning Text, a List, a Result or a record keeps its scratch memory until an
// enclosing loop pass or Int-returning caller ends; copy the result out if that ever matters.
const RUNTIME: &str = r#"  (func $rt.alloc (export "rt.alloc") (param $n i32) (result i32) (local $p i32)
    global.get $rt.heap
    local.set $p
    global.get $rt.heap
    local.get $n
    i32.add
    global.set $rt.heap
    ;; a size that wraps the 32-bit heap pointer would hand out memory already in use
    global.get $rt.heap
    local.get $p
    i32.lt_u
    if
      unreachable
    end
    block
      loop
        global.get $rt.heap
        memory.size
        i32.const 16
        i32.shl
        i32.le_u
        br_if 1
        i32.const 1
        memory.grow
        i32.const -1
        i32.eq
        if
          unreachable
        end
        br 0
      end
    end
    local.get $p)
  (func $rt.cell (param $tag i32) (param $payload i64) (result i32) (local $p i32)
    i32.const 12
    call $rt.alloc
    local.tee $p
    local.get $tag
    i32.store
    local.get $p
    local.get $payload
    i64.store offset=4
    local.get $p)
  (func $rt.list_new (param $n i32) (result i32) (local $p i32)
    local.get $n
    i32.const 8
    i32.mul
    i32.const 4
    i32.add
    call $rt.alloc
    local.tee $p
    local.get $n
    i32.store
    local.get $p)
  (func $rt.list_set (param $l i32) (param $i i32) (param $v i64) (result i32)
    local.get $l
    local.get $i
    i32.const 8
    i32.mul
    i32.add
    local.get $v
    i64.store offset=4
    local.get $l)
  ;; div(a, b): err for a zero divisor and for MIN / -1, the two cases where i64.div_s traps
  (func $rt.div (param $a i64) (param $b i64) (param $zero i32) (param $overflow i32) (result i32)
    local.get $b
    i64.eqz
    if
      i32.const 1
      local.get $zero
      i64.extend_i32_u
      call $rt.cell
      return
    end
    local.get $b
    i64.const -1
    i64.eq
    local.get $a
    i64.const -9223372036854775808
    i64.eq
    i32.and
    if
      i32.const 1
      local.get $overflow
      i64.extend_i32_u
      call $rt.cell
      return
    end
    i32.const 0
    local.get $a
    local.get $b
    i64.div_s
    call $rt.cell)
  ;; + - * stop the program on overflow instead of wrapping. The trap is wasm's own integer-overflow
  ;; trap (MIN / -1), which the runner reports as "integer overflow". `$at` is the Text naming the
  ;; function that overflowed: it goes in `$rt.where` just before the trap, so the runner can name
  ;; the function even when Cranelift inlined it and its frame is gone from the backtrace.
  (func $rt.overflow (param $at i32)
    local.get $at
    global.set $rt.where
    i64.const -9223372036854775808
    i64.const -1
    i64.div_s
    drop)
  ;; a / b, naming the function (see $rt.overflow) when it is about to trap on a zero divisor or MIN / -1
  (func $rt.quot (param $a i64) (param $b i64) (param $at i32) (result i64)
    local.get $b
    i64.eqz
    local.get $b
    i64.const -1
    i64.eq
    local.get $a
    i64.const -9223372036854775808
    i64.eq
    i32.and
    i32.or
    if
      local.get $at
      global.set $rt.where
    end
    local.get $a
    local.get $b
    i64.div_s)
  ;; a % b, naming the function when it is about to trap on a zero divisor; MIN % -1 is 0, no trap
  (func $rt.rem (param $a i64) (param $b i64) (param $at i32) (result i64)
    local.get $b
    i64.eqz
    if
      local.get $at
      global.set $rt.where
    end
    local.get $a
    local.get $b
    i64.rem_s)
  (func $rt.text_join (param $a i32) (param $b i32) (result i32) (local $p i32) (local $la i32) (local $lb i32)
    local.get $a
    i32.load
    local.set $la
    local.get $b
    i32.load
    local.set $lb
    ;; two 2 GiB Texts would wrap the length to 0
    local.get $la
    local.get $lb
    i32.add
    local.get $la
    i32.lt_u
    if
      unreachable
    end
    local.get $la
    local.get $lb
    i32.add
    i32.const 4
    i32.add
    call $rt.alloc
    local.set $p
    local.get $p
    local.get $la
    local.get $lb
    i32.add
    i32.store
    local.get $p
    i32.const 4
    i32.add
    local.get $a
    i32.const 4
    i32.add
    local.get $la
    memory.copy
    local.get $p
    i32.const 4
    i32.add
    local.get $la
    i32.add
    local.get $b
    i32.const 4
    i32.add
    local.get $lb
    memory.copy
    local.get $p)
  (func $rt.text_eq (param $a i32) (param $b i32) (result i32) (local $i i32) (local $n i32)
    local.get $a
    i32.load
    local.tee $n
    local.get $b
    i32.load
    i32.ne
    if
      i32.const 0
      return
    end
    block
      loop
        local.get $i
        local.get $n
        i32.ge_u
        br_if 1
        local.get $a
        local.get $i
        i32.add
        i32.load8_u offset=4
        local.get $b
        local.get $i
        i32.add
        i32.load8_u offset=4
        i32.ne
        if
          i32.const 0
          return
        end
        local.get $i
        i32.const 1
        i32.add
        local.set $i
        br 0
      end
    end
    i32.const 1)
"#;

/// What emitting a function needs: every function (for calls), this function's
/// local types from the type checker, and the static data that string literals go into.
struct Cx<'a> {
    functions: &'a [Function],
    records: &'a [Record],
    locals: &'a HashMap<String, String>,
    data: &'a mut Vec<u8>,
    /// Whether this function resets the heap to its entry mark when it returns.
    frees: bool,
    /// The `for` loops around the code being emitted, innermost last: each one's counter name
    /// (its labels and locals are named after it) and whether it resets the heap after a pass.
    loops: Vec<(String, bool)>,
    /// This function's name, and where it was laid out as a Text once a trap needed it.
    name: &'a str,
    at: Option<usize>,
    /// What is known about this function's Int values (see `Facts`).
    facts: Facts,
    /// Loop counters that are always a valid index into a list: (counter, list), see `safe_index`.
    bounded: Vec<(String, String)>,
}

/// The address of the Text naming this function, for `$rt.where` (see `$rt.overflow`).
fn at(cx: &mut Cx) -> usize {
    *cx.at.get_or_insert_with(|| {
        let place = cx.data.len();
        cx.data.extend_from_slice(&(cx.name.len() as u32).to_le_bytes());
        cx.data.extend_from_slice(cx.name.as_bytes());
        place
    })
}

/// Whether a loop body assigns a pointer value (Text, List, Result or record) to a name declared
/// outside the body. Such a value must outlive the pass that made it, so that loop must not reset
/// the heap after each pass: the reset would free memory the name still points to.
// Skipping the reset was chosen over copying the value out at the end of each pass: it is the
// smallest change that is safe for every type (a copy would have to deep-copy Lists of Text and
// records), and the fuel and memory limits still bound how much a long loop can keep.
// shortcut: such a loop keeps every pass's scratch memory until the enclosing pass or call frees
// it, so `acc = acc + t` over n passes holds O(n^2) bytes; copy out if that ever matters.
fn assigns_outward(body: &[Stmt], cx: &Cx) -> bool {
    fn walk<'a>(stmts: &'a [Stmt], inside: &mut HashSet<&'a str>, assigned: &mut Vec<&'a str>) {
        for stmt in stmts {
            match &stmt.kind {
                StmtKind::Let { name, .. } => {
                    inside.insert(name);
                }
                StmtKind::Assign { name, .. } => assigned.push(name),
                StmtKind::If { then_body, else_body, .. } => {
                    walk(then_body, inside, assigned);
                    walk(else_body, inside, assigned);
                }
                StmtKind::Match { ok_name, ok_body, err_name, err_body, .. } => {
                    inside.extend([ok_name.as_str(), err_name.as_str()]);
                    walk(ok_body, inside, assigned);
                    walk(err_body, inside, assigned);
                }
                StmtKind::For { var, body, .. } => {
                    inside.insert(var);
                    walk(body, inside, assigned);
                }
                StmtKind::Return(_) | StmtKind::Expr(_) | StmtKind::Break => {}
            }
        }
    }
    let (mut inside, mut assigned) = (HashSet::new(), Vec::new());
    walk(body, &mut inside, &mut assigned);
    // Names are unique in a function, so "not declared in the body" means "declared outside it".
    // Every other type is a pointer: keys and the Warden are never assigned (the type checker says so).
    assigned.iter().any(|name| !inside.contains(name) && !matches!(cx.locals[*name].as_str(), "Int" | "Bool"))
}

/// Whether evaluating `expr` can leave memory taken from the heap (see `$rt.alloc`). A call to a
/// function that `frees` gives back all it took before it returns, so it takes nothing.
fn allocates(expr: &Expr, cx: &Cx) -> bool {
    match expr {
        Expr::Int(_) | Expr::Bool(_) | Expr::Str(_) | Expr::Var(_) => false,
        Expr::List(_) => true,
        Expr::Binary { op, left, right } => (*op == '+' && expr_wasm_type(left, cx) == "i32") || allocates(left, cx) || allocates(right, cx),
        Expr::Compare { left, right, .. } | Expr::Logic { left, right, .. } | Expr::Index { list: left, index: right } => allocates(left, cx) || allocates(right, cx),
        Expr::Field { value, .. } | Expr::Not(value) => allocates(value, cx),
        Expr::Call { name, args } => {
            let takes = match cx.functions.iter().find(|f| &f.name == name) {
                Some(f) => !frees(f),
                // the host copies what `read` returns into fresh memory; records, Results and
                // div's Result are new cells; len and the other imports take nothing
                None => !matches!(name.as_str(), "len" | "fetch" | "now" | "roll" | "file_key" | "net_key" | "clock_key" | "random_key" | "print"),
            };
            takes || args.iter().any(|arg| allocates(arg, cx))
        }
    }
}

/// Whether running `stmts` can leave memory taken from the heap.
fn block_allocates(stmts: &[Stmt], cx: &Cx) -> bool {
    stmts.iter().any(|stmt| match &stmt.kind {
        StmtKind::Let { value, .. } | StmtKind::Assign { value, .. } | StmtKind::Return(value) | StmtKind::Expr(value) => allocates(value, cx),
        StmtKind::If { cond, then_body, else_body } => allocates(cond, cx) || block_allocates(then_body, cx) || block_allocates(else_body, cx),
        StmtKind::Match { value, ok_body, err_body, .. } => allocates(value, cx) || block_allocates(ok_body, cx) || block_allocates(err_body, cx),
        StmtKind::For { start, end, body, .. } => allocates(start, cx) || allocates(end, cx) || block_allocates(body, cx),
        StmtKind::Break => false,
    })
}

/// A function frees its memory on return unless its result could point into that memory.
fn frees(function: &Function) -> bool {
    function.return_type.as_deref().is_none_or(|ty| matches!(ty, "Int" | "Bool" | "File" | "Net" | "Clock" | "Random"))
}

/// What the compiler can prove about a function's Int values, so it can leave out checks that
/// can never fail (see `fits` and `safe_index`). Strictly conservative: a name is only known if it
/// is never assigned, so its `let` (or its `for` range) is the only value it ever has.
#[derive(Default)]
struct Facts {
    /// Bounds every value of a name lies in: never-assigned Int `let`s, and loop counters.
    ranges: HashMap<String, (i128, i128)>,
    /// The length of every never-assigned `let` of a list literal.
    lens: HashMap<String, i128>,
    /// Every name given a fact so far.
    seen: HashSet<String>,
    /// Names whose value can never change once set: Int parameters, `let`s and loop counters that
    /// are never assigned and are declared once. A test on one of these holds for as long as the
    /// code it guards runs, so `narrowings` may use it.
    fixed: HashSet<String>,
}

const FULL: (i128, i128) = (i64::MIN as i128, i64::MAX as i128);

/// Every name a statement list assigns to, nested blocks included.
fn assigned<'a>(stmts: &'a [Stmt], names: &mut HashSet<&'a str>) {
    for stmt in stmts {
        match &stmt.kind {
            StmtKind::Assign { name, .. } => {
                names.insert(name);
            }
            StmtKind::If { then_body: a, else_body: b, .. } | StmtKind::Match { ok_body: a, err_body: b, .. } => {
                assigned(a, names);
                assigned(b, names);
            }
            StmtKind::For { body, .. } => assigned(body, names),
            StmtKind::Let { .. } | StmtKind::Return(_) | StmtKind::Expr(_) | StmtKind::Break => {}
        }
    }
}

fn facts(function: &Function) -> Facts {
    fn walk(stmts: &[Stmt], changed: &HashSet<&str>, facts: &mut Facts) {
        for stmt in stmts {
            match &stmt.kind {
                StmtKind::Let { name, value, .. } if !changed.contains(name.as_str()) => {
                    let len = if let Expr::List(items) = value { Some(items.len() as i128) } else { None };
                    know(facts, name, range(value, facts), len);
                }
                StmtKind::If { then_body: a, else_body: b, .. } | StmtKind::Match { ok_body: a, err_body: b, .. } => {
                    walk(a, changed, facts);
                    walk(b, changed, facts);
                }
                // Both bounds are read once, at entry, and the counter is never assigned (the type
                // checker says so; checked again here), so every pass has start <= counter < end.
                StmtKind::For { var, start, end, body } => {
                    if !changed.contains(var.as_str()) {
                        know(facts, var, (range(start, facts).0, range(end, facts).1 - 1), None);
                    }
                    walk(body, changed, facts);
                }
                _ => {}
            }
        }
    }
    // Names are unique in a function (the type checker says so); one declared twice anyway
    // would have two values, so it is taken to be unknown from then on.
    fn know(facts: &mut Facts, name: &str, range: (i128, i128), len: Option<i128>) {
        let again = !facts.seen.insert(name.to_string());
        if again {
            facts.fixed.remove(name);
        } else {
            facts.fixed.insert(name.to_string());
        }
        facts.ranges.insert(name.to_string(), if again { FULL } else { range });
        match len {
            Some(len) if !again => facts.lens.insert(name.to_string(), len),
            _ => facts.lens.remove(name),
        };
    }
    let mut changed = HashSet::new();
    assigned(&function.body, &mut changed);
    let mut facts = Facts::default();
    for param in function.params.iter().filter(|p| p.ty == "Int" && !changed.contains(p.name.as_str())) {
        know(&mut facts, &param.name, FULL, None);
    }
    walk(&function.body, &changed, &mut facts);
    facts
}

/// Bounds the value of an Int expression lies in whenever it is computed (checked arithmetic
/// traps instead of leaving i64, so a checked result is within i64 too).
fn range(expr: &Expr, facts: &Facts) -> (i128, i128) {
    let (lo, hi) = exact_range(expr, facts);
    (lo.clamp(FULL.0, FULL.1), hi.clamp(FULL.0, FULL.1))
}

/// Like `range`, but for `+ - * /` the bounds of the exact mathematical result, which may lie
/// outside i64: when they don't, that operation can never overflow.
fn exact_range(expr: &Expr, facts: &Facts) -> (i128, i128) {
    match expr {
        Expr::Int(n) => (*n as i128, *n as i128),
        Expr::Var(name) => facts.ranges.get(name).copied().unwrap_or(FULL),
        // a length is an i32 load, zero-extended
        Expr::Call { name, .. } if name == "len" => (0, u32::MAX as i128),
        Expr::Binary { op, left, right } => {
            if let Some(m) = remainder(expr) {
                // a - a / m * m has a's sign and lies strictly between -m and m
                let (lo, hi) = range(left, facts);
                return (if lo >= 0 { 0 } else { -(m - 1) }, if hi <= 0 { 0 } else { (m - 1).min(hi) });
            }
            let ((a, b), (c, d)) = (range(left, facts), range(right, facts));
            let corners = |f: fn(i128, i128) -> i128| {
                let all = [f(a, c), f(a, d), f(b, c), f(b, d)];
                (*all.iter().min().unwrap(), *all.iter().max().unwrap())
            };
            match op {
                '+' => (a + c, b + d),
                '-' => (a - d, b - c),
                '*' => corners(|x, y| x * y),
                // truncating division by a positive divisor: the extremes are at the corners
                '/' if c >= 1 => corners(|x, y| x / y),
                // a % b has a's sign and is no bigger than a, and smaller than b (signs aside)
                '%' => {
                    let most = (c.abs().max(d.abs()) - 1).max(0);
                    (a.max(-most).min(0), b.min(most).max(0))
                }
                _ => FULL,
            }
        }
        _ => FULL,
    }
}

/// What `cond` being true (`holds`) or false tells about the ranges of the names it compares: for
/// `x < e`, x lies below e's highest value, and so on. Only for `Facts::fixed` names, whose value
/// the test saw is the value they keep; anything else gets nothing, and the checks stay.
fn narrowings(cond: &Expr, holds: bool, facts: &Facts) -> Vec<(String, (i128, i128))> {
    let Expr::Compare { op, left, right } = cond else { return Vec::new() };
    let flip = |op: &str| match op {
        "<" => ">",
        "<=" => ">=",
        ">" => "<",
        ">=" => "<=",
        "==" => "==",
        _ => "!=",
    };
    let negate = |op: &str| match op {
        "<" => ">=",
        "<=" => ">",
        ">" => "<=",
        ">=" => "<",
        "==" => "!=",
        _ => "==",
    };
    let mut found = Vec::new();
    for (name, other, op) in [(left, right, op.as_str()), (right, left, flip(op))] {
        let Expr::Var(name) = &**name else { continue };
        let Some(&(lo, hi)) = facts.ranges.get(name).filter(|_| facts.fixed.contains(name)) else { continue };
        let (elo, ehi) = range(other, facts);
        let (lo, hi) = match if holds { op } else { negate(op) } {
            "<" => (lo, hi.min(ehi - 1)),
            "<=" => (lo, hi.min(ehi)),
            ">" => (lo.max(elo + 1), hi),
            ">=" => (lo.max(elo), hi),
            "==" => (lo.max(elo), hi.min(ehi)),
            _ => continue,
        };
        // an empty range means the code is never reached; any range is then right, so keep the old
        if lo <= hi {
            found.push((name.clone(), (lo, hi)));
        }
    }
    found
}

/// Narrows ranges for the code emitted next, remembering the old ones in `undo`.
fn narrow(cx: &mut Cx, found: Vec<(String, (i128, i128))>, undo: &mut Vec<(String, (i128, i128))>) {
    for (name, range) in found {
        undo.push((name.clone(), cx.facts.ranges[&name]));
        cx.facts.ranges.insert(name, range);
    }
}

fn restore(cx: &mut Cx, undo: Vec<(String, (i128, i128))>) {
    for (name, range) in undo.into_iter().rev() {
        cx.facts.ranges.insert(name, range);
    }
}

/// Whether running `stmts` always ends in a `return`, so code after them in the same block runs
/// only when they are skipped.
fn always_returns(stmts: &[Stmt]) -> bool {
    stmts.iter().any(|stmt| match &stmt.kind {
        StmtKind::Return(_) => true,
        StmtKind::If { then_body: a, else_body: b, .. } | StmtKind::Match { ok_body: a, err_body: b, .. } => always_returns(a) && always_returns(b),
        _ => false,
    })
}

/// The parts of a fib-like function that `emit_function` may compile as one call plus a loop:
///
/// ```text
/// fn f(n: Int) -> Int:
///     if n < K:             (or n <= K)
///         return n          (or a literal, which is never negative)
///     return f(n - a) + f(n - b)    (literals a, b >= 1)
/// ```
///
/// with no keys and nothing else in it, so it is pure. It qualifies only when the recursion can
/// never reach a negative base: it recurses when n >= t (t = K, or K + 1 for <=), and t >= a, b
/// means every recursive call gets at least 0. Then every value the sum adds up is at least 0, so
/// adding them in another order traps on overflow exactly when the original does, and otherwise
/// gives the same total. A call with n < t at the top returns its base and adds nothing.
struct SelfSum<'a> {
    param: &'a str,
    cond: &'a Expr,
    base: &'a Expr,
    first: &'a Expr,
    next: &'a Expr,
}

fn self_sum(function: &Function) -> Option<SelfSum<'_>> {
    let [param] = function.params.as_slice() else { return None };
    if param.ty != "Int" || function.return_type.as_deref() != Some("Int") || !function.uses.is_empty() {
        return None;
    }
    let n = param.name.as_str();
    let [guard, last] = function.body.as_slice() else { return None };
    let StmtKind::If { cond, then_body, else_body } = &guard.kind else { return None };
    let Expr::Compare { op, left, right } = cond else { return None };
    let (Expr::Var(x), Expr::Int(k)) = (&**left, &**right) else { return None };
    let t = match op.as_str() {
        "<" => *k as i128,
        "<=" => *k as i128 + 1,
        _ => return None,
    };
    let ([then], true) = (then_body.as_slice(), else_body.is_empty()) else { return None };
    let StmtKind::Return(base) = &then.kind else { return None };
    let StmtKind::Return(Expr::Binary { op: '+', left: first, right: second }) = &last.kind else { return None };
    // f(n - c) with a literal c >= 1: returns c
    let step = |call: &Expr| -> Option<i128> {
        let Expr::Call { name, args } = call else { return None };
        let [Expr::Binary { op: '-', left, right }] = args.as_slice() else { return None };
        match (&**left, &**right) {
            (Expr::Var(m), Expr::Int(c)) if name == &function.name && m == n && *c >= 1 => Some(*c as i128),
            _ => None,
        }
    };
    let (a, b) = (step(first)?, step(second)?);
    let base_ok = match base {
        Expr::Var(m) => m == n,
        Expr::Int(c) => *c >= 0,
        _ => false,
    };
    let Expr::Call { args, .. } = &**second else { return None };
    (x == n && base_ok && t >= a.max(b)).then_some(SelfSum { param: n, cond, base, first, next: &args[0] })
}

/// `acc + x` with acc and x on the stack, checked unless a dev-only bench build turns checks off.
fn add_checked(cx: &mut Cx) -> String {
    if crate::bench("SENTINEL_BENCH_NO_OVERFLOW").is_some() {
        "i64.add\n    ".into()
    } else {
        format!("{CHECKED_ADD}{}\n    ", checked_end(at(cx)))
    }
}

/// `a - a / m * m` (the remainder, spelled without `%`) for one name `a` and a constant
/// `m >= 1`: returns m. Neither its `*` nor its `-` can overflow, whatever `a` is.
fn remainder(expr: &Expr) -> Option<i128> {
    let Expr::Binary { op: '-', left, right } = expr else { return None };
    let Expr::Binary { op: '*', left: quot, right: m } = &**right else { return None };
    let Expr::Binary { op: '/', left: a, right: m2 } = &**quot else { return None };
    match (&**left, &**a, &**m, &**m2) {
        (Expr::Var(x), Expr::Var(y), Expr::Int(m), Expr::Int(m2)) if x == y && m == m2 && *m >= 1 => Some(*m as i128),
        _ => None,
    }
}

/// Whether checked `+ - *` in `expr` can be emitted unchecked: its exact result always fits.
fn fits(expr: &Expr, facts: &Facts) -> bool {
    let (lo, hi) = exact_range(expr, facts);
    FULL.0 <= lo && hi <= FULL.1
}

#[cfg(test)]
thread_local! {
    /// Tests set this to compile with every check kept, and no call turned into a loop (see
    /// `SelfSum`), to compare against the analysis.
    pub static KEEP_CHECKS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Whether to keep even the checks `Facts` proves can't fail (only ever true in tests).
fn keep_checks() -> bool {
    #[cfg(test)]
    return KEEP_CHECKS.with(|keep| keep.get());
    #[cfg(not(test))]
    false
}

/// Whether `list[index]` is always in bounds, so it needs no check: the index is the counter of an
/// enclosing `for i in range(start, len(list))` whose start is at least 0 and whose body never
/// assigns `list`, or it provably lies within a never-assigned list literal.
fn safe_index(list: &Expr, index: &Expr, cx: &Cx) -> bool {
    let Expr::Var(list) = list else { return false };
    if keep_checks() {
        return false;
    }
    if let Expr::Var(i) = index
        && cx.bounded.iter().any(|(counter, bound)| counter == i && bound == list)
    {
        return true;
    }
    let (lo, hi) = range(index, &cx.facts);
    cx.facts.lens.get(list).is_some_and(|&len| lo >= 0 && hi < len)
}

#[cfg(test)]
pub fn to_wat(function: &Function, locals: &HashMap<String, String>) -> Result<String, String> {
    module_to_wat(std::slice::from_ref(function), &[], std::slice::from_ref(locals), &function.name)
}

/// One module holding every function. Only `main`, each `export fn` and `entry` are exported: an
/// embedder can't call an inner function directly and hand it raw key handles its callers never had.
/// `entry` is the function the CLI or a test runs (`main` for both the CLI and `Program`).
/// `locals` is the type checker's output, one map per function.
pub fn module_to_wat(functions: &[Function], records: &[Record], locals: &[HashMap<String, String>], entry: &str) -> Result<String, String> {
    let mut module = String::from("(module\n");
    for (name, param, result) in BUILTINS {
        let result = if result.is_empty() { String::new() } else { format!(" (result {result})") };
        module.push_str(&format!(
            "  (import \"{IMPORTS}\" \"{name}\" (func ${name} (param {param}){result}))\n"
        ));
    }
    module.push_str(&format!("  (import \"{IMPORTS}\" \"args\" (func $rt.args (result i32)))\n"));
    let mut data = Vec::new();
    let mut funcs = String::new();
    for (function, locals) in functions.iter().zip(locals) {
        let export = function.exported || function.name == "main" || function.name == entry;
        // A function that frees saves the heap mark on entry and writes it back on return,
        // unless nothing in it can take memory, so there is nothing to give back.
        funcs.push_str(&emit_function(function, export, &mut Cx { functions, records, locals, data: &mut data, frees: false, loops: Vec::new(), name: &function.name, at: None, facts: facts(function), bounded: Vec::new() })?);
    }
    let pages = data.len() / 65536 + 1;
    module.push_str(&format!("  (memory (export \"rt.memory\") {pages})\n"));
    module.push_str(&format!("  (global $rt.heap (mut i32) (i32.const {}))\n", data.len()));
    // -1, or the Text naming the function a trap is about to stop (set only right before one).
    module.push_str("  (global $rt.where (export \"rt.where\") (mut i32) (i32.const -1))\n");
    // Fresh memory is all zeros, so data that is only zeros (like the std's "" literals) needs no
    // segment; a segment also costs fuel when the module is instantiated, before `main` runs.
    if data.iter().any(|&b| b != 0) {
        let bytes: String = data.iter().map(|b| format!("\\{:02x}", b)).collect();
        module.push_str(&format!("  (data (i32.const 0) \"{bytes}\")\n"));
    }
    module.push_str(RUNTIME);
    module.push_str(&funcs);
    module.push_str(")\n");
    Ok(module)
}

fn emit_function(function: &Function, export: bool, cx: &mut Cx) -> Result<String, String> {
    cx.frees = frees(function) && block_allocates(&function.body, cx);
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
        // Nor are main's command-line values: the host copies them in as a List(Text).
        if function.name == "main" && param.ty == "List(Text)" {
            locals.push_str(&format!(" (local ${} i32)", param.name));
            body.push_str(&format!("call $rt.args\n    local.set ${}\n    ", param.name));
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

    // Scratch for the checks emitted inline (see `CHECKED_ADD` and `CHECKED_INDEX`).
    locals.push_str(" (local $rt.a i64) (local $rt.b i64) (local $rt.r i64) (local $rt.l i32)");
    if cx.frees {
        locals.push_str(" (local $rt.mark i32)");
        body.push_str("global.get $rt.heap\n    local.set $rt.mark\n    ");
    }
    match self_sum(function).filter(|_| !keep_checks()) {
        // f(n - a) + f(n - b) as a call and a loop: acc + f(n - a), then n - b, and again, until
        // the base, which returns acc + base. See `SelfSum` for why the result and traps are the same.
        Some(SelfSum { param, cond, base, first, next }) => {
            locals.push_str(" (local $rt.acc i64)");
            body.push_str("loop $rt.again\n    ");
            emit_expr(cond, cx, &mut body)?;
            body.push_str("if\n    local.get $rt.acc\n    ");
            emit_expr(base, cx, &mut body)?;
            body.push_str(&add_checked(cx));
            body.push_str("return\n    end\n    ");
            let mut undo = Vec::new();
            narrow(cx, narrowings(cond, false, &cx.facts), &mut undo);
            body.push_str("local.get $rt.acc\n    ");
            emit_expr(first, cx, &mut body)?;
            body.push_str(&add_checked(cx));
            body.push_str("local.set $rt.acc\n    ");
            emit_expr(next, cx, &mut body)?;
            restore(cx, undo);
            body.push_str(&format!("local.set ${param}\n    br $rt.again\n    end\n    "));
        }
        None => emit_block(&function.body, cx, &mut locals, &mut body)?,
    }
    if cx.frees && function.return_type.is_none() {
        body.push_str(FREE_FRAME);
    }
    // Wasm cannot see that every path returned (the type checker guarantees it), so
    // mark the fall-through after an if/else as unreachable to satisfy validation.
    if function.return_type.is_some() {
        body.push_str("unreachable\n    ");
    }

    let export = if export { format!(" (export \"{}\")", function.name) } else { String::new() };
    Ok(format!(
        "  (func ${name}{export}{}{}{}\n    {}  )\n",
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
        "Bool" | "Text" => Ok("i32"),
        boxed if boxed.starts_with("Result(") || boxed.starts_with("List(") => Ok("i32"),
        "File" | "Net" | "Clock" | "Random" | "Warden" => Ok("i32"),
        // Any other name the type checker accepted is a record, held as a pointer.
        other if other.starts_with(|c: char| c.is_ascii_uppercase()) => Ok("i32"),
        other => Err(other),
    }
}

/// Checked `a + b`, `a - b` and `a * b`, with both operands on the stack, each one test and no call
/// on the path that doesn't overflow. Add and sub overflowed when the result's sign differs from
/// both operands' (add) or from a's while a and b differ in sign (sub). Mul takes the full 128-bit
/// product (wide-arithmetic `i64.mul_wide_s`, which Cranelift lowers to `mul` and `smulh` on arm64):
/// it fits in 64 bits exactly when the high half is the low half's sign spread over 64 bits.
const CHECKED_ADD: &str = "local.set $rt.b\n    local.tee $rt.a\n    local.get $rt.b\n    i64.add\n    local.tee $rt.r\n    local.get $rt.a\n    i64.xor\n    local.get $rt.r\n    local.get $rt.b\n    i64.xor\n    i64.and";
const CHECKED_SUB: &str = "local.set $rt.b\n    local.tee $rt.a\n    local.get $rt.b\n    i64.sub\n    local.tee $rt.r\n    local.get $rt.a\n    i64.xor\n    local.get $rt.a\n    local.get $rt.b\n    i64.xor\n    i64.and";
const CHECKED_MUL: &str = "i64.mul_wide_s\n    local.set $rt.b\n    local.tee $rt.r\n    i64.const 63\n    i64.shr_s\n    local.get $rt.b\n    i64.ne\n    if\n    i32.const {at}\n    call $rt.overflow\n    end\n    local.get $rt.r";

fn checked_end(at: usize) -> String {
    format!("\n    i64.const 0\n    i64.lt_s\n    if\n    i32.const {at}\n    call $rt.overflow\n    end\n    local.get $rt.r")
}

/// `list[index]` with the list and the index on the stack: an index outside 0..len (negative ones
/// too, as unsigned) traps, so a read never lands next to the list. Then the item at 4 + 8 * index.
const CHECKED_INDEX: &str = "local.set $rt.a\n    local.tee $rt.l\n    i32.load\n    i64.extend_i32_u\n    local.get $rt.a\n    i64.le_u\n    if\n    unreachable\n    end\n    local.get $rt.l\n    local.get $rt.a\n    ";
const INDEX: &str = "i32.wrap_i64\n    i32.const 3\n    i32.shl\n    i32.add\n    i64.load offset=4\n    ";

const FREE_FRAME: &str = "local.get $rt.mark\n    global.set $rt.heap\n    ";

// Wasm locals must be declared at the top of the function, so blocks collect them into `locals`.
fn emit_block(stmts: &[Stmt], cx: &mut Cx, locals: &mut String, out: &mut String) -> Result<(), String> {
    // ranges narrowed by an `if` that returns hold until this block ends
    let mut undo = Vec::new();
    for stmt in stmts {
        match &stmt.kind {
            StmtKind::Let { name, value, .. } => {
                let ty = &cx.locals[name];
                let wasm_ty = wasm_type(ty).map_err(|t| format!("let '{}': type {} is not compiled yet", name, t))?;
                locals.push_str(&format!(" (local ${} {})", name, wasm_ty));
                emit_expr(value, cx, out)?;
                out.push_str(&format!("local.set ${}\n    ", name));
            }
            StmtKind::Assign { name, value } => {
                emit_expr(value, cx, out)?;
                out.push_str(&format!("local.set ${name}\n    "));
            }
            StmtKind::Break => {
                // The type checker allows break only inside a loop.
                let (var, resets) = cx.loops.last().cloned().ok_or("break outside a loop")?;
                if resets {
                    out.push_str(&format!("local.get ${var}.mark\n    global.set $rt.heap\n    "));
                }
                out.push_str(&format!("br ${var}.exit\n    "));
            }
            StmtKind::Return(expr) => {
                emit_expr(expr, cx, out)?;
                if cx.frees {
                    out.push_str(FREE_FRAME);
                }
                out.push_str("return\n    ");
            }
            StmtKind::If { cond, then_body, else_body } => {
                let (yes, no) = (narrowings(cond, true, &cx.facts), narrowings(cond, false, &cx.facts));
                emit_expr(cond, cx, out)?;
                out.push_str("if\n    ");
                let mut inner = Vec::new();
                narrow(cx, yes.clone(), &mut inner);
                emit_block(then_body, cx, locals, out)?;
                restore(cx, std::mem::take(&mut inner));
                out.push_str("else\n    ");
                narrow(cx, no.clone(), &mut inner);
                emit_block(else_body, cx, locals, out)?;
                restore(cx, inner);
                out.push_str("end\n    ");
                // The rest of this block runs only if the branch that returns was not taken.
                match (always_returns(then_body), always_returns(else_body)) {
                    (true, false) => narrow(cx, no, &mut undo),
                    (false, true) => narrow(cx, yes, &mut undo),
                    _ => {}
                }
            }
            StmtKind::Match { value, ok_name, ok_body, err_name, err_body } => {
                // `.` can't appear in a Sentinel name, so the cell's local never clashes.
                let cell = format!("{}.cell", ok_name);
                let ok_ty = wasm_type(&cx.locals[ok_name]).map_err(|t| format!("type {} is not compiled yet", t))?;
                locals.push_str(&format!(" (local ${cell} i32) (local ${ok_name} {ok_ty}) (local ${err_name} i32)"));
                emit_expr(value, cx, out)?;
                out.push_str(&format!(
                    "local.tee ${cell}\n    i32.load\n    i32.eqz\n    if\n    local.get ${cell}\n    {ok_ty}.load offset=4\n    local.set ${ok_name}\n    "
                ));
                emit_block(ok_body, cx, locals, out)?;
                out.push_str(&format!("else\n    local.get ${cell}\n    i32.load offset=4\n    local.set ${err_name}\n    "));
                emit_block(err_body, cx, locals, out)?;
                out.push_str("end\n    ");
            }
            StmtKind::For { var, start, end, body } => {
                // Both bounds are read once, before the first pass, and nothing can assign to the
                // counter, so the pass count is fixed at entry. `i < end` before `+ 1` means no overflow.
                let end_local = format!("{var}.end");
                let mark = format!("{var}.mark");
                // A pass's values die with it, unless one was assigned outward (a `return` inside
                // the pass leaves before the reset, and a `break` resets before it leaves); a body
                // that can't take memory has nothing to give back.
                let resets = !assigns_outward(body, cx) && block_allocates(body, cx);
                locals.push_str(&format!(" (local ${var} i64) (local ${end_local} i64) (local ${mark} i32)"));
                emit_expr(start, cx, out)?;
                out.push_str(&format!("local.set ${var}\n    "));
                emit_expr(end, cx, out)?;
                out.push_str(&format!("local.set ${end_local}\n    "));
                if resets {
                    out.push_str(&format!("global.get $rt.heap\n    local.set ${mark}\n    "));
                }
                out.push_str(&format!(
                    "block ${var}.exit\n    loop\n    local.get ${var}\n    local.get ${end_local}\n    i64.ge_s\n    br_if 1\n    "
                ));
                cx.loops.push((var.clone(), resets));
                // `for i in range(start, len(xs))`: start >= 0 and i < len(xs) on every pass, as long
                // as the body never makes xs another list (lists themselves never change length).
                let mut changed = HashSet::new();
                assigned(body, &mut changed);
                let bound = match end {
                    Expr::Call { name, args } if name == "len" => match args.as_slice() {
                        [Expr::Var(list)] if !changed.contains(list.as_str()) => Some(list.clone()),
                        _ => None,
                    },
                    _ => None,
                };
                let bounded = bound.filter(|_| range(start, &cx.facts).0 >= 0 && cx.facts.ranges.contains_key(var));
                if let Some(list) = &bounded {
                    cx.bounded.push((var.clone(), list.clone()));
                }
                emit_block(body, cx, locals, out)?;
                if bounded.is_some() {
                    cx.bounded.pop();
                }
                cx.loops.pop();
                if resets {
                    out.push_str(&format!("local.get ${mark}\n    global.set $rt.heap\n    "));
                }
                out.push_str(&format!("local.get ${var}\n    i64.const 1\n    i64.add\n    local.set ${var}\n    br 0\n    end\n    end\n    "));
            }
            StmtKind::Expr(expr) => {
                emit_expr(expr, cx, out)?;
                let returns_nothing = match expr {
                    Expr::Call { name, .. } => match cx.functions.iter().find(|f| &f.name == name) {
                        Some(f) => f.return_type.is_none(),
                        None => BUILTINS.iter().any(|b| b.0 == name && b.2.is_empty()),
                    },
                    _ => false,
                };
                if !returns_nothing {
                    out.push_str("drop\n    ");
                }
            }
        }
    }
    restore(cx, undo);
    Ok(())
}

/// The wasm type of a checked expression. `+`, `==` and `!=` only ever see Int or Text,
/// so for them i32 means Text.
fn expr_wasm_type(expr: &Expr, cx: &Cx) -> &'static str {
    wasm_type(&type_name(expr, cx)).unwrap_or("i32")
}

/// The type of a checked expression, as a program would write it.
fn type_name(expr: &Expr, cx: &Cx) -> String {
    match expr {
        Expr::Int(_) => "Int".into(),
        Expr::Str(_) => "Text".into(),
        Expr::Bool(_) | Expr::Compare { .. } | Expr::Logic { .. } | Expr::Not(_) => "Bool".into(),
        Expr::Binary { left, .. } => type_name(left, cx),
        Expr::Var(name) => cx.locals[name].clone(),
        // the items of an empty list are never looked at
        Expr::List(items) => format!("List({})", items.first().map_or("Int".into(), |item| type_name(item, cx))),
        Expr::Index { list, .. } => {
            let list = type_name(list, cx);
            list.strip_prefix("List(").and_then(|rest| rest.strip_suffix(')')).unwrap_or("Int").to_string()
        }
        Expr::Field { value, field } => field_of(value, field, cx).1,
        Expr::Call { name, args } => match cx.functions.iter().find(|f| &f.name == name) {
            Some(f) => f.return_type.clone().unwrap_or_default(),
            None => match name.as_str() {
                "len" | "fetch" | "now" | "roll" => "Int".into(),
                "div" => "Result(Int)".into(),
                "read" | "err" => "Result(Text)".into(),
                "ok" => format!("Result({})", type_name(&args[0], cx)),
                "file_key" => "File".into(),
                "net_key" => "Net".into(),
                "clock_key" => "Clock".into(),
                "random_key" => "Random".into(),
                record => record.into(),
            },
        },
    }
}

/// A checked field access: the field's byte offset in its record, and its type.
fn field_of(value: &Expr, field: &str, cx: &Cx) -> (usize, String) {
    let record = type_name(value, cx);
    cx.records
        .iter()
        .find(|r| r.name == record)
        .and_then(|r| r.fields.iter().position(|f| f.name == field).map(|place| (4 + 8 * place, r.fields[place].ty.clone())))
        .unwrap_or((4, "Int".into()))
}

/// Allocates `[len][8-byte cell]...` and stores each value in turn, leaving the pointer on the stack.
fn emit_cells(values: &[Expr], cx: &mut Cx, out: &mut String) -> Result<(), String> {
    out.push_str(&format!("i32.const {}\n    call $rt.list_new\n    ", values.len()));
    for (index, value) in values.iter().enumerate() {
        out.push_str(&format!("i32.const {index}\n    "));
        emit_expr(value, cx, out)?;
        if expr_wasm_type(value, cx) == "i32" {
            out.push_str("i64.extend_i32_u\n    ");
        }
        out.push_str("call $rt.list_set\n    ");
    }
    Ok(())
}

fn emit_expr(expr: &Expr, cx: &mut Cx, out: &mut String) -> Result<(), String> {
    match expr {
        Expr::Int(n) => out.push_str(&format!("i64.const {}\n    ", n)),
        Expr::Bool(b) => out.push_str(&format!("i32.const {}\n    ", *b as i32)),
        Expr::Str(text) => {
            // A literal is laid out once in the static data, as `[len][bytes]`.
            out.push_str(&format!("i32.const {}\n    ", cx.data.len()));
            cx.data.extend_from_slice(&(text.len() as u32).to_le_bytes());
            cx.data.extend_from_slice(text.as_bytes());
        }
        Expr::Var(name) => out.push_str(&format!("local.get ${}\n    ", name)),
        Expr::Call { name, args } if name == "len" => {
            emit_expr(&args[0], cx, out)?;
            out.push_str("i32.load\n    i64.extend_i32_u\n    ");
        }
        Expr::Call { name, args } if cx.records.iter().any(|r| &r.name == name) => emit_cells(args, cx, out)?,
        Expr::Call { name, args } if name == "div" => {
            emit_expr(&args[0], cx, out)?;
            emit_expr(&args[1], cx, out)?;
            emit_expr(&Expr::Str("division by zero".to_string()), cx, out)?;
            emit_expr(&Expr::Str("division overflow".to_string()), cx, out)?;
            out.push_str("call $rt.div\n    ");
        }
        Expr::Call { name, args } if name == "ok" || name == "err" => {
            out.push_str(if name == "ok" { "i32.const 0\n    " } else { "i32.const 1\n    " });
            emit_expr(&args[0], cx, out)?;
            if expr_wasm_type(&args[0], cx) == "i32" {
                out.push_str("i64.extend_i32_u\n    ");
            }
            out.push_str("call $rt.cell\n    ");
        }
        Expr::Call { name, args } => {
            // A Warden parameter, or main's List(Text), is not a wasm parameter, so its argument is not pushed.
            let functions = cx.functions;
            let callee = functions.iter().find(|f| &f.name == name);
            for (index, arg) in args.iter().enumerate() {
                let host_given = |f: &Function| f.params.get(index).is_some_and(|p| p.ty == "Warden" || (f.name == "main" && p.ty == "List(Text)"));
                if callee.is_some_and(host_given) {
                    continue;
                }
                emit_expr(arg, cx, out)?;
            }
            out.push_str(&format!("call ${}\n    ", name));
        }
        Expr::List(items) => emit_cells(items, cx, out)?,
        Expr::Field { value, field } => {
            let (offset, ty) = field_of(value, field, cx);
            emit_expr(value, cx, out)?;
            // An i32 field was widened with its high bytes zero, so its low 4 bytes are the value.
            out.push_str(&format!("{}.load offset={offset}\n    ", wasm_type(&ty).unwrap_or("i32")));
        }
        Expr::Index { list, index } => {
            let safe = safe_index(list, index, cx);
            emit_expr(list, cx, out)?;
            emit_expr(index, cx, out)?;
            // read directly when the index is proven in bounds
            if !safe {
                out.push_str(CHECKED_INDEX);
            }
            out.push_str(INDEX);
            if expr_wasm_type(expr, cx) == "i32" {
                out.push_str("i32.wrap_i64\n    ");
            }
        }
        Expr::Compare { op, left, right } => {
            let text = expr_wasm_type(left, cx) == "i32";
            emit_expr(left, cx, out)?;
            emit_expr(right, cx, out)?;
            let instr = match op.as_str() {
                "==" if text => "call $rt.text_eq",
                "!=" if text => "call $rt.text_eq\n    i32.eqz",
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
        Expr::Logic { op, left, right } => {
            // The right side runs only if the left leaves the answer open.
            emit_expr(left, cx, out)?;
            out.push_str("if (result i32)\n    ");
            if *op == "or" {
                out.push_str("i32.const 1\n    else\n    ");
                emit_expr(right, cx, out)?;
            } else {
                emit_expr(right, cx, out)?;
                out.push_str("else\n    i32.const 0\n    ");
            }
            out.push_str("end\n    ");
        }
        Expr::Not(value) => {
            emit_expr(value, cx, out)?;
            out.push_str("i32.eqz\n    ");
        }
        Expr::Binary { op, left, right } => {
            let text = expr_wasm_type(left, cx) == "i32";
            // An Int operation whose exact result provably fits in i64 can't overflow (see `Facts`).
            let safe = !text && !keep_checks() && fits(expr, &cx.facts);
            let divisor = range(right, &cx.facts);
            emit_expr(left, cx, out)?;
            emit_expr(right, cx, out)?;
            let instr = match *op {
                '+' if text => "call $rt.text_join",
                '+' if safe => "i64.add",
                '-' if safe => "i64.sub",
                '*' if safe => "i64.mul",
                // dev-only (bench builds): plain wrapping arithmetic, to measure what the checks cost
                '+' | '-' | '*' if crate::bench("SENTINEL_BENCH_NO_OVERFLOW").is_some() => match *op {
                    '+' => "i64.add",
                    '-' => "i64.sub",
                    _ => "i64.mul",
                },
                '+' => &format!("{CHECKED_ADD}{}", checked_end(at(cx))),
                '-' => &format!("{CHECKED_SUB}{}", checked_end(at(cx))),
                '*' => &CHECKED_MUL.replace("{at}", &at(cx).to_string()),
                // a divisor that is never 0 or -1 can never trap
                '/' if !keep_checks() && (divisor.0 >= 1 || divisor.1 <= -2) => "i64.div_s",
                // traps on a zero divisor and on MIN / -1; div(a, b) is the handled form
                '/' => &format!("i32.const {}\n    call $rt.quot", at(cx)),
                '%' if !keep_checks() && (divisor.0 >= 1 || divisor.1 <= -1) => "i64.rem_s",
                '%' => &format!("i32.const {}\n    call $rt.rem", at(cx)),
                other => return Err(format!("no instruction for operator '{}'", other)),
            };
            out.push_str(instr);
            out.push_str("\n    ");
        }
    }
    Ok(())
}
