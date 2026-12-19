# Sentinel

Sentinel is a small, statically typed language with Python-style indentation. It compiles to WebAssembly. The compiler is written in Rust.

Its main idea is **permission keys**. A Sentinel program can't touch files, the network, the clock, or randomness unless it is handed a key, and the type checker enforces this before the program runs.

> Status: early research prototype. Functions, `Int`, `Bool`, `let`, `if`/`else` and calls (including recursion) compile to WebAssembly and run. Permission keys are type-checked, then enforced at runtime: each key is a host-issued handle, and the host checks it on every use. Full syntax: [docs/LANGUAGE.md](docs/LANGUAGE.md).

## Permission keys

- `Warden` is the one starting key. Only `main` may receive it, and it is the only way to create other keys.
- The key kinds are `File`, `Net`, `Clock`, and `Random`.
- Every function lists the keys it uses in a `uses` list. Using a key or creating one requires that key in the list.
- A function can pass down keys it holds, but it can't invent new ones.
- A caller must list every key its callees need.

```
fn read_note(file: File) -> Int uses File:
    return read(file)

fn main(warden: Warden) -> Int uses File:
    return read_note(file_key(warden))
```

## What the checker rejects

Using a key that isn't listed in `uses`:

```
fn peek(file: File) -> Int:
    return read(file)
```

Passing an `Int` where a key is needed:

```
fn read_note(file: File) -> Int uses File:
    return read(file)

fn main(warden: Warden) -> Int uses File:
    return read_note(42)
```

Receiving `Warden` anywhere but `main`:

```
fn helper(warden: Warden) -> Int uses File:
    return read(file_key(warden))
```

Calling a function that needs `Net` from a caller that doesn't list it:

```
fn ping(net: Net) -> Int uses Net:
    return fetch(net)

fn main(warden: Warden) -> Int uses File:
    return ping(net_key(warden))
```

The checker also rejects calls with the wrong number of arguments. Each example above is a test in `src/main.rs`.

## Running it

```bash
cargo run
```

This runs the demo cases. It also compiles `add(a, b) = a + b` to WebAssembly and runs it with Wasmtime, which prints `add(7, 5) = 12`.

```bash
cargo test
```

## Layout

| File | Role |
|------|------|
| `src/main.rs` | Lexer, demo runner, tests |
| `src/parser.rs` | Builds functions: parameters, return types, `uses`, `return`, arithmetic, calls |
| `src/typeck.rs` | Types, names, `uses` rules, Warden rules, argument counts |
| `src/codegen.rs` | Emits one WebAssembly module: `Int`/`Bool`/`Text`/`Result`, `let`, `if`/`else`, `match`, calls |

## Not built yet

- Lists and loops
- `read` taking a path checked against the File key (it reads the one file the host allows)
- Network access (the host refuses every Net key)
- Freeing memory (Text and Result values are never freed)
- Plain `/` still traps on zero; `examples/safe_div.sen` shows a `Result`-returning version
