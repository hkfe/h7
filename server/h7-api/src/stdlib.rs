//! The standard library calls that cannot be stopped, made safe: both
//! plugin runtimes (the v2 VMs and v1's shared `Lua`) call [`harden`]
//! before Luau's sandbox freezes the libraries.
//!
//! A budget stops a plugin through Luau's interrupt, which only runs at
//! calls, returns and loop back-edges, and inside the pattern matcher.
//! A C library function runs to its end without one, so its own cost is
//! the stall, for the plugin and for every plugin sharing its worker:
//!
//! - `string.find` with `plain` (or a pattern with no special character)
//!   and `string.split` with a separator of 2 bytes or more search with a
//!   loop that costs (text length x needle length): one call on a 1 MB
//!   text took seconds, on 32 MB hours. They are replaced with a search
//!   in linear time (`memchr::memmem`); everything else still goes to
//!   Luau's own function, the same errors included.
//! - `table.sort` with no comparator compares in C: sorting millions of
//!   numbers took seconds. Without one it now gets a Lua `a < b`, whose
//!   return runs the interrupt, so the budget stops it.

use memchr::memmem;
use mlua::{Function, Lua, MultiValue, Table, Value};

/// What makes a `string.find` pattern a pattern (Luau's `SPECIALS`):
/// without any of these it searches for its own text.
const SPECIALS: &[u8] = b"^$*+?.([%-";

/// Dispatches `string.find` and `string.split` to the linear search.
/// `memfind` answers `true` and the result when it handled the call, or
/// `false` to hand it to Luau (a real pattern, or arguments Luau rejects
/// with its own error).
const STRINGS: &str = r#"
local find, split, memfind, memsplit = ...
local type = type
local function finish(s, p, init, plain, handled, ...)
    if handled then
        return ...
    end
    return find(s, p, init, plain)
end
return function(s, p, init, plain)
    if type(s) == "string" and type(p) == "string" then
        return finish(s, p, init, plain, memfind(s, p, init, plain))
    end
    return find(s, p, init, plain)
end, function(s, sep)
    if type(s) == "string" and type(sep) == "string" and #sep > 1 then
        return memsplit(s, sep)
    end
    return split(s, sep)
end
"#;

/// `table.sort` with a Lua comparator when it is given none.
const SORT: &str = r#"
local sort = ...
local function less(a, b)
    return a < b
end
return function(t, comp)
    if comp == nil then
        return sort(t, less)
    end
    return sort(t, comp)
end
"#;

/// Replaces `string.find`, `string.split` and `table.sort` in the
/// globals' libraries. Call it before `Lua::sandbox`, which makes them
/// read-only. A library that is not loaded is left alone.
pub fn harden(lua: &Lua) -> mlua::Result<()> {
    let globals = lua.globals();
    if let Some(string) = globals.raw_get::<Option<Table>>("string")? {
        let find: Function = string.raw_get("find")?;
        let split: Function = string.raw_get("split")?;
        let (find, split): (Function, Function) = (lua.load(STRINGS))
            .set_name("=string")
            .call((
                find,
                split,
                lua.create_function(memfind)?,
                lua.create_function(memsplit)?,
            ))?;
        string.raw_set("find", find)?;
        string.raw_set("split", split)?;
    }
    if let Some(table) = globals.raw_get::<Option<Table>>("table")? {
        let sort: Function = table.raw_get("sort")?;
        let sort: Function = lua.load(SORT).set_name("=table").call(sort)?;
        table.raw_set("sort", sort)?;
    }
    Ok(())
}

/// The plain search of Luau's `str_find_aux`, in linear time: `init` as
/// `luaL_optinteger` reads it, made relative as `posrelat` does.
fn memfind(
    lua: &Lua,
    (s, p, init, plain): (mlua::String, mlua::String, Value, Value),
) -> mlua::Result<MultiValue> {
    let (hay, needle) = (s.as_bytes(), p.as_bytes());
    let (hay, needle): (&[u8], &[u8]) = (&hay, &needle);
    let plain = !matches!(plain, Value::Nil | Value::Boolean(false));
    if !plain && needle.iter().any(|b| SPECIALS.contains(b)) {
        return pass(false, &[]);
    }
    let init = match init {
        Value::Nil => 1,
        value => match lua.coerce_number(value)? {
            Some(n) => i64::from(c_int(n)),
            None => return pass(false, &[]),
        },
    };
    let len = hay.len() as i64;
    let mut init = if init < 0 { init + len + 1 } else { init };
    if init < 1 {
        init = 1;
    } else if init > len + 1 {
        return pass(true, &[Value::Nil]);
    }
    let from = (init - 1) as usize;
    match hay.get(from..).and_then(|rest| memmem::find(rest, needle)) {
        Some(at) => {
            let start = init + at as i64;
            let end = start + needle.len() as i64 - 1;
            pass(true, &[Value::Number(start as f64), Value::Number(end as f64)])
        }
        None => pass(true, &[Value::Nil]),
    }
}

/// A number as Luau's `luaL_optinteger` reads it, `(int)n` in C: cut
/// toward zero, and out of range (undefined in C) as x86 does it.
fn c_int(n: f64) -> i32 {
    if n > -2_147_483_649.0 && n < 2_147_483_648.0 {
        n as i32
    } else {
        i32::MIN
    }
}

/// `memfind`'s answer: whether it handled the call, then the result.
fn pass(handled: bool, values: &[Value]) -> mlua::Result<MultiValue> {
    let mut out = MultiValue::with_capacity(values.len() + 1);
    out.push_back(Value::Boolean(handled));
    out.extend(values.iter().cloned());
    Ok(out)
}

/// Luau's `str_split` for a separator of 2 bytes or more: the leftmost
/// matches, none overlapping, and the rest after the last one.
fn memsplit(lua: &Lua, (s, sep): (mlua::String, mlua::String)) -> mlua::Result<Table> {
    let (hay, sep) = (s.as_bytes(), sep.as_bytes());
    let (hay, sep): (&[u8], &[u8]) = (&hay, &sep);
    let parts = lua.create_table()?;
    let finder = memmem::Finder::new(sep);
    let mut start = 0;
    let mut n = 0;
    while let Some(at) = hay.get(start..).and_then(|rest| finder.find(rest)) {
        n += 1;
        parts.raw_set(n, lua.create_string(&hay[start..start + at])?)?;
        start += at + sep.len();
    }
    parts.raw_set(n + 1, lua.create_string(&hay[start..])?)?;
    Ok(parts)
}
