//! The sandbox every plugin runs in: one read-only world shared by all,
//! and one environment per plugin on top of it.

use std::collections::HashSet;

use mlua::{Lua, Result, Table, Value};

/// Globals a plugin must not have: they read or replace another
/// function's environment, or load code outside the plugin loader.
const REMOVED: [&str; 5] = ["getfenv", "setfenv", "loadstring", "load", "require"];

/// Removes the escape hatches and turns Luau's sandbox on: the globals,
/// the standard libraries and the built-in metatables become read-only.
/// Gives the read-only globals, which every plugin environment reads
/// through. Called once per `Lua`, before any chunk runs.
pub fn sandbox(lua: &Lua) -> Result<Table> {
    let globals = lua.globals();
    for name in REMOVED {
        globals.raw_set(name, Value::Nil)?;
    }
    lua.sandbox(true)?;
    // The main thread now has a writable proxy whose `__index` is the
    // real, read-only globals table.
    let proxy = lua.globals();
    let base = match proxy.metatable() {
        Some(meta) => meta.raw_get::<Option<Table>>("__index")?,
        None => None,
    };
    Ok(base.unwrap_or(proxy))
}

/// A plugin's own environment: `{ h7 = h7 }`. The plugin's globals stay in
/// it; reads fall through to the read-only `globals`.
pub fn plugin_env(lua: &Lua, globals: &Table, h7: Table) -> Result<Table> {
    let env = lua.create_table()?;
    env.raw_set("h7", h7)?;
    let meta = lua.create_table()?;
    meta.raw_set("__index", globals)?;
    meta.raw_set("__metatable", false)?;
    meta.set_readonly(true);
    env.set_metatable(Some(meta))?;
    Ok(env)
}

/// Makes `value` read-only if it is a table, with every table it holds
/// (keys, values and metatables), however deep and even in a cycle.
/// Functions and userdata stay as they are.
pub fn freeze_deep(value: &Value) {
    let mut seen = HashSet::new();
    let mut todo: Vec<Table> = match value {
        Value::Table(t) => vec![t.clone()],
        _ => return,
    };
    while let Some(table) = todo.pop() {
        if !seen.insert(table.to_pointer() as usize) {
            continue;
        }
        if let Some(meta) = table.metatable() {
            todo.push(meta);
        }
        for (k, v) in table.pairs::<Value, Value>().flatten() {
            if let Value::Table(t) = k {
                todo.push(t);
            }
            if let Value::Table(t) = v {
                todo.push(t);
            }
        }
        table.set_readonly(true);
    }
}
