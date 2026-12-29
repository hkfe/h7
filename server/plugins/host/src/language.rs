//! The language helpers on a plugin's `h7` (server/plugins/runtime/types/Global.d.luau):
//! `h7.Self`, `h7.null`, `h7:Array` and `h7:Error`. Ported from 0.5's
//! `plugins_v2/language.rs`; the `h7_lua` helpers it used are private
//! copies below, so the host never depends on `h7-lua`.

use std::collections::BTreeMap;
use std::sync::Arc;

use h7_plugins_runtime::error::bad_argument;
use h7_plugins_runtime::glue::{check_json_size, colon};
use h7_plugins_runtime::rt::Language;
use mlua::{Lua, LuaSerdeExt, MetaMethod, Table, Value};

use crate::catalog::{self, Uses};
use crate::manifest::{ErrorDoc, Manifest};

/// What `h7.Self` says about the plugin.
#[derive(Debug, Clone)]
pub struct SelfInfo {
    pub name: String,
    pub version: String,
    /// `official`, `verified`, `community` or `unverified`.
    pub tier: &'static str,
    pub dev: bool,
    /// By manifest key, the version this H7 provides.
    pub services: Vec<(&'static str, String)>,
}

impl SelfInfo {
    /// `tier` is `unverified` for a dev plugin, else `community` until the
    /// host reads the lockfile's tier (Task 16 sets it). `services` are the
    /// ones `uses` grants, with this H7's version of each.
    pub fn of(manifest: &Manifest, origin_dev: bool, uses: &Uses) -> SelfInfo {
        SelfInfo {
            name: manifest.name.clone(),
            version: manifest.version.to_string(),
            tier: if origin_dev {
                "unverified"
            } else {
                "community"
            },
            dev: origin_dev,
            services: uses
                .names
                .iter()
                .filter_map(|n| catalog::by_name(n))
                .map(|d| (d.key, d.version.to_string()))
                .collect(),
        }
    }
}

/// The helpers for one plugin, as
/// [`h7_plugins_runtime::rt::VmConfig::with_language`] takes them.
/// `errors` are its `[errors]`, whose messages `h7:Error` fills.
pub fn language(me: SelfInfo, errors: BTreeMap<String, ErrorDoc>) -> Language {
    let errors = Arc::new(errors);
    Arc::new(move |lua: &Lua, h7: &Table| {
        h7.raw_set("Self", self_table(lua, &me)?)?;
        h7.raw_set("null", lua.null())?;
        h7.raw_set("Array", lua.create_function(array)?)?;
        let (plugin, errors) = (me.name.clone(), Arc::clone(&errors));
        h7.raw_set(
            "Error",
            lua.create_function(
                move |lua, (this, code, vars): (Value, Value, Option<Table>)| {
                    if !this.is_table() {
                        return Err(colon("h7", "Error"));
                    }
                    let Value::String(code) = code else {
                        return Err(bad_argument("h7:Error takes a code such as \"not_found\""));
                    };
                    error(lua, &plugin, &errors, &code.to_str()?, vars)
                },
            )?,
        )?;
        Ok(())
    })
}

/// A frozen table: a plugin cannot change what H7 says it is.
fn self_table(lua: &Lua, me: &SelfInfo) -> mlua::Result<Table> {
    let t = lua.create_table()?;
    t.raw_set("Name", me.name.as_str())?;
    t.raw_set("Version", me.version.as_str())?;
    t.raw_set("Tier", me.tier)?;
    t.raw_set("Dev", me.dev)?;
    let services = lua.create_table()?;
    for (key, version) in &me.services {
        services.raw_set(*key, version.as_str())?;
    }
    services.set_readonly(true);
    t.raw_set("Services", services)?;
    t.set_readonly(true);
    Ok(t)
}

/// `h7:Array(t?)`: `t`, or a new table, marked as a JSON array.
fn array(lua: &Lua, (this, t): (Value, Value)) -> mlua::Result<Table> {
    if !this.is_table() {
        return Err(colon("h7", "Array"));
    }
    let t = match t {
        Value::Nil => lua.create_table()?,
        Value::Table(t) if t.is_readonly() => {
            return Err(bad_argument(
                "h7:Array cannot mark a read-only table; copy it first",
            ));
        }
        Value::Table(t) => t,
        other => {
            return Err(bad_argument(format!(
                "h7:Array takes a table, not a {}",
                other.type_name()
            )));
        }
    };
    mark_array(lua, &t)?;
    Ok(t)
}

/// `h7:Error(code, vars?)`: `{ code = "<plugin>/<code>", message, vars }`.
/// The message is `vars.message`, else the `[errors.<code>]` message,
/// else the code, with `{name}` filled from `vars`.
fn error(
    lua: &Lua,
    plugin: &str,
    errors: &BTreeMap<String, ErrorDoc>,
    code: &str,
    vars: Option<Table>,
) -> mlua::Result<Table> {
    let made = plugin_h7error(lua, plugin, code, vars.clone())?;
    let empty = serde_json::Map::new();
    let details = match made.details.as_deref() {
        Some(serde_json::Value::Object(map)) => map,
        _ => &empty,
    };
    let own = &made.code[plugin.len() + 1..];
    let message = match errors.get(own) {
        Some(doc) if !doc.message.is_empty() && !details.contains_key("message") => {
            fill(&doc.message, details)
        }
        _ => made.message.clone(),
    };
    let t = lua.create_table()?;
    t.raw_set("code", made.code.as_str())?;
    t.raw_set("message", message)?;
    if let Some(vars) = vars {
        t.raw_set("vars", vars)?;
    }
    if let Some(retry) = made.retry {
        t.raw_set("retry", retry)?;
    }
    if let Some(after_ms) = made.after_ms {
        t.raw_set("after_ms", after_ms)?;
    }
    let meta = lua.create_table()?;
    meta.raw_set(
        MetaMethod::ToString.name(),
        lua.create_function(|_, t: Table| {
            let code: String = t.raw_get("code")?;
            let message: String = t.raw_get("message")?;
            Ok(format!("{code}: {message}"))
        })?,
    )?;
    t.set_metatable(Some(meta))?;
    Ok(t)
}

// Private copies of the h7-lua helpers `error` needs (h7_lua::json and
// h7_lua::error), unchanged except where noted.

/// The weak-keyed set of tables marked as JSON arrays.
const ARRAYS: &str = "h7.json.arrays";

fn arrays(lua: &Lua) -> mlua::Result<Table> {
    if let Some(table) = lua.named_registry_value::<Option<Table>>(ARRAYS)? {
        return Ok(table);
    }
    let table = lua.create_table()?;
    let meta = lua.create_table()?;
    meta.raw_set("__mode", "k")?;
    table.set_metatable(Some(meta))?;
    lua.set_named_registry_value(ARRAYS, &table)?;
    Ok(table)
}

/// Marks `table` as a JSON array, so that it encodes as `[]` even empty.
fn mark_array(lua: &Lua, table: &Table) -> mlua::Result<()> {
    arrays(lua)?.raw_set(table, true)
}

/// An error value, before it becomes a Lua table.
struct H7Error {
    /// `<plugin>/<code>`.
    code: String,
    /// One plain sentence.
    message: String,
    retry: Option<bool>,
    after_ms: Option<u64>,
    details: Option<Box<serde_json::Value>>,
}

/// `h7.error(code, vars?)` for plugin `plugin`: `<plugin>/<code>`, with
/// `vars` as its details. The message is `vars.message`, or the code;
/// `{name}` in it is replaced by `vars.name`. `vars.retry` and
/// `vars.after_ms` become the error's own fields.
fn plugin_h7error(
    lua: &Lua,
    plugin: &str,
    code: &str,
    vars: Option<Table>,
) -> mlua::Result<H7Error> {
    let own = match code.split_once('/') {
        None => code,
        Some((prefix, rest)) if prefix == plugin => rest,
        Some(_) => {
            return Err(bad_argument(format!(
                "error code {code:?} belongs to another plugin; use a code of your own, such as \"not_found\""
            )));
        }
    };
    if own.is_empty()
        || !own
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
    {
        return Err(bad_argument(format!(
            "error code {code:?} must be lowercase letters, digits and _"
        )));
    }
    let full = format!("{plugin}/{own}");
    let mut error = H7Error {
        message: full.clone(),
        code: full,
        retry: None,
        after_ms: None,
        details: None,
    };
    if let Some(vars) = vars {
        // 0.5 used h7_lua::json::encode; the runtime's serde path (the
        // same one the generated bindings use) gives the same JSON here.
        let vars = Value::Table(vars);
        check_json_size(&vars)?;
        let details: serde_json::Value = lua
            .from_value(vars)
            .map_err(|e| bad_argument(format!("error vars: {e}")))?;
        if let serde_json::Value::Object(map) = &details {
            if let Some(serde_json::Value::String(message)) = map.get("message") {
                error.message = message.clone();
            }
            if let Some(serde_json::Value::Bool(retry)) = map.get("retry") {
                error.retry = Some(*retry);
            }
            if let Some(after) = map.get("after_ms").and_then(|v| v.as_f64())
                && after >= 0.0
            {
                error.after_ms = Some(after as u64);
            }
            error.message = fill(&error.message, map);
        }
        error.details = Some(Box::new(details));
    }
    Ok(error)
}

/// `template` with each `{name}` replaced by `vars.name` when that is a
/// string, number or boolean; anything else stays as written.
fn fill(template: &str, vars: &serde_json::Map<String, serde_json::Value>) -> String {
    let mut out = String::with_capacity(template.len());
    let mut rest = template;
    while let Some(open) = rest.find('{') {
        out.push_str(&rest[..open]);
        let after = &rest[open + 1..];
        let Some(close) = after.find('}') else {
            out.push_str(&rest[open..]);
            return out;
        };
        let name = &after[..close];
        match vars.get(name) {
            Some(serde_json::Value::String(s)) => out.push_str(s),
            Some(v @ (serde_json::Value::Number(_) | serde_json::Value::Bool(_))) => {
                out.push_str(&v.to_string())
            }
            _ => {
                out.push('{');
                out.push_str(name);
                out.push('}');
            }
        }
        rest = &after[close + 1..];
    }
    out.push_str(rest);
    out
}
