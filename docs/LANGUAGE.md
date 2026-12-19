# Sentinel language reference

This covers what the compiler accepts today. Each section says whether the feature only type-checks or also compiles to WebAssembly.

## Files and blocks

A program is a list of functions. Blocks are opened with `:` and indented with spaces, as in Python. `#` starts a comment that runs to the end of the line.

Compile errors start with the line they are on, e.g. `line 8: 'ping' needs the Net key, which this function does not list in uses`.

```
fn add(a: Int, b: Int) -> Int:
    return a + b
```

## Types

| Type | Meaning | Compiles to |
|------|---------|-------------|
| `Int` | 64-bit signed integer | `i64` |
| `Bool` | `true` or `false` | `i32` |
| `Text` | a string of bytes, usually UTF-8 | `i32` pointer into linear memory |
| `Warden`, `File`, `Net`, `Clock`, `Random` | permission keys | `i32` handle issued by the host |

## Functions

```
fn name(param: Type, ...) -> ReturnType uses Key, ...:
    body
```

- `-> ReturnType` and `uses ...` are both optional.
- If a function declares a return type, every path through it must `return`. An `if` with no `else` and nothing after it is rejected.
- Functions can call each other, recursion included. Argument count and types are checked.

## Statements

- `return expr`
- `let name = expr` or `let name: Type = expr`
  - A name must be declared before it is used, and can't be declared twice in the same function, even in different branches.
  - A `let` inside an `if` branch is not visible after that branch.
- `if cond:` … optionally followed by `else:` …. The condition must be `Bool`.
- A call on its own line, like `print(t)`. Any value it returns is dropped. Nothing else may stand alone.

## Expressions

- Integer literals, `true`, `false`, and names.
- `+ - * /` on `Int`, with the usual precedence. Division by zero is a runtime trap.
- `== != < > <= >=` on two `Int`s gives `Bool`. Comparisons bind looser than `+` and `-`, and they don't chain.
- Calls: `f(a, b)`.

## Text

- Literals: `"hello"`. Escapes: `\n`, `\"` and `\\`. Any other backslash is an error.
- `a + b` joins two Texts. `a == b` and `a != b` compare them byte by byte. `<`, `-` and the rest are Int-only.
- `len(t)` gives the length in bytes, as an `Int`.
- `print(t)` writes `t` and a newline to the host's output. It needs no key, because the output goes only to the host, which decides what to do with it.
- `Text` can be a parameter, return or `let` type.

At runtime a Text is an `i32` pointer to `[len: i32][bytes]` in the module's memory. Literals live in a data segment; joined Texts come from a bump allocator that never frees.

```
fn greet(name: Text) -> Text:
    return "hello, " + name

fn main() -> Int:
    print(greet("world"))
    return len("hello world")
```

`main()` prints `hello, world` and returns 11.

## Permission keys

- `Warden` may only be a parameter of `main`. It is the only way to create other keys: `file_key(warden)`, `net_key(warden)`, and the same for the other kinds.
- Using a key (`read(file)`, `fetch(net)`, `now(clock)`, `roll(random)`) or creating one requires that key in the function's `uses` list.
- A caller must list every key its callees use. Keys can be passed down, but never invented. An `Int` is never a key.

### At runtime

The type checker decides who may hold a key. The host (the Rust program running the wasm) decides what a key may do.

- A key is an `i32` handle into a table the host owns. Wasm code never sees what a key covers, and a handle the host did not issue, or one of the wrong kind, makes the call fail.
- `main`'s Warden is issued by the host when the program starts. Callers don't pass it in.
- `file_key(warden)` gives a File key for the one file the host allows. If the host allows no file, the call fails with "this host grants no File access".
- `read(file)` returns the file's length in bytes. It will return the text once `Text` exists.
- `now(clock)` returns Unix time in seconds. `roll(random)` returns a die roll, 1 to 6.
- The host grants no network yet, so `net_key` and `fetch` always fail at runtime.
- Runtime failures are traps for now. They become `Err` values once `Result` exists.

```
fn read_note(file: File) -> Int uses File:
    return read(file)

fn main(warden: Warden) -> Int uses File:
    let file = file_key(warden)
    return read_note(file)
```

When the host allows `examples/notes.txt`, `main()` returns that file's size in bytes. When the host allows no file, the same program fails at `file_key`.

## Example

```
fn fact(n: Int) -> Int:
    if n <= 1:
        return 1
    let rest = fact(n - 1)
    return n * rest
```

`fact(10)` returns 3628800.

More runnable programs are in [`examples/`](../examples). Each one's header says what it should return (`# expect: fact(10) = 3628800`) or why it is rejected (`# reject: ...`, by the type checker or else when `main` runs), `# prints: line` gives one line that running `main` must print (in order, one header per line), and `cargo test` checks every one. `# allow-file: notes.txt` lets that example's File key read `examples/notes.txt`.
