# Where Sentinel's time goes, compared with C

Phase 1 of the speed work measured and explained the gap; the sections up to "Phase 2 recommendations" are that baseline, as measured then. Phase 2 made the changes: see [Phase 2: what changed](#phase-2-what-changed) at the end.

**Machine:** Apple silicon (arm64), macOS 26 (Darwin 25.6). C uses Apple clang 21 with `cc -O2`. JavaScript is Node 25.5 and Python is 3.9. Sentinel runs on Wasmtime 51 with Cranelift. Binaryen `wasm-opt` is version 134.

**Method:** `python3 bench/run.py`. Each program runs once untimed, then 5 times, and the median is kept. *Work* is the total minus the median start-up of an empty program run the same way. *vs C* is work divided by C's work. Sentinel runs with the default fuel budget, 2e10 since Phase 2 (Phase 1 and 2 runs used `--max-fuel 1000000000000`; metering is on either way and the budget's size costs nothing).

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

(Phase 1. For Phase 2, see [Fuel](#fuel).) At the default 4e9 budget, the 100-million-pass `loop` runs out of fuel: each pass costs about 80 units, mostly the overflow-check code. So the default budget covers only about 0.2 s of tight checked arithmetic. That is a usability point for Phase 2: cheaper checks also stretch the same budget further.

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

## Phase 2: what changed

Each step is its own commit, and each was measured with `python3 bench/run.py` right after it, on the same machine and with the same noise as above (±10%). Every overflow, division and bounds check that can fail still traps with the same error, and fuel and the memory caps are unchanged. `docs/SECURITY_MODEL.md` lists the rules for dropping a check.

### Sentinel (shipped), work time as a ratio to C, after each step

| Step | fib | loop | primes | text | list |
|---|---|---|---|---|---|
| Phase 1 baseline | 4.73× | 17.46× | 6.94× | 1.92× | 2.71× |
| 1. Cranelift inlining on | 4.50× | 7.76× | 3.84× | 1.59× | 1.52× |
| 2. `*` checked inline with `i64.mul_wide_s`; `+ -` one test each | 4.05× | 4.44× | 2.31× | 1.50× | 1.58× |
| 3. Drop checks the compiler proves can't fail | 4.54× | 2.48× | 1.13× | 1.47× | 1.43× |
| 4. List reads inline (bounds check and load) | 4.28× | 2.49× | 1.14× | 1.45× | 1.42× |
| 5. No heap mark where nothing allocates | 4.67× | 2.49× | 1.15× | 1.41× | 1.42× |
| 6. Cranelift inlining back off (final) | **4.67×** | **2.52×** | **1.13×** | **1.70×** | **1.40×** |

Final work times: fib 0.072 s, loop 0.137 s, primes 0.148 s, text 0.189 s, list 0.157 s (C: 0.015, 0.054, 0.131, 0.111, 0.112 s). JavaScript and Python are as in Phase 1.

Final variants, as a ratio to C:

| | fib | loop | primes | text | list |
|---|---|---|---|---|---|
| shipped | 4.67× | 2.52× | 1.13× | 1.70× | 1.40× |
| (b) no overflow checks | 4.33× | 1.94× | 1.14× | 1.70× | 1.00× |
| (c) no fuel | 3.96× | 2.33× | 1.09× | 1.47× | 1.07× |
| (g) no checks, no fuel | 2.04× | 1.85× | 1.08× | 1.46× | 0.77× |
| (e) Cranelift inlining on | 4.74× | 2.51× | 1.14× | 1.45× | 1.42× |

Checks now cost little: turning them all off gains 7% on fib, 23% on loop, nothing on primes or text, and 29% on list (the checked `+` in its loop body). Fuel is now the bigger cost on fib, text and list.

### The steps

1. **Inlining.** `Config::compiler_inlining(Inlining::Yes)`. It inlines whole functions, so a trap in an inlined callee lost its frame and the error named the caller. To fix that, the module now records which function trapped: before calling `$rt.overflow`, or before `$rt.quot` traps, it puts a pointer to that function's name into the exported global `rt.where`, and the runner reads it. The names are a Text in the module's data. `rt.where` stays in the final code, so arithmetic errors name the right function either way.
2. **Multiply.** `$rt.mul` (a call, a test for `MIN * -1`, a multiply and a divide) is gone. `*` is now `i64.mul_wide_s`, then a test that the high word equals the sign of the low word (`smulh` plus a compare on arm64), with no call on the fast path. `+` and `-` were already inline; each is now one sign test. `/` is a call to `$rt.quot`, which tests for 0 and `MIN / -1`. Edge cases (MIN, MAX, -1, 0, 2^31, 2^32, ±3037000499) are tested.
3. **Proven-safe checks.** A small interval analysis in codegen (`Facts`) tracks ranges for `let` names that are never assigned and for loop counters (which can't be assigned). It drops a `+ - *` check when the interval of the result fits in an `i64`, uses bare `i64.div_s` when the divisor's range excludes 0 and -1, and knows that `a - a / m * m` lies in `(-|m|, |m|)`. `xs[i]` loses its bounds check when `i` counts `range(start, len(xs))` with `start >= 0` and `xs` is not assigned in the loop, or when `i` is in range for a list literal whose name is never assigned. A test-only switch compiles the same program with every check kept, and `dropped_checks_never_change_behaviour` in `src/stress.rs` compares 120 random programs both ways (assigning to the list in the loop, bounds near the `i64` edges, remainders that almost match the pattern). In the benchmarks, the hot loops of loop, primes and list keep one overflow check each (the accumulating `+`), and fib keeps all three.
4. **List reads inline.** `$rt.list_at` is gone; a read that keeps its check emits the bounds check and the load in place. This step matters for checked reads, not the benchmark: `list` already lost its check in step 3. A version of `list` over `range(0, 100)`, which keeps the check, went from 0.31 s to 0.20 s with Wasmtime inlining off.
5. **Heap mark.** Functions and loops that can't allocate (no Text `+`, list, record, `ok`/`err`/`div`, `read`, or call to a function that keeps what it returns) no longer save and restore `$rt.heap`. Results were mixed although work was only removed: with fuel on, fib got about 12% slower (0.068 → 0.077 s, reproducible; the Cranelift IR differs only by the missing load and stores), while `tak` got 19% faster and a 50-million-call loop 14% faster with inlining off. Without fuel, fib got 18% faster. This looks like code layout around the fuel counter, so the step was kept.
6. **Inlining off again.** After steps 2–4 the checks no longer call anything, so Wasmtime's inliner stopped helping fib, loop, primes and list, and it helped only text (1.70× → 1.45×, by inlining the Text helpers). It also cost compile time, about a third of the stack depth a recursive program can reach (the memory test's `walk(8000)` overflowed the stack), and the function a fuel error names when the running callee was inlined. It is back behind the bench-only `SENTINEL_BENCH_INLINE` switch. The way to get text's gain back without those costs is to inline the Text helpers in codegen, as step 4 did for list reads.

### Fuel

Wasmtime charges fuel per Wasm operator, so removing checks also stretches the budget. Fuel each benchmark needs (Phase 1 found by bisecting `--max-fuel`, Phase 2 from `SENTINEL_BENCH_TIMES`, which now prints it):

| | Phase 1 | Phase 2 | fuel per second of work | 4e9 lasts |
|---|---|---|---|---|
| fib | 1.05e9 | 0.93e9 (−11%) | 13e9 | 0.31 s |
| loop | 14.9e9 | 4.70e9 (−68%) | 34e9 | 0.12 s |
| primes | 13.5e9 | 4.52e9 (−67%) | 31e9 | 0.13 s |
| text | 2.35e9 | 1.85e9 (−21%) | 10e9 | 0.41 s |
| list | 7.40e9 | 5.58e9 (−25%) | 36e9 | 0.11 s |

So the default 4e9 now allows 0.1–0.4 s of work, or 85 million passes of `loop` (Phase 1: 27 million). Three of the five benchmarks still need a bigger budget. The default is unchanged. A default of 2e10 would allow 0.5–2 s, which matches the comment in `examples/reject_runaway_fib.sen` that the default stops a runaway program "within a second or two" and would let every benchmark here run without `--max-fuel`. That is a policy choice, for the PR to propose, not one this measurement settles.

**Default raised to 2e10** (after Phase 2, approved). Every benchmark now runs without `--max-fuel`, and `examples/reject_runaway_fib.sen` still stops, after about 1.6 s of CPU time.

Wasmtime also charges a fixed 16385 fuel to copy a module's data in when it is instantiated, before `main` runs. Phase 1 paid it only for programs with Text literals. Now every program with a check has data (the function names for `rt.where`), so with a limit under about 20000 the program runs out before `main` and the error can't name a function. The cost is 0.0004% of the default.

### fib breakdown: where a call's time goes

`fib(35)` makes 29,860,703 calls in Sentinel. Each one evaluates `n < 2`, and the 14.9 million that don't return straight away evaluate `n - 1`, `n - 2` and the `+`. The times below are medians of 15 runs, minus 4 ms of start-up. They come from the bench build's switches, from the step-4 build (which still saved the heap mark), and from one experiment: overwriting the stack-limit check in a saved `.cwasm` with `nop`s. That is safe for a benchmark that never gets near the limit.

| Variant | work | per Sentinel call |
|---|---|---|
| shipped | 69.5 ms | 2.33 ns |
| shipped, stack-limit check removed | 69.4 ms | 2.33 ns |
| no fuel | 58.4 ms | 1.96 ns |
| no overflow checks | 60.3 ms | 2.02 ns |
| no checks, no fuel | 30.4 ms | 1.02 ns |
| no checks, no fuel, no stack-limit check | 29.8 ms | 1.00 ns |
| no checks, no fuel, heap mark still saved (step 4) | 43.4 ms | 1.45 ns |
| C (`cc -O2`) | 14.3 ms | 0.48 ns (0.96 ns per C call) |

What each part costs, per call:

- **Fuel check at function entry: about 1.0 ns alone, about 0.37 ns once the checks are in.** Wasmtime keeps the fuel counter in memory, not in a register. In `fib` it loads, adds to and stores that counter at entry, before each of the two recursive calls, after each call returns, and in every check's slow-path block: three loads and three stores per non-leaf call. The entry test itself is one compare and a branch to `out_of_gas`.
- **Wasm stack-limit check: within noise (≤0.02 ns).** It is two dependent loads, an add, a compare and a branch at entry, and the loads hit the cache.
- **Heap save and restore: removed by step 5.** Before step 5 it was a load and a store of `$rt.heap` per call. That cost 0.44 ns per call with checks and fuel off. With both on, removing it made the shipped `fib` slower, not faster (step 4: 61 ms; now: 69.5 ms). The machine code differs only by that load and store, and by saving five callee-saved registers instead of six, so this is a code-layout effect that Cranelift's output decides. It was not investigated further.
- **Overflow check on `+` and `-`: about 0.94 ns alone, about 0.31 ns once fuel is in.** Each check is `eor`, `eor`, `and`, a compare and a branch. `fib` keeps all three. `n - 1` and `n - 2` can't overflow after `if n < 2: return n`, but the analysis only knows ranges for names that are never assigned and for loop counters. It does not use branch conditions, and `n` is a parameter.
- **Fuel and checks overlap.** Each one alone costs about 1 ns per call, but both together cost 1.31 ns, not 2. They compete for the same thing: more live values around each call, and more callee-saved registers to spill (two with neither; five with both).
- **The calling convention: no measurable cost.** With checks and fuel off, a Sentinel call takes 1.02 ns. Each C call takes 0.96 ns. Cranelift passes the instance pointer twice (callee and caller vmctx) and saves two callee-saved registers, about what clang does.

**Clang does turn one recursive call into a loop.** `cc -O2 -S bench/fib.c` shows `fib(n - 2)` replaced by a loop that subtracts 2 from `n` and adds `fib(n - 1)` to an accumulator each pass. Only `fib(n - 1)` is still a call. C therefore makes 14,930,352 calls, exactly half of Sentinel's 29,860,703. That accounts for all of the 2× between C and Sentinel with checks and fuel off. The other 2.3× of the shipped gap is fuel and checks.

What could close the gap, with estimates against today's 4.67×:

1. **Drop the checks the `n < 2` guard proves safe.** This needs flow-sensitive ranges for parameters after an early `return`. `n - 1` and `n - 2` lose their checks; the `+` keeps its own. Estimate: about two thirds of the checks' 0.31 ns, so **−8% (about 4.3×)**. This doesn't change what any program does. It is the smallest change, and it's the next step.
2. **A cheaper fuel scheme.** If fuel were charged only on loop back-edges, plus a call-depth limit, `fib` would run at the no-fuel speed, **about 3.9× (−16%)**, or about 2× with the checks also gone. But it does not bound running time. `fib(50)` makes about 4e10 calls and never goes deeper than 50, so it would run for minutes, and `examples/reject_runaway_fib.sen` would no longer be stopped. Any per-call scheme that keeps the bound has to charge calls somehow. Two options: keep the counter in a register across calls, which Wasmtime doesn't offer, or charge in batches in the caller. Wasmtime's epoch interruption costs one load and compare at entry and on back-edges, with no store, and does bound running time, but by wall-clock time, so it is not deterministic. Fuel semantics are unchanged in this PR. This is a recommendation to investigate, not a plan.
3. **The same recursion-to-loop transform in Sentinel's compiler.** It halves the calls. Estimate: **about 2.3–2.6×** shipped, or about 1.0× C with checks and fuel off. It reorders the additions: `fib(n-1) + (fib(n-3) + (fib(n-5) + …))` becomes `((fib(n-1) + fib(n-3)) + fib(n-5)) + …`. With checked `+`, a different order can trap where the original doesn't, or the reverse, if the terms can have different signs. It can also change which call runs out of fuel first, or which `print` happens first. So the transform is allowed only when it is provably equivalent. Conditions: the function is pure (no keys, no `print`, no `read`). Every term is known to be non-negative, so every partial sum lies between 0 and the total, and both orders trap exactly when the total overflows. And the recursion matches the `f(n - a) + f(n - b)` shape with a base case. Proving that the terms are non-negative needs facts about return values, which the analysis doesn't have yet.
4. **Phase 3, native code: little gain on its own.** Per call, Wasm on Cranelift already matches C once checks and fuel are off. A native backend would have to keep fuel and checks. Its only gain would be a fuel counter in a register (part of item 2), which a Wasmtime change could also provide.

Combining 1 and 3 would bring `fib` to about 2–2.5× C with every check and fuel kept. Getting any closer means making fuel itself cheaper.

## After Phase 2: fuel default, guards, and fib's recursion

Three more commits, each measured with `python3 bench/run.py` right after it (same machine, same ±10% noise; C's own fib time varies between 14 and 18 ms from run to run, which moves fib's ratio by about 0.3×). Every check that can fail still traps, and fuel and the memory caps still bound every run.

| Step | fib | loop | primes | text | list |
|---|---|---|---|---|---|
| Phase 2 final | 4.67× | 2.52× | 1.13× | 1.70× | 1.40× |
| 7. Default fuel 2e10, benchmarks run without `--max-fuel` | 4.99× | 2.48× | 1.15× | 1.62× | 1.40× |
| 8. Guards narrow ranges | 3.31× | 2.49× | 1.11× | 1.60× | 1.40× |
| 9. fib-like recursion as one call and a loop (final) | **2.74×** | **2.49×** | **1.16×** | **1.71×** | **1.40×** |

Final work times: fib 0.049 s (0.046 s, 2.91×, in a separate 15-run measurement), loop 0.136 s, primes 0.156 s, text 0.192 s, list 0.157 s (C: 0.018, 0.054, 0.135, 0.112, 0.112 s). Only fib changed beyond noise. Final fib variants: no overflow checks 2.31×, no fuel 1.81×, no checks and no fuel 1.33×, Cranelift inlining on 2.66×.

7. **Fuel.** `DEFAULT_FUEL` is 2e10 instead of 4e9, about 0.5–2 s of work. Every benchmark now fits (list, the largest, needs 5.6e9), so `bench/run.py` no longer passes `--max-fuel`. `examples/reject_runaway_fib.sen` still stops, after about 1.6 s of CPU time (1.0 s after step 9).
8. **Guards.** The interval analysis now uses the comparisons in `if`s. A name's range is narrowed by the test inside the branch where it holds, inside the `else`, and for the rest of the block after an `if` whose other branch always returns. Only names whose value can't change are narrowed: `Int` parameters (which can't be assigned) and never-assigned `let`s and loop counters. The narrowing ends with the block it was made in. In fib, `n - 1` and `n - 2` lose their checks after `if n < 2: return n`; the `+` keeps its own. This gained far more than the −8% the breakdown estimated, 0.071 → 0.052 s (−27%). Dropping two of the three checks also drops their slow-path blocks, the fuel updates in them, and the register pressure that the breakdown found fuel and checks compete for.
9. **Recursion to loop.** `fib(n - 1) + fib(n - 2)` now compiles the way clang compiles it: `acc = acc + fib(n - 1)`, then `n = n - 2`, and again, until the base returns `acc + n`. fib(35) makes 14,930,352 calls, as many as C, and fuel falls from 0.93e9 to 0.78e9. The transform is applied only when it provably changes nothing a program can see:
   - The function has one `Int` parameter, returns `Int`, uses no keys, and contains only `if n < K: return base` (or `<=`) and `return f(n - a) + f(n - b)`, with literals `a, b >= 1`. So it is pure: no `print`, no `read`, no other call.
   - `base` is `n` or a literal (Sentinel has no negative literals), and the recursion only reaches the base from `n >= t` (`t` is `K`, or `K + 1` for `<=`), with `t >= a` and `t >= b`. So every recursive call gets an argument of at least 0, every base it reaches returns at least 0, and by induction every value summed is at least 0.
   - With every term non-negative, every partial sum in either order lies between 0 and the total. Both orders therefore trap on overflow exactly when the total overflows, and otherwise return the same total. A top-level call with `n < t` returns its base and adds nothing. The proof needs no return-range inference beyond these syntactic conditions.
   - The loop makes fewer calls and uses less stack and fuel, the same as any check the compiler drops. Fuel still bounds it, since every pass of the loop is charged. `tests::fib_like_recursion_becomes_a_loop_only_when_provably_the_same` pins which shapes qualify (a base that can go negative, `-` or `*`, another callee or a key does not). `loops_from_recursion_never_change_behaviour` compiles 240 fib-like functions and near misses (62 of them become loops) and compares 2,639 runs with and without the loop, 453 of which trap.

**Result: fib is at 2.7–2.9× C with every check and fuel kept**, against 4.67× after Phase 2. It is short of the 2–2.5× goal. What is left is fuel: without it fib runs at 1.8× C, and with neither fuel nor checks at 1.3×. The remaining checks are the two additions to `acc`, which can overflow. Getting closer than about 2.5× needs cheaper fuel (see item 2 in the fib breakdown), which this work leaves unchanged.

### What remains, and Phase 3

- **fib (2.7–2.9× C, after the steps above)** now makes as many calls as C. What remains is fuel at every call and loop pass, plus the two checked additions. The call itself costs what a C call does. See the fib breakdown above.
- **loop (2.5× C)** keeps one checked `+` and fuel per pass, and its body has two divisions that C turns into multiplies; with checks and fuel off it is still 1.85×.
- **text (1.7× C)** is the Text runtime: allocator calls, byte-by-byte `text_eq`, and copy-on-append. Inlining the helpers in codegen (worth about 15%) and comparing 8 bytes at a time are the next steps.
- **primes (1.1×) and list (1.4×)** are near C; list's remaining gap is fuel (1.07× without it).

**Phase 3 (a native backend) does not look necessary.** Loop-heavy code is at 1.1–2.5× C with every safety check and fuel on, and the remaining costs are fuel and Sentinel's own runtime, which a native backend would have to keep as well. Call-heavy code like fib wouldn't gain from it either: per call, Wasm already matches C, and the gap is fuel, checks, and the call count, which the compiler can work on directly.

