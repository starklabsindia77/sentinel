"""Tests for the sentinel Python package: build it with `maturin develop`, then run `pytest`."""

import pytest

import sentinel
from sentinel import CompileError, Host, Program

PLUGIN = """
record Score:
    name: Text
    points: Int
    passed: Bool

fn total(marks: List(Int)) -> Int:
    let sum = 0
    for i in range(0, len(marks)):
        sum = sum + marks[i]
    return sum

export fn grade(name: Text, marks: List(Int)) -> Score:
    let t = total(marks)
    return Score(name, t, t >= 50)

export fn shout(s: Score) -> Text:
    print("shouting")
    return s.name + "!"

export fn names(a: Text, b: Text) -> List(Text):
    return [a, b, a + b]

export fn flip(b: Bool) -> Bool:
    if b:
        return false
    return true

export fn spin(n: Int) -> Int:
    let count = 0
    for i in range(0, n):
        count = count + 1
    return count

export fn talk(n: Int):
    for i in range(0, n):
        print("hello")

export fn size(file: File, path: Text) -> Int uses File:
    match read(file, path):
        ok(text):
            return len(text)
        err(e):
            print(e)
            return 0 - 1

export fn when(clock: Clock) -> Int uses Clock:
    return now(clock)

export fn phone_home(net: Net) -> Int uses Net:
    return fetch(net)

fn main(warden: Warden, args: List(Text)) -> Int:
    print("hello " + args[0])
    return len(args)
"""


@pytest.fixture(scope="module")
def prog():
    return Program.compile(PLUGIN)


# compile errors


def test_compile_error_has_line_and_message():
    with pytest.raises(CompileError) as caught:
        Program.compile("fn main() -> Int:\n    return 1 +\n")
    assert caught.value.line == 2
    assert "expected a value" in caught.value.message
    assert str(caught.value).startswith("line 2: ")


def test_compile_error_without_a_line():
    with pytest.raises(CompileError) as caught:
        Program.compile("")
    assert caught.value.line is None
    assert caught.value.message == "no functions found"


def test_export_rules_are_compile_errors():
    with pytest.raises(CompileError, match="only main gets one"):
        Program.compile("export fn grab(warden: Warden) -> Int uses File:\n    return 1\n")
    with pytest.raises(CompileError, match="an export can return only"):
        Program.compile("export fn leak(file: File) -> File uses File:\n    return file\n")
    with pytest.raises(CompileError, match="nothing to call"):
        Program.compile("fn helper() -> Int:\n    return 1\n")


# calling exported functions, refusing the rest


def test_exports_lists_only_main_and_export_fns(prog):
    assert prog.exports == ["grade", "shout", "names", "flip", "spin", "talk", "size", "when", "phone_home", "main"]


def test_call_exported_fn(prog):
    r = prog.call("grade", Host(), "ada", [30, 25])
    assert r.value == {"name": "ada", "points": 55, "passed": True}
    assert r.output == ""


def test_call_main_with_args(prog):
    r = prog.call("main", Host(), args=["world", "again"])
    assert (r.value, r.output) == (2, "hello world\n")


def test_non_exported_fn_is_refused(prog):
    for name in ["total", "rt.alloc", "rt.memory", "abs", ""]:
        with pytest.raises(TypeError, match="is not exported"):
            prog.call(name, Host(), [1])


def test_wrong_number_of_values_is_refused(prog):
    with pytest.raises(TypeError, match="takes 1 argument"):
        prog.call("flip", Host())
    with pytest.raises(TypeError, match="come from the host"):
        prog.call("main", Host(), "x")
    with pytest.raises(TypeError, match="args="):
        prog.call("flip", Host(), True, args=["x"])


def test_keys_are_never_python_values(prog, tmp_path):
    # A key parameter is not an argument: whatever is passed in its place is one value too many.
    with pytest.raises(TypeError, match="keys are not arguments"):
        prog.call("size", Host(allow_files=[tmp_path]), 0, "x")


# file keys


def test_file_key_covers_only_allowed_paths(prog, tmp_path):
    allowed = tmp_path / "data"
    allowed.mkdir()
    (allowed / "notes.txt").write_text("hello")
    (tmp_path / "secret.txt").write_text("top secret")
    host = Host(allow_files=[str(allowed)])
    assert prog.call("size", host, str(allowed / "notes.txt")).value == 5
    for outside in [tmp_path / "secret.txt", allowed / ".." / "secret.txt", "/etc/passwd"]:
        r = prog.call("size", host, str(outside))
        assert r.value == -1
        assert "is not covered by this File key" in r.output


def test_missing_grants_stop_the_call(prog, tmp_path):
    with pytest.raises(sentinel.RuntimeError, match="grants no File access"):
        prog.call("size", Host(), "notes.txt")
    with pytest.raises(sentinel.RuntimeError, match="grants no Clock access"):
        prog.call("when", Host())
    assert prog.call("when", Host(allow_clock=True)).value > 1_700_000_000
    with pytest.raises(sentinel.RuntimeError, match="grants no Net access"):
        prog.call("phone_home", Host(allow_files=[tmp_path], allow_clock=True, allow_random=True))


def test_runtime_error_is_a_python_runtime_error():
    assert issubclass(sentinel.RuntimeError, RuntimeError)


# limits


def test_fuel_limit(prog):
    with pytest.raises(sentinel.RuntimeError, match="ran out of fuel"):
        prog.call("spin", Host(max_fuel=100_000), 10_000_000)
    assert prog.call("spin", Host(), 1000).value == 1000


def test_memory_limit(prog):
    big = "x" * (4 << 20)
    with pytest.raises(sentinel.RuntimeError, match="ran out of memory"):
        prog.call("names", Host(max_memory_mb=2), big, "")
    assert len(prog.call("names", Host(), big, "").value[2]) == 4 << 20


def test_output_limit(prog):
    with pytest.raises(sentinel.RuntimeError, match="printed more than 1 KiB"):
        prog.call("talk", Host(max_output_kb=1), 1000)
    assert prog.call("talk", Host(), 2).output == "hello\nhello\n"


def test_limits_are_checked():
    with pytest.raises(ValueError):
        Host(max_memory_mb=5000)
    with pytest.raises(ValueError):
        Host(max_output_kb=1 << 30)
    with pytest.raises(OverflowError):
        Host(max_fuel=-1)
    with pytest.raises(TypeError):
        Host(["data/"])  # keyword-only, so nothing is granted by position


# value conversions


def test_values_round_trip(prog):
    assert prog.call("names", Host(), "zoë", "").value == ["zoë", "", "zoë"]
    assert prog.call("flip", Host(), True).value is False
    assert prog.call("flip", Host(), False).value is True
    assert prog.call("talk", Host(), 0).value is None
    r = prog.call("shout", Host(), {"passed": False, "points": 1, "name": "ada"})
    assert (r.value, r.output) == ("ada!", "shouting\n")
    assert prog.call("grade", Host(), "", (2**63 - 1,)).value["points"] == 2**63 - 1


def test_out_of_range_int_raises(prog):
    with pytest.raises(OverflowError):
        prog.call("spin", Host(), 2**63)
    with pytest.raises(OverflowError):
        prog.call("grade", Host(), "a", [-(2**63) - 1])


def test_overflow_inside_the_program_is_a_runtime_error(prog):
    with pytest.raises(sentinel.RuntimeError, match="integer overflow"):
        prog.call("grade", Host(), "a", [2**63 - 1, 1])


def test_wrong_types_are_refused(prog):
    with pytest.raises(TypeError, match="expected Int, got Bool"):
        prog.call("spin", Host(), True)
    with pytest.raises(TypeError, match="expected Bool, got Int"):
        prog.call("flip", Host(), 1)
    with pytest.raises(TypeError, match="expected Int, got Text"):
        prog.call("grade", Host(), "a", ["1"])
    with pytest.raises(TypeError, match="record Score has fields name, points, passed"):
        prog.call("shout", Host(), {"name": "ada"})
    with pytest.raises(TypeError, match="field 'points': expected Int"):
        prog.call("shout", Host(), {"name": "ada", "points": "1", "passed": True})
    with pytest.raises(TypeError, match="cannot pass a float"):
        prog.call("spin", Host(), 1.5)
    with pytest.raises(TypeError, match="keys must be str"):
        prog.call("shout", Host(), {1: "x"})


def test_self_containing_values_are_refused(prog):
    loop = []
    loop.append(loop)
    with pytest.raises(TypeError, match="contains itself"):
        prog.call("grade", Host(), "a", loop)
    deep = []
    for _ in range(100_000):
        deep = [deep]
    with pytest.raises(TypeError, match="nested more than 100 deep"):
        prog.call("grade", Host(), "a", deep)


def test_nested_values_cross_both_ways():
    prog = Program.compile(
        "record Item:\n    name: Text\n    cents: Int\n\n"
        "record Order:\n    first: Item\n    items: List(Item)\n\n"
        "export fn same(orders: List(Order)) -> List(Order):\n    return orders\n"
    )
    item = {"name": "zoë", "cents": -1}
    # The same dict used twice is not a value inside itself.
    orders = [{"first": item, "items": [item, item]}, {"first": item, "items": []}]
    assert prog.call("same", Host(), orders).value == orders
    with pytest.raises(TypeError, match="field 'cents': expected Int"):
        prog.call("same", Host(), [{"first": item, "items": [{"name": "a", "cents": "1"}]}])


def test_each_call_is_fresh(prog):
    # Output and keys from one call never reach the next.
    assert prog.call("talk", Host(), 3).output == "hello\n" * 3
    assert prog.call("talk", Host(), 1).output == "hello\n"
    assert prog.call("when", Host(allow_clock=True)).value > 0
    with pytest.raises(sentinel.RuntimeError):
        prog.call("when", Host())


def test_agent_example_runs_the_good_plugin_and_refuses_the_rest():
    import pathlib
    import subprocess
    import sys

    example = pathlib.Path(__file__).parent.parent / "examples" / "agent_plugin.py"
    out = subprocess.run([sys.executable, str(example)], capture_output=True, text=True, check=True).stdout
    lines = dict(line.strip().split(": ", 1) for line in out.splitlines())
    assert lines["well-behaved"].startswith("returned {'path': 'data/notes.txt', 'chars': 31, 'readable': True}")
    assert "grants no Net access" in lines["phones home"]
    assert "do-not-leak" not in out
    assert "'secrets.env' is not covered by this File key" in lines["reads a secret"]
    assert "ran out of fuel" in lines["spins forever"]
    assert lines["does not compile"].startswith("rejected at compile time, line 3")
