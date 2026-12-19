# Sentinel security model

This document says what Sentinel's permission keys protect against today, what they don't, and what you have to trust. It describes the code as it is now, not a plan. Sentinel is an early research prototype and hasn't had an outside security review. Don't rely on it as a sandbox.

Every claim below names the code or test that backs it. Tests run with `cargo test`. Where a claim has no test, it says so.

## 1. Threat model

**Trusted:**

- **The embedding app.** This is the Rust program that compiles Sentinel source, builds a `Host`, and runs the module in Wasmtime. Today that's `sentinel run` (`cli` in `src/main.rs`). It decides which function to call and with which arguments.
- **The host** (`src/host.rs`). It issues keys and does the actual file reads, clock reads and random rolls.
- **The person granting flags.** Whoever runs `sentinel run app.sen` chooses, with `--allow-file path`, `--allow-clock` and `--allow-random`, which file the program may read and whether it may use the clock or randomness. Sentinel doesn't check whether those choices are wise.

**Untrusted:**

- **The Sentinel program, such as a plugin.** It's assumed to be hostile: it may try to reach files, the network, the clock or randomness without being given a key, or to forge or smuggle a key.

**What counts as untrusted input:** Sentinel *source* that goes through this compiler. A hand-written or modified WebAssembly module linked against the host imports skips every compile-time rule. Against such a module the host still checks each handle's kind (section 2.2), but nothing stops it from making keys out of the Warden handle, which is always `0` (`WARDEN` in `src/host.rs`). Running Wasm that this compiler didn't produce is out of scope.

## 2. What Sentinel guarantees today

These hold *only if* the compiler, the host and Wasmtime are correct (see sections 3 and 4).

### 2.1 Compile-time key rules (`src/typeck.rs`)

Tests named below live in `src/main.rs` unless marked `stress`, which means the table in `key_bypass_attempts_are_rejected` in `src/stress.rs`.

| Rule | Enforced in | Tests |
|---|---|---|
| Using a key (`read`, `fetch`, `now`, `roll`) or creating one (`file_key`, `net_key`, `clock_key`, `random_key`) needs that key in the function's `uses` list. | `call_type`, through each `Builtin`'s `needs` | `key_use_must_be_listed`; stress "needs the File key"; `examples/reject_missing_uses.sen` |
| A caller must list every key its callees list, all the way up a call chain and through recursion. | `call_type`, loop over `callee.uses` | `caller_must_list_callee_keys`; stress "needs the Net key" and the recursive case; `examples/reject_callee_needs_net.sen` |
| Only `main` may take a `Warden` parameter. No function, `main` included, may return one. `Warden` can't appear in `uses`. | `check_function` | `only_main_gets_warden`; stress "only 'main' may receive a Warden", "may not return a Warden", "not a key type"; `examples/reject_warden_outside_main.sen`, `examples/reject_warden_returned.sen` |
| The only way to make a key is `*_key(warden)`, which needs a value of type `Warden`. | `builtin` parameter types, `check_args` | stress "expected Warden, found Int" |
| A key can't be made from an `Int`. A key can't be used as an `Int`, compared, added to, printed, or returned as `Int`. There is no conversion between them. | `type_of`, `check_args` | `int_is_not_a_key`; stress "expected File, found Int", "needs Int operands", "expected Text, found File"; `examples/reject_forged_handle.sen` |
| One key kind can't stand in for another: a File key isn't a Net key. | `check_args` | stress "expected Net, found File", "expected Clock, found Random" |
| A `Result` can't hold a key or a Warden, so `ok(...)` and `match` can't smuggle one. | `Payload` (Int, Bool, Text only), `type_from_name`, `call_type` for `ok` | `result_type_rules`; stress "not 'File'", "not 'Warden'", "not Warden"; `examples/reject_key_in_result.sen` |
| `let` and `if`/`match` branches don't loosen any of these rules. | `check_block` | `let_does_not_bypass_key_rules`, `key_rules_apply_inside_branches` |
| Built-in names (`read`, `file_key`, `ok`, ...) can't be redefined, and no function can be defined twice. | `check_program` | stress "built-in name", "defined twice" |

A function *may* receive a key as a parameter, keep it in a `let`, pass it on, or return it. It can return any key except a Warden. This is how keys are "passed down" (`passing_a_held_key_is_allowed`, `let_can_hold_a_key_from_the_warden`). A function can never get a key that no caller handed it.

### 2.2 Runtime checks (`src/host.rs`)

| Guarantee | Where | Tests |
|---|---|---|
| Wasm code holds only `i32` handles. The host owns the table that says what each handle is and what it covers. | `Host.keys`, `Key` | none (it follows from the structure) |
| Every key import checks its handle. A handle the host never issued, a negative one, or one of the wrong kind traps. | `Host::get`, `Host::check`, the match in `read` | `forged_and_wrong_kind_handles_fail` (hand-written Wasm, so the type checker is bypassed); `host_boundary_rejects_bad_input` (`src/stress.rs`) |
| New keys are issued only against a handle that is a Warden. | `Host::issue` | `host_boundary_rejects_bad_input` ("handle 1 is not a Warden", "handle 7 is not a Warden") |
| A File key covers exactly one path, the one the host was built with (`--allow-file`). Without that flag, `file_key` traps with "this host grants no File access". The program can't name a path at all, because `read` takes only the key. | `Host.file`, the `file_key` and `read` imports | `allowed_file_is_read`, `file_key_fails_when_host_grants_no_file`, `cli_runs_with_allow_file_and_refuses_without`; `examples/reject_file_not_granted.sen` |
| Clock and Random keys are issued only when the host allows them (`--allow-clock`, `--allow-random`). Without the flag, `clock_key` / `random_key` trap with "this host grants no Clock access" / "no Random access". | `Host.clock`, `Host.random`, the `clock_key` and `random_key` imports | `clock_and_random_keys_work`, `cli_runs_with_allow_file_and_refuses_without`; stress "grants no Clock access", "grants no Random access"; `examples/reject_clock_not_granted.sen`, `examples/roll_granted.sen` |
| Net is always refused. `net_key` and `fetch` trap without doing anything. | the `net_key` and `fetch` imports | `net_key_is_refused_at_runtime`; stress "grants no Net access"; `examples/plugin_phones_home.sen` |
| Text pointers and lengths from Wasm are checked against the bounds of linear memory. A copy into Wasm too big for a wasm32 size is refused, not truncated. | `text_at`, `put` | `host_boundary_rejects_bad_input` |
| The runtime's bump allocator traps instead of wrapping its heap pointer and handing out memory that's already in use. | `$rt.alloc` in `RUNTIME` (`src/codegen.rs`) | `huge_allocations_trap` |
| Malformed source ends in an error, never a panic or a hang. Nesting deeper than 200 is rejected. | `MAX_DEPTH` in `src/parser.rs` | `mutated_examples_never_panic`, `random_bytes_never_panic`, `deep_nesting_is_an_error_not_a_crash` |

**What the host does *not* check:** handles are sequential table indexes, and the host doesn't track which function holds which handle. The per-function `uses` rule exists only at compile time. At runtime, any code in the module that has a valid handle of the right kind can use it. That's fine for compiled Sentinel, because the type checker controls which functions ever see a handle. It's also why the compiler is part of the trusted computing base.

## 3. What Sentinel does not guarantee

- **Freedom from bugs in the compiler, the host or Wasmtime.** A bug in the type checker or the code generator could let a program use a key it shouldn't have. A host bug could let a handle do more than it should. A Wasmtime bug could break isolation entirely. The tests above make this less likely but don't rule it out.
- **Protection from resource exhaustion.** There are no instruction, memory or time limits yet. `run_with_output` (`src/main.rs`) uses `Engine::default()` and a `Store` with no fuel, no epoch deadline and no `StoreLimits`. The module's memory has no declared maximum (`module_to_wat`), so `memory.grow` can take it up to the wasm32 cap of 4 GiB. A program can run as long as it likes, for example with exponential recursion; only call depth is bounded, by Wasmtime's stack limit. Output from `print` piles up in `Host.out` with no cap.
- **Protection from side channels and timing.** Nothing hides how long a program takes, how much memory it uses, or what it prints. A program with a Clock key can measure time. Side-channel resistance hasn't been looked at.
- **Good randomness.** `roll` draws from the seed of std's `RandomState` hasher, not from a cryptographic RNG. Don't use it where unpredictability matters.
- **That memory gets freed.** The bump allocator never frees (`RUNTIME` in `src/codegen.rs`, marked as a shortcut). A program that runs long enough will run out of memory.
- **That arithmetic errors can be handled.** `/` compiles to `i64.div_s`, which traps on division by zero. The trap stops the whole program, and the program can't catch it (`division_by_zero_traps_as_err`). Under Wasm's rules, `i64.div_s` also traps on `i64::MIN / -1`; no test covers that case. `+`, `-` and `*` wrap silently on overflow (`i64.add`, `i64.sub`, `i64.mul`).
- **Anything about the allowed file's contents or target.** A File key covers a path. The host reads it fresh on every `read` with `std::fs::read`, so the OS resolves the path at that moment and follows symlinks. If what the path points to changes, the program sees the new content. Choosing a safe path is up to whoever grants the flag.
- **Safety for embedders that call functions other than `main`.** Every Sentinel function is exported under its own name, and `run_with_output` calls whatever export it's given. `sentinel run` calls only `main`. An embedding app that calls other exports directly, with raw handles, is trusted to pass the right ones.
- **Any outside review.** So far only the author and the automated tests have checked any of this.

## 4. Trusted computing base

If any of these is wrong, the guarantees above may not hold:

- **The Sentinel compiler:** the lexer (`src/main.rs`), the parser (`src/parser.rs`), the type checker (`src/typeck.rs`), and the code generator with its runtime helpers (`src/codegen.rs`). The key rules are only as good as the type checker, and the code generator has to emit code that does what the checked program says.
- **The host:** `src/host.rs` and the runner in `src/main.rs` (`run_with_output`, `cli`).
- **Wasmtime** (51.0.2, set in `Cargo.toml`), which validates and runs the module and keeps it inside its linear memory.
- **The Rust toolchain**, along with the crates Sentinel depends on.

As with any program, the operating system and the hardware are trusted too.

## 5. Reporting a vulnerability

Please report suspected vulnerabilities privately, through GitHub's private vulnerability reporting. On the repository page, open the **Security** tab and choose **Report a vulnerability**. Please don't open a public issue for a security bug.

This section is a placeholder until a fuller policy exists.

## 6. What would raise confidence

None of these is done yet:

- **Coverage-guided fuzzing** with `cargo fuzz`. That first needs the compiler split out into a library crate. Today's stress tests (`src/stress.rs`) use a seeded mutator, which can't steer itself toward code paths it hasn't reached.
- **Runtime limits:** fuel or epoch interruption to bound time, `StoreLimits` or a declared memory maximum to bound memory, and a cap on output.
- **An outside review:** security-minded people trying to break the key rules and the host before Sentinel is called safe anywhere public.
