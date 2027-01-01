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
//!
//! Also here: `h7:Deprecate` ([`install_deprecate`]), with which a plugin
//! deprecates its own exports as the schema deprecates a call.

use std::cell::RefCell;
use std::collections::BTreeSet;

use memchr::memmem;
use mlua::{Function, Lua, LuaString, Table, Value};

use crate::error::bad_argument;
use crate::faults::Level;
use crate::glue::colon;

/// What makes a `string.find` pattern a pattern (Luau's `SPECIALS`):
/// without any of these it searches for its own text.
const SPECIALS: &[u8] = b"^$*+?.([%-";

/// Dispatches `string.find` and `string.split` to the linear search.
/// `memfind` answers `true` and where it found the needle (nil when it
/// did not) when it handled the call, or `false` to hand it to Luau (a
/// real pattern, or arguments Luau rejects with its own error).
///
/// Luau's function gets the arguments as they came, and runs under
/// `pcall`, so its error has no position (its caller is C): `luau` raises
/// it again with the position of the plugin's call, 3 frames up, so the
/// error reads as if the plugin had called Luau's function itself. In a
/// v2 VM `pcall` is the guarded one, which raises an overrun or an
/// out-of-memory again at once.
const STRINGS: &str = r#"
local find, split, memfind, memsplit, pcall, error = ...
local type = type
local function luau(ok, ...)
    if ok then
        return ...
    end
    error((...), 3)
end
return function(...)
    local s, p, init, plain = ...
    if type(s) == "string" and type(p) == "string" then
        local handled, start, stop = memfind(s, p, init, plain)
        if handled then
            if start then
                return start, stop
            end
            return nil
        end
    end
    return luau(pcall(find, ...))
end, function(...)
    local s, sep = ...
    if type(s) == "string" and type(sep) == "string" and #sep > 1 then
        return memsplit(s, sep)
    end
    return luau(pcall(split, ...))
end
"#;

/// `table.sort` with a Lua comparator when it is given none.
///
/// Its errors read as Luau's own: `sort`'s own (no position under
/// `pcall`) get the position of the plugin's call, a failed `a < b` loses
/// the position inside `less` (Luau's has none), and any other error, a
/// comparator's or a metamethod's, passes as it was raised.
const SORT: &str = r#"
local sort, pcall, error, type, sub, match = ...
local function less(a, b)
    return a < b
end
local here = match(select(2, pcall(less, 1, "")), "^.-:%d+: ")
local function own(err)
    return match(err, "^invalid argument #")
        or match(err, "^missing argument #")
        or match(err, "^invalid order function")
end
local function luau(ok, ...)
    if ok then
        return ...
    end
    local err = ...
    if type(err) == "string" then
        if here and sub(err, 1, #here) == here then
            error(sub(err, #here + 1), 0)
        elseif own(err) then
            error(err, 3)
        end
    end
    error(err, 0)
end
return function(...)
    local t, comp = ...
    if comp == nil and type(t) == "table" then
        return luau(pcall(sort, t, less))
    end
    return luau(pcall(sort, ...))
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
        let (find, split): (Function, Function) =
            (lua.load(STRINGS)).set_name("=string").call((
                find,
                split,
                lua.create_function(memfind)?,
                lua.create_function(memsplit)?,
                globals.raw_get::<Function>("pcall")?,
                globals.raw_get::<Function>("error")?,
            ))?;
        string.raw_set("find", find)?;
        string.raw_set("split", split)?;
    }
    if let Some(table) = globals.raw_get::<Option<Table>>("table")? {
        let sort: Function = table.raw_get("sort")?;
        let string: Table = globals.raw_get("string")?;
        let sort: Function = lua.load(SORT).set_name("=table").call((
            sort,
            globals.raw_get::<Function>("pcall")?,
            globals.raw_get::<Function>("error")?,
            globals.raw_get::<Function>("type")?,
            string.raw_get::<Function>("sub")?,
            string.raw_get::<Function>("match")?,
        ))?;
        table.raw_set("sort", sort)?;
    }
    Ok(())
}

/// The plain search of Luau's `str_find_aux`, in linear time: `init` as
/// `luaL_optinteger` reads it, made relative as `posrelat` does.
fn memfind(
    lua: &Lua,
    (s, p, init, plain): (LuaString, LuaString, Value, Value),
) -> mlua::Result<(bool, Option<i64>, Option<i64>)> {
    let (hay, needle) = (s.as_bytes(), p.as_bytes());
    let (hay, needle): (&[u8], &[u8]) = (&hay, &needle);
    let plain = !matches!(plain, Value::Nil | Value::Boolean(false));
    if !plain && needle.iter().any(|b| SPECIALS.contains(b)) {
        return Ok((false, None, None));
    }
    let init = match init {
        Value::Nil => 1,
        value => match lua.coerce_number(value)? {
            Some(n) => i64::from(c_int(n)),
            None => return Ok((false, None, None)),
        },
    };
    let len = hay.len() as i64;
    let mut init = if init < 0 { init + len + 1 } else { init };
    if init < 1 {
        init = 1;
    } else if init > len + 1 {
        return Ok((true, None, None));
    }
    let from = (init - 1) as usize;
    let found = hay.get(from..).and_then(|rest| memmem::find(rest, needle));
    Ok(match found {
        Some(at) => {
            let start = init + at as i64;
            (true, Some(start), Some(start + needle.len() as i64 - 1))
        }
        None => (true, None, None),
    })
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

/// Luau's `str_split` for a separator of 2 bytes or more: the leftmost
/// matches, none overlapping, and the rest after the last one.
fn memsplit(lua: &Lua, (s, sep): (LuaString, LuaString)) -> mlua::Result<Table> {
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

// ---- h7:Deprecate (plugin API v3 spec 16.5) -------------------------------

/// How many stack levels [`call_site`] looks through.
const SITE_LEVELS: usize = 16;

/// The `(name, caller)` pairs `h7:Deprecate` has logged in this VM.
#[derive(Default)]
struct Deprecated(RefCell<BTreeSet<(String, String)>>);

/// Puts `Deprecate` on the VM's `h7`: `h7:Deprecate(name, use, removal)`.
/// A plugin calls it first thing in an export it deprecates, as the
/// schema's `deprecated = { since, use, removal }` does for a call. It
/// logs one warning for each caller: the place in the plugin's own code
/// that called the export, or else the plugin whose call the export
/// serves. `use` may be nil. Once per VM, as it is made.
pub fn install_deprecate(lua: &Lua, h7: &Table) -> mlua::Result<()> {
    lua.set_app_data(Deprecated::default());
    let f = lua.create_function(
        |lua, (this, name, instead, removal): (Value, Value, Value, Value)| {
            if !this.is_table() {
                return Err(colon("h7", "Deprecate"));
            }
            let name = match name {
                Value::String(s) if !s.as_bytes().is_empty() => s.to_str()?.to_string(),
                _ => {
                    return Err(bad_argument(
                        "h7:Deprecate takes the name of what it deprecates, such as \"Old\"",
                    ));
                }
            };
            let instead = match instead {
                Value::Nil => None,
                Value::String(s) => Some(s.to_str()?.to_string()),
                _ => {
                    return Err(bad_argument(
                        "h7:Deprecate takes what to use instead as a string, or nil",
                    ));
                }
            };
            let removal = match removal {
                Value::String(s) if !s.as_bytes().is_empty() => s.to_str()?.to_string(),
                _ => {
                    return Err(bad_argument(
                        "h7:Deprecate takes the version that removes it, such as \"2.0\"",
                    ));
                }
            };
            let caller = call_site(lua)
                .or_else(|| crate::exports::caller_now(lua).map(|p| format!("plugin {p}")))
                .unwrap_or_else(|| "an unknown caller".to_string());
            let first = lua
                .app_data_ref::<Deprecated>()
                .is_some_and(|d| d.0.borrow_mut().insert((name.clone(), caller.clone())));
            if first {
                crate::log::write(
                    lua,
                    Level::Warn,
                    &deprecation(&name, instead.as_deref(), &removal, &caller),
                );
            }
            Ok(())
        },
    )?;
    h7.raw_set("Deprecate", f)
}

/// The warning `h7:Deprecate` logs.
pub fn deprecation(name: &str, instead: Option<&str>, removal: &str, caller: &str) -> String {
    match instead {
        Some(instead) => format!(
            "{name} is deprecated and goes away in {removal}: use {instead} (called from {caller})"
        ),
        None => format!("{name} is deprecated and goes away in {removal} (called from {caller})"),
    }
}

/// Where the plugin's own code called the function that called
/// `h7:Deprecate`: the second function of the plugin's files on the stack,
/// as `file:line`. `None` when no file of the plugin called it (an export
/// another plugin called runs from H7's runner).
fn call_site(lua: &Lua) -> Option<String> {
    let mut own = (1..SITE_LEVELS).filter_map(|level| {
        lua.inspect_stack(level, |debug| {
            let file = debug.source().source?.strip_prefix('@')?.to_string();
            Some((file, debug.current_line()))
        })
        .flatten()
    });
    own.next()?;
    let (file, line) = own.next()?;
    Some(match line {
        Some(line) => format!("{file}:{line}"),
        None => file,
    })
}
