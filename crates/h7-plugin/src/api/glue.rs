//! The Luau side of the M10 modules: one chunk each, run after the prelude with `(h7, raw, wrap)`,
//! before the sandbox freezes `h7`. A chunk adds its own functions to `h7` (or a nested table such
//! as `h7.fs`) and touches nothing else. Chunk names are `=@h7/api/<module>`.

use mlua::{Function, Lua, Table};

use crate::sandbox::load_text;

pub(crate) const GLUE: &[(&str, &str)] = &[
    ("watch", include_str!("watch.luau")),
    ("process", include_str!("process.luau")),
    ("http", include_str!("http.luau")),
    ("input", include_str!("input.luau")),
    ("peers", include_str!("peers.luau")),
    ("os", include_str!("os.luau")),
    ("tunnel", include_str!("tunnel.luau")),
    ("text", include_str!("text.luau")),
];

pub(crate) fn install(lua: &Lua, h7: &Table, raw: &Table, wrap: &Function) -> mlua::Result<()> {
    for (name, source) in GLUE {
        let chunk = load_text(lua, source.as_bytes(), &format!("=@h7/api/{name}"))?;
        chunk.call::<()>((h7.clone(), raw.clone(), wrap.clone()))?;
    }
    Ok(())
}
