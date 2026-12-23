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

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Weak};

use h7_api::{Grant, ServiceRegistry};
use h7_api::rt::{Entry, Exports, Fault, VmHandle};
use h7_manifest::Manifest;
use mlua::{AnyUserData, Function, Lua, ObjectLike, Table, Value};
use semver::VersionReq;

use super::Inner;
use crate::services::tasks;

/// The table [`Exports::link`] returned, in the VM's registry.
const LINKED: &str = "h7.v2.plugins";
/// The plugin's optional dependencies, in the VM's registry.
const OPTIONAL: &str = "h7.v2.optional";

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
    registry.insert_with("Plugins", move |lua, grant| table(lua, &me, &grant));
}

/// The `Plugins` a plugin gets: Export as linked, Get, which gives `nil`
/// for an optional dependency no plugin provides, and the manage writes
/// ([`super::manage`]).
fn table(lua: &Lua, me: &Weak<Inner>, grant: &Grant) -> mlua::Result<Table> {
    let linked: Option<Table> = lua.named_registry_value(LINKED)?;
    let linked = linked.ok_or_else(|| mlua::Error::runtime("Plugins is not linked"))?;
    let optional: Vec<String> = lua.named_registry_value(OPTIONAL)?;
    let get: mlua::Function = linked.raw_get("Get")?;
    let wrap: Function = lua
        .load(WRAP)
        .set_name("=Plugins")
        .call(lua.create_function(|lua, future: AnyUserData| bridge(lua, future))?)?;
    let plugins = lua.create_table()?;
    super::manage::add_manage(lua, &plugins, me, grant)?;
    let me = me.clone();
    plugins.raw_set("Export", linked.raw_get::<Value>("Export")?)?;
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
    plugins.set_readonly(true);
    Ok(plugins)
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
