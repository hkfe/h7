//! `Plugins:Export` and `Plugins:Get` between v2 plugins (spec 8.1), on
//! [`h7_api::rt::Exports`]: each VM is linked before its source runs.
//!
//! A plugin's dependencies load before it does: a lazy one is loaded for
//! it, and eager plugins load in dependency order. So `Plugins:Get` at
//! load finds its providers. An optional dependency that is not
//! installed, or exports nothing, is `nil`; a required one throws
//! `h7/dep_missing`.
//!
//! An exported function's Future is handed over as a Tasks Future, so a
//! task (Tasks:Spawn, a timer, a Then) can Await it.
//!
//! `Plugins:Log` (the `manage` scope) reads every plugin's log from the
//! runtime's Log host: what plugins wrote with Log, their problems, and
//! the faults the runtime saw. It is a read value: the runtime polls it
//! when a line is written.
//!
//! `Plugins.All` (the `manage` scope) is a read value too: every plugin
//! the runtime runs and each schema 3 folder it does not, with its state,
//! asked again at each poll.
//!
//! The members of the `manage` half that neither Log, All nor
//! [`super::manage`] wires (`Registry`, `Detail`, `SettingsOf`,
//! `SaveSettings`, `KeysOf`, `Rebind`, `Grants` and `Revoke`) are not
//! wired to the runtime in this H7: each throws `h7/scope_denied` without
//! the scope (or for a plugin that is not official), and `h7/unavailable`
//! otherwise.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Weak};

use h7_api::error::{SCOPE_DENIED, UNAVAILABLE, thrown};
use h7_api::rt::{Entry, Exports, Fault, VmHandle};
use h7_api::{Grant, ServiceRegistry};
use h7_manifest::Manifest;
use h7_protocol::Level;
use mlua::{AnyUserData, Function, Lua, LuaSerdeExt, ObjectLike, Table, Value};
use semver::VersionReq;

use super::Inner;
use crate::services::api::bad_argument;
use crate::services::log::LogService;
use crate::services::plugins::exports::info_value;
use crate::services::{tasks, value};

/// Lines `Plugins:Log` gives when the query names no limit, and the most
/// it gives.
const LOG_LIMIT: usize = 200;
const LOG_LIMIT_MAX: usize = 500;

/// The table [`Exports::link`] returned, in the VM's registry.
const LINKED: &str = "h7.v2.plugins";
/// The plugin's optional dependencies, in the VM's registry.
const OPTIONAL: &str = "h7.v2.optional";
/// The members of Plugins that need the `manage` scope
/// (`apis/plugins/Plugins.d.luau`) and are not wired yet: Log, All and
/// [`super::manage`]'s are.
pub(super) const MANAGE_MEMBERS: &[&str] = &[
    "Registry",
    "Detail",
    "SettingsOf",
    "SaveSettings",
    "KeysOf",
    "Rebind",
    "Grants",
    "Revoke",
];

/// Links the VM `vm` of the plugin `manifest` describes, as one load
/// entry: run it before the plugin's source.
pub(super) fn link(
    exports: &Arc<Exports>,
    vm: &VmHandle,
    manifest: &Manifest,
) -> Receiver<Result<(), Fault>> {
    let version = (manifest.exports.as_ref()).and_then(|e| e.version.clone());
    let deps: HashMap<String, VersionReq> = (manifest.dependencies.iter())
        .map(|(name, dep)| (name.clone(), dep.req.clone()))
        .collect();
    let optional: Vec<String> = (manifest.dependencies.iter())
        .filter(|(_, dep)| dep.optional)
        .map(|(name, _)| name.clone())
        .collect();
    let (exports, me) = (Arc::clone(exports), vm.clone());
    vm.run_as(Entry::Load, "link", move |lua| {
        let plugins = exports.link(lua, me, version, deps)?;
        lua.set_named_registry_value(LINKED, plugins)?;
        lua.set_named_registry_value(OPTIONAL, optional)?;
        Ok(())
    })
}

/// Adds `Plugins` to `registry`.
pub(super) fn install(registry: &mut ServiceRegistry, me: &Weak<Inner>) {
    let me = me.clone();
    registry.insert_with("Plugins", move |lua, grant| table(lua, &me, grant));
}

/// Why the plugin of `grant` may not use manage member `member`: it
/// lacks the scope, or is not official. `None`: it may.
fn refused(grant: &Grant, member: &str, official: bool) -> Option<mlua::Error> {
    if let Err(denied) = grant.require("Plugins", "manage") {
        return Some(denied);
    }
    if !official {
        return Some(thrown(
            SCOPE_DENIED,
            format!("Plugins.{member} needs the manage scope, which only official plugins hold"),
        ));
    }
    None
}

/// What a manage member does in this H7: refuses a plugin without the
/// scope, and says it is not available to one with it.
fn manage_member(grant: &Grant, member: &str) -> mlua::Error {
    let official = grant.tier() == h7_api::registry::Tier::Official;
    if let Some(denied) = refused(grant, member, official) {
        return denied;
    }
    thrown(
        UNAVAILABLE,
        format!("Plugins.{member} is not available in this H7 yet"),
    )
}

/// The `Plugins` a plugin gets: Export as linked, Get, which gives `nil`
/// for an optional dependency no plugin provides, Log, All, and the
/// other manage methods ([`super::manage`]). Calling a manage member none
/// of those wires throws (see [`manage_member`]).
fn table(lua: &Lua, me: &Weak<Inner>, grant: Arc<Grant>) -> mlua::Result<Table> {
    let linked: Option<Table> = lua.named_registry_value(LINKED)?;
    let linked = linked.ok_or_else(|| mlua::Error::runtime("Plugins is not linked"))?;
    let optional: Vec<String> = lua.named_registry_value(OPTIONAL)?;
    let get: mlua::Function = linked.raw_get("Get")?;
    let wrap: Function = lua
        .load(WRAP)
        .set_name("=Plugins")
        .call(lua.create_function(|lua, future: AnyUserData| bridge(lua, future))?)?;
    let log = me.upgrade().map(|inner| Arc::clone(&inner.log));
    let plugins = lua.create_table()?;
    super::manage::add_manage(lua, &plugins, me, &grant)?;
    let all = all_member(me.clone(), Arc::clone(&grant));
    let me = me.clone();
    plugins.raw_set("Export", linked.raw_get::<Value>("Export")?)?;
    let log_grant = Arc::clone(&grant);
    plugins.raw_set(
        "Log",
        lua.create_function(move |lua, (_this, query): (Value, Value)| {
            log_grant.require("Plugins", "manage")?;
            let query = LogQuery::read(query)?;
            let log = log
                .clone()
                .ok_or_else(|| mlua::Error::runtime("H7 is stopping"))?;
            log.watch();
            let get = lua.create_function(move |lua, ()| entries(lua, &log, &query))?;
            value::read_value(lua, get)
        })?,
    )?;
    plugins.raw_set(
        "Get",
        lua.create_function(move |_, (this, name): (Value, String)| {
            let provided = |inner: Arc<Inner>| {
                let any = HashMap::from([(name.clone(), VersionReq::STAR)]);
                inner.exports.check(&any).is_ok()
            };
            if optional.contains(&name) && !me.upgrade().is_some_and(provided) {
                return Ok(Value::Nil);
            }
            match get.call::<Value>((this, name))? {
                Value::Table(api) => Ok(Value::Table(wrap.call::<Table>(api)?)),
                other => Ok(other),
            }
        })?,
    )?;
    let index = lua.create_function(move |lua, (_, key): (Value, Value)| {
        let Value::String(key) = key else {
            return Ok(Value::Nil);
        };
        let key = key.to_str()?.to_string();
        if key == "All" {
            return all(lua);
        }
        if !MANAGE_MEMBERS.contains(&key.as_str()) {
            return Ok(Value::Nil);
        }
        let grant = Arc::clone(&grant);
        let method = lua.create_function(move |_, _: mlua::MultiValue| -> mlua::Result<()> {
            Err(manage_member(&grant, &key))
        })?;
        Ok(Value::Function(method))
    })?;
    let meta = lua.create_table()?;
    meta.raw_set("__index", index)?;
    meta.raw_set("__metatable", false)?;
    plugins.set_metatable(Some(meta))?;
    plugins.set_readonly(true);
    Ok(plugins)
}

/// `Plugins.All` for the plugin of `grant`: one read value per VM, made on
/// the first read; or the error a plugin without the scope (or one that
/// is not official) gets.
fn all_member(me: Weak<Inner>, grant: Arc<Grant>) -> impl Fn(&Lua) -> mlua::Result<Value> {
    let made: Rc<RefCell<Option<Value>>> = Rc::default();
    move |lua| {
        let official = me
            .upgrade()
            .is_some_and(|inner| inner.extra.official(&grant));
        if let Some(denied) = refused(&grant, "All", official) {
            return Err(denied);
        }
        if let Some(value) = made.borrow().clone() {
            return Ok(value);
        }
        let me = me.clone();
        let get = lua.create_function(move |lua, ()| {
            let list = lua.create_table()?;
            for info in me
                .upgrade()
                .map(|inner| inner.plugin_infos())
                .unwrap_or_default()
            {
                list.raw_push(info_value(lua, info)?)?;
            }
            Ok(list)
        })?;
        let value = value::read_value(lua, get)?;
        *made.borrow_mut() = Some(value.clone());
        Ok(value)
    }
}

/// A `LogQuery`: which lines `Plugins:Log` gives.
struct LogQuery {
    plugin: Option<String>,
    level: Option<Level>,
    limit: usize,
}

impl LogQuery {
    fn read(query: Value) -> mlua::Result<LogQuery> {
        let table = match query {
            Value::Nil => None,
            Value::Table(table) => Some(table),
            other => {
                return Err(bad_argument(format!(
                    "Plugins:Log takes a LogQuery table, not a {}",
                    other.type_name()
                )));
            }
        };
        let field = |name: &str| match &table {
            Some(t) => t.raw_get::<Value>(name),
            None => Ok(Value::Nil),
        };
        let plugin = match field("Plugin")? {
            Value::Nil => None,
            Value::String(s) => Some(s.to_string_lossy()),
            other => {
                return Err(bad_argument(format!(
                    "LogQuery.Plugin is a string, not a {}",
                    other.type_name()
                )));
            }
        };
        let level = match field("Level")? {
            Value::Nil => None,
            Value::String(s) => Some(match s.to_string_lossy().as_str() {
                "info" => Level::Info,
                "warn" => Level::Warn,
                "error" => Level::Error,
                other => {
                    return Err(bad_argument(format!(
                        "LogQuery.Level is \"info\", \"warn\" or \"error\", not {other:?}"
                    )));
                }
            }),
            other => {
                return Err(bad_argument(format!(
                    "LogQuery.Level is a string, not a {}",
                    other.type_name()
                )));
            }
        };
        let limit = match field("Limit")? {
            Value::Nil => LOG_LIMIT,
            Value::Integer(n) => usize::try_from(n.max(0)).unwrap_or(0),
            Value::Number(n) if n.is_finite() => n.max(0.0) as usize,
            other => {
                return Err(bad_argument(format!(
                    "LogQuery.Limit is a number, not a {}",
                    other.type_name()
                )));
            }
        };
        Ok(LogQuery {
            plugin,
            level,
            limit: limit.min(LOG_LIMIT_MAX),
        })
    }
}

/// The `LogEntry` list `query` gives now, newest first.
fn entries(lua: &Lua, log: &LogService, query: &LogQuery) -> mlua::Result<Table> {
    let lines = log.query(query.plugin.as_deref(), query.level, query.limit);
    let out = lua.create_table_with_capacity(lines.len(), 0)?;
    for (plugin, seq, line) in lines {
        let entry = lua.create_table()?;
        entry.raw_set("AtMs", line.at_ms)?;
        entry.raw_set("Seq", seq)?;
        let level = match line.level {
            Level::Info => "info",
            Level::Warn => "warn",
            Level::Error => "error",
        };
        entry.raw_set("Level", level)?;
        entry.raw_set("Plugin", plugin)?;
        entry.raw_set("Text", line.message)?;
        // Fields are kept as JSON, cut short: a cut one is left out.
        let fields = (line.fields.as_deref())
            .and_then(|f| serde_json::from_str::<serde_json::Value>(f).ok())
            .filter(serde_json::Value::is_object);
        if let Some(fields) = fields {
            entry.raw_set("Fields", lua.to_value(&fields)?)?;
        }
        out.raw_push(entry)?;
    }
    Ok(out)
}

/// A provider's exports as a consumer reads them: each function returns
/// a Tasks Future.
const WRAP: &str = r#"
local bridge = ...
return function(api)
    local functions = {}
    return setmetatable({}, {
        __index = function(_, key)
            local value = api[key]
            if type(value) ~= "function" then
                return value
            end
            local f = functions[key]
            if not f then
                f = function(...)
                    return bridge(value(...))
                end
                functions[key] = f
            end
            return f
        end,
        __newindex = function()
            error("a plugin's exports are read-only", 2)
        end,
        __metatable = false,
    })
end
"#;

/// The Tasks Future that settles as the export call's `future` does.
fn bridge(lua: &Lua, future: AnyUserData) -> mlua::Result<Value> {
    let (handle, promise) = tasks::promise(lua)?;
    let promise = Rc::new(RefCell::new(Some(promise)));
    let settle = lua.create_function(move |lua, (value, error): (Value, Value)| {
        let Some(promise) = promise.borrow_mut().take() else {
            return Ok(());
        };
        match error {
            Value::Table(error) => {
                let code: String = error.raw_get("code").unwrap_or_default();
                let message: String = error.raw_get("message").unwrap_or_default();
                promise.fail(lua, &code, &message)
            }
            _ => {
                promise.resolve(lua, value);
                Ok(())
            }
        }
    })?;
    future.call_method::<Value>("Then", settle)?;
    Ok(handle)
}

/// `eager`, each plugin after the dependencies among them that it names
/// (`deps`), else in the order given. A cycle is broken where it is met.
pub(super) fn ordered(eager: Vec<String>, deps: impl Fn(&str) -> Vec<String>) -> Vec<String> {
    fn visit(
        name: &str,
        eager: &[String],
        deps: &dyn Fn(&str) -> Vec<String>,
        seen: &mut Vec<String>,
        out: &mut Vec<String>,
    ) {
        if seen.iter().any(|s| s == name) {
            return;
        }
        seen.push(name.to_string());
        for dep in deps(name) {
            if eager.contains(&dep) {
                visit(&dep, eager, deps, seen, out);
            }
        }
        out.push(name.to_string());
    }
    let (mut seen, mut out) = (Vec::new(), Vec::new());
    for name in &eager {
        visit(name, &eager, &deps, &mut seen, &mut out);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn eager_plugins_load_after_their_dependencies() {
        let deps = |name: &str| match name {
            "agents" => vec!["groups".to_string(), "absent".to_string()],
            "a" => vec!["b".to_string()],
            "b" => vec!["a".to_string()],
            _ => vec![],
        };
        let eager = ["agents", "a", "b", "groups"].map(str::to_string).to_vec();
        assert_eq!(ordered(eager, deps), ["groups", "agents", "b", "a"]);
    }
}
