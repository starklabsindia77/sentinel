# Sentinel security model

This document says what Sentinel's permission keys protect against today, what they don't, and what you have to trust. It describes the code as it is now, not a plan. Sentinel is an early research prototype and hasn't had an outside security review. Don't rely on it as a sandbox.

Every claim below names the code or test that backs it. Tests run with `cargo test`. Where a claim has no test, it says so.

## 1. Threat model

**Trusted:**

- **The embedding app.** This is the program that compiles Sentinel source, builds a `Host`, and runs the module in Wasmtime: `sentinel run` (`cli` in `src/lib.rs`), or a Python app using the `sentinel-lang` package (`python/`), which wraps the same library (`Program` in `src/program.rs`). It decides which function to call, with which values, and which keys and limits each call gets.
- **The host** (`src/host.rs`). It issues keys and does the actual file reads, clock reads and random rolls.
- **The person granting flags.** Whoever runs `sentinel run app.sen` chooses, with `--allow-file path` (repeatable), `--allow-clock` and `--allow-random`, which files and directories the program may read and whether it may use the clock or randomness. Sentinel doesn't check whether those choices are wise.

**Untrusted:**

- **The Sentinel program, such as a plugin.** It's assumed to be hostile: it may try to reach files, the network, the clock or randomness without being given a key, or to forge or smuggle a key.

**What counts as untrusted input:** Sentinel *source* that goes through this compiler. A hand-written or modified WebAssembly module linked against the host imports skips every compile-time rule. Against such a module the host still checks each handle's kind (section 2.2), but nothing stops it from making keys out of the Warden handle, which is always `0` (`WARDEN` in `src/host.rs`). Running Wasm that this compiler didn't produce is out of scope.

## 2. What Sentinel guarantees today

These hold *only if* the compiler, the host and Wasmtime are correct (see sections 3 and 4).

### 2.1 Compile-time key rules (`src/typeck.rs`)

Tests named below live in `src/lib.rs` unless marked `stress`, which means the table in `key_bypass_attempts_are_rejected` in `src/stress.rs`.

| Rule | Enforced in | Tests |
|---|---|---|
| Using a key (`read`, `fetch`, `now`, `roll`) or creating one (`file_key`, `net_key`, `clock_key`, `random_key`) needs that key in the function's `uses` list. | `call_type`, through each `Builtin`'s `needs` | `key_use_must_be_listed`; stress "needs the File key"; `examples/reject_missing_uses.sen` |
| A caller must list every key its callees list, all the way up a call chain and through recursion. | `call_type`, loop over `callee.uses` | `caller_must_list_callee_keys`; stress "needs the Net key" and the recursive case; `examples/reject_callee_needs_net.sen` |
| Only `main` may take a `Warden` parameter. No function, `main` included, may return one. `Warden` can't appear in `uses`. | `check_function` | `only_main_gets_warden`; stress "only 'main' may receive a Warden", "may not return a Warden", "not a key type"; `examples/reject_warden_outside_main.sen`, `examples/reject_warden_returned.sen` |
| The only way to make a key is `*_key(warden)`, which needs a value of type `Warden`. | `builtin` parameter types, `check_args` | stress "expected Warden, found Int" |
| A key can't be made from an `Int`. A key can't be used as an `Int`, compared, added to, printed, or returned as `Int`. There is no conversion between them. | `type_of`, `check_args` | `int_is_not_a_key`; stress "expected File, found Int", "needs Int operands", "expected Text, found File"; `examples/reject_forged_handle.sen` |
| One key kind can't stand in for another: a File key isn't a Net key. | `check_args` | stress "expected Net, found File", "expected Clock, found Random" |
| A `Result` can't hold a key or a Warden, so `ok(...)` and `match` can't smuggle one. | `Payload` (Int, Bool, Text, a record or a List), `type_named`, `call_type` for `ok` | `result_type_rules`; stress "not 'File'", "not 'Warden'", "not Warden"; `examples/reject_key_in_result.sen` |
| Nor can a `List` or a record, however deep the data goes. A List holds only `Item` and a record field only `Payload`, and neither has a key in it. | `Item`, `Payload`, the record checks in `check_program` | `list_rules`, `record_rules`; stress "not 'List(File)'", "not 'Warden'", "expected In, found File"; `examples/reject_key_in_list.sen`, `examples/reject_key_in_record.sen`, `examples/reject_key_in_nested_record.sen` |
| `let` and `if`/`match` branches don't loosen any of these rules. | `check_block` | `let_does_not_bypass_key_rules`, `key_rules_apply_inside_branches` |
| Built-in names (`read`, `file_key`, `ok`, ...) can't be redefined, and no function can be defined twice. | `check_program` | stress "built-in name", "defined twice" |
| An `export fn` other than `main` takes only `Int`, `Bool`, `Text`, a `List`, a record or a key, never a `Warden` or a `Result`, and returns only `Int`, `Bool`, `Text`, a `List`, a record or nothing, never a key. So nothing a host passes in is a key, and no key or Warden ever leaves the program. | `check_export` | stress `exports_reach_no_inner_function_and_smuggle_no_key`; `examples/reject_export_warden.sen`, `examples/reject_export_returns_key.sen` |

A function *may* receive a key as a parameter, keep it in a `let`, pass it on, or return it. It can return any key except a Warden. This is how keys are "passed down" (`passing_a_held_key_is_allowed`, `let_can_hold_a_key_from_the_warden`). A function can never get a key that no caller handed it.

### 2.2 Runtime checks (`src/host.rs`)

| Guarantee | Where | Tests |
|---|---|---|
| Wasm code holds only `i32` handles. The host owns the table that says what each handle is and what it covers. | `Host.keys`, `Key` | none (it follows from the structure) |
| Every key import checks its handle. A handle the host never issued, a negative one, or one of the wrong kind traps. | `Host::get`, `Host::check`, the match in `read` | `forged_and_wrong_kind_handles_fail` (hand-written Wasm, so the type checker is bypassed); `host_boundary_rejects_bad_input` (`src/stress.rs`) |
| New keys are issued only against a handle that is a Warden. | `Host::issue` | `host_boundary_rejects_bad_input` ("handle 1 is not a Warden", "handle 7 is not a Warden") |
| A File key opens only the paths the host allows (each `--allow-file`): an allowed file, or a file inside an allowed directory. Without the flag, `file_key` traps with "this host grants no File access". Every File key in a run covers the same set; the program can't widen it. | `Host.files`, `Host::start`, the `file_key` and `read` imports | `allowed_file_is_read`, `file_key_fails_when_host_grants_no_file`, `cli_runs_with_allow_file_and_refuses_without`, `cli_allows_several_files_and_passes_args`; `examples/reject_file_not_granted.sen`, `examples/read_two_files.sen`, `examples/read_allowed_dir.sen` |
| `read(file, path)` compares real paths, not strings. Each allowed path is resolved to its real path once, when the run starts; each requested path is resolved with `canonicalize` (relative to the working directory, `.`, `..` and every symlink resolved). Only that real path is opened, and only if it equals an allowed file or is inside an allowed directory, compared by whole path components (`allowed` doesn't cover `allowedx`). So `..` out of a directory, a symlink pointing out, absolute versus relative spellings, `//`, a trailing `/` on a file, a NUL byte, and letter-case tricks can't reach another file. Anything else is `err("path '...' is not covered ...")`, the same answer whether or not the path exists, so a program can't probe for files outside its set. | `Host::read_path`, `Host::covers`, `real_path` | `file_key_paths_cannot_escape` (`src/stress.rs`, 40+ attempts through a real program), `examples/read_path_not_covered.sen` |
| `main`'s `args: List(Text)` are plain Text the host copies in. A value after `--` that looks like a flag grants nothing. | the `args` import, `cli` | `cli_allows_several_files_and_passes_args`, `examples/main_args.sen` |
| Clock and Random keys are issued only when the host allows them (`--allow-clock`, `--allow-random`). Without the flag, `clock_key` / `random_key` trap with "this host grants no Clock access" / "no Random access". | `Host.clock`, `Host.random`, the `clock_key` and `random_key` imports | `clock_and_random_keys_work`, `cli_runs_with_allow_file_and_refuses_without`; stress "grants no Clock access", "grants no Random access"; `examples/reject_clock_not_granted.sen`, `examples/roll_granted.sen` |
| Net is always refused. `net_key` and `fetch` trap without doing anything. | the `net_key` and `fetch` imports | `net_key_is_refused_at_runtime`; stress "grants no Net access"; `examples/plugin_phones_home.sen` |
| Text pointers and lengths from Wasm are checked against the bounds of linear memory. A copy into Wasm too big for a wasm32 size is refused, not truncated. | `text_at`, `put` | `host_boundary_rejects_bad_input` |
| The runtime's bump allocator traps instead of wrapping its heap pointer and handing out memory that's already in use. | `$rt.alloc` in `RUNTIME` (`src/codegen.rs`) | `huge_allocations_trap` |
| Malformed source ends in an error, never a panic or a hang. Nesting deeper than 200 is rejected, counting both how deep the parser is and how tall an expression's tree has grown, since a chain like `a + b + c` grows the tree without nesting. | `MAX_DEPTH`, `join` in `src/parser.rs` | `mutated_examples_never_panic`, `random_bytes_never_panic`, `deep_nesting_is_an_error_not_a_crash` |
| A run is bounded. Wasmtime meters fuel (about one unit per wasm instruction, default 20 billion, about 0.5–2 s of work, `--max-fuel`); running out stops the program with "in function 'f': program ran out of fuel". Wasmtime also charges 16385 fuel to copy the module's data in before `main` runs, so under a limit that small the error names no function. Linear memory is capped (default 128 MiB, `--max-memory`), at instantiation and on every `memory.grow`. Output from `print` is capped (default 1 MiB, `--max-output`). | `run_with_output` and `runtime_error` (`src/main.rs`); `impl ResourceLimiter for Host`, the `print` import, `DEFAULT_FUEL` / `DEFAULT_MEMORY` / `DEFAULT_OUTPUT` (`src/host.rs`) | `limits_stop_runaway_programs`; `examples/reject_runaway_fib.sen` (`fib(50)` under the default limit) |
| Memory is given back. Each `for` pass, and each call whose result holds no pointer (`Int`, `Bool`, a key, or nothing), resets the bump allocator to the mark it took on entry. This is safe because nothing can be assigned or mutated, so a value made in a pass or call can only escape through the call's result. | `frees`, `FREE_FRAME` and the `For` arm of `emit_block` (`src/codegen.rs`) | `loops_and_int_calls_free_their_memory` (each case fails without the reset); `examples/long_text_loop.sen` (~180 MB built in all under the 128 MiB limit) |
| `Int` arithmetic never wraps. `+`, `-` and `*` are checked inline (`*` with `i64.mul_wide_s`: the high word must equal the sign of the low word); overflow stops the program with "integer overflow". `/` by zero stops it with "division by zero", and `MIN / -1` with "integer overflow". Each error names the function: before trapping, the module stores a pointer to that function's name in the exported global `rt.where`, and the runner reads it. `div(a, b)` returns `err` for both division cases instead. | `CHECKED_ADD`, `CHECKED_SUB`, `CHECKED_MUL`, `$rt.overflow`, `$rt.quot`, `$rt.div` (`src/codegen.rs`); `trapped_in`, `runtime_error` (`src/main.rs`) | `overflow_traps_instead_of_wrapping` (MIN, MAX, -1, 0 and the boundary operands of `*`), `division_by_zero_traps_as_err` (includes `i64::MIN / -1`), `div_returns_err_instead_of_trapping`; `examples/reject_overflow.sen`, `examples/safe_div.sen` |
| `xs[i]` checks `0 <= i < len(xs)` and stops the program otherwise. The check is emitted in place, not through a call. | `CHECKED_INDEX` (`src/codegen.rs`) | `list_rules`; `examples/reject_list_index_out_of_range.sen` |
| The compiler drops an overflow, division or bounds check only when it proves the check can't fail, and only from facts the language makes fixed: a `let` name never assigned anywhere in its function, a loop counter (which can't be assigned), integer literals, and lists (which can't change). Everything else counts as any `Int`. A `+ - *` loses its check when the interval of its result fits in an `i64`; `/` skips its test when the divisor's interval excludes 0 and -1; `a - a / m * m` lies strictly between `-abs(m)` and `abs(m)`; `xs[i]` loses its check when `i` counts `range(start, len(xs))` with `start >= 0` and `xs` isn't assigned in the loop, or when `xs` is a never-assigned list literal and `i`'s interval is inside its length. Intervals are computed in `i128`, so the analysis itself can't overflow. An `if` comparing such a name (an `Int` parameter, which can never be assigned, counts too) with `<`, `<=`, `>`, `>=`, `==` or `!=` narrows its interval: inside the branch where the test holds, inside the `else`, and for the rest of the block after an `if` whose other branch always ends in `return`. The narrowing ends with the block it was made in. | `Facts`, `range`, `fits`, `remainder`, `safe_index`, `narrowings`, `always_returns`, and the `If` and `For` arms of `emit_block` (`src/codegen.rs`) | `checks_the_compiler_proves_safe_are_dropped_and_no_others` and `guards_narrow_names_that_never_change` (which checks are dropped and which kept, and that kept ones still trap: assigned names, the wrong branch, a branch that doesn't return, nested blocks, the `i64` edges); `dropped_checks_never_change_behaviour` in `src/stress.rs` (120 random programs, 80 more built around guards, and every single guard at the `i64` edges, each compiled with and without dropped checks, must give the same result or the same error) |
| A fib-like function becomes one call and a loop only when that can't change its result or whether it traps. The function must have one `Int` parameter, return `Int`, use no keys and contain nothing but `if n < K: return base` (or `<=`) and `return f(n - a) + f(n - b)` with literals `a, b >= 1`, where `base` is `n` or a literal. The recursion must never reach a negative base: it recurses only for `n >= t` (`t` is `K`, or `K + 1` for `<=`), and `t >= a, b`. Then every value summed is at least 0, every partial sum in either order lies between 0 and the total, and both orders trap on overflow exactly when the total overflows. The loop makes fewer calls, so it uses less fuel and stack; fuel still bounds it, since every pass of the loop is charged. | `SelfSum`, `self_sum` and `emit_function` (`src/codegen.rs`) | `fib_like_recursion_becomes_a_loop_only_when_provably_the_same` (which functions qualify, results, overflow); `loops_from_recursion_never_change_behaviour` in `src/stress.rs` (240 fib-like functions and near misses, every result and trap compared with and without the loop) |
| `roll` draws from the operating system's cryptographic RNG (the `getrandom` crate) and redraws biased bytes, so each face has probability exactly 1/6. | `die_roll` and the `roll` import (`src/host.rs`) | `die_rolls_are_fair_and_redraw_the_biased_bytes` |
| A compiled module exports only `main` and the functions marked `export fn` (plus, for tests, the entry `compile` is asked for), and `rt.memory`, `rt.alloc` and `rt.where` (read-only use: which function trapped) for the host. `Program::call` (and so the Python package) checks the name against the program's own list of `main` and `export fn`s, never against the module's exports, so `rt.alloc` or an inner function can't be called by name. | `module_to_wat` (`src/codegen.rs`), `Program::call` (`src/program.rs`) | stress `exports_reach_no_inner_function_and_smuggle_no_key` |

**What the host does *not* check:** handles are sequential table indexes, and the host doesn't track which function holds which handle. The per-function `uses` rule exists only at compile time. At runtime, any code in the module that has a valid handle of the right kind can use it. That's fine for compiled Sentinel, because the type checker controls which functions ever see a handle, and since only the entry function is exported, code outside the module can't reach an inner one. It's also why the compiler is part of the trusted computing base.

Handles stay sequential on purpose. Making them random wouldn't stop compiled code, which never forges a handle, and it wouldn't stop hand-written Wasm either, which can still mint any key from the Warden handle `0`. A per-call key mask in the host would need every call to carry its key set through the host; that isn't built.

### 2.3 The embedding boundary (`src/program.rs`, `python/`)

A host app calls a compiled `Program` by name with plain values. Everything below is in the Rust library, so the CLI, the Python package and any later host (Node, a browser) share one implementation.

| Guarantee | Where | Tests |
|---|---|---|
| Only `main` and `export fn`s can be called. Any other name, including inner functions, standard library functions and `rt.*`, is refused before anything runs. | `Program::call` | stress `exports_reach_no_inner_function_and_smuggle_no_key`; pytest `test_non_exported_fn_is_refused` |
| A key is never an argument. The host fills each key parameter with a handle it issues for that call through the same `Host::grant` that `file_key(warden)` uses, so a File key covers exactly the host's allowed paths and Net is always refused. A value given where a key would go is one argument too many. | `Program::call`, `Host::grant_for_export`, `Host::grant` | stress (same test); pytest `test_keys_are_never_python_values`, `test_missing_grants_stop_the_call`, `test_file_key_covers_only_allowed_paths` |
| Values are checked against the parameter's type before the program runs: an `Int` must be an int (a Python `bool` is not), a record must have exactly its fields. Python ints outside 64 bits raise `OverflowError`; a value that contains itself, or nests more than 100 deep, is refused. Records nest at most 32 deep and never hold themselves, so copying a value can't run out of stack. | `Program::cell`, `to_value` (`python/src/lib.rs`) | `bad_values_are_refused_before_anything_runs`; pytest `test_wrong_types_are_refused`, `test_out_of_range_int_raises`, `test_self_containing_values_are_refused` |
| A result copied out can't be bigger than the memory limit. One Text, List or record can be used many times inside a result and each use is copied, so without this a small program could fill the host's memory. | `Program::read` | `a_result_that_blows_up_when_copied_is_stopped` |
| Values are copied in with the module's own allocator, so a huge argument meets the memory limit, and results are read back with every access bounds-checked. | `put`, `Program::read` | `limits_hold_per_call`; pytest `test_memory_limit` |
| Every call gets a fresh store and instance: a new key table, new memory, new output, and the call's own fuel, memory and output limits. Nothing one call made reaches the next. | `instantiate` (`src/lib.rs`) | `limits_hold_per_call`; pytest `test_each_call_is_fresh` |

## 3. What Sentinel does not guarantee

- **Freedom from bugs in the compiler, the host or Wasmtime.** A bug in the type checker or the code generator could let a program use a key it shouldn't have. A host bug could let a handle do more than it should. A Wasmtime bug could break isolation entirely. The tests above make this less likely but don't rule it out.
- **Wall-clock time limits.** The limit is fuel, not seconds. Time spent inside a host call (reading a large allowed file) isn't counted as fuel; that read is bounded by the memory limit instead. Call depth is bounded by Wasmtime's stack limit.
- **Protection from side channels and timing.** Nothing hides how long a program takes, how much memory it uses, or what it prints. A program with a Clock key can measure time. Side-channel resistance hasn't been looked at.
- **That every call frees its memory as soon as it returns.** A function returning Text, a List, a Result or a record keeps its scratch memory until the enclosing loop pass or `Int`-returning call ends (`RUNTIME` in `src/codegen.rs`, marked as a shortcut). Deep recursion through such a function can still reach the memory limit, which then stops it.
- **That arithmetic errors can be handled.** Overflow and `/` errors stop the whole program, and the program can't catch them; only `div(a, b)` turns division errors into a `Result`. There is no checked form of `+`, `-` or `*` that returns a `Result`.
- **Anything about the allowed files' contents.** The host reads a covered file fresh on every `read`, so a program sees whatever is there at that moment. Choosing safe paths is up to whoever grants the flags: allowing a directory allows everything in it, including files linked into it with hard links.
- **Protection from a process racing the host.** Between resolving a path and opening it, another process with write access to an allowed directory could swap a path component for a symlink. A Sentinel program can't write files, so only something outside it could do this. Opening each component without following links (`openat2` with `RESOLVE_BENEATH` on Linux) would close the gap.
- **That a missing path deep in an allowed directory says "file not found".** A missing file whose directory exists says so; one in a missing subdirectory gets the `not covered` err.
- **That the host app grants wisely.** `Host(allow_files=[...])` is the whole policy. Allowing a directory allows everything in it, and relative paths resolve against the app's working directory at each call. Sentinel can't tell a safe grant from a careless one.
- **Limits on compiling.** Fuel, memory and output limits apply to running a program, not to compiling it. Compiling runs in the host process (the parser caps nesting at 200, but a very large program still costs the host CPU and memory). Compile untrusted source with the same care as any parser input, for example off the request thread.
- **Isolation from the Python process.** The sandbox stops the Sentinel program, not the Python app around it. The app, its other libraries, and anything it does with a result are outside Sentinel's control. Calling back into Python is not possible today; if it comes, it will be a key of its own.
- **Safety for embedders that call the crate's internals.** `Program` exports only `main` and `export fn`s. The internal `compile(source, name)` that tests use also exports whichever entry it is asked for; it is not public.
- **Any outside review.** So far only the author and the automated tests have checked any of this.

## 4. Trusted computing base

If any of these is wrong, the guarantees above may not hold:

- **The Sentinel compiler:** the lexer (`src/lib.rs`), the parser (`src/parser.rs`), the type checker (`src/typeck.rs`), and the code generator with its runtime helpers (`src/codegen.rs`). The key rules are only as good as the type checker, and the code generator has to emit code that does what the checked program says.
- **The host:** `src/host.rs`, the runner in `src/lib.rs` (`instantiate`, `invoke`, `cli`), and the embedding API in `src/program.rs` (argument checks, copying values in and out).
- **For Python apps:** the bindings in `python/src/lib.rs` (they only convert values; every check is in the library), PyO3, and the CPython process itself.
- **Wasmtime** (51.0.2, set in `Cargo.toml`), which validates and runs the module and keeps it inside its linear memory.
- **The Rust toolchain**, along with the crates Sentinel depends on, including `getrandom` and the operating system's random number generator behind `roll`.

As with any program, the operating system and the hardware are trusted too.

## 5. Reporting a vulnerability

Please report suspected vulnerabilities privately, through GitHub's private vulnerability reporting. On the repository page, open the **Security** tab and choose **Report a vulnerability**. Please don't open a public issue for a security bug.

This section is a placeholder until a fuller policy exists.

## 6. What would raise confidence

None of these is done yet:

- **Coverage-guided fuzzing** with `cargo fuzz`. The compiler is now a library crate (`src/lib.rs`), so this is unblocked but not set up. Today's stress tests (`src/stress.rs`) use a seeded mutator, which can't steer itself toward code paths it hasn't reached.
- **An outside review:** security-minded people trying to break the key rules and the host before Sentinel is called safe anywhere public.
