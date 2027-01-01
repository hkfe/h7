//! Redaction for plugins, as plugin API v2 has it (0.5's `h7.scrub`):
//! `Secrets:Redact(text, extraNames?)` takes home paths, user names,
//! emails, tokens, keys and account or session ids out of text, and
//! `Secrets:NamesIn(text)` gives the user names in its home paths. Pure:
//! no permission, no I/O. The same Luau runs `h7 bug`'s scrubber, so what
//! a plugin files and what `h7 bug` writes are scrubbed alike.
//!
//! [`redact`] runs the same Luau from Rust, for what goes in a plugin's
//! log: its `print` and `warn` lines and its errors.

use std::cell::Cell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use mlua::{Function, Lua, Table, Value, VmState};

use crate::error::bad_argument;

/// The bytes of a text [`redact`] reads; the rest is dropped. A log line
/// keeps far fewer.
pub const REDACT_BYTES: usize = 4096;
/// What [`redact`] gives when the scrubber fails: the text never shows.
pub const NOT_REDACTED: &str = "<not shown: it could not be redacted>";
/// How long [`redact`] may run.
const REDACT_TIME: Duration = Duration::from_millis(250);
/// The heap of [`redact`]'s Luau.
const REDACT_HEAP: usize = 16 << 20;
/// Globals the scrubber has no use for that reach other code.
const REMOVED: [&str; 5] = ["getfenv", "setfenv", "loadstring", "load", "require"];

/// A bare sandboxed Luau with the scrubber, one per thread.
struct Redactor {
    lua: Lua,
    scrub: Function,
    deadline: Rc<Cell<Option<Instant>>>,
}

impl Redactor {
    fn new() -> mlua::Result<Redactor> {
        let lua = Lua::new();
        let globals = lua.globals();
        for name in REMOVED {
            globals.raw_set(name, Value::Nil)?;
        }
        crate::stdlib::harden(&lua)?;
        lua.sandbox(true)?;
        let deadline: Rc<Cell<Option<Instant>>> = Rc::new(Cell::new(None));
        let due = Rc::clone(&deadline);
        lua.set_interrupt(move |_| {
            if due.get().is_some_and(|d| Instant::now() >= d) {
                return Err(mlua::Error::runtime("took too long"));
            }
            Ok(VmState::Continue)
        });
        lua.set_memory_limit(REDACT_HEAP)?;
        let module: Table = lua.load(SOURCE).set_name("=scrub.luau").eval()?;
        Ok(Redactor {
            scrub: module.get("scrub")?,
            lua,
            deadline,
        })
    }

    fn run(&self, text: &str) -> Option<String> {
        self.deadline.set(Some(Instant::now() + REDACT_TIME));
        let out = (self.lua.create_string(text))
            .and_then(|text| self.scrub.call::<mlua::LuaString>(text));
        self.deadline.set(None);
        out.ok().map(|out| out.to_string_lossy())
    }
}

thread_local! {
    static REDACTOR: Option<Redactor> = Redactor::new().ok();
}

/// `text` without home paths, user names, emails, tokens, keys and
/// account ids, as `Secrets:Redact` gives it: its first [`REDACT_BYTES`]
/// bytes only. [`NOT_REDACTED`] when the scrubber failed.
pub fn redact(text: &str) -> String {
    let mut end = text.len().min(REDACT_BYTES);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    let text = &text[..end];
    (REDACTOR.try_with(|r| r.as_ref().and_then(|r| r.run(text))))
        .ok()
        .flatten()
        .unwrap_or_else(|| NOT_REDACTED.to_string())
}

/// The scrubber's Luau: a module with `scrub(text, names)` and `names(text)`.
pub const SOURCE: &str = include_str!("scrub.luau");

/// Puts `Redact` and `NamesIn` on a plugin's `Secrets` table. The module
/// is loaded once, in the plugin's own VM (its budgets apply).
pub fn add_redact(lua: &Lua, table: &Table) -> mlua::Result<()> {
    let module: Table = lua.load(SOURCE).set_name("=scrub.luau").eval()?;
    let scrub: Function = module.get("scrub")?;
    let names: Function = module.get("names")?;
    let redact = lua.create_function(move |_, (this, text, extra): (Value, Value, Value)| {
        if !this.is_table() {
            return Err(crate::glue::colon("Secrets", "Redact"));
        }
        if !matches!(text, Value::String(_)) {
            return Err(bad_argument("Secrets:Redact takes the text to redact"));
        }
        if !matches!(extra, Value::Nil | Value::Table(_)) {
            return Err(bad_argument(
                "Secrets:Redact takes the extra names as a list of strings",
            ));
        }
        scrub.call::<mlua::LuaString>((text, extra))
    })?;
    let names_in = lua.create_function(move |_, (this, text): (Value, Value)| {
        if !this.is_table() {
            return Err(crate::glue::colon("Secrets", "NamesIn"));
        }
        if !matches!(text, Value::String(_)) {
            return Err(bad_argument("Secrets:NamesIn takes the text to read"));
        }
        names.call::<Table>(text)
    })?;
    table.raw_set("Redact", redact)?;
    table.raw_set("NamesIn", names_in)?;
    Ok(())
}
