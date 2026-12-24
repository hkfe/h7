//! The Tools host (M7.4) and the Plugins manage writes (M6.3), wired to
//! v2 plugins.
//!
//! - **Tools.** One [`ToolsService`] for the server. Each plugin's
//!   `[tools]` are declared from its manifest when it is found, when its
//!   grant holds Tools, so they are listed before it loads.
//!   `Tools:Register` serves one. [`VmTools`] is the runtime side of a
//!   call: the first call of a tool loads a lazy plugin with its `tool:`
//!   trigger, and the handler runs as a task of the plugin's VM, polled
//!   by the runtime's pump until it answers.
//! - **Plugins manage.** Enable, Reload, Costs, Health, Install,
//!   Update, Remove, Registry and Detail ([`PluginsManage`]) go in the
//!   `Plugins` table next
//!   to Export and Get. They need the `manage` scope, which only plugins
//!   in the official tier may hold (`apis/plugins/service.toml`); for
//!   any other plugin they throw `h7/scope_denied`. The manage host is
//!   made on the first call, so a server whose plugins never manage never
//!   reads the registry index. An install, or an update that needs a yes,
//!   asks in core's prompt ([`super::asker`]).
//! - **Reload.** [`Inner::refresh`] makes one plugin match its folder and
//!   `config.toml [plugins] disabled` again, one call at a time per name:
//!   its VM, commands, triggers and tools go, then it is read again and
//!   loads as at start (now when eager, at its next trigger when lazy).
//! - **Off, then on.** A plugin turned off for faults is on again once its
//!   files changed (spec 7.4): [`Inner::revive`] asks its fault book on
//!   each command, key or tool call, and the pump asks for every plugin
//!   that is off, so an eager one comes back without being called.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::{Duration, Instant, UNIX_EPOCH};

use h7_api::error::thrown;
use h7_api::glue::colon;
use h7_api::rt::lazy::Happening;
use h7_api::rt::{Budgets, Entry, Report, VmHandle};
use h7_api::{Grant, ServiceRegistry};
use mlua::{AnyUserData, Lua, MultiValue, ObjectLike, Table, Value};

use super::wired::{method, prop, table};
use super::{Inner, Plugin, Ran, consent, read_folder, stamps};
use crate::log;
use crate::mcp::registry::ToolDecl;
use crate::mcp::shim::CallOutput;
use crate::pkg::engine::Engine;
use crate::pkg::keys::Keys;
use crate::services::api::{self, ToolsHost as _};
use crate::services::plugins::exports::PluginInfo;
use crate::services::plugins::{
    self as plugins, EntryCost, HealthCheck, PluginCost, PluginState, PluginsManage,
};
use crate::services::tools::{self, Call, Declared, PendingCall, ToolsService};
use crate::services::{tasks, value};

/// The manage methods, in `Plugins.d.luau` order.
/// `Log` is [`super::linked`]'s, on the Log host.
const MANAGE: &[&str] = &[
    "Install", "Update", "Remove", "Enable", "Reload", "Costs", "Health", "Registry", "Detail",
];

/// How long after a `Costs` or `Health` read the pump keeps the VMs'
/// profiles fresh.
const COSTS_FRESH: Duration = Duration::from_secs(10);

/// What the runtime keeps for Tools and Plugins manage.
pub(super) struct Extra {
    pub tools: Arc<ToolsService>,
    home: PathBuf,
    me: Weak<Inner>,
    /// Made on the first manage call, or why it could not be.
    manage: OnceLock<Result<Arc<PluginsManage>, String>>,
    /// Each loaded plugin's costs from its VM's last profile.
    profiled: Mutex<BTreeMap<String, PluginCost>>,
    /// When `Costs` or `Health` last read the costs.
    wanted: Mutex<Option<Instant>>,
    /// One refresh at a time per plugin name.
    turns: Mutex<BTreeMap<String, Arc<Mutex<()>>>>,
    /// Tests: any plugin may hold the manage scope.
    #[cfg(test)]
    pub any_tier: std::sync::atomic::AtomicBool,
}

/// Adds `Tools` to `registry`, tied to the runtime `me`.
pub(super) fn install(registry: &mut ServiceRegistry, me: &Weak<Inner>, home: &Path) -> Extra {
    let tools = Arc::new(ToolsService::new());
    let host = Arc::clone(&tools);
    registry.insert_with("Tools", move |lua, grant| tools_table(lua, &grant, &host));
    Extra {
        tools,
        home: home.to_path_buf(),
        me: me.clone(),
        manage: OnceLock::new(),
        profiled: Mutex::default(),
        wanted: Mutex::default(),
        turns: Mutex::default(),
        #[cfg(test)]
        any_tier: std::sync::atomic::AtomicBool::new(false),
    }
}

fn locked<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// The `Tools` a plugin gets.
fn tools_table(lua: &Lua, grant: &Grant, tools: &Arc<ToolsService>) -> mlua::Result<Table> {
    let g = api::Grant::new(grant.plugin());
    let (t1, g1) = (Arc::clone(tools), g.clone());
    let (t2, g2) = (Arc::clone(tools), g);
    let methods = vec![method(
        lua,
        "Tools",
        "Register",
        move |lua, spec: Table| t1.register(lua, &g1, spec),
    )?];
    let props = vec![prop(lua, "Called", move |lua| t2.called(lua, &g2))?];
    table(lua, methods, props)
}

impl Extra {
    /// Declares the `[tools]` of `plugin`, when its grant holds Tools.
    pub fn declare(&self, plugin: &Plugin) {
        let name = &plugin.manifest.name;
        if !plugin.grant.declares("Tools") || plugin.manifest.tools.is_empty() {
            return;
        }
        let tools: Vec<Declared> = (plugin.manifest.tools.iter())
            .map(|(tool, decl)| Declared {
                decl: ToolDecl {
                    name: tool.clone(),
                    description: decl.description.clone(),
                    input_schema: decl.input.clone(),
                },
                read_only: decl.read_only,
                timeout_ms: Some(decl.timeout_ms),
            })
            .collect();
        if let Err(e) = self.tools.declare(name, tools) {
            log::write(format!("plugins v2: {name}: [tools] {e}; none is served"));
        }
    }

    /// Whether the plugin of `grant` may hold the manage scope: it is in
    /// the official tier (H7's defaults as shipped, or an official
    /// registry build).
    pub(super) fn official(&self, grant: &Grant) -> bool {
        #[cfg(test)]
        if self.any_tier.load(std::sync::atomic::Ordering::Relaxed) {
            return true;
        }
        grant.tier() == h7_api::registry::Tier::Official
    }

    /// The manage host, made on the first call.
    fn manage(&self) -> mlua::Result<Arc<PluginsManage>> {
        let made = self.manage.get_or_init(|| {
            let keys = Keys::embedded()?;
            let mut engine = Engine::new(&self.home, index(&self.home), keys);
            let runtime: Arc<dyn plugins::Runtime> = Arc::new(Manager(self.me.clone()));
            engine.reload = plugins::reload_hook(Arc::clone(&runtime));
            Ok(Arc::new(PluginsManage::new(
                &self.home,
                Arc::new(engine),
                runtime,
                Arc::new(super::asker::HubAsker(self.me.clone())),
                plugins::thread_spawn(),
            )))
        });
        (made.clone()).map_err(|e| thrown(plugins::FAILED, format!("Plugins: {e}")))
    }

    /// The lock that keeps refreshes of `name` one at a time.
    fn turn(&self, name: &str) -> Arc<Mutex<()>> {
        Arc::clone(locked(&self.turns).entry(name.to_string()).or_default())
    }

    /// Every plugin's costs now: the last profile of its VM, its faults
    /// and its heap limit.
    fn costs(&self, inner: &Inner) -> BTreeMap<String, PluginCost> {
        *locked(&self.wanted) = Some(Instant::now());
        let profiled = locked(&self.profiled).clone();
        let state = inner.state();
        (state.plugins.iter())
            .map(|(name, p)| {
                let mut cost = match p.vm {
                    Some(_) => profiled.get(name).cloned().unwrap_or_default(),
                    None => PluginCost::default(),
                };
                (cost.errors, cost.overruns) = p.book.totals();
                cost.memory_limit = match p.manifest.load.memory {
                    0 => Budgets::default().heap as u64,
                    bytes => bytes,
                };
                (name.clone(), cost)
            })
            .collect()
    }

    /// Takes the profiles the loaded VMs answered since the last call,
    /// and asks again those that have none on the way, while costs were
    /// read lately. Never waits for a VM.
    pub fn profile(&self, inner: &Inner, waiting: &mut BTreeMap<String, Receiver<Option<Report>>>) {
        waiting.retain(|name, answer| match answer.try_recv() {
            Ok(Some(report)) => {
                locked(&self.profiled).insert(name.clone(), cost_of(&report));
                false
            }
            Ok(None) | Err(TryRecvError::Disconnected) => false,
            Err(TryRecvError::Empty) => true,
        });
        let fresh = locked(&self.wanted).is_some_and(|at| at.elapsed() < COSTS_FRESH);
        if !fresh {
            return;
        }
        let loaded: Vec<(String, VmHandle)> = (inner.state().plugins.iter())
            .filter_map(|(name, p)| Some((name.clone(), p.vm.clone()?)))
            .collect();
        let names: Vec<&String> = loaded.iter().map(|(name, _)| name).collect();
        locked(&self.profiled).retain(|name, _| names.contains(&name));
        for (name, vm) in loaded {
            waiting.entry(name).or_insert_with(|| vm.profile());
        }
    }
}

/// Where `H7_PLUGIN_INDEX` says the registry index is: a URL, or a
/// folder (a mirror; the snapshot and QA sandboxes name one that is not
/// there, so they never fetch).
pub const INDEX_ENV: &str = "H7_PLUGIN_INDEX";

/// Where the package engine reads the registry index: `H7_PLUGIN_INDEX`,
/// else the web, and in unit tests a folder that is not there, so they
/// never fetch.
fn index(home: &Path) -> Box<dyn crate::pkg::engine::Source> {
    if cfg!(test) {
        return Box::new(crate::pkg::engine::Folder(home.join("no-index")));
    }
    index_at(std::env::var(INDEX_ENV).ok().as_deref())
}

/// The index source `at` names (`H7_PLUGIN_INDEX`): a URL, a folder, or
/// the registry's when it names none.
fn index_at(at: Option<&str>) -> Box<dyn crate::pkg::engine::Source> {
    use crate::pkg::engine::{Folder, INDEX_URL, Web};
    match at.map(str::trim).filter(|at| !at.is_empty()) {
        Some(url) if url.starts_with("https://") || url.starts_with("http://") => {
            let base = if url.ends_with('/') {
                url.to_string()
            } else {
                format!("{url}/")
            };
            Box::new(Web(base))
        }
        Some(folder) => Box::new(Folder(PathBuf::from(folder))),
        None => Box::new(Web(INDEX_URL.into())),
    }
}

/// A VM profile as `PluginCost`. The plugin-wide p95 is nil before its
/// first call.
fn cost_of(report: &Report) -> PluginCost {
    let ms = |d: Duration| d.as_secs_f64() * 1000.0;
    PluginCost {
        load_ms: Some(ms(report.load)),
        trigger: report.trigger.clone(),
        calls: report.calls,
        p95_ms: (report.calls > 0).then(|| ms(report.p95)),
        total_ms: ms(report.total),
        recomputes_per_sec: report.per_second as f64,
        memory_bytes: report.heap as u64,
        memory_limit: 0,
        entries: (report.entries.iter())
            .map(|e| {
                let (kind, name) = e.name.split_once(':').unwrap_or((&e.name, ""));
                EntryCost {
                    kind: kind.to_string(),
                    name: name.to_string(),
                    count: e.count,
                    p95_ms: Some(ms(e.p95)),
                    max_ms: ms(e.max),
                    total_ms: ms(e.total),
                }
            })
            .collect(),
        errors: 0,
        overruns: 0,
    }
}

/// Adds the manage methods to the `Plugins` table of the plugin holding
/// `grant`.
pub(super) fn add_manage(
    lua: &Lua,
    plugins: &Table,
    me: &Weak<Inner>,
    grant: &Grant,
) -> mlua::Result<()> {
    let plugin = grant.plugin().to_string();
    let asked = grant.has("Plugins", plugins::MANAGE);
    let may = asked
        && me
            .upgrade()
            .is_some_and(|inner| inner.extra.official(grant));
    if asked && !may {
        log::write(format!(
            "plugins v2: {plugin}: only official plugins hold Plugins manage; its manage calls are refused"
        ));
    }
    // One manage handle per VM, made on its first call.
    let made: Rc<RefCell<Option<AnyUserData>>> = Rc::default();
    for &name in MANAGE {
        let (me, made, plugin) = (me.clone(), Rc::clone(&made), plugin.clone());
        let f = lua.create_function(move |lua, args: MultiValue| {
            let mut args = args.into_vec().into_iter();
            if !args.next().is_some_and(|this| this.is_table()) {
                return Err(colon("Plugins", name));
            }
            if !may {
                return Err(thrown(
                    plugins::SCOPE_DENIED,
                    format!("Plugins:{name} needs the manage scope"),
                ));
            }
            let handle = made.borrow().clone();
            let handle = match handle {
                Some(handle) => handle,
                None => {
                    let inner = (me.upgrade()).ok_or_else(|| {
                        thrown(plugins::FAILED, "Plugins: the server is stopping")
                    })?;
                    let handle = lua.create_userdata(plugins::Service {
                        host: inner.extra.manage()?,
                        grant: plugins::Grant::new(&plugin, &[plugins::MANAGE]),
                    })?;
                    *made.borrow_mut() = Some(handle.clone());
                    handle
                }
            };
            let out =
                handle.call_method::<MultiValue>(name, MultiValue::from_vec(args.collect()))?;
            let adapted = (out.into_iter())
                .map(|v| adapt(lua, v))
                .collect::<mlua::Result<Vec<Value>>>()?;
            Ok(MultiValue::from_vec(adapted))
        })?;
        plugins.raw_set(name, f)?;
    }
    Ok(())
}

/// A manage method's result as `Plugins.d.luau` gives it: the host's
/// stand-ins (a `ReadValue` with `Get` only, a `Later` with `State` and
/// `Await` only) become a live read value and a Tasks Future, which
/// `use`, `Changed` and `Then` work on; a Job (or a list of them) gets
/// both for its members.
fn adapt(lua: &Lua, value: Value) -> mlua::Result<Value> {
    match value {
        Value::UserData(ud) if ud.is::<plugins::ReadValue>() => {
            let get = lua
                .create_function(move |lua, ()| plain(lua, ud.call_method::<Value>("Get", ())?))?;
            value::read_value(lua, get)
        }
        Value::UserData(ud) if ud.is::<plugins::Later>() => {
            let (handle, promise) = tasks::promise(lua)?;
            laters(lua).borrow_mut().push((ud, promise));
            Ok(handle)
        }
        Value::Table(t) if t.contains_key("Done")? => {
            let job = lua.create_table()?;
            for key in ["Name", "Step", "Error", "Done"] {
                job.raw_set(key, adapt(lua, t.raw_get::<Value>(key)?)?)?;
            }
            job.set_readonly(true);
            Ok(Value::Table(job))
        }
        Value::Table(t) if t.raw_len() > 0 => {
            let list = lua.create_table()?;
            for v in t.sequence_values::<Value>() {
                list.raw_push(adapt(lua, v?)?)?;
            }
            Ok(Value::Table(list))
        }
        other => Ok(other),
    }
}

/// A host value as plain tables: the host marks its lists with serde's
/// array metatable, which is protected, so `table.clone` refuses them and
/// the reactive graph would not compare them deep. A deep copy (host
/// values are trees) drops it.
fn plain(lua: &Lua, value: Value) -> mlua::Result<Value> {
    let Value::Table(t) = value else {
        return Ok(value);
    };
    let copy = lua.create_table()?;
    for pair in t.pairs::<Value, Value>() {
        let (k, v) = pair?;
        copy.raw_set(k, plain(lua, v)?)?;
    }
    Ok(Value::Table(copy))
}

/// The manage Futures of one VM still waiting on the host, each with the
/// promise that settles its Tasks Future.
type Laters = Rc<RefCell<Vec<(AnyUserData, tasks::Promise)>>>;

struct LatersKey(Laters);

fn laters(lua: &Lua) -> Laters {
    if let Some(found) = lua.app_data_ref::<LatersKey>() {
        return Rc::clone(&found.0);
    }
    let laters = Laters::default();
    lua.set_app_data(LatersKey(Rc::clone(&laters)));
    laters
}

/// Settles each manage Future of this VM whose host work ended: whether
/// any still waits, or one settled now. A settled Future's `Then` and
/// `Await` run as tasks, which the tasks pump that ran before this has
/// not seen: the VM must run its tasks again at the next tick, or they
/// would wait for some other event to wake it.
fn poll_laters(lua: &Lua) -> bool {
    let Some(found) = lua.app_data_ref::<LatersKey>().map(|l| Rc::clone(&l.0)) else {
        return false;
    };
    let waiting = std::mem::take(&mut *found.borrow_mut());
    let settled = waiting.len();
    let mut left = Vec::new();
    for (later, promise) in waiting {
        let state = later.call_method::<String>("State", ());
        if matches!(state.as_deref(), Ok("pending")) {
            left.push((later, promise));
            continue;
        }
        let settled = later.call_method::<(Value, Value)>("Await", ());
        let failed = match settled {
            Ok((_, Value::Table(error))) => {
                let code: String = error.raw_get("code").unwrap_or_default();
                let message: String = error.raw_get("message").unwrap_or_default();
                promise.fail(lua, &code, &message)
            }
            Ok((value, _)) => plain(lua, value).map(|value| promise.resolve(lua, value)),
            Err(e) => promise.fail(lua, plugins::FAILED, &e.to_string()),
        };
        if let Err(e) = failed {
            log::write(format!("plugins v2: a manage Future did not settle: {e}"));
        }
    }
    let settled = settled > left.len();
    let mut now = found.borrow_mut();
    now.extend(left);
    settled || !now.is_empty()
}

/// A v1 plugin in `scripts/` (a folder, or a loose `.luau` script) as
/// `Plugins.All` lists it: needs-migrate, with why. `None` for anything
/// else there (`lock.json`, a hidden folder).
fn needs_migrate(path: &Path) -> Option<PluginInfo> {
    let file = path.file_name()?.to_string_lossy().into_owned();
    if file.starts_with('.') {
        return None;
    }
    let (name, entry) = if path.is_dir() {
        let entry = path.join("init.luau");
        if !entry.is_file() && !path.join("plugin.toml").is_file() {
            return None;
        }
        (file, entry)
    } else {
        (file.strip_suffix(".luau")?.to_string(), path.to_path_buf())
    };
    let manifest: Option<toml::Table> = (fs::read_to_string(path.join("plugin.toml")).ok())
        .and_then(|text| toml::from_str(&text).ok());
    let text = |key: &str| {
        (manifest.as_ref())
            .and_then(|m| m.get(key))
            .and_then(|v| v.as_str())
            .map(str::to_string)
    };
    Some(PluginInfo {
        version: text("version").unwrap_or_else(|| "?".to_string()),
        description: text("description").unwrap_or_default(),
        tier: h7_api::registry::Tier::Unverified.as_str().to_string(),
        state: "needs-migrate".to_string(),
        why: Some(h7_lua::needs_migrate_why(&name, &entry)),
        name,
        dev: false,
        services: BTreeMap::new(),
        load_ms: None,
    })
}

/// A manifest's services, each with its version range.
fn services_of(manifest: &h7_manifest::Manifest) -> BTreeMap<String, String> {
    (manifest.services.iter())
        .map(|(key, service)| (key.clone(), service.req.to_string()))
        .collect()
}

/// The manage host's view of the runtime.
struct Manager(Weak<Inner>);

impl plugins::Runtime for Manager {
    fn state(&self, name: &str) -> Option<(PluginState, Option<String>)> {
        self.0.upgrade()?.plugin_state(name)
    }

    fn costs(&self) -> BTreeMap<String, PluginCost> {
        (self.0.upgrade()).map_or_else(BTreeMap::new, |inner| inner.extra.costs(&inner))
    }

    fn log(&self, name: &str, n: usize) -> Vec<String> {
        (self.0.upgrade()).map_or_else(Vec::new, |inner| inner.plugin_log(name, n))
    }

    fn reload(&self, name: &str) -> Result<(), String> {
        let inner = self.0.upgrade().ok_or("the server is stopping")?;
        inner.refresh(name)
    }

    fn checks(&self, _name: &str) -> Vec<HealthCheck> {
        Vec::new()
    }
}

/// The runtime side of a tool call ([`tools::Runtime`]), for the hub's
/// `ThreadTools`: what an MCP connection of a thread calls (`crate::mcp`).
pub(crate) struct VmTools(pub(super) Weak<Inner>);

impl tools::Runtime for VmTools {
    fn load(&self, plugin: &str, trigger: &str) -> Result<(), String> {
        let inner = self.0.upgrade().ok_or("the server is stopping")?;
        let tool = trigger.strip_prefix("tool:").unwrap_or(trigger);
        match inner.ensure(plugin, &Happening::Tool { plugin, tool }) {
            Ok(_) => Ok(()),
            Err(Ran::Failed(why)) => Err(why),
            Err(ran) => Err(format!("{plugin}: {ran:?}")),
        }
    }

    fn call(&self, call: Call) -> Receiver<CallOutput> {
        let (tx, rx) = mpsc::channel();
        // A dropped sender answers that the tool stopped.
        let Some(inner) = self.0.upgrade() else {
            return rx;
        };
        let vm = (inner.state().plugins.get(&call.plugin)).and_then(|p| p.vm.clone());
        let Some(vm) = vm else {
            let _ = tx.send(CallOutput::Error(format!(
                "{}: the plugin is not loaded",
                call.plugin
            )));
            return rx;
        };
        let tools = Arc::clone(&inner.extra.tools);
        let name = format!("tool:{}", call.tool);
        let _ = vm.run_as(Entry::Event, &name, move |lua| {
            let pending = tools.start_call(lua, &call)?;
            calls(lua).borrow_mut().push((pending, tx));
            Ok(())
        });
        rx
    }
}

/// The tool calls running in one VM, each with where its answer goes.
type Calls = Rc<RefCell<Vec<(PendingCall, Sender<CallOutput>)>>>;

struct CallsKey(Calls);

fn calls(lua: &Lua) -> Calls {
    if let Some(found) = lua.app_data_ref::<CallsKey>() {
        return Rc::clone(&found.0);
    }
    let calls = Calls::default();
    lua.set_app_data(CallsKey(Rc::clone(&calls)));
    calls
}

/// Sends the answer of each tool call in this VM that ended, after a
/// tasks pump: whether any still runs.
pub(super) fn poll_calls(lua: &Lua) -> bool {
    // Manage Futures too (`adapt`): each is polled until its work ends.
    let waiting = poll_laters(lua);
    poll_tool_calls(lua) || waiting
}

fn poll_tool_calls(lua: &Lua) -> bool {
    let Some(found) = lua.app_data_ref::<CallsKey>().map(|c| Rc::clone(&c.0)) else {
        return false;
    };
    let mut running = found.borrow_mut();
    running.retain(|(pending, answer)| match pending.poll(lua) {
        Some(output) => {
            let _ = answer.send(output);
            false
        }
        None => true,
    });
    !running.is_empty()
}

impl Inner {
    /// What `Plugins.All` lists: every plugin the runtime runs, then each
    /// schema 3 folder it does not (turned off in `config.toml`, or its
    /// manifest refused), by name, with its state now.
    pub(super) fn plugin_infos(&self) -> Vec<PluginInfo> {
        let profiled = locked(&self.extra.profiled).clone();
        let mut out: Vec<PluginInfo> = {
            let state = self.state();
            (state.plugins.iter())
                .map(|(name, p)| PluginInfo {
                    name: name.clone(),
                    version: p.manifest.version.to_string(),
                    description: p.manifest.description.clone(),
                    tier: p.grant.tier().as_str().to_string(),
                    state: String::new(),
                    why: None,
                    dev: state.dev.has(name),
                    services: services_of(&p.manifest),
                    load_ms: profiled.get(name).and_then(|c| c.load_ms),
                })
                .collect()
        };
        let mut entries: Vec<PathBuf> = fs::read_dir(self.home.join("scripts"))
            .into_iter()
            .flatten()
            .filter_map(|e| e.ok().map(|e| e.path()))
            .collect();
        entries.sort();
        let (dirs, v1): (Vec<PathBuf>, Vec<PathBuf>) =
            (entries.into_iter()).partition(|p| h7_lua::harness::is_v2_folder(p));
        let mut lock = None;
        for dir in dirs {
            let Some(name) = dir.file_name().map(|n| n.to_string_lossy().into_owned()) else {
                continue;
            };
            if out.iter().any(|info| info.name == name) {
                continue;
            }
            let lock =
                lock.get_or_insert_with(|| crate::seed::read_lock(&self.home).unwrap_or_default());
            let shipped = crate::seed::default_intact(&self.home, &name);
            let manifest = h7_manifest::parse_dir(&dir).ok();
            out.push(PluginInfo {
                tier: super::tier_of(lock, &name, shipped).as_str().to_string(),
                version: (manifest.as_ref())
                    .map_or_else(|| "?".to_string(), |m| m.version.to_string()),
                description: (manifest.as_ref())
                    .map(|m| m.description.clone())
                    .unwrap_or_default(),
                services: manifest.as_ref().map(services_of).unwrap_or_default(),
                name,
                state: String::new(),
                why: None,
                dev: false,
                load_ms: None,
            });
        }
        // While the gate is on (spec 20.1), the user's v1 plugins are listed
        // as needs-migrate, with the command that ports them.
        if crate::plugins::v1_gate_on() {
            out.extend(v1.iter().filter_map(|path| needs_migrate(path)));
        }
        for info in out.iter_mut().filter(|info| info.state.is_empty()) {
            let (state, why) = self.plugin_state(&info.name).unwrap_or((
                PluginState::Failed,
                Some("it is gone from its folder".to_string()),
            ));
            info.state = (serde_json::to_value(state).ok())
                .and_then(|v| v.as_str().map(str::to_string))
                .unwrap_or_default();
            info.why = why;
        }
        out.sort_by(|a, b| a.name.cmp(&b.name));
        out
    }

    /// `name`'s state for the manager, and why it is not loaded; `None`
    /// when there is no v2 plugin of that name.
    fn plugin_state(&self, name: &str) -> Option<(PluginState, Option<String>)> {
        {
            let state = self.state();
            if let Some(p) = state.plugins.get(name) {
                return Some(if p.book.is_off() {
                    let why = "turned off after repeated faults; on again once its files change";
                    (PluginState::Off, Some(why.to_string()))
                } else if p.vm.is_some() || p.reloading || state.lazy.is_loading(name) {
                    (PluginState::Loaded, None)
                } else if let Some(why) = state.lazy.failure(name) {
                    (PluginState::Failed, Some(why.to_string()))
                } else {
                    (PluginState::Lazy, None)
                });
            }
        }
        let dir = self.home.join("scripts").join(name);
        if !h7_lua::harness::is_v2_folder(&dir) {
            return None;
        }
        let disabled = crate::plugins::disabled_in(&self.home).unwrap_or_default();
        Some(match disabled.iter().any(|d| d == name) {
            true => (PluginState::Disabled, None),
            false => (
                PluginState::Failed,
                Some("its plugin.toml was refused (details in server.log)".to_string()),
            ),
        })
    }

    /// `name`'s last `n` log lines, oldest first: H7's about it (faults,
    /// turning off) and its own (`Log`).
    fn plugin_log(&self, name: &str, n: usize) -> Vec<String> {
        let mut lines: Vec<(u64, String)> = Vec::new();
        if let Some(p) = self.state().plugins.get(name) {
            for line in p.book.log() {
                let at = (line.at.duration_since(UNIX_EPOCH)).map_or(0, |d| d.as_millis() as u64);
                let level = format!("{:?}", line.level).to_lowercase();
                lines.push((at, format!("{level} {}", line.text)));
            }
        }
        for line in self.log.lines(name) {
            let level = format!("{:?}", line.level).to_lowercase();
            lines.push((line.at_ms, format!("{level} {}", line.message)));
        }
        lines.sort_by_key(|(at, _)| *at);
        let skip = lines.len().saturating_sub(n);
        lines.into_iter().skip(skip).map(|(_, line)| line).collect()
    }

    /// Makes plugin `name` match its folder and `config.toml [plugins]
    /// disabled` now: its VM, segments, commands, triggers and tools go,
    /// then, unless it is disabled or gone, it is read again and loads
    /// as at start. Calls for one name take turns.
    pub(super) fn refresh(&self, name: &str) -> Result<(), String> {
        let turn = self.extra.turn(name);
        let _turn = locked(&turn);
        let disabled = crate::plugins::disabled_in(&self.home).unwrap_or_default();
        let dir = self.home.join("scripts").join(name);
        let there = !disabled.iter().any(|d| d == name) && h7_lua::harness::is_v2_folder(&dir);
        if self.state().plugins.contains_key(name) {
            self.stop(name);
            self.forget(name);
        }
        if !there {
            log::write(format!("plugins v2: {name}: unloaded"));
            return Ok(());
        }
        let lock = crate::seed::read_lock(&self.home).unwrap_or_default();
        let plugin = read_folder(&self.home, &consent::read(&self.home), &lock, dir)
            .map_err(|why| format!("{name} did not load: {why} (details in server.log)"))?;
        let eager = self.add(vec![plugin], Vec::new());
        if !self.state().plugins.contains_key(name) {
            return Err(format!("{name} did not load: its [load] was refused"));
        }
        for plugin in eager {
            self.load(&plugin);
        }
        match self.state().lazy.failure(name) {
            Some(why) => Err(format!("{name} did not load: {why}")),
            None => Ok(()),
        }
    }

    /// Forgets plugin `name`, whose VM is stopped: its entry, commands,
    /// load trigger and tools.
    fn forget(&self, name: &str) {
        {
            let mut state = self.state();
            state.plugins.remove(name);
            state.commands.retain(|_, owner| owner != name);
            state.lazy.remove(name);
            state.official.remove(name);
        }
        self.extra.tools.remove(name);
    }

    /// Turns `plugin` on again when it is off for faults and its files
    /// changed since (spec 7.4): it is read and loaded again, as by
    /// `Plugins:Reload`.
    pub(super) fn revive(&self, plugin: &str) {
        let dir = match self.state().plugins.get(plugin) {
            Some(p) if p.book.is_off() => p.dir.clone(),
            _ => return,
        };
        let now = stamps(&dir);
        let changed = (self.state().plugins.get_mut(plugin)).is_some_and(|p| p.book.retry(&now));
        if !changed {
            return;
        }
        log::write(format!("plugins v2: {plugin}: on again: its files changed"));
        if let Err(why) = self.refresh(plugin) {
            log::write(format!("plugins v2: {plugin}: {why}"));
        }
    }

    /// [`Inner::revive`] for every plugin that is off.
    pub(super) fn revive_all(&self) {
        let off: Vec<String> = (self.state().plugins.iter())
            .filter(|(_, p)| p.book.is_off())
            .map(|(name, _)| name.clone())
            .collect();
        for plugin in off {
            self.revive(&plugin);
        }
    }
}

#[cfg(test)]
mod tests;
