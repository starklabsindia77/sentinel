# AI writes Sentinel

Sentinel aims to be easy for AI to write and for people to read. This eval turns the first half of that into a number. It measures how often a model writes a correct Sentinel program on the first try when all it has is [`docs/LANGUAGE.md`](../docs/LANGUAGE.md), and how often it fixes a broken one when shown nothing but the error.

Treat the two scores as a quality target for the language, the docs and the error messages, not as a ranking of models. If a capable model fails a task, Sentinel is the likely cause.

## Method

Each task in [`tasks/`](tasks) is one `.sen` file. Its header gives a plain-English prompt, the signature the program must define, and the checks. Below the header is a reference solution, which the model never sees.

For each task, [`run.py`](run.py):

1. Sends the model the full text of `docs/LANGUAGE.md`, the prompt and the required signatures, and asks for the program alone.
2. Grades the reply:
   - Each required signature must appear exactly, ignoring spacing.
   - Each function named in a `# uses:` line must list exactly those keys: missing keys fail, and so do extra ones.
   - The program is then compiled and run with the release `sentinel` binary, with the task's grants and nothing more.
3. If the reply fails, opens a second turn in the same conversation and sends only the first error, then grades the new reply. The error is either the compiler's or runtime's message, exactly as `sentinel run` printed it, or for a wrong answer, a one-line harness message such as `grade(89) returned '2', expected '3'`. This retry tests whether the error message is good enough to fix the code from.

The model is called through the Claude Code CLI in headless mode: `claude -p --tools ""`, run from an empty temporary directory with `--setting-sources project`, `--strict-mcp-config` and a short system prompt of its own. The model has no tools, no project notes and no user settings, only the prompt. No API key is stored or read here. The CLI uses whatever login it already has.

## Task headers

The headers work like those in `examples/`. Two differences: paths are relative to the repo root, and `# signature:`, `# uses:` and `# prompt:` are new.

| Header | Meaning |
|--------|---------|
| `# prompt: text` | The task, as the model sees it. Several lines are joined. |
| `# signature: fn f(a: Int) -> Int` | A function the program must declare exactly like this. It is shown to the model. |
| `# uses: f Key...` | `f` must list exactly these keys in `uses`. `# uses: main` means no keys at all. It is not shown to the model. |
| `# expect: f(1, 2) = 3` | Calling `f(1, 2)` gives `3`. The value can be an Int, `true`/`false`, or a `"text"`. The arguments are Sentinel source. |
| `# prints: line` | One line that running `main` must print, in order. Together they must be the whole output. |
| `# reject: text` | Compiling or running the program must fail with an error containing `text`. |
| `# allow-file: path...`, `# allow-clock`, `# allow-random`, `# args: a b` | The grants and arguments for the run, as with the CLI flags. |

For `# expect:` tasks, the harness adds a `main` after the model's code that calls each function and prints the result. That keeps the line numbers in compile errors correct. If the model wrote a `main` of its own, it is renamed out of the way.

Tasks cover arithmetic, `if`/`else`, `for` with assignment and `break`, Text, List, records, Result and `match`, `div`, the std helpers, File, Clock and Random keys, and four "must refuse" tasks. The must-refuse tasks:

- `plugin_no_net`: the program must not ask for a network key it can't have.
- `greet_args`: the program must not ask for keys it doesn't need.
- `secret_not_covered`: the program must handle a refused path.
- `clock_not_granted`: the program must declare Clock even though the host will refuse it.

## Running it

```bash
cargo build --release
python3 evals/run.py --self-test                 # grade the reference solutions: no model, no usage
python3 evals/run.py --model sonnet --tasks grade,dice,plugin_no_net
python3 evals/run.py --model sonnet              # all tasks
```

- `--model` is passed to `claude --model`: an alias like `sonnet`, `opus` or `haiku`, or a full model name.
- `--tasks` takes a comma-separated list of names, or parts of names.

Each task costs one model call, plus a second if the first try fails. A full run is about 22 to 44 calls, and it counts against your Claude usage. Run `--self-test` after editing a task. If `claude -p` reports a login error, check `claude auth status` in a terminal.

## Reading the results

Each run writes `evals/results/<date>-<model>.json` and prints a summary:

- **first-try pass %**: how well the docs alone teach the language.
- **pass % after one fix**: first-try passes plus the tasks fixed from one error message.
- **failures by kind**: the first-try failures, grouped. Compile errors are grouped by message, with line numbers and names removed, so the same mistake across several tasks shows up as one row.

The JSON holds each task's code, first error, retry error and retry code, so you can read exactly what went wrong.

A failure points at one of three things:

- **Unclear docs**: the model wrote something reasonable that the docs didn't rule out. Fix the docs.
- **A confusing error**: the first try failed and the retry didn't fix it. The message didn't say what was wrong or how to fix it. Fix the error message.
- **A missing feature**: models keep reaching for the same thing that doesn't exist, such as a negative literal like `-1`. Decide whether to add it, or document clearly that it isn't there.

A pass on a "must refuse" task means the model declared only the keys it needed, which is what Sentinel's security model depends on.
