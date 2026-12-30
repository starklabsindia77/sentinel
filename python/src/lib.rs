//! The `sentinel` Python module: a thin layer over the Rust library. Values are converted here;
//! what may cross into a program, and which keys it gets, is decided by the library alone.

use std::path::PathBuf;

use pyo3::create_exception;
use pyo3::exceptions::{PyException, PyRuntimeError, PyTypeError, PyValueError};
use pyo3::prelude::*;
use pyo3::types::{PyBool, PyDict, PyInt, PyList, PyString, PyTuple};

use sentinel::{CallError, Value};

create_exception!(sentinel, CompileError, PyException, "The program did not compile; `.line` (or None) says where, `.message` what.");
create_exception!(sentinel, RuntimeError, PyRuntimeError, "The program stopped: a trap, a limit, or a key this Host does not grant.");

/// More than the compiler lets any type nest (32 records, each in a List), so a deeper Python value
/// fits no parameter and is refused before it uses up the stack.
const MAX_DEPTH: usize = 100;

/// What a call may use. Everything is refused unless allowed here; Net is never granted.
#[pyclass(frozen, module = "sentinel")]
struct Host {
    files: Vec<PathBuf>,
    clock: bool,
    random: bool,
    max_fuel: u64,
    max_memory: usize,
    max_output: usize,
}

#[pymethods]
impl Host {
    #[new]
    #[pyo3(signature = (*, allow_files = Vec::new(), allow_clock = false, allow_random = false, max_fuel = None, max_memory_mb = None, max_output_kb = None))]
    fn new(allow_files: Vec<PathBuf>, allow_clock: bool, allow_random: bool, max_fuel: Option<u64>, max_memory_mb: Option<u64>, max_output_kb: Option<u64>) -> PyResult<Host> {
        let limit = |value: Option<u64>, max: u64, name: &str| match value {
            Some(n) if n > max => Err(PyValueError::new_err(format!("{name} can be at most {max}"))),
            other => Ok(other),
        };
        let memory = limit(max_memory_mb, sentinel::MAX_MEMORY_MIB, "max_memory_mb")?;
        let output = limit(max_output_kb, sentinel::MAX_OUTPUT_KIB, "max_output_kb")?;
        Ok(Host {
            files: allow_files,
            clock: allow_clock,
            random: allow_random,
            max_fuel: max_fuel.unwrap_or(sentinel::DEFAULT_FUEL),
            max_memory: memory.map_or(sentinel::DEFAULT_MEMORY, |mb| (mb as usize) << 20),
            max_output: output.map_or(sentinel::DEFAULT_OUTPUT, |kb| (kb as usize) << 10),
        })
    }

    fn __repr__(&self) -> String {
        format!(
            "Host(allow_files={:?}, allow_clock={}, allow_random={}, max_fuel={}, max_memory_mb={}, max_output_kb={})",
            self.files,
            if self.clock { "True" } else { "False" },
            if self.random { "True" } else { "False" },
            self.max_fuel,
            self.max_memory >> 20,
            self.max_output >> 10
        )
    }
}

impl Host {
    /// A fresh library host for one call: no key or output carries over from another call.
    fn for_call(&self, args: Vec<String>) -> sentinel::Host {
        let mut host = sentinel::Host::default();
        host.files = self.files.clone();
        host.clock = self.clock;
        host.random = self.random;
        host.max_fuel = self.max_fuel;
        host.max_memory = self.max_memory;
        host.max_output = self.max_output;
        host.args = args;
        host
    }
}

/// What a call returned (`value`, None for a function with no return type) and printed (`output`).
#[pyclass(frozen, get_all, name = "Result", module = "sentinel")]
struct CallResult {
    value: Py<PyAny>,
    output: String,
}

#[pymethods]
impl CallResult {
    fn __repr__(&self, py: Python<'_>) -> PyResult<String> {
        Ok(format!("Result(value={}, output={:?})", self.value.bind(py).repr()?, self.output))
    }
}

/// A compiled program. Only `main` and the functions marked `export fn` can be called.
#[pyclass(frozen, module = "sentinel")]
struct Program {
    inner: sentinel::Program,
}

#[pymethods]
impl Program {
    /// Compiles Sentinel source; raises CompileError.
    #[staticmethod]
    fn compile(py: Python<'_>, source: &str) -> PyResult<Program> {
        match py.detach(|| sentinel::Program::compile(source)) {
            Ok(inner) => Ok(Program { inner }),
            Err(e) => {
                let shown = match e.line {
                    Some(n) => format!("line {n}: {}", e.message),
                    None => e.message.clone(),
                };
                let err = CompileError::new_err(shown);
                err.value(py).setattr("line", e.line)?;
                err.value(py).setattr("message", e.message)?;
                Err(err)
            }
        }
    }

    /// The names a host may call.
    #[getter]
    fn exports(&self) -> Vec<String> {
        self.inner.exports().iter().map(|e| e.name.clone()).collect()
    }

    /// Calls `name` in a fresh sandbox made from `host`, with one value per parameter that is
    /// not a key (the host issues keys itself). `args` are main's command-line values.
    #[pyo3(signature = (name, host, *values, args = None))]
    fn call(&self, py: Python<'_>, name: &str, host: &Host, values: &Bound<'_, PyTuple>, args: Option<Vec<String>>) -> PyResult<CallResult> {
        if args.is_some() && name != "main" {
            return Err(PyTypeError::new_err("args= are main's command-line values; pass other functions' values positionally"));
        }
        let values = values.iter().map(|v| to_value(&v, &mut Vec::new())).collect::<PyResult<Vec<_>>>()?;
        let host = host.for_call(args.unwrap_or_default());
        match py.detach(|| self.inner.call(name, host, &values)) {
            Ok(outcome) => Ok(CallResult {
                value: match outcome.value {
                    Some(value) => to_python(py, value)?,
                    None => py.None(),
                },
                output: outcome.output,
            }),
            Err(CallError::Refused(e)) => Err(PyTypeError::new_err(e)),
            Err(CallError::Runtime(e)) => Err(RuntimeError::new_err(e)),
        }
    }
}

/// A Python value as a Sentinel one: bool, int (which must fit 64 bits), str, list or tuple,
/// and dict with str keys for a record. Whether it fits the parameter is the library's call.
/// `around` is the lists and dicts `obj` is in, outermost first.
fn to_value(obj: &Bound<'_, PyAny>, around: &mut Vec<*mut pyo3::ffi::PyObject>) -> PyResult<Value> {
    let mut nested = |items: Vec<Bound<'_, PyAny>>| {
        if around.contains(&obj.as_ptr()) {
            return Err(PyTypeError::new_err("cannot pass a value that contains itself to Sentinel"));
        }
        if around.len() >= MAX_DEPTH {
            return Err(PyTypeError::new_err(format!("cannot pass a value nested more than {MAX_DEPTH} deep to Sentinel")));
        }
        around.push(obj.as_ptr());
        let values = items.iter().map(|item| to_value(item, around)).collect::<PyResult<Vec<_>>>();
        around.pop();
        values
    };
    if obj.is_instance_of::<PyBool>() {
        Ok(Value::Bool(obj.extract()?))
    } else if obj.is_instance_of::<PyInt>() {
        // Python ints are unbounded; one outside Int's range raises OverflowError here.
        Ok(Value::Int(obj.extract()?))
    } else if obj.is_instance_of::<PyString>() {
        Ok(Value::Text(obj.extract()?))
    } else if obj.is_instance_of::<PyList>() || obj.is_instance_of::<PyTuple>() {
        Ok(Value::List(nested(obj.try_iter()?.collect::<PyResult<_>>()?)?))
    } else if let Ok(dict) = obj.cast::<PyDict>() {
        let names = dict.keys().iter().map(|k| k.extract::<String>().map_err(|_| PyTypeError::new_err("a record's keys must be str"))).collect::<PyResult<Vec<_>>>()?;
        let values = nested(dict.values().iter().collect())?;
        Ok(Value::Record(names.into_iter().zip(values).collect()))
    } else {
        Err(PyTypeError::new_err(format!(
            "cannot pass a {} to Sentinel: use int, bool, str, list or dict",
            obj.get_type().name()?
        )))
    }
}

fn to_python(py: Python<'_>, value: Value) -> PyResult<Py<PyAny>> {
    Ok(match value {
        Value::Int(n) => n.into_pyobject(py)?.into_any().unbind(),
        Value::Bool(b) => PyBool::new(py, b).to_owned().into_any().unbind(),
        Value::Text(t) => t.into_pyobject(py)?.into_any().unbind(),
        Value::List(items) => PyList::new(py, items.into_iter().map(|v| to_python(py, v)).collect::<PyResult<Vec<_>>>()?)?.into_any().unbind(),
        Value::Record(fields) => {
            let dict = PyDict::new(py);
            for (name, value) in fields {
                dict.set_item(name, to_python(py, value)?)?;
            }
            dict.into_any().unbind()
        }
    })
}

#[pymodule(name = "sentinel")]
fn sentinel_py(m: &Bound<'_, PyModule>) -> PyResult<()> {
    m.add_class::<Program>()?;
    m.add_class::<Host>()?;
    m.add_class::<CallResult>()?;
    m.add("CompileError", m.py().get_type::<CompileError>())?;
    m.add("RuntimeError", m.py().get_type::<RuntimeError>())?;
    Ok(())
}
