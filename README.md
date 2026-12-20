<p align="center"><img src="site/logo.svg" width="112" alt="Sentinel logo: a shield with a keyhole"></p>

# Sentinel

[![CI](https://github.com/starklabsindia77/sentinel/actions/workflows/ci.yml/badge.svg)](https://github.com/starklabsindia77/sentinel/actions/workflows/ci.yml)

**Website: [starklabsindia77.github.io/sentinel](https://starklabsindia77.github.io/sentinel/)**

**Run code you didn't write, without trusting it.** Sentinel lets your app run AI-generated tools, third-party plugins and user scripts with exactly the access you choose, and nothing more.

Your app stays in Python or JavaScript. You send only the untrusted code through Sentinel. That code declares what it may touch through **permission keys**, and your app decides which keys it actually gets. Everything else is refused, first by the type checker before the code runs and again by the runtime while it runs. Each run also has hard limits on steps, memory and output. Sentinel guards the code you route through it, not the rest of your app. The Python package works today ([python/](python/)), and a Node.js package is next.

Under the hood, Sentinel is a small, statically typed language with Python-style indentation that compiles to WebAssembly, with a compiler written in Rust.

> Status: early research prototype. Functions, `Int`, `Bool`, `Text`, `Result`, `let` and assignment, `if`/`else`, `match`, `for` loops with `break`, and calls (including recursion) compile to WebAssembly and run. Permission keys are type-checked, then enforced at runtime: each key is a host-issued handle, and the host checks it on every use. Full syntax: [docs/LANGUAGE.md](docs/LANGUAGE.md).

## Install

Mac and Linux:

```bash
curl -LsSf https://github.com/starklabsindia77/sentinel/releases/latest/download/sentinel-installer.sh | sh
```

Windows (PowerShell):

```powershell
irm https://github.com/starklabsindia77/sentinel/releases/latest/download/sentinel-installer.ps1 | iex
```

Both put `sentinel` in `~/.cargo/bin` (`%USERPROFILE%\.cargo\bin` on Windows). You don't need Rust. You can also download an archive for your system from the [Releases page](https://github.com/starklabsindia77/sentinel/releases). The binaries aren't code-signed yet, so Windows or macOS may warn about an unknown publisher.

From source (needs [Rust](https://rustup.rs)):

```bash
cargo install --git https://github.com/starklabsindia77/sentinel
```

## Your first program

Save this as `hello.sen`:

```
fn main(warden: Warden) -> Int:
    print("Hello from Sentinel")
    return 0
```

Run it:

```bash
sentinel run hello.sen
```

Every program starts at `main`, which receives the `Warden` key. `Warden` is a parameter, never part of `uses`. To let a program read a file, use the clock or use randomness, grant it on the command line (see [Running it](#running-it)). Network access is always refused.

## Permission keys

- `Warden` is the one starting key. Only `main` may receive it, and it is the only way to create other keys.
- The key kinds are `File`, `Net`, `Clock`, and `Random`.
- Every function lists the keys it uses in a `uses` list. Using a key or creating one requires that key in the list.
- A function can pass down keys it holds, but it can't invent new ones.
- A caller must list every key its callees need.

```
fn read_note(file: File) -> Result(Text) uses File:
    return read(file, "notes.txt")

fn main(warden: Warden) -> Int uses File:
    match read_note(file_key(warden)):
        ok(text):
            print(text)
            return 0
        err(e):
            print("could not read: " + e)
            return 1
```

## What the checker rejects

Using a key that isn't listed in `uses`:

```
fn peek(file: File) -> Result(Text):
    return read(file, "notes.txt")
```

Passing an `Int` where a key is needed:

```
fn read_note(file: File) -> Result(Text) uses File:
    return read(file, "notes.txt")

fn main(warden: Warden) -> Result(Text) uses File:
    return read_note(42)
```

Receiving `Warden` anywhere but `main`:

```
fn helper(warden: Warden) -> Result(Text) uses File:
    return read(file_key(warden), "notes.txt")
```

Calling a function that needs `Net` from a caller that doesn't list it:

```
fn ping(net: Net) -> Int uses Net:
    return fetch(net)

fn main(warden: Warden) -> Int uses File:
    return ping(net_key(warden))
```

The checker also rejects calls with the wrong number of arguments. Each case above is covered by a test in `src/lib.rs`.

## Running it

```bash
cargo run -- run examples/read_allowed_file.sen --allow-file examples/notes.txt
```

`sentinel run app.sen` compiles `app.sen`, runs its `main`, and prints what the program printed. On any error (rejected by the checker, refused by the host, bad arguments) it prints the error and exits with status 1.

Keys come only from flags, and everything is refused by default. `--allow-file path` lets the program's File key read that file, or every file inside that directory. Give it once per path; one File key covers them all. `read(file, path)` resolves `path` to its real path (`..` and symlinks included) and refuses anything outside what was allowed, with an `err` the program handles. `--allow-clock` and `--allow-random` let it have Clock and Random keys. Without a flag the host refuses that kind of key, so the same program is refused:

```
$ sentinel run examples/read_allowed_file.sen
error: runtime: this host grants no File access
```

Values after `--` go to `main` as a `List(Text)`. They are plain data, never keys:

```
fn main(warden: Warden, args: List(Text)) -> Int:
    for i in range(0, len(args)):
        print("hello, " + args[i])
    return len(args)
```

```
$ sentinel run examples/main_args.sen -- Ada Lovelace
hello, Ada
hello, Lovelace
```

`fn main(warden: Warden)` still works and ignores them.

Every run is also bounded. `--max-fuel n` caps how many wasm instructions it may run (default 20 billion, about 0.5–2 seconds of work), `--max-memory MiB` caps its memory (default 128), and `--max-output KiB` caps what it may print (default 1024). A program that passes a limit stops with an error naming it:

```
$ sentinel run examples/reject_runaway_fib.sen
error: runtime: in function 'fib': program ran out of fuel (limit 20000000000; raise it with --max-fuel)
```

### Showcase: an untrusted plugin

[`examples/plugin_phones_home.sen`](examples/plugin_phones_home.sen) is a plugin that is handed one File key to read its notes, then tries to send them over the network. It never got a Net key, so it never runs:

```
$ sentinel run examples/plugin_phones_home.sen --allow-file examples/notes.txt
error: line 10: 'fetch' needs the Net key, which this function does not list in uses
```

[`examples/plugin_reads_its_file.sen`](examples/plugin_reads_its_file.sen) is the same plugin without the network call. It reads its one allowed file and works.

### From Python: sandboxed plugins in your app

Run AI-written or untrusted code inside a Python app with only the permissions you grant. The [`sentinel-lang`](python/README.md) package wraps the same compiler and host, so the key checks live in one place:

```python
from sentinel import Program, Host

prog = Program.compile(plugin_source)                   # raises sentinel.CompileError
host = Host(allow_files=["data/"], max_fuel=50_000_000)  # everything else is refused
r = prog.call("report", host, "data/notes.txt")          # only main and `export fn`s are callable
print(r.value, r.output)                                 # runtime errors raise sentinel.RuntimeError
```

A plugin marks what the app may call with `export fn`. Its key parameters are never Python values: the host issues them for each call, or refuses. [`python/examples/agent_plugin.py`](python/examples/agent_plugin.py) runs one plugin that works and refuses others that try the network, a file outside `data/`, or an endless loop. It isn't on PyPI yet: build it with `cd python && maturin develop`.

### Tests

```bash
cargo test
```

Every `examples/*.sen` is also a test: its header comments say what it should return, print, or be rejected with.

### Security testing

`cargo test` also tries to break the compiler and the keys:

- **Stress tests:** seeded, reproducible mutations of the examples (byte flips, broken indentation, huge numbers, deep nesting). The compiler must end every input with a result or an error, never a panic or a hang.
- **Key-bypass tests:** programs that try to forge a key from an `Int`, smuggle one through `let`, `Result` or calls, swap or overwrite one by assignment, or use `Warden` outside `main`. Every attempt must be rejected by the type checker or refused by the host.
- **Host boundary tests:** bad handles, bad Text pointers and lengths, and oversized allocations must give clean errors.

The project hasn't had an outside security review yet. Treat it as a research prototype, not a sandbox to rely on. [docs/SECURITY_MODEL.md](docs/SECURITY_MODEL.md) covers what the keys guarantee, what they don't, what you have to trust, and how to report a vulnerability.

## Tooling

```bash
sentinel fmt app.sen           # print app.sen in canonical layout
sentinel fmt app.sen --write   # rewrite it in place
sentinel fmt app.sen --check   # exit 1 if it isn't formatted (CI runs this on examples/)
```

The formatter fixes indentation (4 spaces per block), spacing around operators and after commas, blank lines (one between functions, no runs of blanks) and trailing whitespace. It keeps `#` comments. It never changes what a program means: before it returns, it lexes its output again and refuses to write anything if the tokens differ from the input's.

[editors/vscode](editors/vscode) is a minimal VS Code extension: syntax highlighting (key types stand out), `#` comments, brackets and indent after `:`. No language server yet. Its README says how to install it locally.

## Speed

`bench/` holds five programs, each written in Sentinel, C, JavaScript and Python: recursive `fib(35)`, a tight integer loop, primes by trial division, text building, and a list sum. Run `python3 bench/run.py`. Work time is the median of 5 runs minus start-up, on an Apple-silicon Mac:

| Program | C (`cc -O2`) | Sentinel | JavaScript (Node 25) | Python 3.9 |
|---|---|---|---|---|
| fib(35) | 0.018 s | 0.049 s (2.7×) | 0.059 s (3.3×) | 1.28 s (72×) |
| loop, 100M passes | 0.054 s | 0.136 s (2.5×) | 1.81 s (33×) | 10.3 s (188×) |
| primes below 2M | 0.135 s | 0.156 s (1.2×) | 0.218 s (1.6×) | 11.5 s (86×) |
| text building | 0.112 s | 0.192 s (1.7×) | 0.074 s (0.7×) | 0.93 s (8.3×) |
| list sum | 0.112 s | 0.157 s (1.4×) | 0.070 s (0.6×) | 8.12 s (72×) |

Sentinel's start-up is about 4 ms; that includes compiling the program and its standard library. Its work time includes fuel and every overflow and bounds check that can fail. The compiler emits the checks inline and drops only those it proves can't fail (see [docs/SECURITY_MODEL.md](docs/SECURITY_MODEL.md)). It also compiles fib-like recursion as one call and a loop, as clang does, when that provably changes no result or trap. What remains is mostly fuel (charged at every call and loop pass) and the Text runtime. C's own `fib` time varies from 14 to 18 ms between runs, so fib's ratio moves between about 2.7× and 2.9×. [bench/RESULTS.md](bench/RESULTS.md) has every variant measured, each speed-up step before and after, and what is left.

## Layout

| File | Role |
|------|------|
| `src/lib.rs` | The library: lexer, compile and run, `sentinel run` CLI, tests |
| `src/main.rs` | The `sentinel` binary, a thin wrapper over `sentinel::cli` |
| `src/program.rs` | Embedding API: `Program::compile`, `call` an export with plain values, each call in a fresh store |
| `python/` | The `sentinel-lang` Python package (PyO3 over the library) |
| `src/parser.rs` | Builds functions: parameters, return types, `uses`, `return`, arithmetic, calls |
| `src/typeck.rs` | Types, names, `uses` rules, Warden rules, argument counts |
| `src/codegen.rs` | Emits one WebAssembly module: `Int`/`Bool`/`Text`/`Result`, `let`, `if`/`else`, `match`, calls |
| `src/fmt.rs` | `sentinel fmt`: line-based formatter over the lexer |
| `src/host.rs` | Wasmtime host: the key table, what each key covers, and the `read`/`now`/`roll` imports |
| `bench/` | Speed comparison with C, JavaScript and Python (`python3 bench/run.py`, results in `bench/RESULTS.md`) |
| `evals/` | AI-writes-Sentinel eval: can a model write correct Sentinel from the docs alone? ([evals/README.md](evals/README.md)) |

## Not built yet

- Changing a list or record after it is made: append, item update, field update (a `let` can be given a whole new value with `name = value`)
- Network access (the host refuses every Net key; there is no `--allow-net`). When it comes, a Net key will be scoped to the hosts the operator allows, the way a File key is scoped to paths
- Narrowing a File key to fewer paths than the host allows (every File key in a run covers all of them)
- A fuller standard library (today: `abs`, `min`, `max`, `clamp`, `contains`, `contains_text`, `sum`, `index_of`, `repeat_text`, `join`, `read_or`)
- Freeing the scratch memory of a call that returns Text, a List, a Result or a record before an enclosing loop pass or Int-returning call ends (those free theirs)
- A check that `/` can't be given zero (plain `/` still traps; the built-in `div(a, b)` returns a `Result` instead)

## License

Apache License 2.0. See [LICENSE](LICENSE).
