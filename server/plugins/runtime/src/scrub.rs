//! Redaction for plugins, as plugin API v2 has it (0.5's `h7.scrub`):
//! `Secrets:Redact(text, extraNames?)` takes home paths, user names,
//! emails, tokens, keys and account or session ids out of text, and
//! `Secrets:NamesIn(text)` gives the user names in its home paths. Pure:
//! no permission, no I/O. The same Luau runs `h7 bug`'s scrubber, so what
//! a plugin files and what `h7 bug` writes are scrubbed alike.

use mlua::{Function, Lua, Table, Value};

use crate::error::bad_argument;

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
