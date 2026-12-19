//! Versioned interfaces shared by plugins in one runtime.

use std::cell::RefCell;
use std::rc::{Rc, Weak};

use mlua::{Lua, MultiValue, Result, Table, Value};
use semver::{Version, VersionReq};

use crate::error::{Code, H7Error, bad_argument, throw};
use crate::{PluginId, Registry, env, json, task};

pub(super) struct Export {
    pub owner: Rc<PluginId>,
    /// The file that can still fail to load, empty outside a load.
    pub script: String,
    interface: String,
    version: Version,
    api: Rc<Table>,
}

fn string(value: Value, what: &str) -> Result<String> {
    if let Value::String(s) = value
        && let Ok(text) = s.to_str()
    {
        return Ok(text.to_string());
    }
    Err(bad_argument(format!("{what} must be a UTF-8 string")))
}

fn interface_name(value: Value) -> Result<String> {
    let name = string(value, "interface name")?;
    if !h7_manifest::interface_name(&name) {
        return Err(bad_argument(format!(
            "{name:?} is not an interface name such as git.status"
        )));
    }
    Ok(name)
}

/// Only a plugin's own code can publish under its name.
fn check(r: &Registry, owner: &PluginId, interface: &str, version: &Version) -> Result<()> {
    if r.acting.as_deref() != Some(owner) {
        return Err(bad_argument("call h7.provide from the plugin's own code"));
    }
    if let Some((manifest, _)) = r.settings.plugins.get(&owner.name)
        && manifest.schema >= 2
        && manifest
            .exports
            .as_ref()
            .and_then(|e| e.provides.get(interface))
            != Some(version)
    {
        return Err(bad_argument(format!(
            "{} must declare {interface} version {version} in [exports] provides",
            owner.name
        )));
    }
    Ok(())
}

/// Publish one version, leaving other versions and providers in place.
pub(super) fn provide(
    lua: &Lua,
    registry: &Rc<RefCell<Registry>>,
    owner: &Rc<PluginId>,
    (name, version, api): (Value, Value, Value),
) -> Result<()> {
    let interface = interface_name(name)?;
    let version = Version::parse(&string(version, "version")?).map_err(bad_argument)?;
    let Value::Table(api) = api else {
        return Err(bad_argument("h7.provide takes an API table"));
    };
    if registry.borrow().library(owner) {
        return Ok(());
    }
    check(&registry.borrow(), owner, &interface, &version)?;
    let api = snapshot(lua, &api)?;
    let mut r = registry.borrow_mut();
    let script = r.loading.clone();
    r.exports
        .retain(|e| e.owner != *owner || e.interface != interface || e.version != version);
    r.exports.push(Export {
        owner: Rc::clone(owner),
        script,
        interface,
        version,
        api,
    });
    Ok(())
}

/// Keep one frozen copy. Only the registry holds a strong reference to it.
fn snapshot(lua: &Lua, api: &Table) -> Result<Rc<Table>> {
    let snapshot = Rc::new(lua.create_table()?);
    let live = Rc::downgrade(&snapshot);
    for pair in api.pairs::<Value, Value>() {
        let (key, value) = pair?;
        let key = string(key, "API key")?;
        snapshot.raw_set(key, copy_value(lua, value, &live)?)?;
    }
    snapshot.set_readonly(true);
    Ok(snapshot)
}

/// Pick the highest matching version, then the first plugin alphabetically.
pub(super) fn lookup(
    lua: &Lua,
    r: &Registry,
    (name, range): (Value, Value),
) -> Result<(Value, Value)> {
    let name = interface_name(name)?;
    let range = match range {
        Value::Nil => None,
        v => Some(VersionReq::parse(&string(v, "range")?).map_err(bad_argument)?),
    };
    let mut providers = r.exports.iter().filter(|e| e.interface == name).peekable();
    if providers.peek().is_none() {
        let error = H7Error::new(
            Code::ExportMissing,
            format!("no loaded plugin provides {name}"),
        );
        return task::failure(lua, &error);
    }
    let best = providers
        .filter(|e| range.as_ref().is_none_or(|req| req.matches(&e.version)))
        .max_by(|a, b| {
            a.version
                .cmp_precedence(&b.version)
                .then_with(|| b.owner.name.cmp(&a.owner.name))
        });
    match best {
        Some(e) => Ok((Value::Table(e.api.as_ref().clone()), Value::Nil)),
        None => {
            let error = H7Error::new(
                Code::ExportVersion,
                format!("no version of {name} matches the requested range"),
            );
            task::failure(lua, &error)
        }
    }
}

fn copy_values(lua: &Lua, values: MultiValue, live: &Weak<Table>) -> Result<MultiValue> {
    values
        .into_iter()
        .map(|v| copy_value(lua, v, live))
        .collect()
}

/// Call directly so the acting plugin stays the caller. Callbacks and
/// returned functions cross the same boundary as the API's functions.
fn copy_value(lua: &Lua, value: Value, live: &Weak<Table>) -> Result<Value> {
    match value {
        // A missing argument or result stays distinct from h7.null.
        Value::Nil => Ok(Value::Nil),
        Value::Function(f) => {
            let live = live.clone();
            let wrapped = lua.create_function(move |lua, args: MultiValue| {
                // A cached function stops working when its export goes away.
                if live.upgrade().is_none() {
                    return Err(throw(
                        Code::ExportMissing,
                        "this export is no longer available",
                    ));
                }
                let args = copy_values(lua, args, &live)?;
                let results = f.call::<MultiValue>(args)?;
                copy_values(lua, results, &live)
            })?;
            Ok(Value::Function(wrapped))
        }
        data => {
            let copy = json::copy(lua, &data).map_err(bad_argument)?;
            env::freeze_deep(&copy);
            Ok(copy)
        }
    }
}
