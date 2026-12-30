# sentinel-lang

Run AI-written or untrusted code safely inside your Python app.

Sentinel is a small, statically typed language that compiles to WebAssembly. A Sentinel program can reach files, the clock or randomness only through permission keys, and only your app hands those out. This package runs Sentinel programs from Python. It wraps the same Rust compiler and host as the `sentinel` command line, so the permission checks live in one place.

A typical use: your agent asks a model for a plugin, gets Sentinel source back, and runs it with access to one data folder and a fuel budget. The plugin gets no network, no clock, no randomness and no other file, whatever it was written to do.

## Install

```bash
pip install sentinel-lang
```

Wheels for macOS, Linux and Windows, CPython 3.9+. Releases are published by `.github/workflows/pypi.yml` on every `v*` tag, using PyPI trusted publishing.

On macOS, use a Python from Homebrew, uv, pyenv or python.org: Apple's `/usr/bin/python3` (from the Command Line Tools) kills any process that runs JIT-compiled code, and Sentinel runs on Wasmtime's JIT.

To build it from this repo instead (needs Rust and Python 3.9 or newer):

```bash
cd python
python -m venv .venv && source .venv/bin/activate
pip install maturin pytest
maturin develop          # builds the module into the venv
pytest                   # runs tests/
python examples/agent_plugin.py
```

## Use

```python
from sentinel import Program, Host, CompileError, RuntimeError

source = '''
export fn report(file: File, path: Text) -> Int uses File:
    match read(file, path):
        ok(text):
            return len(text)
        err(e):
            print(e)
            return 0
'''

prog = Program.compile(source)          # raises CompileError(.line, .message)
host = Host(allow_files=["data/"])      # everything not allowed here is refused
r = prog.call("report", host, "data/notes.txt")
r.value, r.output                       # (31, "")
```

- `Program.compile(source)` compiles once. `prog.exports` lists what can be called: `main` and each function marked `export fn`. Calling anything else raises `TypeError`.
- `prog.call(name, host, *values, args=None)` runs one call in a fresh sandbox. Pass one value per parameter that is not a key. `args=[...]` are `main`'s command-line values (`main(warden: Warden, args: List(Text))`).
- The result has `.value` (None if the function returns nothing) and `.output` (what it printed, one line per `print`).

### Host

```python
Host(allow_files=[], allow_clock=False, allow_random=False,
     max_fuel=None, max_memory_mb=None, max_output_kb=None)
```

All arguments are keyword-only and everything is denied by default.

| Argument | Grants or limits | Default |
|---|---|---|
| `allow_files` | Files and directories a File key may read (a directory covers everything inside it). Relative paths resolve against the working directory at each call. Empty means no File key. | `[]` |
| `allow_clock`, `allow_random` | Whether Clock and Random keys are issued | `False` |
| `max_fuel` | Wasm instructions per call (about one fuel unit each) | 20 billion |
| `max_memory_mb` | Linear memory per call, at most 4096 | 128 |
| `max_output_kb` | Bytes printed per call | 1024 |

There is no network access: a Net key is always refused.

### Keys are never Python values

A key parameter (`file: File`, `clock: Clock`, ...) is not an argument. For every call the host issues the key itself, covering what this `Host` allows, or stops the call with `sentinel.RuntimeError("runtime: this host grants no File access")`. Your code never holds a key, so it can't pass a wrong one. Untrusted code can't forge one either. Only `main` ever gets the `Warden`, the key that makes other keys.

### Values

| Sentinel | Python in | Python out |
|---|---|---|
| `Int` | `int` within 64 bits (else `OverflowError`); not `bool` | `int` |
| `Bool` | `bool` | `bool` |
| `Text` | `str` | `str` |
| `List(T)` | `list` or `tuple` of values that fit `T` | `list` |
| a record | `dict` with exactly the record's field names, whose values can be lists and dicts too | `dict` |

A value that doesn't fit the parameter raises `TypeError` before the program runs.

### Errors

| Raised | When |
|---|---|
| `sentinel.CompileError` | The source doesn't compile. `.line` is the line (or None), `.message` says what is wrong and usually how to fix it. |
| `TypeError` | The name isn't exported, or the values don't fit the parameters. Nothing ran. |
| `sentinel.RuntimeError` (a `RuntimeError`) | The program stopped: out of fuel, memory or output, integer overflow, an index out of range, or a key this host doesn't grant. |

Each call is independent: no keys, memory or output carry over. The Python GIL is released while a program compiles or runs.

Some error messages name `sentinel run` flags (`--max-fuel`, `--allow-file`); from Python, the matching `Host` argument is `max_fuel`, `allow_files`, and so on.

## What it does not protect

The sandbox limits the Sentinel program, not your app. What you grant is the whole policy, and compiling is limited by source size (512 KiB), not by fuel. See [docs/SECURITY_MODEL.md](../docs/SECURITY_MODEL.md) for the full list of what is and isn't guaranteed. Sentinel is a research prototype and hasn't had an outside security review.

The language itself is described in [docs/LANGUAGE.md](../docs/LANGUAGE.md).
