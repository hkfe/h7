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
//! [`FolderFn`] finds them. `Changed` fires with the key and the layer
//! that changed it, `global` or `folder`.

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

/// The values the plugin reads in a folder (an absolute path): `None`
/// when no folder layer applies there, so the plain values hold.
pub type FolderFn = Arc<dyn Fn(&str) -> Option<Values> + Send + Sync>;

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

/// The `Settings` local table over `values`; `folder` finds the values
/// of a folder for `For`.
pub fn local(values: Values, folder: FolderFn) -> LocalFn {
    Arc::new(move |lua: &Lua, _generated: Option<Table>| {
        let table = lua.create_table()?;
        getters(lua, &table, "Settings", &values)?;
        // With no folder, or one no repo layer applies to, `For` gives the
        // plain settings.
        let plain = view_of(lua, &values)?;
        let handle = table.to_pointer() as usize;
        let folder = Arc::clone(&folder);
        table.raw_set(
            "For",
            lua.create_function(move |lua, (this, dir): (Value, Value)| {
                receiver(&this, handle, "Settings", "For")?;
                let dir = match dir {
                    Value::String(s) => s.to_str()?.to_string(),
                    Value::Nil => return Ok(plain.clone()),
                    _ => {
                        return Err(bad_argument("Settings:For takes a folder's absolute path"));
                    }
                };
                match folder(&dir) {
                    Some(values) => view_of(lua, &values),
                    None => Ok(plain.clone()),
                }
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
    view.set_readonly(true);
    Ok(view)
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

/// Fires `Settings.Changed` with each of `keys` and the layer that
/// changed it. Run it as an entry of the VM, after the host set the new
/// values: the entry also brings every proxy up to date, which fires each
/// changed value's own `Changed`.
pub fn changed(lua: &Lua, keys: &[(String, &'static str)]) -> mlua::Result<()> {
    let signal = Signal::named(lua, CHANGED)?;
    for (key, layer) in keys {
        signal.fire(lua, (key.as_str(), *layer))?;
    }
    Ok(())
}
