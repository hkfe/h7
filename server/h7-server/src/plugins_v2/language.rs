//! The language helpers on a v2 plugin's `h7` (apis/_shared/Global.d.luau):
//! `h7.Self`, `h7.null`, `h7:Array` and `h7:Error`. They sit next to the
//! JSON codec they belong to (`h7_lua::json`), so a table `h7:Array`
//! marked encodes as `[]` wherever H7 turns Lua into JSON (Net's body).

use std::collections::BTreeMap;
use std::sync::Arc;

use h7_api::Grant;
use h7_api::error::bad_argument;
use h7_api::glue::colon;
use h7_api::rt::Language;
use h7_manifest::{ErrorDoc, Manifest};
use mlua::{Lua, MetaMethod, Table, Value};

/// What `h7.Self` says about the plugin.
#[derive(Debug, Clone)]
pub(super) struct SelfInfo {
    pub name: String,
    pub version: String,
    /// `official`, `verified`, `community` or `unverified`.
    pub tier: &'static str,
    pub dev: bool,
    /// By manifest key, the version this H7 provides.
    pub services: Vec<(&'static str, String)>,
}

impl SelfInfo {
    pub fn of(manifest: &Manifest, grant: &Grant, official: bool) -> SelfInfo {
        SelfInfo {
            name: manifest.name.clone(),
            version: manifest.version.to_string(),
            tier: if official { "official" } else { "unverified" },
            dev: false,
            services: grant.versions(),
        }
    }
}

/// The helpers for one plugin, as [`h7_api::rt::VmConfig::with_language`]
/// takes them. `errors` are its `[errors]`, whose messages `h7:Error`
/// fills.
pub(super) fn language(me: SelfInfo, errors: BTreeMap<String, ErrorDoc>) -> Language {
    let errors = Arc::new(errors);
    Arc::new(move |lua: &Lua, h7: &Table| {
        h7.raw_set("Self", self_table(lua, &me)?)?;
        h7.raw_set("null", h7_lua::json::null(lua))?;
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
    h7_lua::json::mark_array(lua, &t)?;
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
    let made = h7_lua::error::plugin_h7error(lua, plugin, code, vars.clone())?;
    let empty = serde_json::Map::new();
    let details = match &made.details {
        Some(serde_json::Value::Object(map)) => map,
        _ => &empty,
    };
    let own = &made.code[plugin.len() + 1..];
    let message = match errors.get(own) {
        Some(doc) if !doc.message.is_empty() && !details.contains_key("message") => {
            h7_lua::error::fill(&doc.message, details)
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
