//! The host side of permission keys. Wasm only ever holds i32 handles; the host owns
//! the table that says what each handle is and what it covers, and checks it on every use.

use std::path::PathBuf;

use wasmtime::{Caller, Error, Linker, ResourceLimiter};

/// Default limits, each changed with a `sentinel run` flag (`--max-fuel`, `--max-memory`, `--max-output`).
/// Fuel is roughly one unit per wasm instruction: fib(35) needs about 0.3 billion.
pub const DEFAULT_FUEL: u64 = 2_000_000_000;
pub const DEFAULT_MEMORY: usize = 128 << 20;
pub const DEFAULT_OUTPUT: usize = 1 << 20;

/// What the host is willing to grant. Everything is refused by default; Network access is never granted yet.
pub struct Host {
    /// The one file a File key may read; `None` means no File key is issued.
    pub file: Option<PathBuf>,
    /// Whether Clock and Random keys are issued at all (`--allow-clock`, `--allow-random`).
    pub clock: bool,
    pub random: bool,
    /// Everything the program printed, one line per `print`.
    pub out: String,
    /// Wasm instructions the program may run, bytes of linear memory it may hold, bytes it may print.
    pub max_fuel: u64,
    pub max_memory: usize,
    pub max_output: usize,
    keys: Vec<Key>,
}

impl Default for Host {
    fn default() -> Host {
        Host {
            file: None,
            clock: false,
            random: false,
            out: String::new(),
            max_fuel: DEFAULT_FUEL,
            max_memory: DEFAULT_MEMORY,
            max_output: DEFAULT_OUTPUT,
            keys: Vec::new(),
        }
    }
}

/// Wasmtime asks before any memory grows, at instantiation too; past the limit the program stops.
impl ResourceLimiter for Host {
    fn memory_growing(&mut self, _current: usize, desired: usize, maximum: Option<usize>) -> Result<bool, Error> {
        // Past wasm32's own 4 GiB, growth fails the ordinary way and the allocator traps.
        if maximum.is_some_and(|max| desired > max) {
            return Ok(false);
        }
        if desired > self.max_memory {
            return Err(Error::msg(format!(
                "program ran out of memory (limit {} MiB; raise it with --max-memory)",
                self.max_memory >> 20
            )));
        }
        Ok(true)
    }

    // Sentinel modules declare no tables; refuse any growth.
    fn table_growing(&mut self, _current: usize, desired: usize, _maximum: Option<usize>) -> Result<bool, Error> {
        Ok(desired == 0)
    }
}

#[derive(Debug, Clone, PartialEq)]
enum Key {
    Warden,
    File(PathBuf),
    Clock,
    Random,
}

/// main's Warden is always handle 0: codegen sets it, the host issues it first.
pub const WARDEN: i32 = 0;

impl Host {
    #[cfg(test)] // only tests build hosts this way; the CLI sets fields directly
    pub fn allowing_file(path: impl Into<PathBuf>) -> Host {
        Host { file: Some(path.into()), ..Host::default() }
    }

    #[cfg(test)]
    pub fn allow_clock(self) -> Host {
        Host { clock: true, ..self }
    }

    #[cfg(test)]
    pub fn allow_random(self) -> Host {
        Host { random: true, ..self }
    }

    /// Called once before running: issue main's Warden.
    pub fn start(&mut self) {
        self.keys = vec![Key::Warden];
    }

    fn get(&self, handle: i32) -> Option<&Key> {
        usize::try_from(handle).ok().and_then(|i| self.keys.get(i))
    }

    fn issue(&mut self, warden: i32, key: Key) -> Result<i32, Error> {
        if self.get(warden) != Some(&Key::Warden) {
            return Err(Error::msg(format!("handle {} is not a Warden", warden)));
        }
        self.keys.push(key);
        Ok((self.keys.len() - 1) as i32)
    }

    fn check(&self, handle: i32, want: Key, kind: &str) -> Result<(), Error> {
        if self.get(handle) != Some(&want) {
            return Err(Error::msg(format!("handle {} is not a {} key", handle, kind)));
        }
        Ok(())
    }
}

fn memory(c: &mut Caller<'_, Host>) -> Result<wasmtime::Memory, Error> {
    c.get_export("rt.memory").and_then(|e| e.into_memory()).ok_or_else(|| Error::msg("module exports no memory"))
}

/// The bytes of the Text at `ptr` (`[len: i32][bytes]`), checked against the memory's bounds.
fn text_at(c: &mut Caller<'_, Host>, ptr: i32) -> Result<Vec<u8>, Error> {
    let data = memory(c)?.data(&*c);
    let start = ptr as u32 as usize;
    let bad = || Error::msg(format!("{} is not a Text in memory", ptr));
    let len = u32::from_le_bytes(data.get(start..start + 4).ok_or_else(bad)?.try_into()?) as usize;
    Ok(data.get(start + 4..start + 4 + len).ok_or_else(bad)?.to_vec())
}

/// Copies `bytes` into fresh memory from the module's own allocator.
fn put(c: &mut Caller<'_, Host>, bytes: &[u8]) -> Result<i32, Error> {
    let alloc = c.get_export("rt.alloc").and_then(|e| e.into_func()).ok_or_else(|| Error::msg("module exports no allocator"))?;
    // wasm32 memory holds under 4 GiB; a larger size must not be truncated into a small allocation
    let n = i32::try_from(bytes.len()).map_err(|_| Error::msg("value too large for wasm memory"))?;
    let ptr = alloc.typed::<i32, i32>(&*c)?.call(&mut *c, n)?;
    memory(c)?.write(&mut *c, ptr as u32 as usize, bytes)?;
    Ok(ptr)
}

/// A fair 1..=6 from `fill` (the OS cryptographic RNG in `roll`). Bytes from 252 up are
/// redrawn, since 256 isn't a multiple of 6 and `% 6` alone would favour 1 to 4.
fn die_roll(fill: impl Fn(&mut [u8]) -> Result<(), getrandom::Error>) -> Result<i64, Error> {
    let mut byte = [0u8];
    loop {
        fill(&mut byte).map_err(|e| Error::msg(format!("no randomness from the OS: {e}")))?;
        if byte[0] < 252 {
            return Ok(i64::from(byte[0] % 6) + 1);
        }
    }
}

#[test]
fn die_rolls_are_fair_and_redraw_the_biased_bytes() {
    // Every byte value, in order: 0..252 give each face 42 times, and 252..=255 are redrawn.
    let next = std::cell::Cell::new(0u16);
    let counting = |dest: &mut [u8]| {
        dest[0] = next.get() as u8;
        next.set(next.get() + 1);
        Ok(())
    };
    let mut faces = [0; 6];
    while next.get() < 256 {
        let face = die_roll(counting).unwrap();
        if next.get() <= 252 {
            faces[face as usize - 1] += 1;
        }
    }
    assert_eq!(faces, [42; 6]);
    // The last roll started at byte 252 and had to read 252..=255 and one more byte.
    assert_eq!(next.get(), 257);
    // The real OS source gives all six faces over many rolls.
    let mut seen = [false; 6];
    for _ in 0..1000 {
        seen[die_roll(getrandom::fill).unwrap() as usize - 1] = true;
    }
    assert_eq!(seen, [true; 6]);
}

/// The module every compiled program imports from; codegen emits matching imports.
pub const IMPORTS: &str = "sentinel";

pub fn link(linker: &mut Linker<Host>) -> Result<(), Error> {
    linker.func_wrap(IMPORTS, "file_key", |mut c: Caller<'_, Host>, warden: i32| -> Result<i32, Error> {
        let path = c.data().file.clone().ok_or_else(|| Error::msg("this host grants no File access"))?;
        c.data_mut().issue(warden, Key::File(path))
    })?;
    linker.func_wrap(IMPORTS, "net_key", |_: Caller<'_, Host>, _: i32| -> Result<i32, Error> {
        Err(Error::msg("this host grants no Net access"))
    })?;
    linker.func_wrap(IMPORTS, "clock_key", |mut c: Caller<'_, Host>, warden: i32| -> Result<i32, Error> {
        if !c.data().clock {
            return Err(Error::msg("this host grants no Clock access"));
        }
        c.data_mut().issue(warden, Key::Clock)
    })?;
    linker.func_wrap(IMPORTS, "random_key", |mut c: Caller<'_, Host>, warden: i32| -> Result<i32, Error> {
        if !c.data().random {
            return Err(Error::msg("this host grants no Random access"));
        }
        c.data_mut().issue(warden, Key::Random)
    })?;

    // A bad handle still traps, but a missing or unreadable allowed file is an Err the program handles.
    linker.func_wrap(IMPORTS, "read", |mut c: Caller<'_, Host>, key: i32| -> Result<i32, Error> {
        let path = match c.data().get(key) {
            Some(Key::File(path)) => path.clone(),
            _ => return Err(Error::msg(format!("handle {} is not a File key", key))),
        };
        let (tag, bytes) = match std::fs::read(&path) {
            Ok(bytes) => (0u32, bytes),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => (1, b"file not found".to_vec()),
            Err(e) => (1, e.to_string().into_bytes()),
        };
        let len = u32::try_from(bytes.len()).map_err(|_| Error::msg("file too large for wasm memory"))?;
        let text = put(&mut c, &[&len.to_le_bytes()[..], &bytes].concat())?;
        put(&mut c, &[tag.to_le_bytes(), (text as u32).to_le_bytes(), [0; 4]].concat())
    })?;
    // print needs no key: it writes only to the host's own output buffer.
    linker.func_wrap(IMPORTS, "print", |mut c: Caller<'_, Host>, text: i32| -> Result<(), Error> {
        let bytes = text_at(&mut c, text)?;
        let host = c.data_mut();
        if host.out.len() + bytes.len() + 1 > host.max_output {
            return Err(Error::msg(format!(
                "program printed more than {} KiB (raise it with --max-output)",
                host.max_output >> 10
            )));
        }
        let out = &mut host.out;
        out.push_str(&String::from_utf8_lossy(&bytes));
        out.push('\n');
        Ok(())
    })?;
    linker.func_wrap(IMPORTS, "fetch", |_: Caller<'_, Host>, key: i32| -> Result<i64, Error> {
        Err(Error::msg(format!("handle {} is not a Net key", key)))
    })?;
    linker.func_wrap(IMPORTS, "now", |c: Caller<'_, Host>, key: i32| -> Result<i64, Error> {
        c.data().check(key, Key::Clock, "Clock")?;
        let since = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_err(Error::msg)?;
        Ok(since.as_secs() as i64)
    })?;
    linker.func_wrap(IMPORTS, "roll", |c: Caller<'_, Host>, key: i32| -> Result<i64, Error> {
        c.data().check(key, Key::Random, "Random")?;
        Ok(die_roll(getrandom::fill)?)
    })?;
    Ok(())
}
