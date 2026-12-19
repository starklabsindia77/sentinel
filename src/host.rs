//! The host side of permission keys. Wasm only ever holds i32 handles; the host owns
//! the table that says what each handle is and what it covers, and checks it on every use.

use std::path::PathBuf;

use wasmtime::{Caller, Error, Linker};

/// What the host is willing to grant. Network access is never granted yet.
#[derive(Default)]
pub struct Host {
    /// The one file a File key may read; `None` means no File key is issued.
    pub file: Option<PathBuf>,
    keys: Vec<Key>,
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
    pub fn allowing_file(path: impl Into<PathBuf>) -> Host {
        Host { file: Some(path.into()), keys: Vec::new() }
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
    linker.func_wrap(IMPORTS, "clock_key", |mut c: Caller<'_, Host>, warden: i32| c.data_mut().issue(warden, Key::Clock))?;
    linker.func_wrap(IMPORTS, "random_key", |mut c: Caller<'_, Host>, warden: i32| c.data_mut().issue(warden, Key::Random))?;

    // shortcut: read returns the file's byte length because Text is not in yet; return the contents once it is (week 3).
    linker.func_wrap(IMPORTS, "read", |c: Caller<'_, Host>, key: i32| -> Result<i64, Error> {
        match c.data().get(key) {
            Some(Key::File(path)) => std::fs::read(path)
                .map(|bytes| bytes.len() as i64)
                .map_err(|e| Error::msg(format!("read {}: {}", path.display(), e))),
            _ => Err(Error::msg(format!("handle {} is not a File key", key))),
        }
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
        // std's randomly seeded hasher gives a die roll without adding a dependency.
        use std::hash::{BuildHasher, RandomState};
        Ok((RandomState::new().hash_one(key) % 6) as i64 + 1)
    })?;
    Ok(())
}
