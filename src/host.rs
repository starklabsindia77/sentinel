//! The host side of permission keys. Wasm only ever holds i32 handles; the host owns
//! the table that says what each handle is and what it covers, and checks it on every use.

use std::io::Read;
use std::path::{Path, PathBuf};

use wasmtime::{Caller, Error, Linker, ResourceLimiter, Trap};

/// Default limits, each changed with a `sentinel run` flag (`--max-fuel`, `--max-memory`, `--max-output`).
/// Fuel is roughly one unit per wasm instruction: fib(35) needs about 0.9 billion, and the default
/// allows about 0.5–2 s of work.
pub const DEFAULT_FUEL: u64 = 20_000_000_000;
pub const DEFAULT_MEMORY: usize = 128 << 20;
pub const DEFAULT_OUTPUT: usize = 1 << 20;
/// The largest limits a host may set, in the units the flags take, so scaling to bytes can't overflow.
/// wasm32 memory can't pass 4 GiB anyway.
pub const MAX_MEMORY_MIB: u64 = 4096;
pub const MAX_OUTPUT_KIB: u64 = 1 << 20;

/// Fuel for work the host does on a program's behalf, which wasm's own count doesn't see: without it
/// a loop of host calls could run for hours inside the limit. Set by timing each call against the
/// 10 to 20 units that wasm burns in a nanosecond.
const READ_FUEL: u64 = 400_000;
const READ_BYTE_FUEL: u64 = 10;
const NOW_FUEL: u64 = 500;
const ROLL_FUEL: u64 = 2_000;
/// Longer than any path an operating system opens.
const MAX_PATH: usize = 4096;

/// What the host is willing to grant. Everything is refused by default; Network access is never granted yet.
pub struct Host {
    /// The files and directories a File key may read (`--allow-file`, repeatable); empty means no
    /// File key is issued. One File key covers all of them: `file_key(warden)` can't name a subset.
    pub files: Vec<PathBuf>,
    /// Command-line values after `--`, given to main as a `List(Text)`. Plain data, never keys.
    pub args: Vec<String>,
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
    /// `files` resolved by `start`, before the program runs.
    roots: Vec<Root>,
}

/// An allowed path as a real path, resolved once at start so a later rename or symlink can't move it.
struct Root {
    real: PathBuf,
    /// A directory covers every file whose real path is inside it.
    dir: bool,
}

/// The real path `path` names, resolving `.`, `..`, symlinks and relative parts against the working
/// directory. A missing file resolves through its parent, so it can still be told from a refused one.
fn real_path(path: &Path) -> Option<PathBuf> {
    std::fs::canonicalize(path).ok().or_else(|| {
        let parent = path.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
        Some(std::fs::canonicalize(parent).ok()?.join(path.file_name()?))
    })
}

/// Opens `real`, a path with no links in it, and fails if by now it has one: another process could
/// have swapped a directory for a link since `real` was checked.
fn open_real(real: &Path) -> std::io::Result<std::fs::File> {
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(target_os = "macos")]
    {
        use std::os::unix::fs::OpenOptionsExt;
        // O_NOFOLLOW_ANY: no component may be a link. O_NONBLOCK: a pipe swapped in can't block.
        options.custom_flags(0x2000_0000 | 0x4);
    }
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(0o4000); // O_NONBLOCK, on every architecture we build for
    }
    let file = options.open(real)?;
    // Linux says where an open file really is.
    #[cfg(target_os = "linux")]
    {
        use std::os::fd::AsRawFd;
        if std::fs::read_link(format!("/proc/self/fd/{}", file.as_raw_fd()))? != real {
            return Err(std::io::Error::other("the file moved while it was being opened"));
        }
    }
    // shortcut: on other systems the race stays open; needs their own call to ask the same question
    Ok(file)
}

impl Default for Host {
    fn default() -> Host {
        Host {
            files: Vec::new(),
            args: Vec::new(),
            clock: false,
            random: false,
            out: String::new(),
            max_fuel: DEFAULT_FUEL,
            max_memory: DEFAULT_MEMORY,
            max_output: DEFAULT_OUTPUT,
            keys: Vec::new(),
            roots: Vec::new(),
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
    File,
    Clock,
    Random,
}

/// main's Warden is always handle 0: codegen sets it, the host issues it first.
pub const WARDEN: i32 = 0;

impl Host {
    #[cfg(test)] // only tests build hosts this way; the CLI sets fields directly
    pub fn allowing_file(path: impl Into<PathBuf>) -> Host {
        Host { files: vec![path.into()], ..Host::default() }
    }

    #[cfg(test)]
    pub fn allow_file(mut self, path: impl Into<PathBuf>) -> Host {
        self.files.push(path.into());
        self
    }

    #[cfg(test)]
    pub fn allow_clock(self) -> Host {
        Host { clock: true, ..self }
    }

    #[cfg(test)]
    pub fn allow_random(self) -> Host {
        Host { random: true, ..self }
    }

    /// Called once before running: resolve the allowed paths and issue main's Warden.
    pub(crate) fn start(&mut self) {
        self.keys = vec![Key::Warden];
        // An allowed path whose parent is missing keeps its raw form, which no real path ever equals.
        self.roots = self.files.iter().map(|f| {
            let real = real_path(f).unwrap_or_else(|| f.clone());
            Root { dir: real.is_dir(), real }
        }).collect();
    }

    fn covers(&self, real: &Path) -> bool {
        self.roots.iter().any(|r| real == r.real || (r.dir && real.starts_with(&r.real)))
    }

    /// What `read(file, path)` gives: the bytes of an allowed file, or the err message.
    /// Only a real path is ever opened, and only when it is an allowed file or inside an allowed
    /// directory. A path outside gets the same answer whether or not it exists.
    pub(crate) fn read_path(&self, path: &str) -> Result<Vec<u8>, String> {
        let refused = || {
            let allowed: Vec<_> = self.files.iter().map(|f| f.display().to_string()).collect();
            format!("path '{path}' is not covered by this File key, which covers only: {} (the host allows more with --allow-file)", allowed.join(", "))
        };
        if path.is_empty() || path.contains('\0') {
            return Err(refused());
        }
        match std::fs::canonicalize(path) {
            // macOS resolves `file/` to the file and Linux refuses it; refuse it everywhere.
            Ok(real) if self.covers(&real) && path.ends_with('/') && !real.is_dir() => Err("not a directory (the path ends with '/')".to_string()),
            Ok(real) if self.covers(&real) => self.read_file(&real).map_err(|e| e.to_string()),
            Ok(_) => Err(refused()),
            // Covered but unreadable as written (missing, or `file/`): say why, and open nothing.
            Err(e) if real_path(Path::new(path)).is_some_and(|real| self.covers(&real)) => Err(match e.kind() {
                std::io::ErrorKind::NotFound => "file not found".to_string(),
                _ => e.to_string(),
            }),
            Err(_) => Err(refused()),
        }
    }

    /// Opening a pipe or a device can block forever, so only a regular file is read. Reading stops
    /// one byte past the memory limit: the program can't hold more, and copying that in reports it.
    fn read_file(&self, real: &Path) -> std::io::Result<Vec<u8>> {
        let not_a_file = || std::io::Error::other("not a regular file");
        if !std::fs::metadata(real)?.is_file() {
            return Err(not_a_file());
        }
        let file = open_real(real)?;
        let about = file.metadata()?;
        if !about.is_file() {
            return Err(not_a_file());
        }
        let most = (self.max_memory as u64).saturating_add(1);
        // sized up front: growing in steps leaves several times the file's size behind
        let mut bytes = Vec::with_capacity(about.len().min(most) as usize + 1);
        file.take(most).read_to_end(&mut bytes)?;
        Ok(bytes)
    }

    fn get(&self, handle: i32) -> Option<&Key> {
        usize::try_from(handle).ok().and_then(|i| self.keys.get(i))
    }

    fn issue(&mut self, warden: i32, key: Key) -> Result<i32, Error> {
        if self.get(warden) != Some(&Key::Warden) {
            return Err(Error::msg(format!("handle {} is not a Warden", warden)));
        }
        self.grant(key)
    }

    /// The handle for `key`, if this host grants that kind at all. Keys of a kind are all alike, so
    /// asking again gives the same handle and a loop can't grow the table. The one place that decides,
    /// both for `file_key(warden)` and friends and for an export's key parameters.
    fn grant(&mut self, key: Key) -> Result<i32, Error> {
        let refused = match key {
            Key::File => self.files.is_empty(),
            Key::Clock => !self.clock,
            Key::Random => !self.random,
            Key::Warden => true,
        };
        if refused {
            return Err(Error::msg(format!("this host grants no {:?} access", key)));
        }
        if let Some(held) = self.keys.iter().position(|k| *k == key) {
            return Ok(held as i32);
        }
        self.keys.push(key);
        Ok((self.keys.len() - 1) as i32)
    }

    /// The handle an `export fn` parameter of key type `ty` gets for one call: the host issues it
    /// itself, so a caller can never pass a handle in. Net is never granted yet.
    pub(crate) fn grant_for_export(&mut self, ty: &str) -> Result<i32, String> {
        let key = match ty {
            "File" => Key::File,
            "Clock" => Key::Clock,
            "Random" => Key::Random,
            "Net" => return Err("this host grants no Net access".to_string()),
            other => return Err(format!("'{other}' is not a key the host can grant")),
        };
        self.grant(key).map_err(|e| e.to_string())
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

/// Takes `units` of fuel for work the host is about to do or just did.
fn charge(c: &mut Caller<'_, Host>, units: u64) -> Result<(), Error> {
    // Only a dev build that turned fuel off (see `load`) has none to take.
    let Ok(left) = c.get_fuel() else { return Ok(()) };
    c.set_fuel(left.saturating_sub(units))?;
    if left < units { Err(Trap::OutOfFuel.into()) } else { Ok(()) }
}

/// The bytes of the Text at `ptr` (`[len: i32][bytes]`), checked against the memory's bounds, or None
/// if there are more than `max`, before copying any.
fn text_at(c: &mut Caller<'_, Host>, ptr: i32, max: usize) -> Result<Option<Vec<u8>>, Error> {
    let data = memory(c)?.data(&*c);
    let start = ptr as u32 as usize;
    let bad = || Error::msg(format!("{} is not a Text in memory", ptr));
    let len = u32::from_le_bytes(data.get(start..start + 4).ok_or_else(bad)?.try_into()?) as usize;
    let bytes = data.get(start + 4..start + 4 + len).ok_or_else(bad)?;
    Ok((len <= max).then(|| bytes.to_vec()))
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
        c.data_mut().issue(warden, Key::File)
    })?;
    linker.func_wrap(IMPORTS, "net_key", |_: Caller<'_, Host>, _: i32| -> Result<i32, Error> {
        Err(Error::msg("this host grants no Net access"))
    })?;
    linker.func_wrap(IMPORTS, "clock_key", |mut c: Caller<'_, Host>, warden: i32| -> Result<i32, Error> {
        c.data_mut().issue(warden, Key::Clock)
    })?;
    linker.func_wrap(IMPORTS, "random_key", |mut c: Caller<'_, Host>, warden: i32| -> Result<i32, Error> {
        c.data_mut().issue(warden, Key::Random)
    })?;

    // A bad handle still traps, but a path the key doesn't cover, or a missing or unreadable allowed
    // file, is an Err the program handles.
    linker.func_wrap(IMPORTS, "read", |mut c: Caller<'_, Host>, key: i32, path: i32| -> Result<i32, Error> {
        c.data().check(key, Key::File, "File")?;
        charge(&mut c, READ_FUEL)?;
        let read = match text_at(&mut c, path, MAX_PATH)? {
            Some(path) => c.data().read_path(&String::from_utf8_lossy(&path)),
            None => Err(format!("path is longer than {MAX_PATH} bytes")),
        };
        let (tag, bytes) = match read {
            Ok(bytes) => (0u32, bytes),
            Err(e) => (1, e.into_bytes()),
        };
        charge(&mut c, READ_BYTE_FUEL * bytes.len() as u64)?;
        let len = u32::try_from(bytes.len()).map_err(|_| Error::msg("file too large for wasm memory"))?;
        let text = put(&mut c, &[&len.to_le_bytes()[..], &bytes].concat())?;
        put(&mut c, &[tag.to_le_bytes(), (text as u32).to_le_bytes(), [0; 4]].concat())
    })?;
    // main's `List(Text)` parameter: the command-line values, copied in as plain Text.
    linker.func_wrap(IMPORTS, "args", |mut c: Caller<'_, Host>| -> Result<i32, Error> {
        let args = c.data().args.clone();
        let mut list = u32::try_from(args.len())?.to_le_bytes().to_vec();
        for arg in &args {
            let len = u32::try_from(arg.len()).map_err(|_| Error::msg("argument too large for wasm memory"))?;
            let text = put(&mut c, &[&len.to_le_bytes()[..], arg.as_bytes()].concat())?;
            list.extend(u64::from(text as u32).to_le_bytes());
        }
        put(&mut c, &list)
    })?;
    // print needs no key: it writes only to the host's own output buffer.
    linker.func_wrap(IMPORTS, "print", |mut c: Caller<'_, Host>, text: i32| -> Result<(), Error> {
        let room = c.data().max_output.saturating_sub(c.data().out.len());
        let bytes = text_at(&mut c, text, room)?;
        let host = c.data_mut();
        // Bytes that aren't UTF-8 grow when replaced, so measure what will be stored.
        let line = bytes.as_deref().map(String::from_utf8_lossy);
        let Some(line) = line.filter(|line| line.len() < room) else {
            return Err(Error::msg(format!(
                "program printed more than {} KiB (raise it with --max-output)",
                host.max_output >> 10
            )));
        };
        host.out.push_str(&line);
        host.out.push('\n');
        Ok(())
    })?;
    linker.func_wrap(IMPORTS, "fetch", |_: Caller<'_, Host>, key: i32| -> Result<i64, Error> {
        Err(Error::msg(format!("handle {} is not a Net key", key)))
    })?;
    linker.func_wrap(IMPORTS, "now", |mut c: Caller<'_, Host>, key: i32| -> Result<i64, Error> {
        c.data().check(key, Key::Clock, "Clock")?;
        charge(&mut c, NOW_FUEL)?;
        let since = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_err(Error::msg)?;
        Ok(since.as_secs() as i64)
    })?;
    linker.func_wrap(IMPORTS, "roll", |mut c: Caller<'_, Host>, key: i32| -> Result<i64, Error> {
        c.data().check(key, Key::Random, "Random")?;
        charge(&mut c, ROLL_FUEL)?;
        Ok(die_roll(getrandom::fill)?)
    })?;
    Ok(())
}
