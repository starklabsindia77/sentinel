# Sentinel language reference

This covers what the compiler accepts today. Each section says whether the feature only type-checks or also compiles to WebAssembly.

## Files and blocks

A program is a list of functions. Blocks are opened with `:` and indented with spaces, as in Python. `#` starts a comment that runs to the end of the line. Tabs can't indent, and hidden characters (control characters, marks that reorder text) are errors everywhere, even in comments.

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
| `Result(T)`, where `T` is `Int`, `Bool`, `Text`, a record or a `List` | a value, or an error message | `i32` pointer into linear memory |
| `List(T)`, where `T` is `Int`, `Bool`, `Text` or a record | a fixed sequence of values | `i32` pointer into linear memory |
| a record, like `Point` | named fields, declared with `record` | `i32` pointer into linear memory |
| `Warden`, `File`, `Net`, `Clock`, `Random` | permission keys | `i32` handle issued by the host |

## Functions

```
fn name(param: Type, ...) -> ReturnType uses Key, ...:
    body
```

- `-> ReturnType` and `uses ...` are both optional.
- If a function declares a return type, every path through it must `return`. An `if` with no `else` and nothing after it is rejected.
- Functions can call each other, recursion included. Argument count and types are checked.
- `export fn name(...)` marks a function a host app may call (see [Exports](#exports)). Without `export`, only the program itself can call a function, except `main`.

## Statements

- `return expr`
- `let name = expr` or `let name: Type = expr`
  - A name must be declared before it is used, and can't be declared twice in the same function, even in different branches.
  - A `let` inside an `if` branch is not visible after that branch.
- `name = expr` gives a new value to a name made earlier with `let`. See [Assignment](#assignment).
- `if cond:` … then any number of `else if cond:` …, then optionally `else:` …. The first branch whose condition holds runs. Conditions must be `Bool`. There is no `elif`.
- A call on its own line, like `print(t)`. Any value it returns is dropped. Nothing else may stand alone.
- `match r:` with an `ok(name):` arm and then an `err(name):` arm. See [Result](#result).
- `for i in range(start, end):` … See [Loops](#loops).
- `break` leaves the innermost `for` loop. It is an error anywhere else.

## Expressions

- Integer literals, `true`, `false`, and names.
- `(expr)` groups: `(a + b) * c`.
- `-1` is a negative literal, and `-x` is `0 - x`. The minimum Int has no literal of its own; write `-9223372036854775807 - 1`.
- `+ - * / %` on `Int`, with the usual precedence. `Int` is 64 bits. A `+`, `-` or `*` whose result doesn't fit stops the program with "integer overflow"; it never wraps around. `/` by zero stops it with "division by zero", and the minimum Int divided by `-1` with "integer overflow". Each error names the function it happened in. Use `div` to handle division errors instead.
- `div(a, b)` gives a `Result(Int)`: `ok(a / b)`, or `err("division by zero")`, or `err("division overflow")` for the minimum Int divided by `-1`. It needs no key. The quotient rounds toward zero, like `/`.
- `a % b` is what `a / b` leaves over. `/` rounds toward zero, so the result has the sign of `a`: `-7 % 3` is `-1` (Python gives 2). `% 0` stops the program with "division by zero"; it can't overflow.
- `== != < > <= >=` on two `Int`s gives `Bool`. Comparisons bind looser than `+` and `-`, and they don't chain: write `a < b and b < c`.
- `and`, `or` and `not` take `Bool`s and give a `Bool`; an `Int` is never true or false. The right side of `and` or `or` is computed only if the left side doesn't settle the answer, so `i < len(xs) and xs[i] > 0` is safe at the end of a list (for `i >= 0`).
- From tightest to loosest: `f()` `[i]` `.field`, unary `-`, `* / %`, `+ -`, comparisons, `not`, `and`, `or`.
- Calls: `f(a, b)`.

## Text

- Literals: `"hello"`. Escapes: `\n`, `\"` and `\\`. Any other backslash is an error.
- `a + b` joins two Texts. `a == b` and `a != b` compare them byte by byte. `<`, `-` and the rest are Int-only.
- `len(t)` gives the length in bytes, as an `Int`.
- `print(t)` writes `t` and a newline to the host's output. It needs no key, because the output goes only to the host, which decides what to do with it.
- `Text` can be a parameter, return or `let` type.

At runtime a Text is an `i32` pointer to `[len: i32][bytes]` in the module's memory. Literals live in a data segment; joined Texts come from a bump allocator. Nothing can change once it is made, and assignment only changes a function's own names, so a value built inside a call can only leave it as the call's result, and one built in a loop pass only by being assigned to a name declared outside the loop. The allocator gives memory back at two points: at the end of each `for` pass (unless that loop assigns a Text, List, Result or record to a name from outside it; see [Loops](#loops)), and when a function returns `Int`, `Bool`, a key, or nothing. A function returning Text, a List, a Result or a record keeps its scratch memory until one of those points comes around it. A long loop that builds Text therefore runs in flat memory (`examples/long_text_loop.sen`).

```
fn greet(name: Text) -> Text:
    return "hello, " + name

fn main() -> Int:
    print(greet("world"))
    return len("hello world")
```

`main()` prints `hello, world` and returns 11.

## Result

`Result(T)` holds either an ok value of type `T` (`Int`, `Bool`, `Text`, a record or a `List`) or an error message, which is always `Text`. It is one built-in type, not a general generic: `Result(File)` and `Result(Result(Int))` are rejected.

- `ok(v)` makes an ok Result. Its type comes from `v`, so `ok(3)` is a `Result(Int)`. `ok([])` needs a known type, like `[]` itself.
- `err("message")` makes an error. It can only appear where the Result type is already known: in a `return`, a `let` with a type, or as an argument.
- The only way to look inside is `match`. Both arms are required, `ok` first:

```
match r:
    ok(v):
        ...
    err(e):
        ...
```

- `v` has the Result's ok type and `e` is `Text`. Each name is visible only in its own arm, and like a `let` it must be unique in the function.
- A `match` counts as returning only if both arms return.

At runtime a Result is an `i32` pointer to a 12-byte cell `[tag: i32][payload: 8 bytes]`, tag 0 for ok and 1 for err.

Plain `/` still traps on zero. To handle it, write a function that returns a Result:

```
fn safe_div(a: Int, b: Int) -> Result(Int):
    if b == 0:
        return err("division by zero")
    return ok(a / b)
```

Blocks and expressions may nest at most 200 deep (each operator in a chain, and each `else if`, counts as one level); deeper programs are rejected with "nested more than 200 deep".

## Lists

```
let xs = [10, 20, 30]
let names: List(Text) = ["a", "b"]
let none: List(Int) = []
return xs[len(xs) - 1]
```

- A list holds `Int`, `Bool`, `Text` or one record type: `List(Point)`. `List` is built in, like `Result`; there are no general generics.
- A list can't hold a key or the Warden, a `Result`, or another list (put the inner list in a record). `List(File)`, `[file_key(warden)]` and `[warden]` are all rejected, the same way `Result(File)` is.
- A literal's items must all have the same type. An empty `[]` needs a known type: give the `let` a type, return it, or pass it as an argument.
- `len(xs)` gives the number of items as an `Int`, the same as `len` on `Text`.
- `xs[i]` needs an `Int` index and gives the item's type.
- **An index outside `0` to `len(xs) - 1`, negative ones included, traps.** The program stops with a runtime error, the same as `/` by zero, and nothing is read outside the list. A `Result`-returning lookup may come later.
- A list can't change after it is made: there is no append or item update. A `let` holding a list can be given a whole new list with `xs = [...]`. Lists have no `==`, `+` or `print`.
- Layout: `[len: i32][item: 8 bytes]...`, with `Bool`, `Text` and record items widened to 8 bytes. Lists are freed the same way as Text.

## Records

```
record Point:
    x: Int
    y: Int

fn far(p: Point) -> Bool:
    return p.x * p.x + p.y * p.y > 100

fn main() -> Int:
    let p = Point(3, 4)
    return p.x + p.y
```

- `record Name:` at the top level, then one `field: Type` per indented line. Records can come before or after the functions that use them.
- Build one with `Name(value, ...)`, giving every field in order. Read a field with `value.field`.
- A field can hold `Int`, `Bool`, `Text`, another record, or a `List`: never a key, the Warden or a `Result`. `record Stash:` with a `file: File` or `files: List(File)` field is rejected, the same as `List(File)`.
- A record used in a field must be declared above, so no record can contain itself. Records can nest 32 deep.
- Records can go in a `List` or a `Result`: `account.history[0].cents` reads a field of a record in a list in a record. See `examples/nested_data.sen`.
- Records have no `==`, `+` or `print`, and their fields can't change after the record is made.
- A record's name can't be a built-in type or function name, a function's name, or another record's name. Field names must be unique within a record.
- Layout: the same as a `List` of its fields, with field offsets fixed at compile time.

## Loops

```
for i in range(start, end):
    body
```

- `i` counts up by 1 from `start` while `i < end`. If `end <= start` the body never runs.
- Both bounds must be `Int`. They are read once, before the first pass, and `i` can't be assigned, so the number of passes is at most `end - start` (or zero), fixed when the loop starts.
- `break` leaves the innermost loop at once; the code after the loop runs next. `return` inside the body leaves the function.
- `range(start, end)` is the only kind of loop. There is no `while`: to loop until something happens, use a `for` with a large enough range and `break` when it happens. Every loop has a bound the compiler can see, and the fuel limit stops one that runs too long.
- `i` is visible only inside the body. Like a `let`, it can't reuse a name already declared in the function, and it isn't visible in its own bounds.
- The body may run zero times, so a `return` inside a loop never counts as returning on every path. The function still needs a `return` after the loop.
- Key rules are the same inside a loop as anywhere else.
- Memory a pass allocates (joined Text, lists, `read` results) is freed when the pass ends, so a long loop doesn't grow memory. The exception: a loop whose body assigns a Text, List, Result or record to a name declared outside that loop keeps each pass's memory until the loop's enclosing pass or function frees it, because that name still points into it. So `line = line + t` over many passes grows memory, bounded by `--max-memory`.

```
fn total(n: Int) -> Int:
    let sum = 0
    for i in range(1, n + 1):
        sum = sum + i
    return sum
```

## Assignment

```
let count = 0
count = count + 1
```

- `name = expr` works only on a name made with `let`, in this function, that is visible here. Assignment never declares a new name: `total = 1` with no `let total` before it is "unknown name 'total'".
- The new value must have the name's declared type: "'count' was declared Int, so count = ... needs Int, found Text".
- Parameters, loop counters and match arm names can't be assigned. To change one, copy it first: `let new_n = n`.
- A name holding a key or the Warden can never be assigned, not even to a key of the same kind, so keys can't be swapped or moved between names. Make a new `let` for the other key instead.
- An assignment inside an `if` branch or a loop changes the name for the code after it too.

## Standard library

Every program can call these without defining them. They are written in Sentinel (`src/std.sen`) and type-checked with the program, under the same key rules.

| Function | Keys | Gives |
|----------|------|-------|
| `abs(n: Int) -> Int` | none | `n` without its sign. The minimum Int stops the program with "integer overflow", as `-n` does. |
| `min(a: Int, b: Int) -> Int`, `max(a: Int, b: Int) -> Int` | none | the smaller or larger value |
| `clamp(n: Int, low: Int, high: Int) -> Int` | none | `n`, kept between `low` and `high` |
| `contains(xs: List(Int), n: Int) -> Bool` | none | whether `n` is in `xs` |
| `contains_text(xs: List(Text), t: Text) -> Bool` | none | whether `t` is in `xs` |
| `sum(xs: List(Int)) -> Int` | none | the items added up; 0 for `[]` |
| `index_of(xs: List(Int), n: Int) -> Int` | none | the place of the first `n` in `xs`, or `-1` |
| `repeat_text(t: Text, n: Int) -> Text` | none | `t` written `n` times; `""` if `n <= 0` |
| `join(xs: List(Text), sep: Text) -> Text` | none | the items with `sep` between them: `join(["a", "b"], ", ")` is `"a, b"` |
| `read_or(file: File, path: Text, fallback: Text) -> Text` | `File` | the text of the file at `path`, or `fallback` if it can't be read or the key doesn't cover it |

- A helper that touches a key lists it in `uses`, so a caller of `read_or` must list `File`, the same as for `read`.
- A program's own function with the same name replaces the standard one. The replacement is checked like any other function, so it can't skip a key rule. The helpers don't call each other, so replacing one doesn't change another.
- `len`, `print`, `div` and the key functions are built into the compiler, not part of `std.sen`.

## Permission keys

- `Warden` may only be a parameter of `main`, and no function may return one. It is the only way to create other keys: `file_key(warden)`, `net_key(warden)`, and the same for the other kinds.
- Using a key (`read(file, path)`, `fetch(net)`, `now(clock)`, `roll(random)`) or creating one requires that key in the function's `uses` list.
- A caller must list every key its callees use. Keys can be passed down, but never invented. An `Int` is never a key. `Result` cannot hold a key.

### At runtime

The type checker decides who may hold a key. The host (the Rust program running the wasm) decides what a key may do.

- A key is an `i32` handle into a table the host owns. Wasm code never sees what a key covers, and a handle the host did not issue, or one of the wrong kind, makes the call fail.
- `main`'s Warden is issued by the host when the program starts. Callers don't pass it in.
- `file_key(warden)` gives a File key that covers every path the host allows (each `--allow-file`). There is one set of paths per run, so every File key covers the same set. If the host allows no path, the call fails with "this host grants no File access".
- `read(file, path)` returns a `Result(Text)`. The host resolves `path` to its real path (relative to the directory `sentinel` runs in, with `.`, `..` and symlinks resolved) and gives:
  - ok with the contents, if the real path is an allowed file or is inside an allowed directory;
  - `err("path '...' is not covered by this File key, which covers only: ...")` for any other path, whether or not it exists. Fix the path, or have the host add `--allow-file`;
  - `err("file not found")` if the path is covered but missing, and another err if it can't be read (a directory, a pipe or device, a file path ending in `/`, or a path over 4096 bytes).
- A handle that isn't a File key still fails the call, because that is a broken program, not a missing file.
- `now(clock)` returns Unix time in seconds. `roll(random)` returns a die roll, 1 to 6, drawn from the operating system's cryptographic random number generator. All six faces are equally likely.
- The host grants no network yet, so `net_key` and `fetch` always fail at runtime.
- Every other runtime failure (a refused key, a forged handle, division by zero, overflow, a limit below) stops the program. The host turns it into an error, and the program cannot catch it.
- A compiled module exports only `main` (or the function the embedder asked to compile), so code outside the module can't call an inner function and pass it a handle.

```
fn show(file: File) -> Int uses File:
    match read(file, "examples/notes.txt"):
        ok(text):
            print(text)
            return len(text)
        err(e):
            print("could not read: " + e)
            return 0

fn main(warden: Warden) -> Int uses File:
    let file = file_key(warden)
    return show(file)
```

When the host allows `examples/notes.txt` (or `examples/`), `main()` prints the file and returns its length. When the allowed file is missing, it prints `could not read: file not found` and returns 0. When the host allows only other paths, it prints the `not covered` err and returns 0. When the host allows no path, the program fails at `file_key`.

## Running a program

```
sentinel run app.sen [--allow-file path]... [--allow-clock] [--allow-random]
                     [--max-fuel n] [--max-memory MiB] [--max-output KiB] [-- arg...]
```

This compiles `app.sen`, runs `main`, and prints what the program printed. Errors go to stderr with exit status 1. The host grants keys only through flags, and refuses everything by default:

- `--allow-file path` adds a file, or a directory and every file inside it, to what File keys cover. Give it once per path. Without any, `file_key` fails with "this host grants no File access".
- `--allow-clock` and `--allow-random` allow `clock_key` and `random_key`; without them those fail with "this host grants no Clock access" / "no Random access".
- Flags can come in any order. Everything after `--` is passed to `main`, never read as a flag.

`main` takes up to two parameters, both filled in by the host: `warden: Warden`, and `args: List(Text)`, the values after `--` (an empty list if there are none). `fn main()`, `fn main(warden: Warden)` and `fn main(warden: Warden, args: List(Text))` all work; any other parameter is a type error. `main` may return any type, or nothing; `sentinel run` ignores the value. The values are plain Text: passing `-- --allow-file x` gives the program the two words, not access to `x`.

```
fn main(warden: Warden, args: List(Text)) -> Int:
    for i in range(0, len(args)):
        print("hello, " + args[i])
    return len(args)
```

`sentinel run examples/main_args.sen -- Ada Lovelace` prints `hello, Ada` and `hello, Lovelace`. From the repo, use `cargo run -- run app.sen ...`.

Every run has limits, and passing one stops the program:

| Flag | Limits | Default | Error |
|------|--------|---------|-------|
| `--max-fuel n` | wasm instructions run, counted as fuel (about one unit each; `fib(35)` takes about 0.9 billion) | 20 billion (about 0.5–2 s of work) | `in function 'f': program ran out of fuel` |
| `--max-memory MiB` | the module's linear memory | 128 | `program ran out of memory` |
| `--max-output KiB` | bytes printed, newlines included | 1024 | `program printed more than N KiB` |

Fuel makes a runaway program stop the same way every time, wherever it runs: `examples/reject_runaway_fib.sen` (`fib(50)`) stops in under a second. Call depth is bounded too, by Wasmtime's stack limit. Host calls cost fuel as well: `read` 400,000 plus 10 per byte, `roll` 2,000, `now` 500.

Source has limits that no flag changes: 512 KiB for a program, and 20,000 words and symbols (some thousands of lines) for one function.

## Exports

A host app (such as a Python app using the `sentinel-lang` package) can call `main` and each function marked `export`. It can call nothing else: not inner functions, not the standard library, not the runtime's helpers.

```
record Report:
    path: Text
    chars: Int

fn count(text: Text) -> Int:
    return len(text)

export fn report(file: File, path: Text) -> Report uses File:
    match read(file, path):
        ok(text):
            return Report(path, count(text))
        err(e):
            return Report(path, 0)
```

The rules for an exported function other than `main`:

- Its parameters can be `Int`, `Bool`, `Text`, a `List`, a record, or a key (`File`, `Net`, `Clock`, `Random`). A `Result` parameter is a type error.
- It may not take a `Warden`: only `main` gets one ("exported function 'f' may not receive a Warden: only main gets one"). Take the key you need instead, like `file: File`.
- It returns `Int`, `Bool`, `Text`, a `List`, a record, or nothing. Returning a key or a `Result` is a type error ("an export can return only Int, Bool, Text, a List or a record"). Return the ok value, or Text saying what went wrong.
- Key parameters are not arguments. The host issues each one itself for the call, covering what it allows, or refuses the call as `file_key` would ("this host grants no File access"; Net is always refused). A caller can never pass a key in, so it can never pass a forged one.
- Every call runs in a fresh sandbox: keys, memory and output from one call are gone before the next.

`main` keeps its rules: the host fills its `warden: Warden` and `args: List(Text)`, and `export fn main` means the same as `fn main`. Only `fn` can be exported (`export record` is an error). A program a host app compiles must have `main` or at least one export.

From Python, `prog.call("report", host, "data/notes.txt")` passes only `path`; see [python/README.md](../python/README.md) for how values convert.

## Tooling

`sentinel fmt app.sen` prints the canonical layout: 4 spaces per block level, single spaces around operators and after commas, no space before `(` in a call, one blank line between functions, no trailing whitespace. Comments are kept; a comment on its own line moves to the indentation of the code below it. `--write` rewrites the file and `--check` exits 1 if it isn't formatted. Formatting never changes the program's tokens. For VS Code, `editors/vscode` adds syntax highlighting and indent-after-`:`.

## Example

```
fn fact(n: Int) -> Int:
    if n <= 1:
        return 1
    let rest = fact(n - 1)
    return n * rest
```

`fact(10)` returns 3628800.

More runnable programs are in [`examples/`](../examples). Each one's header says what it should return (`# expect: fact(10) = 3628800`) or why it is rejected (`# reject: ...`, by the type checker or else when `main` runs), `# prints: line` gives one line that running `main` must print (in order, one header per line), and `cargo test` checks every one. `# allow-file: notes.txt shelf` lets that example's File key read `examples/notes.txt` and the files in `examples/shelf` (paths are relative to `examples/`, several per line or on several lines), `# args: a b` passes `a` and `b` to `main`, and `# allow-clock` / `# allow-random` grant those keys, like the CLI flags.
