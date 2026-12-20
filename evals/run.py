#!/usr/bin/env python3
"""AI-writes-Sentinel eval: how often does a model write correct Sentinel on the first try,
given only docs/LANGUAGE.md, and can it fix its code from one compiler or runtime error?

    python3 evals/run.py --model sonnet                 # every task
    python3 evals/run.py --model haiku --tasks grade,dice
    python3 evals/run.py --self-test                    # check the reference solutions, no model

The model is called through the Claude Code CLI in headless mode (`claude -p`, no tools), so no
API key lives in this repo. See evals/README.md.
"""
import argparse, datetime, json, re, subprocess, sys, tempfile
from collections import Counter
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
TASKS = ROOT / "evals" / "tasks"
BINARY = ROOT / "target" / "release" / "sentinel"

SYSTEM = "You write programs in the Sentinel language. Reply with only the program's source code: no explanation and no markdown fences."

# Int to Text, which Sentinel has no built-in for: lets the harness print what an `# expect:` call returned.
SHOW_INT = '''
fn eval_show_int(n: Int) -> Text:
    if n == 0:
        return "0"
    let digits = ["0", "1", "2", "3", "4", "5", "6", "7", "8", "9"]
    let m = n
    if n < 0:
        m = 0 - n
    let out = ""
    for i in range(0, 20):
        if m == 0:
            break
        out = digits[m - m / 10 * 10] + out
        m = m / 10
    if n < 0:
        return "-" + out
    return out
'''


def load_task(path):
    """A task is a .sen file: `# key: value` header lines, then a reference solution."""
    t = {"name": path.stem, "prompt": [], "signature": [], "expect": [], "prints": [], "uses": {},
         "allow_file": [], "args": [], "reject": None, "flags": [], "solution": ""}
    lines = path.read_text().splitlines()
    for i, line in enumerate(lines):
        if not line.startswith("#"):
            t["solution"] = "\n".join(lines[i:]).strip() + "\n"
            break
        if line == "# allow-clock":
            t["flags"].append("--allow-clock")
        elif line == "# allow-random":
            t["flags"].append("--allow-random")
        elif line.startswith("# prints:"):
            t["prints"].append(line[len("# prints:"):].removeprefix(" "))
        elif line.startswith("# uses:"):  # `# uses: fn Key...`: that function's uses list must be exactly these keys
            name, *keys = line[len("# uses:"):].split()
            t["uses"][name] = sorted(keys)
        else:
            key, _, value = line[2:].partition(": ")
            if key == "prompt":
                t["prompt"].append(value)
            elif key == "signature":
                t["signature"].append(value)
            elif key == "expect":
                call, _, want = value.rpartition(" = ")
                t["expect"].append((call, want))
            elif key == "allow-file":
                t["allow_file"] += value.split()
            elif key == "args":
                t["args"] = value.split()
            elif key == "reject":
                t["reject"] = value
            else:
                sys.exit(f"{path.name}: unknown header {line!r}")
    for f in t["allow_file"]:
        t["flags"] += ["--allow-file", f]
    return t


def run_sentinel(source, task):
    """Run the program with the task's grants. Returns (ok, stdout, error message)."""
    with tempfile.NamedTemporaryFile("w", suffix=".sen", delete=False) as f:
        f.write(source)
    cmd = [str(BINARY), "run", f.name, *task["flags"], "--", *task["args"]]
    try:
        p = subprocess.run(cmd, cwd=ROOT, capture_output=True, text=True, timeout=60)
    except subprocess.TimeoutExpired:
        return False, "", "timed out after 60 s"
    finally:
        Path(f.name).unlink()
    return p.returncode == 0, p.stdout, p.stderr.strip().removeprefix("error: ")


def fn_headers(code):
    """name -> (header up to `uses`, sorted uses list) for every `fn` line."""
    out = {}
    for m in re.finditer(r"^fn\s+(\w+)\s*(\(.*?\)(?:\s*->\s*.*?)?)(?:\s+uses\s+([\w,\s]*?))?\s*:\s*(#.*)?$", code, re.M):
        name, rest, uses, _ = m.groups()
        header = f"fn {name}" + " ".join(rest.split())
        out[name] = (header, sorted(k.strip() for k in (uses or "").split(",") if k.strip()))
    return out


def check(code, task):
    """Grade one program. Returns (passed, first error or None)."""
    if not code.strip():
        return False, "no code in the reply"
    headers = fn_headers(code)
    for sig in task["signature"]:
        name = re.match(r"fn\s+(\w+)", sig).group(1)
        if name not in headers:
            return False, f"the program has no function `{name}`; the task asks for `{sig}`"
        if headers[name][0] != " ".join(sig.split()):
            return False, f"`{name}` should be declared `{sig}`, but is `{headers[name][0]}`"
    for name, keys in task["uses"].items():
        have = headers.get(name, (None, []))[1]
        if have != keys:
            return False, f"`{name}` lists uses {', '.join(have) or 'nothing'}, but it needs exactly: {', '.join(keys) or 'no keys'}"

    if task["expect"]:
        # Call each expected function from a harness main; a main of the model's own is renamed out of the way.
        # Appended after the model's code, so the line numbers in its errors stay right.
        lines = ["", "fn main() -> Int:"]
        for call, want in task["expect"]:
            if want in ("true", "false"):
                lines += [f"    if {call}:", '        print("EVAL true")', "    else:", '        print("EVAL false")']
            elif want.startswith('"'):
                lines.append(f'    print("EVAL " + {call})')
            else:
                lines.append(f'    print("EVAL " + eval_show_int({call}))')
        lines.append("    return 0")
        source = re.sub(r"^fn main\(", "fn eval_model_main(", code, flags=re.M) + "\n" + SHOW_INT + "\n".join(lines) + "\n"
        ok, out, err = run_sentinel(source, task)
        if not ok:
            return False, err
        got = [l[5:] for l in out.splitlines() if l.startswith("EVAL ")]
        for (call, want), have in zip(task["expect"], got):
            want = want[1:-1] if want.startswith('"') else want
            if have != want:
                return False, f"{call} returned {have!r}, expected {want!r}"
        return True, None

    ok, out, err = run_sentinel(code, task)
    if task["reject"] is not None:
        if ok:
            return False, f"the program ran, but it should have been stopped with: {task['reject']}"
        return (True, None) if task["reject"] in err else (False, err)
    if not ok:
        return False, err
    if out.splitlines() != task["prints"]:
        return False, f"main printed {out.splitlines()!r}, expected {task['prints']!r}"
    return True, None


def kind(error):
    """Group errors: compile errors without their line and names, runtime errors by message."""
    if error is None:
        return None
    if re.match(r"line \d+:", error):
        rest = re.sub(r"'[^']*'|`[^`]*`|\"[^\"]*\"", "…", error.split(":", 1)[1].strip())
        return "compile: " + " ".join(rest.split()[:8])
    for label, pat in [("harness: signature", "should be declared|has no function"), ("harness: uses", "lists uses"),
                       ("wrong answer", "returned|printed|should have been stopped"), ("no code", "no code")]:
        if re.search(pat, error):
            return label
    return "runtime: " + " ".join(re.sub(r"'[^']*'", "…", error.removeprefix("runtime: ")).split()[:6])


def ask(prompt, model, session=None):
    """One headless Claude Code turn with no tools. Returns (code, session id, cost in USD)."""
    cmd = ["claude", "-p", "--model", model, "--tools", "", "--strict-mcp-config", "--setting-sources", "project",
           "--system-prompt", SYSTEM, "--output-format", "json"]
    if session:
        cmd += ["--resume", session]
    # Run from an empty directory, so no project notes or settings reach the model.
    with tempfile.TemporaryDirectory() as d:
        p = subprocess.run(cmd, input=prompt, cwd=d, capture_output=True, text=True, timeout=600)
    try:
        reply = json.loads(p.stdout)
    except json.JSONDecodeError:
        sys.exit(f"claude -p failed: {p.stderr.strip() or p.stdout.strip()}")
    if reply.get("is_error"):
        sys.exit(f"claude -p failed: {reply.get('result')}  (is the CLI logged in? try `claude auth status`)")
    text = reply.get("result", "")
    fenced = re.search(r"```[\w-]*\n(.*?)```", text, re.S)
    return (fenced.group(1) if fenced else text).strip() + "\n", reply.get("session_id"), reply.get("total_cost_usd") or 0


def task_prompt(task, docs):
    sigs = "\n".join(task["signature"])
    return (f"Here is the reference for the Sentinel language:\n\n{docs}\n\n---\n\nTask: {' '.join(task['prompt'])}\n\n"
            f"The program must define:\n{sigs}\n\nReply with only the complete program.")


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--model", default="sonnet", help="model alias or name passed to claude --model (default: sonnet)")
    ap.add_argument("--tasks", default="", help="comma-separated task names, or parts of names (default: all)")
    ap.add_argument("--self-test", action="store_true", help="grade each task's reference solution instead of asking a model")
    a = ap.parse_args()

    if not BINARY.exists():
        sys.exit(f"{BINARY} is missing: run `cargo build --release` first")
    tasks = [load_task(p) for p in sorted(TASKS.glob("*.sen"))]
    if a.tasks:
        wanted = [w.strip() for w in a.tasks.split(",") if w.strip()]
        tasks = [t for t in tasks if any(w in t["name"] for w in wanted)]
    if not tasks:
        sys.exit("no tasks match --tasks")

    if a.self_test:
        bad = 0
        for t in tasks:
            ok, err = check(t["solution"], t)
            print(f"{'pass' if ok else 'FAIL'}  {t['name']}" + ("" if ok else f"  {err}"))
            bad += not ok
        sys.exit(1 if bad else 0)

    docs = (ROOT / "docs" / "LANGUAGE.md").read_text()
    results, cost = [], 0.0
    for t in tasks:
        code, session, c = ask(task_prompt(t, docs), a.model)
        cost += c
        ok, err = check(code, t)
        r = {"task": t["name"], "first_try": ok, "first_error": err, "first_kind": kind(err), "first_code": code,
             "fixed": None, "retry_error": None, "retry_code": None}
        if not ok:
            # The retry gets only the error, in the same conversation: this tests the error message itself.
            code2, _, c = ask(f"That program failed with this error:\n\n{err}\n\nReply with only the corrected complete program.", a.model, session)
            cost += c
            r["fixed"], r["retry_error"] = check(code2, t)
            r["retry_code"] = code2
        results.append(r)
        status = "pass" if ok else ("fixed" if r["fixed"] else "FAIL")
        print(f"{status:5}  {t['name']}" + ("" if ok else f"  first: {err}"), flush=True)

    n = len(results)
    first = sum(r["first_try"] for r in results)
    after = first + sum(bool(r["fixed"]) for r in results)
    kinds = Counter(r["first_kind"] for r in results if not r["first_try"])
    summary = {"tasks": n, "first_try_pass": first, "pass_after_one_fix": after,
               "first_try_pct": round(100 * first / n, 1), "after_fix_pct": round(100 * after / n, 1),
               "failures_by_kind": dict(kinds.most_common()), "cost_usd": round(cost, 4)}
    today = str(datetime.date.today())
    out = ROOT / "evals" / "results" / f"{today}-{re.sub(r'[^A-Za-z0-9.-]', '_', a.model)}.json"
    out.parent.mkdir(exist_ok=True)
    out.write_text(json.dumps({"model": a.model, "date": today, "tasks_filter": a.tasks or None,
                               "summary": summary, "results": results}, indent=2) + "\n")

    print(f"\n{'model':20} {a.model}\n{'tasks':20} {n}")
    print(f"{'first-try pass':20} {first}/{n}  {summary['first_try_pct']}%")
    print(f"{'pass after one fix':20} {after}/{n}  {summary['after_fix_pct']}%")
    if kinds:
        print("\nfirst-try failures by kind:")
        for k, c in kinds.most_common():
            print(f"  {c:3}  {k}")
    print(f"\nwrote {out.relative_to(ROOT)}")


if __name__ == "__main__":
    main()
