//! Versioned interfaces shared by plugins in one runtime.

use std::cell::RefCell;
use std::rc::{Rc, Weak};

use mlua::{Function, Lua, MultiValue, Result, Table, Value};
use semver::{Version, VersionReq};

use crate::error::{Code, H7Error, bad_argument, throw};
use crate::{PluginId, Registry, env, error, json, task};

pub(super) struct Export {
    pub owner: Rc<PluginId>,
    /// The file that can still fail to load, empty once committed.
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
    let r = registry.borrow();
    if r.library(owner) || r.failed.contains(&owner.name) || r.off.contains(owner.as_ref()) {
        return Ok(());
    }
    check(&r, owner, &interface, &version)?;
    let script = r.loading.clone();
    drop(r);
    let api = snapshot(lua, &api)?;
    let export = Export {
        owner: Rc::clone(owner),
        script,
        interface,
        version,
        api,
    };
    publish(&mut registry.borrow_mut().exports, export);
    Ok(())
}

/// Until the file succeeds, keep the previous API alive in case it fails.
/// A second write by the same file supersedes its first one immediately.
fn publish(exports: &mut Vec<Export>, export: Export) {
    exports.retain(|e| {
        e.owner != export.owner
            || e.interface != export.interface
            || e.version != export.version
            || (!export.script.is_empty() && e.script != export.script)
    });
    exports.push(export);
}

pub(super) fn commit(r: &mut Registry, file: &str) {
    let loaded: Vec<_> = r.exports.extract_if(.., |e| e.script == file).collect();
    for mut export in loaded {
        export.script.clear();
        publish(&mut r.exports, export);
    }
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
    // A submodule can finish before its plugin's entry file even starts.
    // The entry appears in modules only once it has left the stack successfully.
    // Only the owner sees provisional writes (max_by takes the last equal one).
    let mut providers = r
        .exports
        .iter()
        .filter(|e| {
            e.interface == name
                && (r.acting.as_ref() == Some(&e.owner)
                    || (e.script.is_empty() && r.modules.contains_key(&e.owner.name)))
        })
        .peekable();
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

/// JSON has already ruled out cycles and bounded the depth. Restore only
/// H7's shared error metatable, including on errors nested in other data.
fn freeze_copy(lua: &Lua, source: &Table, copy: &Table) -> Result<()> {
    if let Some(meta) = source.metatable()
        && meta == error::meta(lua)?
    {
        copy.set_metatable(Some(meta))?;
    }
    for pair in copy.pairs::<Value, Value>() {
        if let (key, Value::Table(child)) = pair? {
            match source.raw_get::<Option<Table>>(key)? {
                Some(original) => freeze_copy(lua, &original, &child)?,
                // A weak value may already have been collected.
                None => env::freeze_deep(&Value::Table(child)),
            }
        }
    }
    copy.set_readonly(true);
    Ok(())
}

/// Raise a failed pcall's value in Luau. Letting it unwind through mlua
/// would turn a thrown error table into a string with a traceback.
fn wrapper(lua: &Lua) -> Result<Function> {
    const WRAPPER: &str = "h7.exports.wrapper";
    if let Some(wrap) = lua.named_registry_value::<Option<Function>>(WRAPPER)? {
        return Ok(wrap);
    }
    let wrap: Function = lua
        .load(
            r#"local function finish(ok, ...)
  if not ok then error((...), 0) end
  return ...
end
return function(invoke)
  return function(...) return finish(invoke(...)) end
end"#,
        )
        .set_name("=h7.provide")
        .eval()?;
    lua.set_named_registry_value(WRAPPER, &wrap)?;
    Ok(wrap)
}

/// Call directly so the acting plugin stays the caller. Callbacks and
/// returned functions cross the same boundary as the API's functions.
fn copy_value(lua: &Lua, value: Value, live: &Weak<Table>) -> Result<Value> {
    match value {
        // A missing argument or result stays distinct from h7.null.
        Value::Nil => Ok(Value::Nil),
        Value::Function(f) => {
            let live = live.clone();
            let pcall: Function = lua.globals().get("pcall")?;
            let invoke = lua.create_function(move |lua, args: MultiValue| {
                // A cached function stops working when its export goes away.
                if live.upgrade().is_none() {
                    return Err(throw(
                        Code::ExportMissing,
                        "this export is no longer available",
                    ));
                }
                let args = copy_values(lua, args, &live)?;
                let (ok, results): (bool, MultiValue) = pcall.call((&f, args))?;
                // Rust errors (such as h7/not_async) are not JSON data.
                if !ok && matches!(results.front(), Some(Value::Error(_) | Value::String(_))) {
                    return Ok((false, results));
                }
                Ok((ok, copy_values(lua, results, &live)?))
            })?;
            Ok(Value::Function(wrapper(lua)?.call(invoke)?))
        }
        data => {
            let copy = json::copy(lua, &data).map_err(bad_argument)?;
            if let (Value::Table(source), Value::Table(dest)) = (&data, &copy) {
                freeze_copy(lua, source, dest)?;
            }
            Ok(copy)
        }
    }
}
