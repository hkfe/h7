//! Plugins (apis/plugins, design spec 5.4 and 8.1): typed exports between
//! plugins, and what a plugin manager reads.
//!
//! - `Export` and `Get` need no scope. The cross-VM work (Futures for
//!   calls, mirrored values, deep copies, semver) is the runtime's
//!   (M3.4): this host hands both to an [`ExportsPort`] with the caller's
//!   name.
//! - The rest need `manage`, which only Official plugins may hold (the
//!   load refuses others). The reads are here: `All`, `Costs` and `Log`
//!   read the server through [`PluginsPort`] each time, and `Health` and
//!   `Registry` return Futures the port answers later. At most
//!   [`MAX_HEALTH`] health checks and one registry read of a plugin wait
//!   at once. [`PluginsService::pump`] settles the answered ones.
//! - The writes (`Install`, `Update`, `Remove`, `Enable`, `Reload`) come
//!   with the manager (M6): for now they fail with `h7/unavailable`.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex, MutexGuard};

use mlua::{Lua, Table, Value};

use super::api::{Grant, PluginsHost, bad_argument, thrown};
use super::history::NOT_FOUND;
use super::sessions::UNAVAILABLE;
use super::tasks::{Promise, TOO_MANY, promise};
use super::value::read_value;

pub const SERVICE: &str = "Plugins";

/// The most log lines `Log` returns, and how many it returns when the
/// caller names no number.
pub const MAX_LOG: usize = 500;
/// Health checks of one plugin that wait at once.
pub const MAX_HEALTH: usize = 8;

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

/// `EntryCost`: one entry point's runs.
#[derive(Debug, Clone, PartialEq)]
pub struct EntryCost {
    pub kind: String,
    pub name: String,
    pub count: u64,
    pub p95_ms: Option<f64>,
    pub max_ms: f64,
}

/// `PluginCost`: what one plugin costs.
#[derive(Debug, Clone, PartialEq)]
pub struct PluginCost {
    pub load_ms: Option<f64>,
    /// Bytes of Luau heap now, and the limit.
    pub memory_bytes: u64,
    pub memory_limit: u64,
    pub entries: Vec<EntryCost>,
    pub errors: u64,
    pub overruns: u64,
}

/// `HealthCheck`.
#[derive(Debug, Clone, PartialEq)]
pub struct HealthCheck {
    /// `info`, `warn` or `error`.
    pub level: Option<String>,
    pub text: String,
    pub code: Option<String>,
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
}

/// How a port answers a slow read: once, from any thread. `Err` says
/// why it could not.
pub type Done<T> = Box<dyn FnOnce(Result<T, String>) + Send>;

/// What the server knows of its plugins.
pub trait PluginsPort: Send + Sync {
    fn all(&self) -> Vec<PluginInfo>;

    /// By plugin name.
    fn costs(&self) -> BTreeMap<String, PluginCost>;

    /// Plugin `name`'s last `n` log lines, oldest first; `None` when there
    /// is no such plugin.
    fn log(&self, name: &str, n: usize) -> Option<Vec<String>>;

    /// Runs H7's checks of plugin `name` and its own, off the caller's VM.
    /// It must always call `done`, with an error after its own timeout if
    /// need be: until then the read holds one of the caller's health slots.
    fn health(&self, name: &str, done: Done<Vec<HealthCheck>>);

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

/// An answered read.
enum Answer {
    Health(Result<Vec<HealthCheck>, String>),
    Registry(Result<Vec<RegistryEntry>, String>),
}

/// One plugin's reads.
#[derive(Default)]
struct Asks {
    health: BTreeSet<u64>,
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

/// The Plugins host. Clones share the state.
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
                Answer::Health(Ok(checks)) => Ok(health_value(lua, checks)),
                Answer::Registry(Ok(entries)) => Ok(registry_value(lua, entries)),
                Answer::Health(Err(why)) => Err(format!("Plugins:Health: {why}")),
                Answer::Registry(Err(why)) => Err(format!("Plugins:Registry: {why}")),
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
            asks.health.remove(&id);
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
            let asked = match answer {
                Answer::Health(_) => asks.health.remove(&id),
                Answer::Registry(_) => asks.registry.take_if(|r| *r == id).is_some(),
            };
            if !asked {
                return;
            }
            asks.done.push((id, answer));
        }
        (self.wake)(plugin);
    }

    /// Fails with a later-milestone note: the manager's writes.
    fn later(grant: &Grant, method: &str) -> mlua::Error {
        thrown(
            UNAVAILABLE,
            format!(
                "Plugins:{method} is not in this build of H7 yet (it comes with the plugin manager); {} cannot use it",
                grant.plugin()
            ),
        )
    }
}

fn string_map(lua: &Lua, map: BTreeMap<String, String>) -> mlua::Result<Table> {
    let table = lua.create_table()?;
    for (k, v) in map {
        table.set(k, v)?;
    }
    Ok(table)
}

fn info_value(lua: &Lua, info: PluginInfo) -> mlua::Result<Table> {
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

fn cost_value(lua: &Lua, cost: PluginCost) -> mlua::Result<Table> {
    let t = lua.create_table()?;
    t.set("LoadMs", cost.load_ms)?;
    t.set("MemoryBytes", cost.memory_bytes)?;
    t.set("MemoryLimit", cost.memory_limit)?;
    let entries = lua.create_table()?;
    for e in cost.entries {
        let entry = lua.create_table()?;
        entry.set("Kind", e.kind)?;
        entry.set("Name", e.name)?;
        entry.set("Count", e.count)?;
        entry.set("P95Ms", e.p95_ms)?;
        entry.set("MaxMs", e.max_ms)?;
        entries.push(entry)?;
    }
    t.set("Entries", entries)?;
    t.set("Errors", cost.errors)?;
    t.set("Overruns", cost.overruns)?;
    Ok(t)
}

fn health_value(lua: &Lua, checks: Vec<HealthCheck>) -> mlua::Result<Value> {
    let list = lua.create_table()?;
    for c in checks {
        let check = lua.create_table()?;
        check.set("Level", c.level)?;
        check.set("Text", c.text)?;
        check.set("Code", c.code)?;
        list.push(check)?;
    }
    Ok(Value::Table(list))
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
        read_value(lua, get).map(Value::Table)
    }

    fn costs(&self, lua: &Lua, grant: &Grant) -> mlua::Result<Value> {
        grant.require(SERVICE, "manage")?;
        let port = Arc::clone(&self.port);
        let get = lua.create_function(move |lua, ()| {
            let by_name = lua.create_table()?;
            for (name, cost) in port.costs() {
                by_name.set(name, cost_value(lua, cost)?)?;
            }
            Ok(by_name)
        })?;
        read_value(lua, get).map(Value::Table)
    }

    fn log(&self, lua: &Lua, grant: &Grant, name: String, n: Option<f64>) -> mlua::Result<Value> {
        grant.require(SERVICE, "manage")?;
        plugin_name("Log", &name)?;
        let n = match n {
            None => MAX_LOG,
            Some(n) if n >= 1.0 && n.fract() == 0.0 => {
                #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                let n = n.min(MAX_LOG as f64) as usize;
                n
            }
            Some(n) => {
                return Err(bad_argument(format!(
                    "Plugins:Log: n is a whole number of 1 or more, not {n}"
                )));
            }
        };
        if !self.port.all().iter().any(|p| p.name == name) {
            return Err(thrown(NOT_FOUND, format!("Plugins:Log: no plugin {name}")));
        }
        let port = Arc::clone(&self.port);
        let get = lua.create_function(move |lua, ()| {
            lua.create_sequence_from(port.log(&name, n).unwrap_or_default())
        })?;
        read_value(lua, get).map(Value::Table)
    }

    fn health(&self, lua: &Lua, grant: &Grant, name: String) -> mlua::Result<Value> {
        grant.require(SERVICE, "manage")?;
        plugin_name("Health", &name)?;
        if !self.port.all().iter().any(|p| p.name == name) {
            return Err(thrown(
                NOT_FOUND,
                format!("Plugins:Health: no plugin {name}"),
            ));
        }
        let plugin = grant.plugin().to_string();
        let id = {
            let mut st = self.state();
            st.next += 1;
            let id = st.next;
            let asks = st.plugins.entry(plugin.clone()).or_default();
            if asks.health.len() >= MAX_HEALTH {
                return Err(thrown(
                    TOO_MANY,
                    format!("Plugins:Health: {MAX_HEALTH} checks of {plugin} still wait"),
                ));
            }
            asks.health.insert(id);
            id
        };
        let future = Self::future(lua, id).inspect_err(|_| self.forget(&plugin, id))?;
        let me = self.clone();
        self.port.health(
            &name,
            Box::new(move |checks| me.answer(&plugin, id, Answer::Health(checks))),
        );
        Ok(future)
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
            me.answer(&plugin, id, Answer::Registry(entries));
        }));
        Ok(future)
    }

    fn install(&self, _lua: &Lua, grant: &Grant, name: String) -> mlua::Result<Value> {
        grant.require(SERVICE, "manage")?;
        plugin_name("Install", &name)?;
        Err(Self::later(grant, "Install"))
    }

    fn update(&self, _lua: &Lua, grant: &Grant, name: Option<String>) -> mlua::Result<Value> {
        grant.require(SERVICE, "manage")?;
        if let Some(name) = &name {
            plugin_name("Update", name)?;
        }
        Err(Self::later(grant, "Update"))
    }

    fn remove(&self, _lua: &Lua, grant: &Grant, name: String) -> mlua::Result<Value> {
        grant.require(SERVICE, "manage")?;
        plugin_name("Remove", &name)?;
        Err(Self::later(grant, "Remove"))
    }

    fn enable(&self, _lua: &Lua, grant: &Grant, name: String, _on: bool) -> mlua::Result<()> {
        grant.require(SERVICE, "manage")?;
        plugin_name("Enable", &name)?;
        Err(Self::later(grant, "Enable"))
    }

    fn reload(&self, _lua: &Lua, grant: &Grant, name: String) -> mlua::Result<Value> {
        grant.require(SERVICE, "manage")?;
        plugin_name("Reload", &name)?;
        Err(Self::later(grant, "Reload"))
    }
}

#[cfg(test)]
mod tests;
