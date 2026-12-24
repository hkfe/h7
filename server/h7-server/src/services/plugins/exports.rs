//! Plugins (apis/plugins, design spec 5.4 and 8.1): typed exports between
//! plugins, and the manager's reads of what is installed and what the
//! registry has.
//!
//! - `Export` and `Get` need no scope. The cross-VM work (Futures for
//!   calls, mirrored values, deep copies, semver) is the runtime's
//!   (M3.4): this host hands both to an [`ExportsPort`] with the caller's
//!   name.
//! - `All` and `Registry` need `manage`, which only Official plugins may
//!   hold (the load refuses others). `All` reads the server through
//!   [`PluginsPort`] each time; `Registry` returns a Future the port
//!   answers later, and one registry read of a plugin waits at once.
//!   [`PluginsService::pump`] settles the answered ones.
//! - The rest of the service (`Install`, `Update`, `Remove`, `Enable`,
//!   `Reload`, `Costs`, `Log` and `Health`) is M6's
//!   [`PluginsManage`](super::PluginsManage). The runtime (M3.1) joins
//!   both behind one `h7:GetService("Plugins")`.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard};

use mlua::{Lua, Table, Value};

use crate::services::api::{Grant, PluginsHost, bad_argument, thrown};
use crate::services::sessions::UNAVAILABLE;
use crate::services::tasks::{Promise, TOO_MANY, promise};
use crate::services::value::read_value;

pub const SERVICE: &str = "Plugins";

/// `PluginInfo`: one plugin here.
#[derive(Debug, Clone, PartialEq)]
pub struct PluginInfo {
    pub name: String,
    pub version: String,
    pub description: String,
    /// `official`, `verified`, `community` or `unverified`.
    pub tier: String,
    /// `loaded`, `lazy`, `off`, `failed`, `blocked`, `disabled` or
    /// `needs-migrate`.
    pub state: String,
    /// Why it is not loaded, when it is not.
    pub why: Option<String>,
    pub dev: bool,
    /// Its services, with the version range of each.
    pub services: BTreeMap<String, String>,
    pub load_ms: Option<f64>,
}

/// `RegistryEntry`: one plugin the registry has.
#[derive(Debug, Clone, PartialEq)]
pub struct RegistryEntry {
    pub name: String,
    pub version: String,
    pub description: String,
    pub tier: String,
    pub categories: Vec<String>,
    pub services: BTreeMap<String, String>,
    /// The version installed here, if any.
    pub installed: Option<String>,
    /// The newest version's one-line note.
    pub note: Option<String>,
}

/// How a port answers a slow read: once, from any thread. `Err` says
/// why it could not.
pub type Done<T> = Box<dyn FnOnce(Result<T, String>) + Send>;

/// What the server knows of its plugins.
pub trait PluginsPort: Send + Sync {
    fn all(&self) -> Vec<PluginInfo>;

    /// Reads the registry, off the caller's VM. It must always call `done`,
    /// with an error after its own timeout if need be: until then the
    /// caller cannot start another registry read.
    fn registry(&self, done: Done<Vec<RegistryEntry>>);
}

/// The runtime's exports (M3.4's `Exports`, linked to each VM).
pub trait ExportsPort: Send + Sync {
    /// `Plugins:Export(api)` of plugin `plugin`.
    fn export(&self, lua: &Lua, plugin: &str, api: Table) -> mlua::Result<()>;

    /// `Plugins:Get(name)` of plugin `plugin`.
    fn get(&self, lua: &Lua, plugin: &str, name: &str) -> mlua::Result<Value>;
}

/// An answered registry read.
type Answer = Result<Vec<RegistryEntry>, String>;

/// One plugin's reads.
#[derive(Default)]
struct Asks {
    registry: Option<u64>,
    done: Vec<(u64, Answer)>,
}

#[derive(Default)]
struct State {
    next: u64,
    plugins: BTreeMap<String, Asks>,
}

/// The promises a VM waits on, by read id.
#[derive(Default)]
struct Pending(std::cell::RefCell<BTreeMap<u64, Promise>>);

/// The Plugins host of `Export`, `Get`, `All` and `Registry`. Clones
/// share the state.
#[derive(Clone)]
pub struct PluginsService {
    port: Arc<dyn PluginsPort>,
    exports: Arc<dyn ExportsPort>,
    state: Arc<Mutex<State>>,
    /// Called with the plugin's name when one of its reads was answered,
    /// so the runtime pumps it.
    wake: Arc<dyn Fn(&str) + Send + Sync>,
}

/// A name a plugin can have, never a path.
fn plugin_name(method: &str, name: &str) -> mlua::Result<()> {
    let ok = !name.is_empty()
        && name.len() <= 64
        && !name.starts_with('.')
        && (name.chars()).all(|c| c.is_ascii_alphanumeric() || "._-".contains(c));
    if ok {
        return Ok(());
    }
    Err(bad_argument(format!(
        "Plugins:{method}: {name:?} is not a plugin name"
    )))
}

impl PluginsService {
    pub fn new(
        port: Arc<dyn PluginsPort>,
        exports: Arc<dyn ExportsPort>,
        wake: Arc<dyn Fn(&str) + Send + Sync>,
    ) -> Self {
        Self {
            port,
            exports,
            state: Arc::default(),
            wake,
        }
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The plugin unloaded: its reads go, and their answers are dropped.
    pub fn unload(&self, plugin: &str) {
        self.state().plugins.remove(plugin);
    }

    /// Settles the futures of the plugin's answered reads. Their waiting
    /// tasks run at the next Tasks pump.
    pub fn pump(&self, lua: &Lua, grant: &Grant) -> mlua::Result<()> {
        let done = match self.state().plugins.get_mut(grant.plugin()) {
            Some(asks) => std::mem::take(&mut asks.done),
            None => return Ok(()),
        };
        let mut first = None;
        for (id, answer) in done {
            let promise =
                (lua.app_data_ref::<Pending>()).and_then(|p| p.0.borrow_mut().remove(&id));
            let Some(promise) = promise else { continue };
            let value = match answer {
                Ok(entries) => Ok(registry_value(lua, entries)),
                Err(why) => Err(format!("Plugins:Registry: {why}")),
            };
            let failed = match value {
                Ok(Ok(value)) => {
                    promise.resolve(lua, value);
                    None
                }
                Ok(Err(err)) => Some(err.to_string()),
                Err(why) => Some(why),
            };
            if let Some(message) = failed
                && let Err(err) = promise.fail(lua, UNAVAILABLE, &message)
            {
                first.get_or_insert(err);
            }
        }
        first.map_or(Ok(()), Err)
    }

    /// A future for read `id` of the caller.
    fn future(lua: &Lua, id: u64) -> mlua::Result<Value> {
        let (future, promise) = promise(lua)?;
        if lua.app_data_ref::<Pending>().is_none() {
            lua.set_app_data(Pending::default());
        }
        if let Some(pending) = lua.app_data_ref::<Pending>() {
            pending.0.borrow_mut().insert(id, promise);
        }
        Ok(future)
    }

    /// Frees the slot of read `id` of `plugin` when its future could not
    /// be made, so no port call will answer it.
    fn forget(&self, plugin: &str, id: u64) {
        if let Some(asks) = self.state().plugins.get_mut(plugin) {
            asks.registry.take_if(|r| *r == id);
        }
    }

    /// What the port's answer to read `id` of `plugin` does: keep it for
    /// the pump, unless the plugin unloaded since.
    fn answer(&self, plugin: &str, id: u64, answer: Answer) {
        {
            let mut st = self.state();
            let Some(asks) = st.plugins.get_mut(plugin) else {
                return;
            };
            if asks.registry.take_if(|r| *r == id).is_none() {
                return;
            }
            asks.done.push((id, answer));
        }
        (self.wake)(plugin);
    }
}

fn string_map(lua: &Lua, map: BTreeMap<String, String>) -> mlua::Result<Table> {
    let table = lua.create_table()?;
    for (k, v) in map {
        table.set(k, v)?;
    }
    Ok(table)
}

pub(crate) fn info_value(lua: &Lua, info: PluginInfo) -> mlua::Result<Table> {
    let t = lua.create_table()?;
    t.set("Name", info.name)?;
    t.set("Version", info.version)?;
    t.set("Description", info.description)?;
    t.set("Tier", info.tier)?;
    t.set("State", info.state)?;
    t.set("Why", info.why)?;
    t.set("Dev", info.dev)?;
    t.set("Services", string_map(lua, info.services)?)?;
    t.set("LoadMs", info.load_ms)?;
    Ok(t)
}

fn registry_value(lua: &Lua, entries: Vec<RegistryEntry>) -> mlua::Result<Value> {
    let list = lua.create_table()?;
    for e in entries {
        let entry = lua.create_table()?;
        entry.set("Name", e.name)?;
        entry.set("Version", e.version)?;
        entry.set("Description", e.description)?;
        entry.set("Tier", e.tier)?;
        entry.set("Categories", lua.create_sequence_from(e.categories)?)?;
        entry.set("Services", string_map(lua, e.services)?)?;
        entry.set("Installed", e.installed)?;
        entry.set("Note", e.note)?;
        list.push(entry)?;
    }
    Ok(Value::Table(list))
}

impl PluginsHost for PluginsService {
    fn export(&self, lua: &Lua, grant: &Grant, api: Table) -> mlua::Result<()> {
        self.exports.export(lua, grant.plugin(), api)
    }

    fn get(&self, lua: &Lua, grant: &Grant, name: String) -> mlua::Result<Value> {
        plugin_name("Get", &name)?;
        self.exports.get(lua, grant.plugin(), &name)
    }

    fn all(&self, lua: &Lua, grant: &Grant) -> mlua::Result<Value> {
        grant.require(SERVICE, "manage")?;
        let port = Arc::clone(&self.port);
        let get = lua.create_function(move |lua, ()| {
            let list = lua.create_table()?;
            for info in port.all() {
                list.push(info_value(lua, info)?)?;
            }
            Ok(list)
        })?;
        read_value(lua, get)
    }

    fn registry(&self, lua: &Lua, grant: &Grant) -> mlua::Result<Value> {
        grant.require(SERVICE, "manage")?;
        let plugin = grant.plugin().to_string();
        let id = {
            let mut st = self.state();
            st.next += 1;
            let id = st.next;
            let asks = st.plugins.entry(plugin.clone()).or_default();
            if asks.registry.is_some() {
                return Err(thrown(
                    TOO_MANY,
                    format!("Plugins:Registry: a read of {plugin} still waits"),
                ));
            }
            asks.registry = Some(id);
            id
        };
        let future = Self::future(lua, id).inspect_err(|_| self.forget(&plugin, id))?;
        let me = self.clone();
        self.port.registry(Box::new(move |entries| {
            me.answer(&plugin, id, entries);
        }));
        Ok(future)
    }
}

#[cfg(test)]
mod tests;
