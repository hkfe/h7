//! The language helpers on a plugin's `h7` (server/plugins/runtime/types/Global.d.luau):
//! `h7.Self`, `h7.null`, `h7:Array`, and `h7:Error` and `h7:Is` (made by
//! `h7_plugins_runtime::errors`). Ported from 0.5's
//! `plugins_v2/language.rs`; the `h7_lua` helper it used is a private
//! copy below, so the host never depends on `h7-lua`.

use std::collections::BTreeMap;
use std::sync::Arc;

use h7_plugins_runtime::error::bad_argument;
use h7_plugins_runtime::errors::Setup;
use h7_plugins_runtime::glue::colon;
use h7_plugins_runtime::rt::Language;
use mlua::{Lua, LuaSerdeExt, Table, Value};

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
/// `errors` are its `[errors]`, which `h7:Error` fills and classifies;
/// other plugins' codes come from the code layer ([`crate::codes`]).
pub fn language(me: SelfInfo, errors: BTreeMap<String, ErrorDoc>) -> Language {
    let errors = Arc::new(errors);
    Arc::new(move |lua: &Lua, h7: &Table| {
        h7.raw_set("Self", self_table(lua, &me)?)?;
        h7.raw_set("null", lua.null())?;
        h7.raw_set("Array", lua.create_function(array)?)?;
        let setup = Setup {
            plugin: me.name.clone(),
            version: me.version.clone(),
            own: Arc::clone(&errors),
            lookup: Some(crate::codes::lookup()),
            successor: Some(crate::codes::successors()),
        };
        h7_plugins_runtime::errors::install(lua, h7, setup)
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

// A private copy of the h7-lua JSON array helper `h7:Array` needs
// (h7_lua::json).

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
