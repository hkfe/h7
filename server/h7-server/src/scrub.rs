//! The scrubber: what leaves the machine (a bug report) has no home
//! paths, user names, emails, tokens or account ids.
//!
//! It runs `scrub.luau` in a bare sandboxed Luau of its own: no h7 API,
//! no I/O, the globals and libraries read-only. A call that runs past two
//! seconds a megabyte is stopped. Ported from 0.5's `h7-lua` scrubber.
//! Plugins run the same Luau as `Secrets:Redact` and `Secrets:NamesIn`
//! (`h7_plugins_runtime::scrub`).

use std::cell::Cell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use h7_plugins_runtime::scrub::SOURCE;
use mlua::{Function, Lua, Table, Value, VmState};

/// How long a call may run, a megabyte of text (or less).
const PER_MB: Duration = Duration::from_secs(2);

/// Globals the scrubber has no use for that reach other code.
const REMOVED: [&str; 5] = ["getfenv", "setfenv", "loadstring", "load", "require"];

/// Why text could not be scrubbed: it must then not be used.
#[derive(Debug, thiserror::Error)]
pub enum ScrubError {
    /// The Luau failed. Kept as Luau put it: `mlua::Error` is not `Send`.
    #[error("cannot scrub: {0}")]
    Lua(String),
    #[error("cannot scrub: it took too long")]
    TooLong,
}

impl From<mlua::Error> for ScrubError {
    fn from(e: mlua::Error) -> ScrubError {
        ScrubError::Lua(e.to_string())
    }
}

pub struct Scrubber {
    lua: Lua,
    scrub: Function,
    names: Function,
    deadline: Rc<Cell<Option<Instant>>>,
}

impl Scrubber {
    pub fn new() -> Result<Scrubber, ScrubError> {
        let lua = Lua::new();
        let globals = lua.globals();
        for name in REMOVED {
            globals.raw_set(name, Value::Nil)?;
        }
        // `string.find` and `table.sort` that the deadline can stop.
        h7_plugins_runtime::stdlib::harden(&lua)?;
        lua.sandbox(true)?;
        let deadline: Rc<Cell<Option<Instant>>> = Rc::new(Cell::new(None));
        let due = Rc::clone(&deadline);
        lua.set_interrupt(move |_| {
            if due.get().is_some_and(|d| Instant::now() >= d) {
                return Err(mlua::Error::runtime("took too long"));
            }
            Ok(VmState::Continue)
        });
        let module: Table = lua.load(SOURCE).set_name("=scrub.luau").eval()?;
        Ok(Scrubber {
            scrub: module.get("scrub")?,
            names: module.get("names")?,
            lua,
            deadline,
        })
    }

    /// `text` without what identifies the user; `names` are user names
    /// to take out besides those in its home paths.
    pub fn scrub(&self, text: &str, names: &[String]) -> Result<String, ScrubError> {
        self.timed(text.len(), || {
            let names = (self.lua).create_sequence_from(names.iter().map(String::as_str))?;
            let out: mlua::LuaString = self.scrub.call((self.lua.create_string(text)?, names))?;
            Ok(out.to_string_lossy())
        })
    }

    /// The user names in `text`'s home paths (`C:\Users\<name>`, `/home/<name>`).
    pub fn names(&self, text: &str) -> Result<Vec<String>, ScrubError> {
        self.timed(text.len(), || {
            let names: Vec<mlua::LuaString> = self.names.call(self.lua.create_string(text)?)?;
            Ok(names.iter().map(mlua::LuaString::to_string_lossy).collect())
        })
    }

    /// Runs `f` with a deadline of two seconds a megabyte of `bytes`.
    fn timed<R>(&self, bytes: usize, f: impl FnOnce() -> mlua::Result<R>) -> Result<R, ScrubError> {
        let megabytes = u32::try_from(bytes.div_ceil(1 << 20).max(1)).unwrap_or(u32::MAX);
        let deadline = Instant::now() + PER_MB.saturating_mul(megabytes);
        self.deadline.set(Some(deadline));
        let out = f();
        self.deadline.set(None);
        let out = out?;
        if Instant::now() > deadline {
            return Err(ScrubError::TooLong);
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn it_scrubs_and_finds_names() {
        let s = Scrubber::new().unwrap();
        assert_eq!(
            s.scrub(r"C:\Users\ann\x by ann and zed", &["zed".into()])
                .unwrap(),
            r"~\x by <user> and <user>"
        );
        assert_eq!(
            s.names("/home/bob/x and /home/carol/y").unwrap(),
            ["bob", "carol"]
        );
    }

    #[test]
    fn the_scrubber_has_no_way_out_of_its_sandbox() {
        let s = Scrubber::new().unwrap();
        for global in ["io", "os.execute", "require", "load", "loadstring"] {
            let reached: Value = s
                .lua
                .load(format!("return {global}"))
                .eval()
                .unwrap_or(Value::Nil);
            assert!(reached.is_nil(), "{global} is reachable");
        }
    }
}
