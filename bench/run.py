"""Time the same recursive Fibonacci in Sentinel, Python and JavaScript.

Run from the repo root after `cargo build --release`:  python3 bench/run.py
Each program runs 5 times; the median is shown. "work" = total minus an empty program's start-up.
"""
import os, shutil, statistics, subprocess, sys, time

here = os.path.dirname(os.path.abspath(__file__))
sentinel = os.path.join(here, "..", "target", "release", "sentinel")
if not os.path.exists(sentinel):
    sentinel = shutil.which("sentinel") or sys.exit("build first: cargo build --release")

langs = [
    ("Sentinel", [sentinel, "run"], "sen"),
    ("JavaScript", ["node"], "js"),
    ("Python", [sys.executable], "py"),
]

def median_time(cmd, runs=5):
    times, out = [], ""
    for _ in range(runs):
        start = time.perf_counter()
        out = subprocess.run(cmd, capture_output=True, text=True, check=True).stdout
        times.append(time.perf_counter() - start)
    return statistics.median(times), out.strip()

print(f"{'language':<11} {'total':>8} {'start-up':>9} {'work':>8}  output")
for name, cmd, ext in langs:
    total, out = median_time(cmd + [os.path.join(here, "fib." + ext)])
    startup, _ = median_time(cmd + [os.path.join(here, "empty." + ext)])
    print(f"{name:<11} {total:8.3f} {startup:9.3f} {total - startup:8.3f}  {out}")
