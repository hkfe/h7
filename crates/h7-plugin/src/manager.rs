//! The plugin manager: finds the plugin directories, starts one instance for
//! each, chains their hooks, answers command, tool, status and list requests,
//! and reloads, enables and disables plugins while the server runs.
//!
//! # Permissions
//!
//! At `start`, `reload` and `enable` the manager reads each plugin's
//! `plugin.toml` with `read_manifest`.
//!
//! - A parse error fails the plugin (`failed`, the error in `detail`).
//! - An empty or absent permission list loads the plugin with `Grants::none`.
//! - Otherwise the plugin loads only if `plugins.json`'s `approved[name]`
//!   equals the requested set (after `normalized()`). If not, it is
//!   `needs_approval` with `permissions: Some(requested)` and nothing of it
//!   runs.
//! - `approve(name, permissions, true)` needs the plugin to exist
//!   (`NotFound`) and `permissions` to equal what `plugin.toml` asks for now
//!   (`Stale`). The set is stored, the file saved, the plugin started.
//!   `approve(name, _, false)` disables the plugin (as `plugin.disable`) and
//!   removes its approval.
//! - A changed `plugin.toml` asks again at the next load (`reload` or server
//!   start), even for a narrower set.
//!
//! # The reload guard
//!
//! A reload replaces the plugin's Luau state, so its running tasks and
//! in-flight commands and tool calls (its `TaskBoard`) would be lost. What a
//! reload does about them is its `ReloadMode`: `Force` cancels them, `Refuse`
//! (`h7 plugin reload` without `--force`) fails with `PluginError::Busy`
//! naming them, and `WhenIdle` (the file watcher) waits for them to end, at
//! most [`RELOAD_WAIT`], with the plugin's info saying `reload_pending`. The
//! plugin and every plugin that depends on it count, since they reload
//! together. Whenever tasks are cancelled (a forced reload, disable, a failed
//! health check, server stop), each is named in a warning notice in every
//! session it sent to.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, PoisonError, RwLock, Weak};

use futures_util::future::join_all;
use h7_protocol::event::{AgentEvent, NoticeLevel};
use h7_protocol::paths;
use h7_protocol::plugin::{
    CommandInfo, KeyBinding, PermissionSet, PluginInfo, PluginState, PluginTask, SettingInfo,
    StatusSegment, ToolCallResult, ToolInfo,
};
use h7_protocol::ui::{Block, PanelSpec, Toast, UiEvent, limits as ui_limits, split_panel_id};
use h7_protocol::version::Version;
use h7_server::bus::{AfterRecord, Interceptor};
use h7_server::plugins::{
    CommandArgs, Origin, PluginError, PluginHost, ReloadMode, SessionActions, StatusCx,
};
use h7_server::ui::UiHub;
use tokio::sync::{broadcast, watch};
use tracing::instrument::WithSubscriber;

use crate::config::{PluginsFile, discover};
use crate::graph;
use crate::instance::{Budgets, Health, HookResult, InstanceConfig, PluginHandle};
use crate::limits::DEFAULT_MEMORY_BYTES;
use crate::link::AbortOnDrop;
use crate::link::SessionLink;
use crate::logbook::LogBook;
use crate::permissions::{Grants, Manifest, read_manifest};

pub struct ManagerOptions {
    pub plugins_dir: PathBuf,
    pub plugins_file: PathBuf,
    pub budgets: Budgets,
    pub memory_bytes: usize,
}

impl ManagerOptions {
    /// The directories of the current `H7_HOME` and the default limits.
    pub fn from_home() -> Self {
        ManagerOptions {
            plugins_dir: paths::plugins_dir(),
            plugins_file: paths::plugins_file(),
            budgets: Budgets::default(),
            memory_bytes: DEFAULT_MEMORY_BYTES,
        }
    }
}

/// The running plugins and who holds each command and tool name. Replaced
/// whole, never edited in place.
pub(crate) struct Chain {
    /// Running plugins in load order: libraries before their dependents, names breaking ties.
    pub(crate) plugins: Vec<Arc<PluginHandle>>,
    /// Who holds each command and tool name: the first plugin in load order.
    pub(crate) commands: Vec<(CommandInfo, Arc<PluginHandle>)>,
    tools: Vec<(ToolInfo, Arc<PluginHandle>)>,
    /// `h7.key` bindings; the first plugin in load order holds a key.
    keys: Vec<KeyBinding>,
}

impl Chain {
    /// Also the `PluginInfo` of every plugin in it.
    fn build(plugins: Vec<Arc<PluginHandle>>) -> (Chain, Vec<PluginInfo>) {
        let nodes: Vec<graph::Node> = plugins
            .iter()
            .map(|p| graph::Node {
                name: p.name().to_owned(),
                version: p.version(),
                dependencies: p
                    .dependencies()
                    .into_iter()
                    .map(|d| (d, String::new()))
                    .collect(),
            })
            .collect();
        let order = graph::order(&nodes);
        let mut plugins = plugins;
        plugins.sort_by_key(|p| {
            order
                .iter()
                .position(|n| n == p.name())
                .unwrap_or(usize::MAX)
        });
        let mut commands: Vec<(CommandInfo, Arc<PluginHandle>)> = Vec::new();
        let mut tools: Vec<(ToolInfo, Arc<PluginHandle>)> = Vec::new();
        let mut keys: Vec<KeyBinding> = Vec::new();
        let mut infos = Vec::new();
        for plugin in &plugins {
            let loaded = plugin.loaded();
            let mut held_commands = Vec::new();
            let mut held_tools = Vec::new();
            let mut notes = Vec::new();
            for command in &loaded.commands {
                let name = &command.name;
                if let Some((_, first)) = commands.iter().find(|(c, _)| &c.name == name) {
                    notes.push(format!("command /{name} is held by {}", first.name()));
                    continue;
                }
                held_commands.push(name.clone());
                commands.push((
                    CommandInfo {
                        plugin: plugin.name().to_owned(),
                        ..command.clone()
                    },
                    Arc::clone(plugin),
                ));
            }
            for binding in &loaded.keys {
                if let Some(first) = keys.iter().find(|k| k.key == binding.key) {
                    notes.push(format!("key {} is held by {}", binding.key, first.plugin));
                    continue;
                }
                keys.push(KeyBinding {
                    plugin: plugin.name().to_owned(),
                    ..binding.clone()
                });
            }
            for tool in &loaded.tools {
                if let Some((_, first)) = tools.iter().find(|(t, _)| t.name == tool.name) {
                    notes.push(format!("tool {} is held by {}", tool.name, first.name()));
                    continue;
                }
                held_tools.push(tool.name.clone());
                tools.push((tool.clone(), Arc::clone(plugin)));
            }
            infos.push(PluginInfo {
                name: plugin.name().to_owned(),
                state: PluginState::Loaded,
                detail: (!notes.is_empty()).then(|| notes.join("; ")),
                commands: held_commands,
                tools: held_tools,
                status: loaded.status,
                permissions: plugin.permissions().cloned(),
                tasks: Vec::new(),
                in_flight: 0,
                reload_pending: false,
            });
        }
        (
            Chain {
                plugins,
                commands,
                tools,
                keys,
            },
            infos,
        )
    }
}

fn failed(name: &str, detail: String) -> PluginInfo {
    PluginInfo {
        name: name.to_owned(),
        state: PluginState::Failed,
        detail: Some(detail),
        commands: Vec::new(),
        tools: Vec::new(),
        status: false,
        permissions: None,
        tasks: Vec::new(),
        in_flight: 0,
        reload_pending: false,
    }
}

fn needs_approval(name: &str, asked: PermissionSet) -> PluginInfo {
    PluginInfo {
        name: name.to_owned(),
        state: PluginState::NeedsApproval,
        detail: None,
        commands: Vec::new(),
        tools: Vec::new(),
        status: false,
        permissions: Some(asked),
        tasks: Vec::new(),
        in_flight: 0,
        reload_pending: false,
    }
}

/// Whether a plugin may load. (Not `Gate`: `crate::gate::Gate` is the sandbox's call gate.)
enum Admit {
    Load(Grants, Option<Box<Manifest>>),
    Ask(PermissionSet),
    Fail(String),
}

fn admit(name: &str, dir: &Path, file: &PluginsFile) -> Admit {
    match read_manifest(dir) {
        Err(error) => Admit::Fail(error),
        Ok(None) => Admit::Load(Grants::none(name, dir), None),
        Ok(Some(m)) if m.permissions.is_empty() => {
            Admit::Load(Grants::none(name, dir), Some(Box::new(m)))
        }
        Ok(Some(m)) if file.approved.get(name) == Some(&m.permissions) => Admit::Load(
            Grants::new(name, dir, m.permissions.clone()),
            Some(Box::new(m)),
        ),
        Ok(Some(m)) => Admit::Ask(m.permissions),
    }
}

fn blocked(name: &str, detail: String) -> PluginInfo {
    PluginInfo {
        name: name.to_owned(),
        state: PluginState::Blocked,
        detail: Some(detail),
        commands: Vec::new(),
        tools: Vec::new(),
        status: false,
        permissions: None,
        tasks: Vec::new(),
        in_flight: 0,
        reload_pending: false,
    }
}

/// How a plugin that is not running reads in a dependent's "needs x: it is ..." detail.
fn state_phrase(state: PluginState) -> String {
    match state {
        PluginState::Disabled => "disabled",
        PluginState::NeedsApproval => "waiting for approval",
        PluginState::Blocked => "blocked",
        PluginState::Failed | PluginState::Loaded | PluginState::Unknown => "failed",
    }
    .to_owned()
}

/// `Some(detail)` when `name` holds grants beyond its `[dependencies]` and a library it loads is
/// not at the version the user approved it with.
fn library_change(
    name: &str,
    grants: &Grants,
    manifest: &Manifest,
    file: &PluginsFile,
    version_of: &dyn Fn(&str) -> Option<Version>,
) -> Option<String> {
    let mut beyond = grants.set().clone();
    beyond.dependencies.clear();
    if beyond.is_empty() || manifest.permissions.dependencies.is_empty() {
        return None;
    }
    let approved = file.approved_libraries.get(name);
    for lib in manifest.permissions.dependencies.keys() {
        let now = version_of(lib)?.to_string();
        let then = approved.and_then(|a| a.get(lib));
        if then != Some(&now) {
            return Some(match then {
                Some(then) => format!("library {lib} changed from {then} to {now}; approve again"),
                None => format!("library {lib} {now} was not approved yet; approve again"),
            });
        }
    }
    None
}

/// The node `graph::plan` sees for a plugin about to load.
fn node_of(name: &str, manifest: Option<&Manifest>) -> graph::Node {
    graph::Node {
        name: name.to_owned(),
        version: manifest.and_then(|m| m.version).unwrap_or(Version::ZERO),
        dependencies: manifest
            .map(|m| m.permissions.dependencies.clone())
            .unwrap_or_default(),
    }
}

fn disabled(name: &str) -> PluginInfo {
    PluginInfo {
        name: name.to_owned(),
        state: PluginState::Disabled,
        detail: None,
        commands: Vec::new(),
        tools: Vec::new(),
        status: false,
        permissions: None,
        tasks: Vec::new(),
        in_flight: 0,
        reload_pending: false,
    }
}

pub struct PluginManager {
    options: ManagerOptions,
    pub(crate) me: Weak<PluginManager>,
    /// Set by `start`.
    link: OnceLock<SessionLink>,
    infos: Mutex<BTreeMap<String, PluginInfo>>,
    chain: RwLock<Arc<Chain>>,
    /// Serialises start, reload, enable, disable and stop. The interceptor never takes it.
    control: tokio::sync::Mutex<()>,
    changes: watch::Sender<u64>,
    /// Moves when a plugin calls `h7.status_changed()`; the status drivers follow it.
    status_dirty: Arc<watch::Sender<u64>>,
    /// Hands server topics to the plugins that hooked them; ends with the manager.
    forwarder: Mutex<Option<AbortOnDrop<()>>>,
    /// Plugins loaded from folders outside `plugins/` by `h7 plugin dev` (Task 5), by name.
    pub(crate) dev_dirs: Mutex<BTreeMap<String, PathBuf>>,
    /// Every plugin's recent log lines, for `h7 plugin logs` (Task 4).
    pub(crate) logbook: Arc<LogBook>,
    /// Plugins whose reload waits for their tasks to end (the reload guard).
    pending: Mutex<BTreeSet<String>>,
}

/// The longest a file watcher's reload waits for a busy plugin's tasks.
pub const RELOAD_WAIT: std::time::Duration = std::time::Duration::from_secs(10 * 60);

/// How often a pending reload looks again whether the plugin is still busy.
const RELOAD_POLL: std::time::Duration = std::time::Duration::from_millis(200);

impl PluginManager {
    pub fn new(options: ManagerOptions) -> Arc<Self> {
        Arc::new_cyclic(|me| PluginManager {
            options,
            me: me.clone(),
            link: OnceLock::new(),
            infos: Mutex::new(BTreeMap::new()),
            chain: RwLock::new(Arc::new(Chain {
                plugins: Vec::new(),
                commands: Vec::new(),
                tools: Vec::new(),
                keys: Vec::new(),
            })),
            control: tokio::sync::Mutex::new(()),
            changes: watch::channel(0).0,
            status_dirty: Arc::new(watch::channel(0).0),
            forwarder: Mutex::new(None),
            dev_dirs: Mutex::new(BTreeMap::new()),
            logbook: LogBook::new(),
            pending: Mutex::new(BTreeSet::new()),
        })
    }

    /// For each running plugin, how many jobs were ever queued for its thread
    /// (tests use it to see that a plugin nobody needs is never woken).
    #[doc(hidden)]
    pub fn queued_jobs(&self) -> Vec<(String, usize)> {
        self.chain()
            .plugins
            .iter()
            .map(|p| (p.name().to_owned(), p.queued_jobs()))
            .collect()
    }

    /// How many faults the running plugin `name` has counted (0 when it is not running).
    #[doc(hidden)]
    pub fn faults_of(&self, name: &str) -> u32 {
        self.chain()
            .plugins
            .iter()
            .find(|p| p.name() == name)
            .map_or(0, |p| p.faults())
    }

    pub(crate) fn chain(&self) -> Arc<Chain> {
        Arc::clone(&self.chain.read().unwrap_or_else(PoisonError::into_inner))
    }

    /// The plugins installed in `plugins/`.
    pub(crate) fn installed_dirs(&self) -> Vec<(String, PathBuf)> {
        discover(&self.options.plugins_dir)
    }

    /// Every plugin directory to consider: `plugins/`, then the dev folders (a dev name wins).
    pub(crate) fn wanted_dirs(&self) -> Vec<(String, PathBuf)> {
        let mut found: BTreeMap<String, PathBuf> =
            discover(&self.options.plugins_dir).into_iter().collect();
        for (name, dir) in self
            .dev_dirs
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
        {
            found.insert(name.clone(), dir.clone());
        }
        found.into_iter().collect()
    }

    fn infos(&self) -> std::sync::MutexGuard<'_, BTreeMap<String, PluginInfo>> {
        self.infos.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn bump(&self) {
        self.changes.send_modify(|n| *n += 1);
    }

    /// Makes `plugins` the running set (and their infos).
    fn publish(&self, plugins: Vec<Arc<PluginHandle>>) {
        let (chain, infos) = Chain::build(plugins);
        {
            let mut table = self.infos();
            for info in infos {
                table.insert(info.name.clone(), info);
            }
        }
        *self.chain.write().unwrap_or_else(PoisonError::into_inner) = Arc::new(chain);
    }

    async fn start_one(
        &self,
        name: &str,
        dir: PathBuf,
        grants: Grants,
        manifest: Option<Box<Manifest>>,
    ) -> Result<Arc<PluginHandle>, String> {
        let mut config = InstanceConfig::new(name, dir, self.link.get().cloned());
        config.grants = grants;
        config.manifest = manifest.map(|m| *m);
        config.log_sink = Some(self.logbook.sink(name));
        config.peers = Some(Arc::new(crate::peers_host::ManagerPeers(self.me.clone())));
        // The directories of its libraries, for `require("@lib")`. The load plan started it only
        // once every library was there.
        let found = self.wanted_dirs();
        config.libraries = config
            .manifest
            .as_ref()
            .map(|m| {
                m.permissions
                    .dependencies
                    .keys()
                    .filter_map(|lib| found.iter().find(|(n, _)| n == lib).cloned())
                    .collect()
            })
            .unwrap_or_default();
        let dirty = Arc::clone(&self.status_dirty);
        config.status_dirty = Some(Arc::new(move || {
            dirty.send_modify(|n| *n += 1);
        }));
        config.memory_bytes = self.options.memory_bytes;
        config.budgets = self.options.budgets.clone();
        PluginHandle::start(config).await.map(Arc::new)
    }

    fn hub(&self) -> Option<UiHub> {
        self.link.get().and_then(|link| link.actions.ui())
    }

    /// Removes everything the plugin shows; a failure is announced to every window.
    fn forget_ui(&self, name: &str, failure: Option<&str>) {
        if let Some(hub) = self.hub() {
            hub.remove_plugin(name);
            if let Some(reason) = failure {
                hub.system_toast(
                    format!("plugin {name} stopped: {reason}"),
                    NoticeLevel::Warn,
                );
            }
        }
    }

    /// Stops `handle`'s plugin when it stops itself (faults, unresponsive, panic): out of the chain, `Failed`.
    fn watch_health(&self, handle: &Arc<PluginHandle>) {
        let Some(link) = self.link.get() else {
            return;
        };
        let me = self.me.clone();
        let handle = Arc::clone(handle);
        let mut health = handle.health();
        link.runtime.spawn(
            async move {
                let detail = match health.wait_for(|h| matches!(h, Health::Stopped(_))).await {
                    Ok(health) => match &*health {
                        Health::Stopped(detail) => detail.clone(),
                        Health::Running => return,
                    },
                    Err(_) => return,
                };
                let Some(manager) = me.upgrade() else {
                    return;
                };
                let _control = manager.control.lock().await;
                let chain = manager.chain();
                if !chain.plugins.iter().any(|p| Arc::ptr_eq(p, &handle)) {
                    return; // replaced or stopped on purpose
                }
                tracing::warn!(plugin = handle.name(), %detail, "plugin stopped");
                let rest = chain
                    .plugins
                    .iter()
                    .filter(|p| !Arc::ptr_eq(p, &handle))
                    .cloned()
                    .collect();
                manager.publish(rest);
                manager.forget_ui(handle.name(), Some(&detail));
                manager.announce_cancelled(&handle, &format!("the plugin stopped: {detail}"));
                manager
                    .infos()
                    .insert(handle.name().to_owned(), failed(handle.name(), detail));
                manager.bump();
                handle.stop().await;
            }
            .with_current_subscriber(),
        );
    }

    /// Starts `wanted` (those not disabled) and swaps them in for every running plugin named in `affected`.
    /// They start in dependency waves (`graph::plan`): a plugin whose dependency is missing, has the
    /// wrong version or does not run is `blocked`, and a dependency cycle fails its members.
    /// Returns what each plugin's load said. Call under `control`.
    ///
    /// A running plugin whose new version fails to load (its `init.luau` or
    /// its `plugin.toml`) keeps running as it was: its panels are put back as
    /// they were, a toast says why, and its info keeps `Loaded` with the error
    /// in `detail`. A disabled plugin, or one whose permissions now need
    /// approval, stops.
    async fn reload_set(
        &self,
        affected: &BTreeSet<String>,
        wanted: Vec<(String, PathBuf)>,
        file: &PluginsFile,
    ) -> BTreeMap<String, Result<(), String>> {
        // These reload now: a reload waiting for their tasks is taken over.
        self.pending().retain(|name| !affected.contains(name));
        let old = self.chain();
        let hub = self.hub();
        // What each running plugin shows, to put back or tidy up after.
        let saved: BTreeMap<String, Vec<PanelSpec>> = old
            .plugins
            .iter()
            .filter(|p| affected.contains(p.name()))
            .map(|p| {
                let panels = hub
                    .as_ref()
                    .map(|h| h.panels_of(p.name()))
                    .unwrap_or_default();
                (p.name().to_owned(), panels)
            })
            .collect();
        let (off, on): (Vec<_>, Vec<_>) = wanted
            .into_iter()
            .partition(|(name, _)| file.disabled.contains(name));
        let mut asking: Vec<(String, PermissionSet, Option<String>)> = Vec::new();
        let mut broken = Vec::new();
        let mut candidates: BTreeMap<String, (PathBuf, Grants, Option<Box<Manifest>>)> =
            BTreeMap::new();
        for (name, dir) in on {
            match admit(&name, &dir, file) {
                Admit::Load(grants, manifest) => {
                    candidates.insert(name, (dir, grants, manifest));
                }
                Admit::Ask(asked) => asking.push((name, asked, None)),
                Admit::Fail(error) => broken.push((name, error)),
            }
        }
        // Plugins kept running (not affected) satisfy dependencies as they are.
        let old = self.chain();
        let running: BTreeMap<String, Version> = old
            .plugins
            .iter()
            .filter(|p| !affected.contains(p.name()))
            .map(|p| (p.name().to_owned(), p.version()))
            .collect();
        // A dependent whose libraries changed since it was approved asks again, which may block
        // others: plan again until nothing moves.
        let plan = loop {
            let mut others: BTreeMap<String, String> = BTreeMap::new();
            for (name, _) in &off {
                others.insert(name.clone(), "disabled".into());
            }
            for (name, _, _) in &asking {
                others.insert(name.clone(), "waiting for approval".into());
            }
            for (name, _) in &broken {
                others.insert(name.clone(), "failed".into());
            }
            for (name, info) in self.infos().iter() {
                if !affected.contains(name) && !running.contains_key(name) {
                    others
                        .entry(name.clone())
                        .or_insert_with(|| state_phrase(info.state));
                }
            }
            let nodes: Vec<graph::Node> = candidates
                .iter()
                .map(|(name, (_, _, manifest))| node_of(name, manifest.as_deref()))
                .collect();
            let plan = graph::plan(&nodes, &running, &others);
            let version_of = |lib: &str| -> Option<Version> {
                nodes
                    .iter()
                    .find(|n| n.name == lib)
                    .map(|n| n.version)
                    .or_else(|| running.get(lib).copied())
            };
            let mut moved = None;
            for name in plan.waves.iter().flatten() {
                let Some((_, grants, Some(manifest))) = candidates.get(name) else {
                    continue;
                };
                if let Some(detail) = library_change(name, grants, manifest, file, &version_of) {
                    moved = Some((name.clone(), manifest.permissions.clone(), detail));
                    break;
                }
            }
            match moved {
                Some((name, asked, detail)) => {
                    candidates.remove(&name);
                    asking.push((name, asked, Some(detail)));
                }
                None => break plan,
            }
        };
        let mut outcome = BTreeMap::new();
        let mut fresh: Vec<Arc<PluginHandle>> = Vec::new();
        let mut late_blocked: BTreeMap<String, String> = BTreeMap::new();
        let mut failed_now: BTreeSet<String> = BTreeSet::new();
        let mut load_errors: Vec<(String, String)> = Vec::new();
        // Running plugins whose new version failed: the old one stays.
        let mut kept: BTreeMap<String, String> = BTreeMap::new();
        for (name, error) in std::mem::take(&mut broken) {
            if saved.contains_key(&name) {
                tracing::warn!(plugin = %name, %error, "plugin failed to load");
                outcome.insert(name.clone(), Err(error.clone()));
                kept.insert(name, error);
            } else {
                broken.push((name, error));
            }
        }
        for wave in &plan.waves {
            // A plugin of an earlier wave failed to load: what needs it waits.
            let mut starting = Vec::new();
            for name in wave {
                let Some((dir, grants, manifest)) = candidates.remove(name) else {
                    continue;
                };
                let needs_gone = manifest.as_ref().and_then(|m| {
                    m.permissions
                        .dependencies
                        .keys()
                        .find(|d| failed_now.contains(*d) || late_blocked.contains_key(*d))
                        .cloned()
                });
                if let Some(dep) = needs_gone {
                    let word = if failed_now.contains(&dep) {
                        "failed"
                    } else {
                        "blocked"
                    };
                    late_blocked.insert(name.clone(), format!("needs {dep}: {dep} is {word}"));
                    continue;
                }
                starting.push((name.clone(), dir, grants, manifest));
            }
            let started = join_all(starting.into_iter().map(
                |(name, dir, grants, manifest)| async move {
                    let result = self.start_one(&name, dir, grants, manifest).await;
                    (name, result)
                },
            ))
            .await;
            for (name, result) in started {
                match result {
                    Ok(handle) => {
                        outcome.insert(name, Ok(()));
                        fresh.push(handle);
                    }
                    Err(error) if saved.contains_key(&name) => {
                        tracing::warn!(plugin = %name, %error, "plugin failed to load");
                        outcome.insert(name.clone(), Err(error.clone()));
                        kept.insert(name, error);
                    }
                    Err(error) => {
                        failed_now.insert(name.clone());
                        load_errors.push((name, error));
                    }
                }
            }
        }
        {
            let mut infos = self.infos();
            for name in affected {
                infos.remove(name);
            }
            for (name, _) in &off {
                infos.insert(name.clone(), disabled(name));
            }
            for (name, asked, detail) in asking {
                let mut info = needs_approval(&name, asked);
                info.detail = detail;
                infos.insert(name, info);
            }
            for (name, error) in broken.into_iter().chain(load_errors) {
                tracing::warn!(plugin = %name, %error, "plugin failed to load");
                infos.insert(name.clone(), failed(&name, error.clone()));
                self.forget_ui(&name, Some(&error));
                outcome.insert(name, Err(error));
            }
            for (name, cycle) in &plan.cycles {
                tracing::warn!(plugin = %name, %cycle, "plugin failed to load");
                infos.insert(name.clone(), failed(name, cycle.clone()));
                outcome.insert(name.clone(), Err(cycle.clone()));
            }
            for (name, detail) in plan.blocked.iter().chain(&late_blocked) {
                infos.insert(name.clone(), blocked(name, detail.clone()));
                outcome.insert(name.clone(), Err(detail.clone()));
            }
        }
        // What stops shows nothing any more.
        for name in affected {
            let replaced = fresh.iter().any(|h| h.name() == name);
            if !replaced && !kept.contains_key(name) {
                self.forget_ui(name, None);
            }
        }
        let mut next: Vec<Arc<PluginHandle>> = old
            .plugins
            .iter()
            .filter(|p| !affected.contains(p.name()) || kept.contains_key(p.name()))
            .cloned()
            .collect();
        next.extend(fresh.iter().cloned());
        self.publish(next);
        for handle in &fresh {
            self.watch_health(handle);
        }
        let retired: Vec<_> = old
            .plugins
            .iter()
            .filter(|p| affected.contains(p.name()) && !kept.contains_key(p.name()))
            .cloned()
            .collect();
        for handle in &retired {
            let why = if fresh.iter().any(|h| h.name() == handle.name()) {
                "the plugin reloaded"
            } else {
                "the plugin stopped"
            };
            self.announce_cancelled(handle, why);
        }
        join_all(retired.iter().map(|p| p.stop())).await;
        if let Some(hub) = &hub {
            // The new version has drawn: the old version's panels it did not draw again go.
            for handle in &fresh {
                if let Some(panels) = saved.get(handle.name()) {
                    hub.drop_stale(handle.name(), panels, &handle.loaded().panels);
                }
            }
        }
        for (name, error) in &kept {
            if let Some(info) = self.infos().get_mut(name) {
                info.detail = Some(format!("reload failed, the running version stays: {error}"));
            }
            if let (Some(hub), Some(panels)) = (&hub, saved.get(name)) {
                hub.restore_plugin(name, panels);
                hub.system_toast(
                    format!("plugin {name}: reload failed, the running version stays: {error}"),
                    NoticeLevel::Warn,
                );
            }
        }
        self.bump();
        outcome
    }

    /// Reloads `name` (or everything) now, cancelling running tasks.
    async fn reload_now(&self, name: Option<&str>) -> Result<Vec<PluginInfo>, PluginError> {
        let _control = self.control.lock().await;
        let found = self.wanted_dirs();
        let file = PluginsFile::load(&self.options.plugins_file);
        match name {
            Some(name) => {
                // The plugin and everything that depends on it reload together.
                let family = self.dependents_of(name, &found);
                let mut affected: BTreeSet<String> =
                    family.iter().map(|(n, _)| n.clone()).collect();
                affected.insert(name.to_owned());
                if !found.iter().any(|(n, _)| n == name) {
                    if self.info(name).is_none() {
                        return Err(PluginError::NotFound(name.to_owned()));
                    }
                    // The directory is gone: the plugin goes with it.
                    self.reload_set(&affected, family, &file).await;
                    return Err(PluginError::NotFound(name.to_owned()));
                }
                let outcome = self.reload_set(&affected, family, &file).await;
                if let Some(Err(error)) = outcome.get(name) {
                    return Err(PluginError::Failed(error.clone()));
                }
                Ok(self.info(name).into_iter().collect())
            }
            None => {
                let mut affected: BTreeSet<String> = self.infos().keys().cloned().collect();
                affected.extend(found.iter().map(|(n, _)| n.clone()));
                self.reload_set(&affected, found, &file).await;
                Ok(self.list())
            }
        }
    }

    pub(crate) fn info(&self, name: &str) -> Option<PluginInfo> {
        let mut info = self.infos().get(name).cloned()?;
        self.decorate(&mut info);
        Some(info)
    }

    fn pending(&self) -> std::sync::MutexGuard<'_, BTreeSet<String>> {
        self.pending.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Fills in what changes while a plugin runs: its tasks, in-flight calls, pending reload.
    fn decorate(&self, info: &mut PluginInfo) {
        if let Some(handle) = self.chain().plugins.iter().find(|p| p.name() == info.name) {
            let board = handle.board();
            info.tasks = board
                .tasks()
                .into_iter()
                .map(|t| PluginTask {
                    id: t.id,
                    name: t.name,
                    started_at_ms: t.started_at_ms,
                })
                .collect();
            info.in_flight = u32::try_from(board.in_flight_count()).unwrap_or(u32::MAX);
        }
        info.reload_pending = self.pending().contains(&info.name);
    }

    /// What the running plugins of `names` are busy with, for messages; empty when idle.
    /// Another plugin's items are prefixed with its name.
    fn busy_with(&self, main: &str, names: &BTreeSet<String>) -> Vec<String> {
        let mut items = Vec::new();
        for handle in self.chain().plugins.iter() {
            if !names.contains(handle.name()) {
                continue;
            }
            for item in handle.board().describe() {
                if handle.name() == main {
                    items.push(item);
                } else {
                    items.push(format!("{}: {item}", handle.name()));
                }
            }
        }
        items
    }

    /// The plugin and every plugin that depends on it: what reloads together.
    fn family(&self, name: &str) -> BTreeSet<String> {
        let found = self.wanted_dirs();
        let mut names: BTreeSet<String> = self
            .dependents_of(name, &found)
            .into_iter()
            .map(|(n, _)| n)
            .collect();
        names.insert(name.to_owned());
        names
    }

    /// Names each running task of `handle` in a warning notice in every session it sent to:
    /// the tasks are about to be cancelled because `why`.
    fn announce_cancelled(&self, handle: &PluginHandle, why: &str) {
        // A durable job resumes after a reload or a server restart: no notice then. A plugin
        // that stops for good leaves its jobs unfinished until it loads again: say so.
        let resumes = why == "the plugin reloaded" || why == "the server stopped";
        let tasks: Vec<_> = handle
            .board()
            .tasks()
            .into_iter()
            .filter(|t| !(resumes && t.durable))
            .collect();
        if tasks.is_empty() {
            return;
        }
        let link = self.link.get();
        for task in tasks {
            tracing::warn!(plugin = handle.name(), task = %task.name, why, "a running task is cancelled");
            let Some(link) = link else { continue };
            for session in &task.sessions {
                let text = format!(
                    "plugin {}: task \"{}\" was cancelled ({why})",
                    handle.name(),
                    task.name
                );
                // A session that is gone needs no notice.
                let _ = link.actions.notice(session, NoticeLevel::Warn, text);
            }
        }
    }

    /// Waits until the family of `name` is idle, or [`RELOAD_WAIT`], then reloads it, unless
    /// another reload took the pending one meanwhile.
    fn reload_later(&self, name: String, names: BTreeSet<String>) {
        let Some(link) = self.link.get() else {
            return;
        };
        let me = self.me.clone();
        link.runtime.spawn(
            async move {
                let deadline = tokio::time::Instant::now() + RELOAD_WAIT;
                loop {
                    let Some(manager) = me.upgrade() else { return };
                    if !manager.pending().contains(&name) {
                        return;
                    }
                    let busy = !manager.busy_with(&name, &names).is_empty();
                    if !busy || tokio::time::Instant::now() >= deadline {
                        break;
                    }
                    drop(manager);
                    tokio::time::sleep(RELOAD_POLL).await;
                }
                let Some(manager) = me.upgrade() else { return };
                if !manager.pending().contains(&name) {
                    return;
                }
                // The reload takes the pending one once it is done.
                match manager.reload(Some(&name)).await {
                    Ok(_) => {
                        tracing::info!(plugin = %name, "plugin reloaded after its tasks");
                        if let Some(hub) = manager.hub() {
                            hub.system_toast(format!("plugin {name} reloaded"), NoticeLevel::Info);
                        }
                    }
                    Err(PluginError::NotFound(_)) => {}
                    Err(error) => tracing::warn!(plugin = %name, %error, "plugin reload failed"),
                }
            }
            .with_current_subscriber(),
        );
    }

    /// The version of each library `dir`'s plugin.toml depends on, as installed now.
    fn resolved_libraries(&self, dir: &Path) -> BTreeMap<String, String> {
        let Ok(Some(manifest)) = read_manifest(dir) else {
            return BTreeMap::new();
        };
        let found = self.wanted_dirs();
        manifest
            .permissions
            .dependencies
            .keys()
            .filter_map(|lib| {
                let (_, lib_dir) = found.iter().find(|(n, _)| n == lib)?;
                let version = read_manifest(lib_dir)
                    .ok()
                    .flatten()
                    .and_then(|m| m.version)
                    .unwrap_or(Version::ZERO);
                Some((lib.clone(), version.to_string()))
            })
            .collect()
    }

    /// The plugins of `found` that depend on `name`, directly or not, and `name` itself if found.
    /// A plugin.toml that no longer parses counts with the dependencies of the running instance,
    /// so that the reload replaces that instance too.
    fn dependents_of(&self, name: &str, found: &[(String, PathBuf)]) -> Vec<(String, PathBuf)> {
        let chain = self.chain();
        let deps: BTreeMap<&str, Vec<String>> = found
            .iter()
            .map(|(n, dir)| {
                let list = match read_manifest(dir) {
                    Ok(manifest) => manifest
                        .map(|m| m.permissions.dependencies.keys().cloned().collect())
                        .unwrap_or_default(),
                    Err(_) => chain
                        .plugins
                        .iter()
                        .find(|p| p.name() == n)
                        .map(|p| p.dependencies())
                        .unwrap_or_default(),
                };
                (n.as_str(), list)
            })
            .collect();
        let mut out: BTreeSet<String> = BTreeSet::from([name.to_owned()]);
        loop {
            let before = out.len();
            for (n, list) in &deps {
                if list.iter().any(|d| out.contains(d)) {
                    out.insert((*n).to_owned());
                }
            }
            if out.len() == before {
                break;
            }
        }
        found
            .iter()
            .filter(|(n, _)| out.contains(n))
            .cloned()
            .collect()
    }

    /// Sends every server topic to the plugins that hooked it. It takes the current chain for
    /// each topic, as the interceptor does, so a reload is seen at once.
    fn forward_topics(&self) {
        let Some(link) = self.link.get() else {
            return;
        };
        let Some(mut topics) = link.actions.topics() else {
            return;
        };
        let me = self.me.clone();
        let task = link.runtime.spawn(async move {
            loop {
                match topics.recv().await {
                    Ok(topic) => {
                        let Some(manager) = me.upgrade() else {
                            return;
                        };
                        for plugin in &manager.chain().plugins {
                            plugin.topic(&topic);
                        }
                    }
                    Err(broadcast::error::RecvError::Lagged(missed)) => {
                        tracing::warn!(missed, "plugins missed server topics");
                    }
                    Err(broadcast::error::RecvError::Closed) => return,
                }
            }
        });
        *self
            .forwarder
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(AbortOnDrop(task));
    }
}

#[async_trait::async_trait]
impl PluginHost for PluginManager {
    fn devtools(&self) -> Option<Arc<dyn h7_server::devtools::DevTools>> {
        self.me
            .upgrade()
            .map(|me| me as Arc<dyn h7_server::devtools::DevTools>)
    }

    fn input_hooks(&self) -> Option<Arc<dyn h7_server::input::InputHooks>> {
        Some(Arc::new(crate::input_host::ManagerHooks(self.me.clone())))
    }

    async fn start(&self, actions: Arc<dyn SessionActions>) {
        let _control = self.control.lock().await;
        let _ = self.link.set(SessionLink {
            runtime: tokio::runtime::Handle::current(),
            actions,
        });
        let wanted = self.wanted_dirs();
        let file = PluginsFile::load(&self.options.plugins_file);
        let affected = BTreeSet::new();
        self.reload_set(&affected, wanted, &file).await;
        self.forward_topics();
    }

    async fn stop(&self) {
        let _control = self.control.lock().await;
        // A reload waiting for tasks has nothing left to reload.
        self.pending().clear();
        self.forwarder
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        let chain = self.chain();
        for plugin in &chain.plugins {
            self.forget_ui(plugin.name(), None);
            self.announce_cancelled(plugin, "the server stopped");
        }
        join_all(chain.plugins.iter().map(|p| p.stop())).await;
        self.publish(Vec::new());
    }

    fn interceptor(&self) -> Arc<dyn Interceptor> {
        match self.me.upgrade() {
            Some(manager) => manager,
            // Unreachable while `self` is borrowed from an `Arc`; an empty chain passes everything.
            None => Arc::new(PassThrough),
        }
    }

    fn commands(&self) -> Vec<CommandInfo> {
        self.chain()
            .commands
            .iter()
            .map(|(info, _)| info.clone())
            .collect()
    }

    async fn run_command(
        &self,
        session_id: &str,
        name: &str,
        args: CommandArgs,
        client: Option<u64>,
    ) -> Result<(), PluginError> {
        let chain = self.chain();
        let Some((_, plugin)) = chain.commands.iter().find(|(c, _)| c.name == name) else {
            return Err(PluginError::UnknownCommand(name.to_owned()));
        };
        plugin
            .command_with(session_id, name, args, client)
            .await
            .map_err(PluginError::Failed)
    }

    async fn ui_event(
        &self,
        origin: &Origin,
        panel: &PanelSpec,
        event: UiEvent,
    ) -> Result<(), PluginError> {
        let chain = self.chain();
        let handle = chain
            .plugins
            .iter()
            .find(|p| p.name() == panel.plugin)
            .cloned()
            .ok_or_else(|| PluginError::NotFound(panel.plugin.clone()))?;
        let (_, local) =
            split_panel_id(&panel.id).ok_or_else(|| PluginError::NotFound(panel.id.clone()))?;
        let overlay = panel.region.closes_on_answer();
        // An overlay's (and an inline picker's) handlers are per window: they are kept under
        // its full id.
        let key = if overlay { panel.id.as_str() } else { local };
        handle
            .ui_event(key, overlay, event, origin.clone())
            .await
            .map_err(|message| {
                if let (Some(hub), Some(client)) = (self.hub(), origin.client) {
                    hub.toast(
                        Some(client),
                        Toast {
                            plugin: panel.plugin.clone(),
                            text: message.clone(),
                            level: NoticeLevel::Error,
                            timeout_ms: ui_limits::DEFAULT_TOAST_MS,
                        },
                    );
                }
                PluginError::Failed(message)
            })
    }

    async fn format(&self, plugin: &str, name: &str, data: &serde_json::Value) -> Option<Block> {
        let chain = self.chain();
        let handle = chain.plugins.iter().find(|p| p.name() == plugin).cloned()?;
        handle.format(name, data).await
    }

    fn keys(&self) -> Vec<KeyBinding> {
        self.chain().keys.clone()
    }

    async fn complete(
        &self,
        session_id: &str,
        command: &str,
        arg: &str,
        prefix: &str,
    ) -> Vec<String> {
        let chain = self.chain();
        match chain.commands.iter().find(|(c, _)| c.name == command) {
            Some((_, plugin)) => plugin.complete(session_id, command, arg, prefix).await,
            None => Vec::new(),
        }
    }

    fn tools(&self) -> Vec<ToolInfo> {
        self.chain()
            .tools
            .iter()
            .map(|(info, _)| info.clone())
            .collect()
    }

    async fn call_tool(
        &self,
        session_id: Option<&str>,
        name: &str,
        input: serde_json::Value,
    ) -> ToolCallResult {
        let chain = self.chain();
        match chain.tools.iter().find(|(t, _)| t.name == name) {
            Some((_, plugin)) => plugin.tool_for(session_id, name, input).await,
            None => ToolCallResult {
                text: format!("unknown tool: {name}"),
                is_error: true,
            },
        }
    }

    async fn status(&self, cx: &StatusCx) -> Vec<StatusSegment> {
        let chain = self.chain();
        let mut segments = Vec::new();
        for plugin in &chain.plugins {
            if !plugin.loaded().status {
                continue;
            }
            if let Some(text) = plugin.status(cx).await {
                segments.push(StatusSegment {
                    plugin: plugin.name().to_owned(),
                    text,
                });
            }
        }
        segments
    }

    fn list(&self) -> Vec<PluginInfo> {
        let mut list: Vec<PluginInfo> = self.infos().values().cloned().collect();
        for info in &mut list {
            self.decorate(info);
        }
        list
    }

    async fn reload_with(
        &self,
        name: Option<&str>,
        mode: ReloadMode,
    ) -> Result<Vec<PluginInfo>, PluginError> {
        let Some(name) = name else {
            if mode == ReloadMode::Refuse {
                for handle in self.chain().plugins.iter() {
                    let running = handle.board().describe();
                    if !running.is_empty() {
                        return Err(PluginError::Busy {
                            plugin: handle.name().to_owned(),
                            running,
                        });
                    }
                }
            }
            return self.reload(None).await;
        };
        if mode == ReloadMode::Force {
            return self.reload(Some(name)).await;
        }
        let names = self.family(name);
        let running = self.busy_with(name, &names);
        if running.is_empty() {
            return self.reload(Some(name)).await;
        }
        if mode == ReloadMode::Refuse {
            return Err(PluginError::Busy {
                plugin: name.to_owned(),
                running,
            });
        }
        // From the file watcher: wait. A second change while pending keeps it pending.
        if self.pending().insert(name.to_owned()) {
            tracing::info!(plugin = %name, running = %running.join(", "), "plugin reload waits for its tasks");
            if let Some(hub) = self.hub() {
                let count = running.len();
                let plural = if count == 1 { "" } else { "s" };
                hub.system_toast(
                    format!(
                        "plugin {name} changed; reload waits for {count} running task{plural}: {} (h7 plugin reload {name} --force to reload now)",
                        running.join(", ")
                    ),
                    NoticeLevel::Info,
                );
            }
            self.reload_later(name.to_owned(), names);
            self.bump();
        }
        Ok(self.info(name).into_iter().collect())
    }

    async fn reload(&self, name: Option<&str>) -> Result<Vec<PluginInfo>, PluginError> {
        let result = self.reload_now(name).await;
        // This reload takes any reload that waited.
        match name {
            Some(name) => {
                self.pending().remove(name);
            }
            None => self.pending().clear(),
        }
        self.bump();
        result.map(|infos| {
            infos
                .into_iter()
                .map(|mut info| {
                    self.decorate(&mut info);
                    info
                })
                .collect()
        })
    }

    async fn set_enabled(&self, name: &str, enabled: bool) -> Result<PluginInfo, PluginError> {
        let _control = self.control.lock().await;
        let found = self.wanted_dirs();
        let present = found.iter().any(|(n, _)| n == name);
        if !present && self.info(name).is_none() {
            return Err(PluginError::NotFound(name.to_owned()));
        }
        let mut file = PluginsFile::load(&self.options.plugins_file);
        if enabled {
            file.disabled.remove(name);
        } else {
            file.disabled.insert(name.to_owned());
        }
        file.save(&self.options.plugins_file)
            .map_err(|error| PluginError::Failed(format!("cannot save plugins.json: {error}")))?;
        // Its dependents follow it: blocked while it is off, back when it is on.
        let mut wanted = self.dependents_of(name, &found);
        let mut affected: BTreeSet<String> = wanted.iter().map(|(n, _)| n.clone()).collect();
        affected.insert(name.to_owned());
        if !enabled {
            // Disabled by the file just written, whatever the directory says.
            if !present {
                wanted.push((name.to_owned(), PathBuf::new()));
            }
            self.reload_set(&affected, wanted, &file).await;
        } else {
            let outcome = self.reload_set(&affected, wanted, &file).await;
            if let Some(Err(error)) = outcome.get(name) {
                return Err(PluginError::Failed(error.clone()));
            }
        }
        self.info(name)
            .ok_or_else(|| PluginError::NotFound(name.to_owned()))
    }

    async fn approve(
        &self,
        name: &str,
        permissions: &PermissionSet,
        approved: bool,
    ) -> Result<PluginInfo, PluginError> {
        let _control = self.control.lock().await;
        let found = self.wanted_dirs();
        let dir = found.iter().find(|(n, _)| n == name).cloned();
        if dir.is_none() && self.info(name).is_none() {
            return Err(PluginError::NotFound(name.to_owned()));
        }
        let mut file = PluginsFile::load(&self.options.plugins_file);
        // Its dependents reload with it (they may wait for it, or stop waiting).
        let mut wanted = self.dependents_of(name, &found);
        let mut affected: BTreeSet<String> = wanted.iter().map(|(n, _)| n.clone()).collect();
        affected.insert(name.to_owned());
        let save = |file: &PluginsFile| {
            file.save(&self.options.plugins_file)
                .map_err(|error| PluginError::Failed(format!("cannot save plugins.json: {error}")))
        };
        if !approved {
            file.approved.remove(name);
            file.approved_libraries.remove(name);
            file.disabled.insert(name.to_owned());
            save(&file)?;
            if dir.is_none() {
                wanted.push((name.to_owned(), PathBuf::new()));
            }
            self.reload_set(&affected, wanted, &file).await;
            return self
                .info(name)
                .ok_or_else(|| PluginError::NotFound(name.to_owned()));
        }
        let Some(dir) = dir else {
            return Err(PluginError::NotFound(name.to_owned()));
        };
        let asked = match read_manifest(&dir.1) {
            Ok(Some(manifest)) => manifest.permissions,
            Ok(None) => PermissionSet::default(),
            Err(error) => return Err(PluginError::Failed(error)),
        };
        if asked != permissions.clone().normalized() {
            return Err(PluginError::Stale(
                "plugin.toml changed since you were asked; look again".to_owned(),
            ));
        }
        if !asked.is_empty() {
            file.approved.insert(name.to_owned(), asked);
        }
        // The library versions it loads now are part of what the user approved.
        let resolved = self.resolved_libraries(&dir.1);
        if resolved.is_empty() {
            file.approved_libraries.remove(name);
        } else {
            file.approved_libraries.insert(name.to_owned(), resolved);
        }
        file.disabled.remove(name);
        save(&file)?;
        let outcome = self.reload_set(&affected, wanted, &file).await;
        if let Some(Err(error)) = outcome.get(name) {
            return Err(PluginError::Failed(error.clone()));
        }
        self.info(name)
            .ok_or_else(|| PluginError::NotFound(name.to_owned()))
    }

    fn changes(&self) -> watch::Receiver<u64> {
        self.changes.subscribe()
    }

    fn status_dirty(&self) -> watch::Receiver<u64> {
        self.status_dirty.subscribe()
    }

    fn settings(&self) -> Vec<SettingInfo> {
        self.chain()
            .plugins
            .iter()
            .flat_map(|plugin| plugin.loaded().settings.iter().cloned())
            .collect()
    }
}

#[async_trait::async_trait]
impl Interceptor for PluginManager {
    async fn intercept(
        &self,
        session_id: &str,
        event: AgentEvent,
        after: &mut AfterRecord,
    ) -> Vec<AgentEvent> {
        // Clone the Arc and let go of the lock: a reload swaps the chain without waiting for events in flight.
        let chain = self.chain();
        let mut event = event;
        for plugin in &chain.plugins {
            if !plugin.hooks(event.type_name()) {
                continue; // not interested: no thread hop
            }
            let HookResult {
                event: next,
                after: asked,
            } = plugin.hook(session_id, event).await;
            after.approvals.extend(asked.approvals);
            match next {
                Some(next) => event = next,
                None => return Vec::new(), // dropped: later plugins never see it
            }
        }
        vec![event]
    }
}

struct PassThrough;

#[async_trait::async_trait]
impl Interceptor for PassThrough {
    async fn intercept(&self, _: &str, event: AgentEvent, _: &mut AfterRecord) -> Vec<AgentEvent> {
        vec![event]
    }
}
