"""Time the same programs in C, Sentinel, JavaScript and Python, plus dev-only Sentinel variants.

Run from the repo root:  python3 bench/run.py [benchmark ...] [--runs N] [--no-variants]
It builds what it needs: `cargo build --release` (the shipped binary) and, for the variants, a
second binary with `--features bench` in target/bench. Only that build reads the SENTINEL_BENCH_*
variables (see `bench` in src/main.rs); the shipped binary ignores them. The wasm-opt rows need
Binaryen's `wasm-opt` on PATH (`brew install binaryen`), a build-time tool only.

Each program runs once untimed, then N times (default 5); the median is shown. "work" = total minus the median
start-up of an empty program run the same way. Results and analysis: bench/RESULTS.md.
"""
import os, shutil, statistics, subprocess, sys, tempfile, time

here = os.path.dirname(os.path.abspath(__file__))
root = os.path.join(here, "..")
BENCHMARKS = ["fib", "loop", "primes", "text", "list"]
# The default step budget (4e9) is about 0.2 s of a tight loop; a bigger budget costs nothing extra.
FUEL = ["--max-fuel", "1000000000000"]

args = sys.argv[1:]
runs = 5
if "--runs" in args:
    i = args.index("--runs")
    runs = int(args[i + 1])
    del args[i:i + 2]
variants_on = "--no-variants" not in args
names = [a for a in args if not a.startswith("--")] or BENCHMARKS

def build(*extra):
    subprocess.run(["cargo", "build", "--release", "--quiet", *extra], cwd=root, check=True)

build()
shipped = os.path.join(root, "target", "release", "sentinel")
dev = os.path.join(root, "target", "bench", "release", "sentinel")
if variants_on:
    build("--features", "bench", "--target-dir", os.path.join(root, "target", "bench"))
wasm_opt = shutil.which("wasm-opt")
tmp = tempfile.mkdtemp(prefix="sentinel-bench-")

def median_time(cmd, env=None):
    # one untimed run first: a new binary's first start on macOS includes a code-signing check
    subprocess.run(cmd, capture_output=True, check=True, env=env)
    times, out = [], ""
    for _ in range(runs):
        start = time.perf_counter()
        out = subprocess.run(cmd, capture_output=True, text=True, check=True, env=env).stdout
        times.append(time.perf_counter() - start)
    return statistics.median(times), out.strip()

def dev_env(**switches):
    return {**os.environ, **{"SENTINEL_BENCH_" + k: v for k, v in switches.items()}}

def sen(binary, name):
    return [binary, "run", os.path.join(here, name + ".sen"), *FUEL]

def c_cmd(name):
    exe = os.path.join(tmp, name)
    if not os.path.exists(exe):
        subprocess.run(["cc", "-O2", "-o", exe, os.path.join(here, name + ".c")], check=True)
    return [exe], None

def optimized(name, switches):
    """Dump the module Sentinel builds, run `wasm-opt -O3` on it, return the .wasm path."""
    tag = name + "".join(sorted(switches))
    wat, wasm = os.path.join(tmp, tag + ".wat"), os.path.join(tmp, tag + ".opt.wasm")
    if not os.path.exists(wasm):
        subprocess.run(sen(dev, name), check=True, capture_output=True, env=dev_env(DUMP=wat, **switches))
        # default trap semantics (no --traps-never-happen), so overflow and bounds traps survive
        subprocess.run([wasm_opt, "-O3", "--enable-bulk-memory", wat, "-o", wasm], check=True)
    return wasm

def dev_row(label, **switches):
    return label, lambda n: (sen(dev, n), dev_env(**switches))

def opt_row(label, **switches):
    return label, lambda n: (sen(dev, n), dev_env(LOAD=optimized(n, switches), **switches))

rows = [("C (cc -O2)", c_cmd), ("Sentinel (shipped)", lambda n: (sen(shipped, n), None))]
if variants_on:
    rows += [
        dev_row("  (b) no overflow checks", NO_OVERFLOW="1"),
        dev_row("  (c) no fuel", NO_FUEL="1"),
        dev_row("  (g) no checks, no fuel", NO_OVERFLOW="1", NO_FUEL="1"),
        dev_row("  (e) Cranelift opt none", OPT="none"),
        dev_row("  (e) Cranelift opt speed_and_size", OPT="size"),
        dev_row("  (e) Cranelift inlining on", INLINE="1"),
        dev_row("  (g) inlining, no checks, no fuel", INLINE="1", NO_OVERFLOW="1", NO_FUEL="1"),
    ]
    if wasm_opt:
        rows += [opt_row("  (d) wasm-opt -O3"), opt_row("  (g) wasm-opt, no checks, no fuel", NO_OVERFLOW="1", NO_FUEL="1")]
    # start-up only: after the first run, Cranelift's output is loaded instead of compiled again
    rows.append(("  (f) precompiled .cwasm", lambda n: (sen(dev, n), dev_env(CWASM=os.path.join(tmp, n + ".cwasm")))))
rows += [
    ("JavaScript", lambda n: (["node", os.path.join(here, n + ".js")], None)),
    ("Python", lambda n: ([sys.executable, os.path.join(here, n + ".py")], None)),
]

print(f"{runs} runs each, median, seconds; machine: {os.uname().sysname} {os.uname().machine}")
for name in names:
    print(f"\n## {name}\n{'':<36} {'total':>8} {'start-up':>9} {'work':>8} {'vs C':>7}  output")
    c_work = None
    for label, make in rows:
        total, out = median_time(*make(name))
        startup, _ = median_time(*make("empty"))
        work = max(total - startup, 1e-6)
        c_work = c_work or work
        print(f"{label:<36} {total:8.3f} {startup:9.3f} {work:8.3f} {work / c_work:6.2f}x  {out}", flush=True)
shutil.rmtree(tmp, ignore_errors=True)
