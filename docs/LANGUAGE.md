# Sentinel language reference

This covers what the compiler accepts today. Each section says whether the feature only type-checks or also compiles to WebAssembly.

## Files and blocks

A program is a list of functions. Blocks are opened with `:` and indented with spaces, as in Python. `#` starts a comment that runs to the end of the line.

```
fn add(a: Int, b: Int) -> Int:
    return a + b
```

## Types

| Type | Meaning | Compiles to |
|------|---------|-------------|
| `Int` | 64-bit signed integer | `i64` |
| `Bool` | `true` or `false` | `i32` |
| `Warden`, `File`, `Net`, `Clock`, `Random` | permission keys | type-checked only |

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

## Expressions

- Integer literals, `true`, `false`, and names.
- `+ - * /` on `Int`, with the usual precedence. Division by zero is a runtime trap.
- `== != < > <= >=` on two `Int`s gives `Bool`. Comparisons bind looser than `+` and `-`, and they don't chain.
- Calls: `f(a, b)`.

## Permission keys (type-checked, not compiled yet)

- `Warden` may only be a parameter of `main`. It is the only way to create other keys: `file_key(warden)`, `net_key(warden)`, and the same for the other kinds.
- Using a key (`read(file)`, `fetch(net)`, `now(clock)`, `roll(random)`) or creating one requires that key in the function's `uses` list.
- A caller must list every key its callees use. Keys can be passed down, but never invented. An `Int` is never a key.
- Code generation currently refuses any function that uses keys, with "key operations are not compiled yet".

## Example

```
fn fact(n: Int) -> Int:
    if n <= 1:
        return 1
    let rest = fact(n - 1)
    return n * rest
```

`fact(10)` returns 3628800.

More runnable programs are in [`examples/`](../examples). Each one's header says what it should return (`# expect: fact(10) = 3628800`) or why it is rejected (`# reject: ...`), and `cargo test` checks every one.
