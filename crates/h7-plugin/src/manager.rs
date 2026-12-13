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

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, PoisonError, RwLock, Weak};

use futures_util::future::join_all;
use h7_protocol::event::{AgentEvent, NoticeLevel};
use h7_protocol::paths;
use h7_protocol::plugin::{
    CommandInfo, KeyBinding, PermissionSet, PluginInfo, PluginState, SettingInfo, StatusSegment,
    ToolCallResult, ToolInfo,
};
use h7_protocol::ui::{
    Block, PanelSpec, Region, Toast, UiEvent, limits as ui_limits, split_panel_id,
};
use h7_server::bus::{AfterRecord, Interceptor};
use h7_server::plugins::{CommandArgs, Origin, PluginError, PluginHost, SessionActions, StatusCx};
use h7_server::ui::UiHub;
use tokio::sync::{broadcast, watch};
use tracing::instrument::WithSubscriber;

use crate::config::{PluginsFile, discover};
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
    /// Running plugins in name order.
    plugins: Vec<Arc<PluginHandle>>,
    /// Who holds each command and tool name: the first plugin in name order.
    commands: Vec<(CommandInfo, Arc<PluginHandle>)>,
    tools: Vec<(ToolInfo, Arc<PluginHandle>)>,
    /// `h7.key` bindings; the first plugin in name order holds a key.
    keys: Vec<KeyBinding>,
}

impl Chain {
    /// Also the `PluginInfo` of every plugin in it.
    fn build(mut plugins: Vec<Arc<PluginHandle>>) -> (Chain, Vec<PluginInfo>) {
        plugins.sort_by(|a, b| a.name().cmp(b.name()));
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

fn disabled(name: &str) -> PluginInfo {
    PluginInfo {
        name: name.to_owned(),
        state: PluginState::Disabled,
        detail: None,
        commands: Vec::new(),
        tools: Vec::new(),
        status: false,
        permissions: None,
    }
}

pub struct PluginManager {
    options: ManagerOptions,
    me: Weak<PluginManager>,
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
}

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

    pub(crate) fn chain(&self) -> Arc<Chain> {
        Arc::clone(&self.chain.read().unwrap_or_else(PoisonError::into_inner))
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
    /// Returns what each started plugin's load said. Call under `control`.
    async fn reload_set(
        &self,
        affected: &BTreeSet<String>,
        wanted: Vec<(String, PathBuf)>,
        file: &PluginsFile,
    ) -> BTreeMap<String, Result<(), String>> {
        for name in affected {
            self.forget_ui(name, None);
        }
        let (off, on): (Vec<_>, Vec<_>) = wanted
            .into_iter()
            .partition(|(name, _)| file.disabled.contains(name));
        let mut asking = Vec::new();
        let mut broken = Vec::new();
        let mut to_start = Vec::new();
        for (name, dir) in on {
            match admit(&name, &dir, file) {
                Admit::Load(grants, manifest) => to_start.push((name, dir, grants, manifest)),
                Admit::Ask(asked) => asking.push((name, asked)),
                Admit::Fail(error) => broken.push((name, error)),
            }
        }
        let mut outcome = BTreeMap::new();
        let started = join_all(to_start.into_iter().map(
            |(name, dir, grants, manifest)| async move {
                let result = self.start_one(&name, dir, grants, manifest).await;
                (name, result)
            },
        ))
        .await;
        let mut fresh = Vec::new();
        {
            let mut infos = self.infos();
            for name in affected {
                infos.remove(name);
            }
            for (name, _) in &off {
                infos.insert(name.clone(), disabled(name));
            }
            for (name, asked) in asking {
                infos.insert(name.clone(), needs_approval(&name, asked));
            }
            for (name, error) in broken {
                tracing::warn!(plugin = %name, %error, "plugin failed to load");
                infos.insert(name.clone(), failed(&name, error.clone()));
                self.forget_ui(&name, Some(&error));
                outcome.insert(name, Err(error));
            }
            for (name, result) in started {
                match result {
                    Ok(handle) => {
                        outcome.insert(name, Ok(()));
                        fresh.push(handle);
                    }
                    Err(error) => {
                        tracing::warn!(plugin = %name, %error, "plugin failed to load");
                        infos.insert(name.clone(), failed(&name, error.clone()));
                        self.forget_ui(&name, Some(&error));
                        outcome.insert(name, Err(error));
                    }
                }
            }
        }
        let old = self.chain();
        let mut next: Vec<Arc<PluginHandle>> = old
            .plugins
            .iter()
            .filter(|p| !affected.contains(p.name()))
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
            .filter(|p| affected.contains(p.name()))
            .cloned()
            .collect();
        join_all(retired.iter().map(|p| p.stop())).await;
        self.bump();
        outcome
    }

    pub(crate) fn info(&self, name: &str) -> Option<PluginInfo> {
        self.infos().get(name).cloned()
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
        self.forwarder
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        let chain = self.chain();
        for plugin in &chain.plugins {
            self.forget_ui(plugin.name(), None);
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
        let overlay = panel.region == Region::Overlay;
        // An overlay's handlers are per window: they are kept under its full id.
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
        self.infos().values().cloned().collect()
    }

    async fn reload(&self, name: Option<&str>) -> Result<Vec<PluginInfo>, PluginError> {
        let _control = self.control.lock().await;
        let found = self.wanted_dirs();
        let file = PluginsFile::load(&self.options.plugins_file);
        match name {
            Some(name) => {
                let Some(dir) = found.into_iter().find(|(n, _)| n == name) else {
                    if self.info(name).is_none() {
                        return Err(PluginError::NotFound(name.to_owned()));
                    }
                    // The directory is gone: the plugin goes with it.
                    let affected = BTreeSet::from([name.to_owned()]);
                    self.reload_set(&affected, Vec::new(), &file).await;
                    return Err(PluginError::NotFound(name.to_owned()));
                };
                let affected = BTreeSet::from([name.to_owned()]);
                let outcome = self.reload_set(&affected, vec![dir], &file).await;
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

    async fn set_enabled(&self, name: &str, enabled: bool) -> Result<PluginInfo, PluginError> {
        let _control = self.control.lock().await;
        let dir = self.wanted_dirs().into_iter().find(|(n, _)| n == name);
        if dir.is_none() && self.info(name).is_none() {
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
        let affected = BTreeSet::from([name.to_owned()]);
        let wanted: Vec<_> = dir.into_iter().collect();
        if !enabled {
            // Disabled by the file just written, whatever the directory says.
            let wanted = if wanted.is_empty() {
                vec![(name.to_owned(), PathBuf::new())]
            } else {
                wanted
            };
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
        let dir = self.wanted_dirs().into_iter().find(|(n, _)| n == name);
        if dir.is_none() && self.info(name).is_none() {
            return Err(PluginError::NotFound(name.to_owned()));
        }
        let mut file = PluginsFile::load(&self.options.plugins_file);
        let affected = BTreeSet::from([name.to_owned()]);
        let save = |file: &PluginsFile| {
            file.save(&self.options.plugins_file)
                .map_err(|error| PluginError::Failed(format!("cannot save plugins.json: {error}")))
        };
        if !approved {
            file.approved.remove(name);
            file.disabled.insert(name.to_owned());
            save(&file)?;
            let wanted = vec![dir.unwrap_or_else(|| (name.to_owned(), PathBuf::new()))];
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
        file.disabled.remove(name);
        save(&file)?;
        let outcome = self.reload_set(&affected, vec![dir], &file).await;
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
