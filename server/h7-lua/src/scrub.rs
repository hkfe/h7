//! The scrubber, for Rust: what leaves the machine (a bug report, a drift
//! report) has no home paths, user names, emails, tokens or account ids.
//!
//! It runs `lua/scrub.luau`, the same file plugins call as `h7.scrub` and
//! `h7.scrub_names`, in a bare sandboxed Luau of its own: no h7 API, no
//! I/O. A call that runs past two seconds a megabyte is stopped.

use std::cell::Cell;
use std::fmt;
use std::rc::Rc;
use std::time::{Duration, Instant};

use mlua::{Function, Lua, Table, VmState};

/// The scrubber's Luau.
pub(crate) const SOURCE: &str = include_str!("../lua/scrub.luau");

/// How long a call may run, a megabyte of text (or less).
const PER_MB: Duration = Duration::from_secs(2);

/// Why text could not be scrubbed: it must then not be used.
#[derive(Debug)]
pub struct ScrubError(String);

impl fmt::Display for ScrubError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "cannot scrub: {}", self.0)
    }
}

impl std::error::Error for ScrubError {}

impl From<mlua::Error> for ScrubError {
    fn from(e: mlua::Error) -> ScrubError {
        ScrubError(e.to_string())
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
        crate::env::sandbox(&lua)?;
        let deadline: Rc<Cell<Option<Instant>>> = Rc::new(Cell::new(None));
        let due = Rc::clone(&deadline);
        lua.set_interrupt(move |_| {
            if due.get().is_some_and(|d| Instant::now() >= d) {
                return Err(mlua::Error::runtime("took too long"));
            }
            Ok(VmState::Continue)
        });
        let module = load(&lua)?;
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
        self.timed(text.len(), || self.scrub_now(text, names))
    }

    /// The user names in `text`'s home paths (`C:\Users\<name>`, `/home/<name>`).
    pub fn names(&self, text: &str) -> Result<Vec<String>, ScrubError> {
        self.timed(text.len(), || self.names_now(text))
    }

    /// Scrubs every string in `value`; keys, numbers and the shape stay.
    /// The user names in any string's home paths go from all of them, and
    /// a value under a key that names a secret (`"password": ...`) goes as
    /// it would after `password=`. On an error `value` is half done: drop
    /// it.
    pub fn scrub_json(
        &self,
        value: &mut serde_json::Value,
        names: &[String],
    ) -> Result<(), ScrubError> {
        use serde_json::Value;
        let mut texts = Vec::new();
        let mut todo = vec![&*value];
        while let Some(v) = todo.pop() {
            match v {
                Value::String(s) => texts.push(s.clone()),
                Value::Array(items) => todo.extend(items),
                Value::Object(map) => todo.extend(map.values()),
                _ => {}
            }
        }
        let bytes = texts.iter().map(String::len).sum();
        self.timed(bytes, || {
            let mut all: Vec<String> = names.to_vec();
            for text in &texts {
                all.extend(self.names_now(text)?);
            }
            all.sort();
            all.dedup();
            // Each value with the key it is under, if any.
            let mut todo: Vec<(Option<String>, &mut Value)> = vec![(None, value)];
            while let Some((key, v)) = todo.pop() {
                match v {
                    Value::String(s) => *s = self.scrub_under(key.as_deref(), s, &all)?,
                    Value::Array(items) => {
                        todo.extend(items.iter_mut().map(|i| (key.clone(), i)));
                    }
                    Value::Object(map) => {
                        todo.extend(map.iter_mut().map(|(k, i)| (Some(k.clone()), i)));
                    }
                    _ => {}
                }
            }
            Ok(())
        })
    }

    fn scrub_now(&self, text: &str, names: &[String]) -> mlua::Result<String> {
        let names = (self.lua).create_sequence_from(names.iter().map(String::as_str))?;
        let out: mlua::LuaString = self.scrub.call((self.lua.create_string(text)?, names))?;
        Ok(out.to_string_lossy())
    }

    fn names_now(&self, text: &str) -> mlua::Result<Vec<String>> {
        let names: Vec<mlua::LuaString> = self.names.call(self.lua.create_string(text)?)?;
        Ok(names.iter().map(mlua::LuaString::to_string_lossy).collect())
    }

    /// `text` scrubbed, and if it is the value of a key the scrubber takes
    /// as a secret's name (`password=...`), redacted as that value is.
    fn scrub_under(&self, key: Option<&str>, text: &str, names: &[String]) -> mlua::Result<String> {
        let plain = self.scrub_now(text, names)?;
        let word = |k: &&str| {
            !k.is_empty()
                && k.chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
        };
        let Some(key) = key.filter(word) else {
            return Ok(plain);
        };
        let prefix = format!("{key}=");
        let keyed = self.scrub_now(&format!("{prefix}{text}"), names)?;
        Ok(match keyed.strip_prefix(&prefix) {
            Some(rest) if rest.contains("<redacted>") && !plain.contains("<redacted>") => {
                rest.to_string()
            }
            _ => plain,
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
            return Err(ScrubError("took too long".into()));
        }
        Ok(out)
    }
}

/// The scrubber's module (`scrub`, `names`) in `lua`, loaded once.
pub(crate) fn load(lua: &Lua) -> mlua::Result<Table> {
    const KEY: &str = "h7.scrub";
    if let Ok(Some(module)) = lua.named_registry_value::<Option<Table>>(KEY) {
        return Ok(module);
    }
    let module: Table = lua.load(SOURCE).set_name("=h7/scrub.luau").eval()?;
    module.set_readonly(true);
    lua.set_named_registry_value(KEY, &module)?;
    Ok(module)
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
    fn json_secrets_go_by_their_key_and_names_from_any_field() {
        let s = Scrubber::new().unwrap();
        let mut v = serde_json::json!({
            "password": "hunter2",
            "path": "/home/ann/x",
            "author": "ann",
            "note": "plain words",
        });
        s.scrub_json(&mut v, &[]).unwrap();
        assert_eq!(
            v,
            serde_json::json!({
                "password": "<redacted>",
                "path": "~/x",
                "author": "<user>",
                "note": "plain words",
            })
        );
    }

    #[test]
    fn json_keeps_its_keys_and_numbers() {
        let s = Scrubber::new().unwrap();
        let mut v = serde_json::json!({
            "input_tokens": 12,
            "path": "/home/bob/x",
            "list": ["mail a@b.co", 3, null, {"alice@example.com": "ok"}],
        });
        s.scrub_json(&mut v, &[]).unwrap();
        assert_eq!(
            v,
            serde_json::json!({
                "input_tokens": 12,
                "path": "~/x",
                "list": ["mail <email>", 3, null, {"alice@example.com": "ok"}],
            })
        );
    }
}
