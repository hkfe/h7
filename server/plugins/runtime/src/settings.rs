//! `Settings`: the plugin's own settings, a local table (no `[services]`
//! entry). The host decodes the values (the manifest's defaults under the
//! saved `settings.toml`) into one [`CoreValue`] per declared key; each
//! getter hands back the VM's read-only proxy of it, so `:Get()` is always
//! the current value and its `Changed` fires when the host changes it.
//! The host then calls [`changed`], which fires `Settings.Changed` once
//! per key.
//!
//! The 0.5 getters keep their names and shapes (apis/settings): `Bool`,
//! `Number`, `String`, `List` and their `Maybe` forms, `For` and
//! `Changed`. A plugin cannot set a value.
//!
//! `For(folder)` gives the same getters over the values the folder's repo
//! sets and the person accepted (plugin API v3 spec 11): the host's
//! [`ViewFn`] finds them. `For(thread)`, with a thread's address, gives
//! them over the values the thread sets for itself, then its folder's.
//! `Get(key, thread?)` reads one setting of any kind, in a thread when one
//! is named. `Changed` fires with the key, the layer that changed it
//! (`global`, `folder` or `thread`) and the thread whose view changed.

use std::collections::BTreeMap;
use std::sync::Arc;

use mlua::{Lua, Table, Value};

use crate::bridge::LocalFn;
use crate::error::bad_argument;
use crate::glue::receiver;
use crate::rt::Signal;
use crate::rt::reactive::{self, CoreValue};

/// The name of the VM's `Settings.Changed` signal.
pub const CHANGED: &str = "Settings.Changed";

/// The getter that reads a setting: what its manifest `type` holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Getter {
    /// bool.
    Bool,
    /// int and float.
    Number,
    /// string, enum, path and model.
    String,
    /// list (each item as its text).
    List,
}

impl Getter {
    pub fn name(self) -> &'static str {
        match self {
            Getter::Bool => "Bool",
            Getter::Number => "Number",
            Getter::String => "String",
            Getter::List => "List",
        }
    }
}

/// One declared setting: its getter and its value, JSON `null` while
/// unset (an optional setting with no default, or a secret).
#[derive(Clone)]
pub struct Declared {
    pub getter: Getter,
    pub value: CoreValue,
}

/// A plugin's declared settings, by key.
pub type Values = Arc<BTreeMap<String, Declared>>;

/// The values the plugin reads in a folder (an absolute path) or a thread
/// (its `h7://` address): `None` when no layer applies there, so the plain
/// values hold.
pub type ViewFn = Arc<dyn Fn(&str) -> Option<Values> + Send + Sync>;

const GETTERS: [(&str, Getter, bool); 8] = [
    ("Bool", Getter::Bool, false),
    ("MaybeBool", Getter::Bool, true),
    ("Number", Getter::Number, false),
    ("MaybeNumber", Getter::Number, true),
    ("String", Getter::String, false),
    ("MaybeString", Getter::String, true),
    ("List", Getter::List, false),
    ("MaybeList", Getter::List, true),
];

/// The `Settings` local table over `values`; `place` finds the values
/// of a folder or a thread for `For` and `Get`.
pub fn local(values: Values, place: ViewFn) -> LocalFn {
    Arc::new(move |lua: &Lua, _generated: Option<Table>| {
        let table = lua.create_table()?;
        getters(lua, &table, "Settings", &values)?;
        // With no folder or thread, one no layer applies to, or a 0.5
        // argument that is not a string (a Session), `For` gives the plain
        // settings.
        let plain = view_of(lua, &values)?;
        let handle = table.to_pointer() as usize;
        let find = Arc::clone(&place);
        table.raw_set(
            "For",
            lua.create_function(move |lua, (this, at): (Value, Value)| {
                receiver(&this, handle, "Settings", "For")?;
                let Value::String(at) = at else {
                    return Ok(plain.clone());
                };
                let at = at.to_str()?.to_string();
                match find(&at) {
                    Some(values) => view_of(lua, &values),
                    None => Ok(plain.clone()),
                }
            })?,
        )?;
        let (find, plain) = (Arc::clone(&place), Arc::clone(&values));
        table.raw_set(
            "Get",
            lua.create_function(move |lua, (this, key, thread): (Value, Value, Value)| {
                receiver(&this, handle, "Settings", "Get")?;
                let values = match thread {
                    Value::Nil => Arc::clone(&plain),
                    Value::String(t) => {
                        let t = t.to_str()?.to_string();
                        if !t.starts_with("h7://") {
                            return Err(bad_argument(format!(
                                "Settings:Get takes a thread's address, not {t:?}"
                            )));
                        }
                        find(&t).unwrap_or_else(|| Arc::clone(&plain))
                    }
                    _ => {
                        return Err(bad_argument(
                            "Settings:Get takes a thread's address as its second argument",
                        ));
                    }
                };
                get(lua, &values, "Settings", key)
            })?,
        )?;
        table.raw_set("Changed", Signal::named(lua, CHANGED)?)?;
        table.set_readonly(true);
        Ok(table)
    })
}

/// A read-only `SettingsView` over `values`.
fn view_of(lua: &Lua, values: &Values) -> mlua::Result<Table> {
    let view = lua.create_table()?;
    getters(lua, &view, "SettingsView", values)?;
    let handle = view.to_pointer() as usize;
    let mine = Arc::clone(values);
    view.raw_set(
        "Get",
        lua.create_function(move |lua, (this, key): (Value, Value)| {
            receiver(&this, handle, "SettingsView", "Get")?;
            get(lua, &mine, "SettingsView", key)
        })?,
    )?;
    view.set_readonly(true);
    Ok(view)
}

/// The live value of the declared setting `key`, of any kind: nil while
/// unset.
fn get(lua: &Lua, values: &Values, service: &str, key: Value) -> mlua::Result<Value> {
    let Value::String(key) = key else {
        return Err(bad_argument(format!("{service}:Get takes a setting's key")));
    };
    let key = key.to_str()?.to_string();
    let Some(d) = values.get(&key) else {
        return Err(bad_argument(format!(
            "{key} is not a setting of this plugin: declare it under [settings.{key}] in plugin.toml"
        )));
    };
    reactive::proxy(lua, &d.value).map(Value::UserData)
}

fn getters(lua: &Lua, table: &Table, service: &'static str, values: &Values) -> mlua::Result<()> {
    let handle = table.to_pointer() as usize;
    for (method, getter, maybe) in GETTERS {
        let values = Arc::clone(values);
        table.raw_set(
            method,
            lua.create_function(move |lua, (this, key): (Value, Value)| {
                receiver(&this, handle, service, method)?;
                let Value::String(key) = key else {
                    return Err(bad_argument(format!(
                        "{service}:{method} takes a setting's key"
                    )));
                };
                let key = key.to_str()?.to_string();
                let d = read(&values, &key, getter, maybe)?;
                reactive::proxy(lua, &d.value).map(Value::UserData)
            })?,
        )?;
    }
    Ok(())
}

/// The declared setting `key`, if `getter` (a `Maybe` one when `maybe`)
/// may read it now.
fn read<'a>(
    values: &'a Values,
    key: &str,
    getter: Getter,
    maybe: bool,
) -> mlua::Result<&'a Declared> {
    let Some(d) = values.get(key) else {
        return Err(bad_argument(format!(
            "{key} is not a setting of this plugin: declare it under [settings.{key}] in plugin.toml"
        )));
    };
    if d.getter != getter {
        let want = d.getter.name();
        return Err(bad_argument(format!(
            "{key} is a {} setting: read it with Settings:{want} or Settings:Maybe{want}",
            want.to_lowercase()
        )));
    }
    if !maybe && d.value.get().is_null() {
        return Err(bad_argument(format!(
            "{key} has no value: read it with Settings:Maybe{}",
            getter.name()
        )));
    }
    Ok(d)
}

/// Fires `Settings.Changed` with each of `keys`, the layer that changed
/// it and the thread whose view changed (nil for the plain values or a
/// folder's). Run it as an entry of the VM, after the host set the new
/// values: the entry also brings every proxy up to date, which fires each
/// changed value's own `Changed`.
pub fn changed(lua: &Lua, keys: &[(String, &'static str, Option<String>)]) -> mlua::Result<()> {
    let signal = Signal::named(lua, CHANGED)?;
    for (key, layer, thread) in keys {
        signal.fire(lua, (key.as_str(), *layer, thread.as_deref()))?;
    }
    Ok(())
}
