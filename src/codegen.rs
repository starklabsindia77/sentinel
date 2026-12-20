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
  ;; an index outside 0..len (negative ones too, as unsigned) traps, so a list never reads past its items
  (func $rt.list_at (param $l i32) (param $i i64) (result i64)
    local.get $i
    local.get $l
    i32.load
    i64.extend_i32_u
    i64.ge_u
    if
      unreachable
    end
    local.get $l
    local.get $i
    i32.wrap_i64
    i32.const 8
    i32.mul
    i32.add
    i64.load offset=4)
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
  ;; a * b overflowed unless a is 0 or the wrapped product divided by a gives b back (MIN * -1 can't be divided back, so it is checked first)
  (func $rt.mul (param $a i64) (param $b i64) (param $at i32) (result i64) (local $r i64)
    local.get $a
    i64.const -1
    i64.eq
    local.get $b
    i64.const -9223372036854775808
    i64.eq
    i32.and
    if
      local.get $at
      call $rt.overflow
    end
    local.get $a
    local.get $b
    i64.mul
    local.set $r
    local.get $a
    i64.eqz
    i32.eqz
    if
      local.get $r
      local.get $a
      i64.div_s
      local.get $b
      i64.ne
      if
        local.get $at
        call $rt.overflow
      end
    end
    local.get $r)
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
  (func $rt.text_join (param $a i32) (param $b i32) (result i32) (local $p i32) (local $la i32) (local $lb i32)
    local.get $a
    i32.load
    local.set $la
    local.get $b
    i32.load
    local.set $lb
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

/// A function frees its memory on return unless its result could point into that memory.
fn frees(function: &Function) -> bool {
    function.return_type.as_deref().is_none_or(|ty| matches!(ty, "Int" | "Bool" | "File" | "Net" | "Clock" | "Random"))
}

#[cfg(test)]
pub fn to_wat(function: &Function, locals: &HashMap<String, String>) -> Result<String, String> {
    module_to_wat(std::slice::from_ref(function), &[], std::slice::from_ref(locals), &function.name)
}

/// One module holding every function. Only `entry` is exported: an embedder can't call an
/// inner function directly and hand it raw key handles its callers never had.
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
        let export = function.name == entry;
        funcs.push_str(&emit_function(function, export, &mut Cx { functions, records, locals, data: &mut data, frees: frees(function), loops: Vec::new(), name: &function.name, at: None })?);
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

    // Scratch for checked + and - (inlined, since they are the hottest operations): see `CHECKED`.
    locals.push_str(" (local $rt.a i64) (local $rt.b i64) (local $rt.r i64)");
    if cx.frees {
        locals.push_str(" (local $rt.mark i32)");
        body.push_str("global.get $rt.heap\n    local.set $rt.mark\n    ");
    }
    emit_block(&function.body, cx, &mut locals, &mut body)?;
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

/// Checked `a + b` and `a - b`, with both operands on the stack: overflow happened when the
/// result's sign differs from both operands' (add) or from a's while a and b differ in sign (sub).
const CHECKED_ADD: &str = "local.set $rt.b\n    local.tee $rt.a\n    local.get $rt.b\n    i64.add\n    local.tee $rt.r\n    local.get $rt.a\n    i64.xor\n    local.get $rt.r\n    local.get $rt.b\n    i64.xor\n    i64.and";
const CHECKED_SUB: &str = "local.set $rt.b\n    local.tee $rt.a\n    local.get $rt.b\n    i64.sub\n    local.tee $rt.r\n    local.get $rt.a\n    i64.xor\n    local.get $rt.a\n    local.get $rt.b\n    i64.xor\n    i64.and";
fn checked_end(at: usize) -> String {
    format!("\n    i64.const 0\n    i64.lt_s\n    if\n    i32.const {at}\n    call $rt.overflow\n    end\n    local.get $rt.r")
}

const FREE_FRAME: &str = "local.get $rt.mark\n    global.set $rt.heap\n    ";

// Wasm locals must be declared at the top of the function, so blocks collect them into `locals`.
fn emit_block(stmts: &[Stmt], cx: &mut Cx, locals: &mut String, out: &mut String) -> Result<(), String> {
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
                emit_expr(cond, cx, out)?;
                out.push_str("if\n    ");
                emit_block(then_body, cx, locals, out)?;
                out.push_str("else\n    ");
                emit_block(else_body, cx, locals, out)?;
                out.push_str("end\n    ");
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
                locals.push_str(&format!(" (local ${var} i64) (local ${end_local} i64) (local ${mark} i32)"));
                emit_expr(start, cx, out)?;
                out.push_str(&format!("local.set ${var}\n    "));
                emit_expr(end, cx, out)?;
                out.push_str(&format!(
                    "local.set ${end_local}\n    global.get $rt.heap\n    local.set ${mark}\n    block ${var}.exit\n    loop\n    local.get ${var}\n    local.get ${end_local}\n    i64.ge_s\n    br_if 1\n    "
                ));
                let resets = !assigns_outward(body, cx);
                cx.loops.push((var.clone(), resets));
                emit_block(body, cx, locals, out)?;
                cx.loops.pop();
                // A pass's values die with it, unless one was assigned outward (a `return` inside
                // the pass leaves before this point, and a `break` resets before it leaves).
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
    Ok(())
}

/// The wasm type of a checked expression. `+`, `==` and `!=` only ever see Int or Text,
/// so for them i32 means Text.
fn expr_wasm_type(expr: &Expr, cx: &Cx) -> &'static str {
    let named = |ty: &str| wasm_type(ty).unwrap_or("i32");
    match expr {
        Expr::Int(_) => "i64",
        Expr::Binary { left, .. } => expr_wasm_type(left, cx),
        Expr::Var(name) => named(&cx.locals[name]),
        Expr::Call { name, .. } => match cx.functions.iter().find(|f| &f.name == name) {
            Some(f) => f.return_type.as_deref().map_or("i32", named),
            None if name == "len" => "i64",
            None => BUILTINS.iter().find(|b| b.0 == name).map_or("i32", |b| b.2),
        },
        Expr::Bool(_) | Expr::Compare { .. } | Expr::Str(_) | Expr::List(_) => "i32",
        Expr::Index { list, .. } => item_wasm_type(list, cx),
        Expr::Field { value, field } => field_of(value, field, cx).1,
    }
}

/// A checked field access: the field's byte offset in its record, and its wasm type.
fn field_of(value: &Expr, field: &str, cx: &Cx) -> (usize, &'static str) {
    let record_name = match value {
        Expr::Var(name) => cx.locals[name].as_str(),
        Expr::Call { name, .. } => match cx.functions.iter().find(|f| &f.name == name) {
            Some(f) => f.return_type.as_deref().unwrap_or(""),
            None => name.as_str(),
        },
        _ => "",
    };
    cx.records
        .iter()
        .find(|r| r.name == record_name)
        .and_then(|r| r.fields.iter().position(|f| f.name == field).map(|place| (place, &r.fields[place])))
        .map_or((4, "i64"), |(place, f)| (4 + 8 * place, wasm_type(&f.ty).unwrap_or("i64")))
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

/// The wasm type of the items of a checked List expression.
fn item_wasm_type(list: &Expr, cx: &Cx) -> &'static str {
    let ty = match list {
        Expr::List(items) => return items.first().map_or("i64", |item| expr_wasm_type(item, cx)),
        Expr::Var(name) => cx.locals[name].as_str(),
        Expr::Call { name, .. } => cx.functions.iter().find(|f| &f.name == name).and_then(|f| f.return_type.as_deref()).unwrap_or(""),
        _ => "",
    };
    ty.strip_prefix("List(").and_then(|rest| rest.strip_suffix(')')).map_or("i64", |item| wasm_type(item).unwrap_or("i64"))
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
            out.push_str(&format!("{ty}.load offset={offset}\n    "));
        }
        Expr::Index { list, index } => {
            emit_expr(list, cx, out)?;
            emit_expr(index, cx, out)?;
            out.push_str("call $rt.list_at\n    ");
            if item_wasm_type(list, cx) == "i32" {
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
        Expr::Binary { op, left, right } => {
            let text = expr_wasm_type(left, cx) == "i32";
            emit_expr(left, cx, out)?;
            emit_expr(right, cx, out)?;
            let instr = match *op {
                '+' if text => "call $rt.text_join",
                // dev-only (bench builds): plain wrapping arithmetic, to measure what the checks cost
                '+' | '-' | '*' if crate::bench("SENTINEL_BENCH_NO_OVERFLOW").is_some() => match *op {
                    '+' => "i64.add",
                    '-' => "i64.sub",
                    _ => "i64.mul",
                },
                '+' => &format!("{CHECKED_ADD}{}", checked_end(at(cx))),
                '-' => &format!("{CHECKED_SUB}{}", checked_end(at(cx))),
                '*' => &format!("i32.const {}\n    call $rt.mul", at(cx)),
                // a constant divisor other than 0 and -1 can never trap
                '/' if matches!(**right, Expr::Int(n) if n != 0 && n != -1) => "i64.div_s",
                // traps on a zero divisor and on MIN / -1; div(a, b) is the handled form
                '/' => &format!("i32.const {}\n    call $rt.quot", at(cx)),
                other => return Err(format!("no instruction for operator '{}'", other)),
            };
            out.push_str(instr);
            out.push_str("\n    ");
        }
    }
    Ok(())
}
