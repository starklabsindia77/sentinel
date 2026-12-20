# Where Sentinel's time goes, compared with C

Phase 1 of the speed work. This file measures and explains the gap. Nothing here is an optimization yet.

**Machine:** Apple silicon (arm64), macOS 26 (Darwin 25.6). C uses Apple clang 21 with `cc -O2`. JavaScript is Node 25.5 and Python is 3.9. Sentinel runs on Wasmtime 51 with Cranelift. Binaryen `wasm-opt` is version 134.

**Method:** `python3 bench/run.py`. Each program runs once untimed, then 5 times, and the median is kept. *Work* is the total minus the median start-up of an empty program run the same way. *vs C* is work divided by C's work. Sentinel runs with `--max-fuel 1000000000000`. Metering stays on; only the budget is larger (see the loop note below).

**Noise:** other jobs were running on the machine (load average 3–9), so treat ±10% as noise. All tables come from one run. Two earlier runs gave the same ratios, except one loop run slowed down under load and was redone. For comparison with the README, `fib(35)` stays as it is, even though C finishes it in 0.016 s, below the 0.05–0.5 s target. The other C programs take 0.06–0.14 s.

## The programs

Each program prints its result only if it matches a value checked in all four languages.

| Name | What it does | Stresses |
|---|---|---|
| `fib` | recursive `fib(35)`, about 30 million calls | calls, `+ -` |
| `loop` | sum of `(i mod m)² mod m` for i below 100 million | `* /` in a tight loop |
| `primes` | count primes below 2 million by trial division, with an early `break` | nested loops, `* /`, branches |
| `text` | build an 8-word line by appending, 1 million times, then compare it with a target | Text `+`, `==`, the allocator |
| `list` | sum a 100-item list by index, 1.5 million times, kept below a modulus | `xs[i]`, `len`, `+` |

Sentinel has no `%`, so it writes `a - a / m * m`. The C, JavaScript and Python versions use `%`.

## Variants

Variants (b)–(g) exist only in a `cargo build --features bench` binary, which run.py builds in `target/bench`. Each one is switched on by a `SENTINEL_BENCH_*` variable, read by `bench()` in `src/main.rs`. The shipped binary, and `cargo test`, compile without the feature and ignore those variables, so none of them is a user-facing safety switch.

| Row | Switch | What changes |
|---|---|---|
| (a) shipped | none | `target/release/sentinel`, as released |
| (b) no overflow checks | `NO_OVERFLOW` | `+ - *` emit plain wrapping `i64.add/sub/mul` |
| (c) no fuel | `NO_FUEL` | `consume_fuel(false)` |
| (d) wasm-opt -O3 | `DUMP`, `LOAD` | the emitted module goes through `wasm-opt -O3 --enable-bulk-memory` with default trap semantics, so traps still happen; then Wasmtime loads that binary |
| (e) Cranelift | `OPT`, `INLINE` | `cranelift_opt_level` set to `None` or `SpeedAndSize` (the default is `Speed`), and `compiler_inlining(Yes)` (the default is `No`) |
| (f) .cwasm | `CWASM` | the first run saves Cranelift's output; later runs load it instead of compiling. This measures start-up only |
| (g) combinations | several | the rows marked (g) |

## Results (seconds of work; ratio to C)

### fib: calls

| | work | vs C |
|---|---|---|
| C (`cc -O2`) | 0.016 | 1.00× |
| **Sentinel, shipped** | **0.063** | **4.01×** |
| (b) no overflow checks | 0.062 | 3.89× |
| (c) no fuel | 0.063 | 3.98× |
| (g) no checks, no fuel | 0.046 | 2.92× |
| (e) opt `None` | 0.083 | 5.28× |
| (e) opt `SpeedAndSize` | 0.063 | 4.01× |
| (e) inlining on | 0.064 | 4.03× |
| (d) wasm-opt -O3 | 0.074 | 4.66× |
| (g) wasm-opt, no checks, no fuel | 0.047 | 2.94× |
| (f) precompiled .cwasm | 0.064 | 4.02× |
| JavaScript | 0.053 | 3.33× |
| Python | 1.284 | 81× |

### loop: `*` and `/` in a tight loop

| | work | vs C |
|---|---|---|
| C | 0.056 | 1.00× |
| **Sentinel, shipped** | **0.972** | **17.4×** |
| (b) no overflow checks | 0.108 | 1.93× |
| (c) no fuel | 0.676 | 12.1× |
| (g) no checks, no fuel | 0.104 | 1.85× |
| (e) opt `None` | 1.071 | 19.2× |
| (e) opt `SpeedAndSize` | 0.972 | 17.4× |
| (e) inlining on | 0.430 | 7.70× |
| (g) inlining, no checks, no fuel | 0.103 | 1.85× |
| (d) wasm-opt -O3 | 0.964 | 17.3× |
| (g) wasm-opt, no checks, no fuel | 0.105 | 1.87× |
| (f) precompiled .cwasm | 0.971 | 17.4× |
| JavaScript | 1.804 | 32× (`%` on doubles is slow in V8) |
| Python | 10.46 | 187× |

### primes: nested loops, `* /`, `break`

| | work | vs C |
|---|---|---|
| C | 0.136 | 1.00× |
| **Sentinel, shipped** | **0.859** | **6.30×** |
| (b) no overflow checks | 0.151 | 1.11× |
| (c) no fuel | 0.772 | 5.66× |
| (g) no checks, no fuel | 0.146 | 1.07× |
| (e) opt `None` | 1.049 | 7.70× |
| (e) opt `SpeedAndSize` | 0.831 | 6.10× |
| (e) inlining on | 0.433 | 3.17× |
| (g) inlining, no checks, no fuel | 0.146 | 1.07× |
| (d) wasm-opt -O3 | 1.023 | 7.50× |
| (g) wasm-opt, no checks, no fuel | 0.127 | 0.93× |
| (f) precompiled .cwasm | 0.836 | 6.14× |
| JavaScript | 0.217 | 1.59× |
| Python | 11.68 | 86× |

### text: appending and comparing Text

| | work | vs C |
|---|---|---|
| C (malloc, memcpy, memcmp, free) | 0.113 | 1.00× |
| **Sentinel, shipped** | **0.218** | **1.93×** |
| (b) no overflow checks | 0.203 | 1.80× |
| (c) no fuel | 0.185 | 1.64× |
| (g) no checks, no fuel | 0.173 | 1.53× |
| (e) opt `None` | 0.235 | 2.08× |
| (e) opt `SpeedAndSize` | 0.224 | 1.99× |
| (e) inlining on | 0.174 | 1.54× |
| (g) inlining, no checks, no fuel | 0.151 | 1.34× |
| (d) wasm-opt -O3 | 0.197 | 1.75× |
| (g) wasm-opt, no checks, no fuel | 0.169 | 1.50× |
| (f) precompiled .cwasm | 0.216 | 1.91× |
| JavaScript | 0.075 | 0.66× (V8 joins strings as ropes, without copying) |
| Python | 0.938 | 8.3× |

### list: reading a list by index

| | work | vs C |
|---|---|---|
| C | 0.113 | 1.00× |
| **Sentinel, shipped** | **0.306** | **2.71×** |
| (b) no overflow checks | 0.308 | 2.72× |
| (c) no fuel | 0.225 | 1.99× |
| (g) no checks, no fuel | 0.195 | 1.73× |
| (e) opt `None` | 0.394 | 3.49× |
| (e) opt `SpeedAndSize` | 0.296 | 2.62× |
| (e) inlining on | 0.177 | 1.56× |
| (g) inlining, no checks, no fuel | 0.089 | 0.78× |
| (d) wasm-opt -O3 | 0.163 | 1.44× |
| (g) wasm-opt, no checks, no fuel | 0.120 | 1.06× |
| (f) precompiled .cwasm | 0.297 | 2.63× |
| JavaScript | 0.070 | 0.62× |
| Python | 8.55 | 76× |

### Start-up

An empty program takes about 4–5 ms in all. With `SENTINEL_BENCH_TIMES=1`, the parts of a warm run are:

- the Sentinel front end (lex, parse, type check, WAT for the program and `std.sen`) takes 0.2 ms;
- Wasmtime compiling the module takes 1.8 ms;
- instantiating it takes 0.04 ms.

The rest is the process itself. A precompiled `.cwasm` cuts Wasmtime's 1.8 ms to 0.2 ms, which brings start-up from 4.5 ms to 3 ms, and leaves work unchanged. For comparison, start-up is 2 ms for C, 12 ms for Python and 20 ms for Node. Start-up is not where the gap is.

### Note on the fuel budget

At the default 4e9 budget, the 100-million-pass `loop` runs out of fuel: each pass costs about 80 units, mostly the overflow-check code. So the default budget covers only about 0.2 s of tight checked arithmetic. That is a usability point for Phase 2: cheaper checks also stretch the same budget further.

## What the compiler emits (src/codegen.rs)

- **`*` is a call with a division.** Every multiply is `call $rt.mul`. That function tests for `MIN * -1`, multiplies, then runs `i64.div_s` to check that `r / a == b`. Wasmtime does not inline calls by default, so each `*` costs a call plus an integer divide of about 7–10 cycles on arm64. `i / m * m` multiplies too, so `loop` makes 3 such calls per pass.
- **`+` and `-` are checked inline.** Each one is about 11 wasm instructions: two `xor`, an `and`, a sign test, and a branch to `$rt.overflow`. The operands go through the `$rt.a`, `$rt.b` and `$rt.r` locals. Cranelift turns those locals into SSA values, so the `local.get`/`local.set` traffic is free once compiled. What costs is the extra compare-and-branch, and the extra basic block it creates, which fuel then has to account for. Checks run even where overflow is impossible: `n - 1` right after `n < 2` has failed, and `x - x / m * m` with a positive constant `m`.
- **`xs[i]` is a call.** Every read is `call $rt.list_at`, which bounds-checks and loads. The loop `for i in range(0, len(xs))` already proves `0 <= i < len(xs)`, and lists can't change, so in that loop the check can never fail.
- **The heap mark is saved and restored everywhere.** Every function that returns a scalar saves the `$rt.heap` global on entry and writes it back before each `return`. Every loop pass writes it back too. This happens even in `fib` and in loops that never allocate. Each is a load and a store through the instance context: cheap, but on every call and every pass.
- **Text comparison is byte by byte.** `$rt.text_eq` loops one byte at a time. `$rt.text_join` copies both sides into fresh memory, so building a line of k pieces copies O(k²) bytes. V8 builds ropes and copies nothing.
- **There is no constant folding** and no inlining of Sentinel functions in codegen. Every function also ends with an `unreachable` that Cranelift removes, which is harmless.

## Sources of the gap, ranked by measured cost

1. **Overflow-checked `*` (the `$rt.mul` call and its division).** Turning the checks off cuts **loop by 89%** (17.4× → 1.9× C) and **primes by 82%** (6.3× → 1.1× C). It does nothing for `list`, and almost nothing for `fib` and `text`, which have no `*` in their hot path. Wherever a program multiplies, this is most of the gap. Inlining alone halves it (loop 7.7×, primes 3.2×), and the division that remains is the other half.
2. **No inlining of runtime helpers.** Cranelift inlining cuts **loop by 56%, primes by 50%, list by 42% and text by 20%**, and leaves `fib` unchanged, since it is recursive. It changes no semantics; the only cost is that a trap's backtrace may omit inlined frames. `wasm-opt -O3` gets the same `list` win, because it inlines `$rt.list_at`, but it makes `fib` 17% slower and `primes` 19% slower.
3. **Fuel metering.** No fuel saves **30% on loop, 26% on list, 15% on text and 10% on primes**. It saves 0% on `fib` alone, but 27% once the overflow checks are also off. Wasmtime charges fuel per basic block, so every check branch adds another fuel update. Fuel stays, by decision. Its cost shrinks as the checks get cheaper.
4. **Bounds check and call on every `xs[i]`.** With inlining on and checks and fuel off, `list` is 0.78× C. The bounds check that remains is cheap once it is inline. The call was the expensive part.
5. **Call overhead in `fib`** (Wasmtime's calling convention, a stack-limit check on entry, and the heap-mark save and restore). Even with everything off, `fib` stays at **2.9× C**. Node is at 3.3×, so this is typical for a JIT and Wasm. Clang can turn one of `fib`'s two recursive calls into a loop (accumulator recursion elimination); Cranelift does not. This is likely, though the C assembly was not checked.
6. **Text runtime.** Even at its best, `text` is 1.3–1.5× C, from the bump-allocator calls, byte-by-byte `text_eq`, and copy-on-append.
7. **Cranelift settings.** `Speed` is already the default. `SpeedAndSize` makes no difference beyond noise, and `None` is 17–32% slower. Start-up (f) is 3–5 ms and doesn't matter for these programs.

## Phase 2 recommendations (no syntax change, no lost safety)

In order of expected gain for the effort:

1. **Turn on Cranelift inlining** (`Config::compiler_inlining(Inlining::Yes)`). It is one line and changes no semantics. Expected: **loop and primes 2× faster, list −40%, text −20%**. Check that runtime error messages still name the right function when frames are inlined.
2. **Make the multiply check cheap and inline.** Emit `i64.mul` followed by a check with no division. Either use Wasm's wide-arithmetic `i64.mul_wide_s`, which Wasmtime 51 supports (`Config::wasm_wide_arithmetic`), and compare the high word with the sign of the low word (one `smulh` on arm64), or add an inline fast path for operands that fit in 32 bits, which can never overflow. Expected: **loop from 17× to about 2× C, primes from 6× to about 1.2× C**, with every overflow still trapping.
3. **Drop checks that provably cannot fail.** A small range analysis in codegen covers these cases:
   - the counter of `range(a, b)` lies in `[a, b)`, so `i + 1` is safe;
   - `xs[i]` for `i` in `range(0, len(xs))` is always in bounds;
   - multiplying, adding or subtracting a constant whose result range provably fits needs no check;
   - `x - x / m * m` with a positive constant `m` cannot overflow.

   Expected: a further 10–30% on loops, and fewer basic blocks, so less fuel overhead.
4. **Inline `$rt.list_at` (bounds check plus load) and the add/sub checks' slow path** in codegen itself, so speed doesn't depend on Wasmtime's inliner. Expected: about what inlining gave `list` (−40%).
5. **Skip the heap-mark save and restore** in functions and loops that cannot allocate (no Text, List, Result or record values in the body). Expected: a few percent on `fib` and in scalar loops.
6. **Constant folding** in codegen, such as `0 - 1` in `std.sen`. This is small, and it helps (3) and (5).
7. **Text:** compare 8 bytes at a time in `$rt.text_eq`, and later add a builder for append-heavy loops. Expected: text from 1.9× to about 1.3× C.
8. **`wasm-opt`: don't adopt it.** It helps only where Cranelift inlining already helps, and it hurts `fib` and `primes`. Sentinel also compiles at run time, so `wasm-opt` would become a run-time dependency, not a build-time tool. Items 1 and 4 get its gains without that.
9. **Optional: cache `.cwasm`** for repeat runs of the same program. It saves about 1.5 ms of start-up; first reject a stale or foreign cache file, since `Module::deserialize` trusts its input.

**Expected result after Phase 2:** about 1.0–1.3× C on the loop-heavy programs (`loop`, `primes`, `list`) and 1.3–1.5× on `text`, with overflow checks and fuel still on. Fuel's cost will fall as the checks stop adding basic blocks. `fib` is the exception: it is bound by call overhead and will stay around 2.5–3× C, much as Node does.

**Is a native backend (Phase 3) needed?** Not for loop-heavy code. Measured with checks and fuel off, Wasm on Cranelift already reaches **0.8–1.1× C on `primes` and `list`** and 1.85× on `loop`. The gap comes from what Sentinel emits, not from Wasm. To get call-heavy code like `fib` to about 1.1–1.3× C, Sentinel would need its own inlining of small or recursive functions, or a backend with a cheaper calling convention. Decide that after Phase 2, by measuring `fib` again.
