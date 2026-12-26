//! The plugin API v2 runtime in the server (design spec 7): schema 3
//! plugins in `<home>/scripts` run here, each in its own VM on the
//! h7-api worker pool, next to the v1 runtime ([`crate::plugins`]) until
//! M8 has ported every v1 plugin.
//!
//! At start, before the server takes its first request, the runtime
//! reads each schema 3 folder's manifest and grants the plugin the
//! services it declares, so its commands and keys are listed and bound
//! from the first `commands.list` and `ui.load`. Eager plugins load on
//! the runtime's thread; a lazy one when one of its `[load] on` triggers
//! happens (spec 7.3): so far a command or a key. A v2 plugin wins over a
//! v1 plugin or loose script of the same name (h7-lua skips those), with
//! a log line. A schema 3 folder the runtime refuses, or an eager plugin
//! that does not load, gives one notice.
//! A dev folder (`h7 plugin dev`) replaces an installed plugin of its
//! name, runs as Unverified, and reloads when one of its files is saved
//! ([`dev`]).
//!
//! Faults follow spec 7.4, one [`FaultBook`] per plugin: an error's text
//! goes only to `server.log`; a VM that runs out of memory or crashes is
//! made again once, and a plugin that keeps failing is turned off (its
//! segments go, and one notice says so).
//!
//! A command that names one of H7's built-ins is refused; of two plugins
//! that declare one command, the first by name keeps it. Keys go through
//! the same key map rules as v1's ([`h7_lua::keymap`]): written the way
//! clients send them, never one of H7's own, and `config.toml [keys]`
//! rebinds them. They are resolved in one map with the window's v1 keys,
//! so a key goes to whoever wins it by that map's order (the user's own
//! keys, then tier, then plugin name).
//!
//! The services wired so far are UI (segments, the simple components)
//! and Input (commands and key maps), in [`views`], and the generated
//! Log and Tasks hosts, in [`hosts`]. The other hosts in
//! [`crate::services`] are not wired yet: `h7:GetService` refuses them
//! with `h7/unavailable`.

pub mod asker;
pub mod consent;
mod data;
mod dev;
mod hosts;
mod language;
mod linked;
mod manage;
pub(crate) use manage::VmTools;
mod ports;
mod power;
mod reach;
mod rows;
mod settings_keys;
mod system;
mod views;
pub mod wired;

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, RecvTimeoutError, TryRecvError};
use std::sync::{Arc, Mutex, MutexGuard, Weak};
use std::thread;
use std::time::{Duration, Instant};

use h7_api::rt::faults::{FaultBook, Stamps, Verdict};
use h7_api::rt::lazy::{self, Cause, Happening, Lazy};
use h7_api::rt::{Budgets, Entry, Exports, Fault, Pool, VmConfig, VmHandle};
use h7_api::{Grant, ServiceRegistry};
use h7_lua::keymap::{self, Action, Keymap, Mode, Overrides, Tier};
use h7_lua::{ScriptCommand, V2Folders};
use h7_manifest::Manifest;
use h7_protocol::view::Node;
use h7_protocol::{KeyBinding, Level};

use crate::hub::Hub;
use crate::log;
use crate::services::Caller;
use crate::services::log::LogService;
use crate::services::tasks::TasksService;

/// How long a caller waits for a VM's answer: a load, a command, a key.
const ANSWER: Duration = Duration::from_secs(5);

/// How often queued handlers (an Observer's OnChange, say) and due tasks
/// are run.
const PUMP: Duration = Duration::from_millis(50);

/// Every how many pumps `config.toml [plugins]` is read again for
/// Settings.
const CONFIG_EVERY: u32 = 10;

/// How long the runtime waits for the hub it belongs to.
const HUB_WAIT: Duration = Duration::from_secs(10);

/// How long `ui.load` waits for the eager plugins (themes and motion among
/// them) at start, so a window starts with their palette and motion.
const READY_WAIT: Duration = Duration::from_secs(5);

/// H7's own commands, from `builtin.luau` and `/plugin`: no v2 plugin
/// takes one.
fn builtin_commands() -> &'static BTreeSet<String> {
    static NAMES: std::sync::OnceLock<BTreeSet<String>> = std::sync::OnceLock::new();
    NAMES.get_or_init(|| {
        let mut names: BTreeSet<String> = include_str!("builtin.luau")
            .split("h7.command(\"")
            .skip(1)
            .filter_map(|rest| rest.split('"').next())
            .map(str::to_string)
            .collect();
        names.insert("plugin".to_string());
        names
    })
}

/// One schema 3 plugin found in the plugin folder.
struct Plugin {
    dir: PathBuf,
    manifest: Manifest,
    grant: Grant,
    vm: Option<VmHandle>,
    /// Its faults, across its VMs.
    book: FaultBook,
    /// Its VM died and a new one is loading.
    reloading: bool,
}

/// A segment's latest tree in each window, which the surface manager
/// draws.
type Drawn = Arc<Mutex<BTreeMap<u64, Node>>>;

#[derive(Default)]
struct State {
    plugins: BTreeMap<String, Plugin>,
    /// The dev folders (`h7 plugin dev`) and their files ([`dev`]).
    dev: dev::Watch,
    lazy: Lazy,
    /// Each command a v2 plugin runs, and that plugin.
    commands: BTreeMap<String, String>,
    /// Each segment's tree, by (plugin, id).
    segments: BTreeMap<(String, String), Drawn>,
    /// The key map lines logged already, so each is said once.
    said: BTreeSet<String>,
    /// Notices for the next window that loads: what went wrong at start,
    /// before any window was there.
    notices: Vec<String>,
    /// Whether a plugin is H7's default as shipped, by name: its keys are
    /// in the official tier.
    official: BTreeMap<String, bool>,
    /// `config.toml [plugins]` as Settings last read it.
    config: Option<toml::Table>,
    /// The thread folders the `file:` and `folder:` triggers have seen.
    opened: BTreeSet<PathBuf>,
    /// The windows the segments were last rendered for.
    windows: Vec<u64>,
    /// `Input:Idle`'s wait, by plugin: the `idle` key each window sends
    /// after that long without input.
    idle: BTreeMap<String, u64>,
    /// The working line's words `UI:SetWorkingWords` set last, and its
    /// plugin.
    words: Option<(String, h7_protocol::UiPiece)>,
}

struct Inner {
    /// Itself, for what outlives a call (a float's events).
    me: Weak<Inner>,
    hub: Weak<Hub>,
    home: PathBuf,
    pool: Pool,
    registry: Arc<ServiceRegistry>,
    log: Arc<LogService>,
    tasks: Arc<TasksService>,
    /// The M4 hosts wired to v2 plugins ([`wired`]).
    core: wired::Core,
    /// Plugins:Export and Plugins:Get across the VMs ([`linked`]).
    exports: Arc<Exports>,
    /// The plugins being booted now, on any thread.
    booting: Mutex<BTreeSet<String>>,
    /// What `UI:Decorate` draws ([`rows`]).
    decorations: rows::Decorations,
    /// The Tools host and the Plugins manage writes ([`manage`]).
    extra: manage::Extra,
    state: Mutex<State>,
}

thread_local! {
    /// The plugins this thread is booting, outermost first: a dependency
    /// among them is a cycle, not a load to wait for.
    static BOOTING_HERE: std::cell::RefCell<Vec<String>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// The v2 runtime: one per server.
pub struct Runtime {
    inner: Arc<Inner>,
}

/// What became of a v2 command or key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ran {
    /// Its `Run` ran.
    Done,
    /// The plugin registered no `Run` for it.
    Unhandled,
    /// The plugin did not load, is off, or its `Run` failed: why, in
    /// words safe to show (the error itself is only logged).
    Failed(String),
    /// No answer in time; it may still finish.
    Late,
}

impl Runtime {
    /// Starts the runtime for the hub being built: the plugins of
    /// `<home>/scripts` are read now, and the eager ones load once the
    /// hub is whole.
    pub fn start(hub: Weak<Hub>, home: &Path) -> Runtime {
        let inner = Arc::new_cyclic(|me: &Weak<Inner>| {
            let mut registry = ServiceRegistry::new();
            views::install(&mut registry, me);
            linked::install(&mut registry, me);
            let wired = hosts::install(&mut registry, me);
            let core = wired::install(&mut registry, me, home);
            let extra = manage::install(&mut registry, me, home);
            Inner {
                me: me.clone(),
                hub: hub.clone(),
                home: home.to_path_buf(),
                pool: Pool::default(),
                registry: Arc::new(registry),
                log: wired.log,
                tasks: wired.tasks,
                core,
                exports: Exports::new(),
                booting: Mutex::default(),
                decorations: rows::Decorations::default(),
                extra,
                state: Mutex::default(),
            }
        });
        let disabled = crate::plugins::disabled_in(home).unwrap_or_default();
        let (found, refused, dev) = dev::overlay(home, &disabled, discover(home, &disabled));
        inner.dev_started(dev);
        let eager = inner.add(found, refused);
        let runner = Arc::downgrade(&inner);
        thread::Builder::new()
            .name("plugins-v2".into())
            .spawn(move || run(runner, eager))
            .map_err(|e| log::write(format!("plugins v2: cannot start: {e}")))
            .ok();
        Runtime { inner }
    }

    /// The M4 hosts v2 plugins use: the hub tells them what changed.
    pub fn core(&self) -> &wired::Core {
        &self.inner.core
    }

    /// The plugin folders this runtime runs: v1 skips them.
    pub fn folders(&self) -> V2Folders {
        let state = self.inner.state();
        Arc::new(state.plugins.values().map(|p| p.dir.clone()).collect())
    }

    /// Waits, at most [`READY_WAIT`], for the eager plugins to have loaded
    /// (or failed to): `ui.load` then holds the theme and motion they set.
    pub fn wait_ready(&self) {
        let until = Instant::now() + READY_WAIT;
        let ready = &self.inner.core.ready;
        while !ready.load(std::sync::atomic::Ordering::Relaxed) && Instant::now() < until {
            thread::sleep(Duration::from_millis(5));
        }
    }

    /// Whether a plugin serves the agent tools in `cwd`: one enabled there
    /// (not in its `.h7/config.toml [plugins] disabled`) declares any.
    pub fn has_tools_for(&self, cwd: &Path) -> bool {
        let enabled = crate::mcp::folder_enabled(cwd);
        !self.inner.extra.tools.list(&enabled).is_empty()
    }

    /// The tools of `thread`, whose folder is `cwd`, as its MCP
    /// connection serves them (design spec 10.1).
    pub(crate) fn thread_tools(
        &self,
        thread: &str,
        cwd: &Path,
    ) -> crate::services::tools::ThreadTools<VmTools> {
        crate::services::tools::ThreadTools::new(
            Arc::clone(&self.inner.extra.tools),
            manage::VmTools(Arc::downgrade(&self.inner)),
            thread,
            Box::new(crate::mcp::folder_enabled(cwd)),
        )
    }

    /// The notices kept for the next window that loads, once.
    pub fn take_notices(&self) -> Vec<String> {
        std::mem::take(&mut self.inner.state().notices)
    }

    /// The commands v2 plugins run, loaded or not, by name.
    pub fn commands(&self) -> Vec<ScriptCommand> {
        let state = self.inner.state();
        let mut out = Vec::new();
        for (command, name) in &state.commands {
            let Some(decl) =
                (state.plugins.get(name)).and_then(|p| p.manifest.commands.get(command))
            else {
                continue;
            };
            out.push(ScriptCommand {
                name: command.clone(),
                description: decl.description.clone(),
                script: format!("{name}/src/init.luau"),
                builtin: false,
            });
        }
        out
    }

    /// Runs `/name args` if a v2 plugin has it: `None` when none does.
    #[cfg(test)]
    pub fn run_command(&self, name: &str, args: &str, window: u64) -> Option<Ran> {
        self.run_command_in(name, args, window, None)
    }

    /// [`Runtime::run_command`] for thread `session` (the request's);
    /// without one, the thread the window shows.
    pub fn run_command_in(
        &self,
        name: &str,
        args: &str,
        window: u64,
        session: Option<&str>,
    ) -> Option<Ran> {
        let plugin = self.inner.state().commands.get(name).cloned()?;
        let vm = match self.inner.ensure(&plugin, &Happening::Command(name)) {
            Ok(vm) => vm,
            Err(ran) => return Some(ran),
        };
        let invocation = self.inner.invocation(&plugin, window, args, session);
        let ran = views::run_command(&vm, name, invocation);
        Some(self.inner.answer(&plugin, &vm, ran))
    }

    /// Waits, at most `up_to`, for the eager plugins to have loaded: what
    /// they set as they load (`Input:Idle`, the working words) is then in
    /// a window's `ui.load`. Whether they had.
    pub fn wait_loaded(&self, up_to: Duration) -> bool {
        let until = Instant::now() + up_to;
        loop {
            if self.inner.loaded() {
                return true;
            }
            if Instant::now() >= until {
                return false;
            }
            thread::sleep(Duration::from_millis(5));
        }
    }

    /// The keys v2 plugins bind, after the key map's rules: their
    /// manifests' `[keys]`, or what `config.toml [keys]` binds instead,
    /// less those a window's v1 keys `v1` win.
    pub fn bindings(&self, v1: &[KeyBinding]) -> Vec<KeyBinding> {
        let (map, owners) = self.inner.keymap(v1);
        let mut out = Vec::new();
        for binding in map.bindings.iter().filter(|b| b.mode != Mode::Surface) {
            let after_ms = (owners.get(&binding.action))
                .and_then(|(plugin, action)| self.inner.key_decl(plugin, action))
                .and_then(|decl| decl.after_ms);
            for key in &binding.keys {
                out.push(KeyBinding {
                    key: key.clone(),
                    description: binding.desc.clone(),
                    after_ms,
                    action: Some(binding.action.clone()),
                });
            }
        }
        // `Input:Idle`: the first plugin's, by name, as one window idles
        // into one screen.
        if let Some((plugin, after_ms)) = self.inner.state().idle.iter().next() {
            out.push(KeyBinding {
                key: "idle".into(),
                description: format!("{plugin} after {} s idle", after_ms / 1000),
                after_ms: Some(*after_ms),
                action: Some(format!("{plugin}.idle")),
            });
        }
        out
    }

    /// The working line's words a v2 plugin set, as the `words` piece.
    pub fn words(&self) -> Option<h7_protocol::UiPiece> {
        self.inner
            .state()
            .words
            .as_ref()
            .map(|(_, piece)| piece.clone())
    }

    /// Runs the action bound to `key`, if a v2 plugin binds it, over the
    /// window's v1 keys `v1`: `None` when none does.
    pub fn key(&self, key: &str, v1: &[KeyBinding], window: u64) -> Option<Ran> {
        if key == "idle" {
            let plugin = self.inner.state().idle.keys().next().cloned();
            if let Some(plugin) = plugin {
                let vm = match self.inner.ensure(&plugin, &Happening::Key("idle")) {
                    Ok(vm) => vm,
                    Err(ran) => return Some(ran),
                };
                let invocation = self.inner.invocation(&plugin, window, "", None);
                let ran = views::run_key(&vm, views::IDLE, invocation);
                return Some(self.inner.answer(&plugin, &vm, ran));
            }
        }
        let (map, owners) = self.inner.keymap(v1);
        let id = (map.bindings.iter())
            .filter(|b| b.mode != Mode::Surface)
            .find(|b| b.keys.iter().any(|k| k == key))
            .map(|b| b.action.clone())?;
        let (plugin, action) = owners.get(&id).cloned()?;
        let vm = match self.inner.ensure(&plugin, &Happening::Key(&id)) {
            Ok(vm) => vm,
            Err(ran) => return Some(ran),
        };
        let invocation = self.inner.invocation(&plugin, window, "", None);
        let ran = views::run_key(&vm, &action, invocation);
        Some(self.inner.answer(&plugin, &vm, ran))
    }
}

impl Inner {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// What a command or key of `plugin` gets: its window, its arguments,
    /// and the thread the window shows.
    fn invocation(
        &self,
        plugin: &str,
        window: u64,
        args: &str,
        session: Option<&str>,
    ) -> views::Invocation {
        let grant = (self.state().plugins.get(plugin)).map(|p| p.grant.clone());
        let session = session.map(str::to_string).or_else(|| {
            (self.hub.upgrade())
                .and_then(|hub| hub.client(window))
                .and_then(|c| c.session)
        });
        views::Invocation {
            window,
            args: args.to_string(),
            session,
            wired: grant.map(|g| (self.core.clone(), g)),
        }
    }

    /// The plugin's VM, loading it first if `happening` is one of its
    /// triggers (or waiting for a load already under way). Otherwise why
    /// there is none: it failed to load, is off, or did not load in time.
    fn ensure(&self, plugin: &str, happening: &Happening<'_>) -> Result<VmHandle, Ran> {
        // One turned off for faults is on again once its files changed.
        self.revive(plugin);
        let fired = {
            let mut state = self.state();
            if let Some(p) = state.plugins.get(plugin) {
                if p.book.is_off() {
                    return Err(Ran::Failed(format!("{plugin} is turned off")));
                }
                if let Some(vm) = p.vm.clone() {
                    return Ok(vm);
                }
            }
            state.lazy.fire(happening)
        };
        for name in fired {
            self.load(&name);
        }
        // Another caller may be loading it: wait for that load.
        let since = Instant::now();
        loop {
            let state = self.state();
            let found = state.plugins.get(plugin);
            if let Some(vm) = found.and_then(|p| p.vm.clone()) {
                return Ok(vm);
            }
            let reloading = found.is_some_and(|p| p.reloading);
            if !state.lazy.is_loading(plugin) && !reloading {
                let why = if found.is_some_and(|p| p.book.is_off()) {
                    "is turned off"
                } else if state.lazy.failure(plugin).is_some() {
                    "did not load"
                } else {
                    "is not loaded"
                };
                return Err(Ran::Failed(format!("{plugin} {why}")));
            }
            if since.elapsed() > ANSWER {
                return Err(Ran::Late);
            }
            drop(state);
            thread::sleep(Duration::from_millis(5));
        }
    }

    /// Reads the plugins found, plans their loads and gives each command
    /// its plugin: the eager plugins, to load once the hub is whole. Each
    /// folder refused, here or in [`discover`], gets one notice.
    fn add(&self, found: Vec<Plugin>, mut refused: Vec<String>) -> Vec<String> {
        let mut state = self.state();
        for plugin in found {
            let name = plugin.manifest.name.clone();
            for (trigger, why) in unheard(&on(&plugin.manifest)) {
                log::write(format!(
                    "plugins v2: {name}: [load] on {trigger:?} never fires: {why}"
                ));
            }
            match lazy::plan(
                &on(&plugin.manifest),
                plugin.manifest.load.eager,
                &plugin.grant,
            ) {
                Ok(load) => {
                    state.lazy.add(name.clone(), load);
                    self.extra.declare(&plugin);
                }
                Err(why) => {
                    log::write(format!("plugins v2: {name}: [load] {why}; not loaded"));
                    refused.push(name);
                    continue;
                }
            }
            let v1 = (plugin.dir.parent())
                .is_some_and(|scripts| scripts.join(format!("{name}.luau")).is_file())
                || plugin.dir.join("init.luau").is_file();
            if v1 {
                log::write(format!(
                    "plugins v2: {name}: the v2 plugin wins over the v1 one"
                ));
            }
            for command in plugin.manifest.commands.keys() {
                if builtin_commands().contains(command) {
                    log::write(format!(
                        "plugins v2: {name}: /{command} is H7's own; the plugin's is left out"
                    ));
                    continue;
                }
                match state.commands.get(command) {
                    Some(first) => log::write(format!(
                        "plugins v2: {name}: /{command} is {first}'s; {name}'s is left out"
                    )),
                    None => {
                        state.commands.insert(command.clone(), name.clone());
                    }
                }
            }
            state.plugins.insert(name, plugin);
        }
        refused.sort();
        for folder in refused {
            state.notices.push(format!(
                "plugin {folder} did not load: its plugin.toml was refused (details in server.log)"
            ));
        }
        state.lazy.start()
    }

    /// The key map over the v2 plugins' actions and a window's v1 keys
    /// `v1`, with `config.toml [keys]`, keeping only v2's bindings, and
    /// each v2 action's (plugin, action) by id. What is wrong in it for v2
    /// is logged, once.
    fn keymap(&self, v1: &[KeyBinding]) -> (Keymap, BTreeMap<String, (String, String)>) {
        // With no hub (unit tests), config.toml is read from the home.
        let keys = match self.hub.upgrade() {
            Some(hub) => hub.core.setting("keys"),
            None => h7_core::config::get(&self.home, &["keys"]).ok().flatten(),
        };
        let user = keys
            .map(|keys| Overrides::read(&keys).0)
            .unwrap_or_default();
        let mut state = self.state();
        let names: Vec<String> = (state.plugins.keys().cloned())
            .chain(
                v1.iter()
                    .filter_map(|b| Some(v1_plugin(b.action.as_deref()?).to_string())),
            )
            .collect();
        for name in names {
            let home = &self.home;
            (state.official.entry(name.clone()))
                .or_insert_with(|| crate::seed::default_intact(home, &name));
        }
        let (map, owners) = merged(&state, v1, &user);
        let ours = |id: &str| owners.contains_key(id);
        let lines: Vec<String> = (map.problems.iter())
            .filter(|p| owners.keys().any(|id| p.starts_with(&format!("{id}:"))))
            .cloned()
            .chain(
                (map.conflicts.iter())
                    .filter(|c| ours(&c.lost) || ours(&c.kept))
                    .map(|c| format!("{}: {} is {}'s, so it is not bound", c.lost, c.keys, c.kept)),
            )
            .collect();
        for line in lines {
            if state.said.insert(line.clone()) {
                log::write(format!("plugins v2: keys: {line}"));
            }
        }
        let map = Keymap {
            bindings: (map.bindings.into_iter())
                .filter(|b| owners.contains_key(&b.action))
                .collect(),
            ..map
        };
        (map, owners)
    }

    /// Key action `action` of `plugin`, as its manifest declares it.
    fn key_decl(&self, plugin: &str, action: &str) -> Option<h7_manifest::KeyDecl> {
        let state = self.state();
        state
            .plugins
            .get(plugin)?
            .manifest
            .keys
            .get(action)
            .cloned()
    }

    /// Loads plugin `name`, which [`Lazy`] has marked as loading. An
    /// eager plugin that does not load gets one notice; a lazy one is
    /// told about by the command or key that loaded it.
    fn load(&self, name: &str) {
        let cause = (self.state().lazy.cause(name).cloned()).unwrap_or(Cause::Start);
        match self.boot(name, &cause) {
            Ok(vm) => {
                let mut state = self.state();
                state.lazy.done(name);
                if let Some(plugin) = state.plugins.get_mut(name) {
                    plugin.vm = Some(vm);
                }
                drop(state);
                log::write(format!("plugins v2: {name} loaded ({cause})"));
            }
            Err(why) => {
                log::write(format!("plugins v2: {name} did not load: {why}"));
                // A narrower must never be missed: one that may narrow and
                // did not load holds every request to Ask (spec 9.4).
                let narrows = (self.state().plugins.get(name))
                    .is_some_and(|p| system::scopes(&p.grant, "Approvals").contains(&"narrow"));
                if narrows {
                    self.core.approvals.lose(&Caller::new(name).id());
                }
                self.state().lazy.fail(name, why);
                if cause == Cause::Start {
                    self.tell(format!("{name} did not load (details in server.log)"));
                }
            }
        }
    }

    /// A VM for plugin `name` with its grant, its `src/init.luau` run:
    /// the VM, or why not, for the log. A fault as it loads is recorded.
    fn boot(&self, name: &str, cause: &Cause) -> Result<VmHandle, String> {
        self.booting_set().insert(name.to_string());
        BOOTING_HERE.with(|here| here.borrow_mut().push(name.to_string()));
        let booted = self.boot_now(name, cause);
        BOOTING_HERE.with(|here| here.borrow_mut().pop());
        self.booting_set().remove(name);
        booted
    }

    fn booting_set(&self) -> MutexGuard<'_, BTreeSet<String>> {
        self.booting.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Loads the dependencies of `name` that are lazy, or waits for those
    /// another thread is booting, so its `Plugins:Get` finds them. One
    /// this thread is booting already is a cycle: it is not waited for.
    fn load_deps(&self, name: &str, manifest: &Manifest) {
        for dep in manifest.dependencies.keys() {
            let fire = {
                let mut state = self.state();
                if !state.plugins.contains_key(dep) {
                    continue;
                }
                state.lazy.get(dep, name)
            };
            if fire {
                self.load(dep);
                continue;
            }
            if BOOTING_HERE.with(|here| here.borrow().contains(dep)) {
                continue;
            }
            let since = Instant::now();
            while self.booting_set().contains(dep) && since.elapsed() < ANSWER {
                thread::sleep(Duration::from_millis(5));
            }
        }
    }

    /// Takes `vm` out of the pool and out of the exports.
    fn drop_vm(&self, vm: &VmHandle) {
        self.exports.remove(vm);
        self.pool.remove(vm);
    }

    fn boot_now(&self, name: &str, cause: &Cause) -> Result<VmHandle, String> {
        let (dir, grant, memory, manifest) = {
            let state = self.state();
            let plugin = state.plugins.get(name).ok_or("it is gone")?;
            let memory = plugin.manifest.load.memory;
            let manifest = plugin.manifest.clone();
            (plugin.dir.clone(), plugin.grant.clone(), memory, manifest)
        };
        self.load_deps(name, &manifest);
        let config = (self.hub.upgrade()).map(|hub| {
            let reduced = hub.core.setting("motion.reduced");
            (self.core.theme).config_reduced(reduced.and_then(|v| v.as_bool()) == Some(true));
            wired::config(&hub)
        });
        self.core
            .open(&self.home, &manifest, &config.unwrap_or_default());
        let mut budgets = Budgets::default();
        if memory > 0 {
            budgets.heap = usize::try_from(memory).unwrap_or(budgets.heap);
        }
        let me = language::SelfInfo::of(&manifest, &grant);
        let mut config = VmConfig::new(budgets)
            .with_services(Arc::clone(&self.registry), grant)
            .with_about(about(&self.home))
            .with_language(language::language(me, manifest.errors.clone()));
        // A testkit build under `H7_TEST_SEED`: each plugin's own seed, so
        // it draws the same frames every run (the golden captures).
        if let Some(seed) = h7_core::testkit::seed_for(name) {
            // Luau's math.randomseed takes a 32-bit integer.
            #[allow(clippy::cast_possible_truncation)]
            let seed = (seed % (1 << 31)) as i32;
            config = config.with_seed(seed);
        }
        let vm = match self.pool.spawn(name, config) {
            Ok(vm) => vm,
            Err(why) => {
                self.core.close(name);
                return Err(why);
            }
        };
        vm.loaded_by(cause.clone());
        let loaded = wait(linked::link(&self.exports, &vm, &manifest))
            .and_then(|()| wait(views::load(&vm, &dir.join("src"))));
        match loaded {
            Ok(()) => Ok(vm),
            Err(waited) => {
                self.drop_vm(&vm);
                self.unmount(name);
                self.core.close(name);
                Err(match waited {
                    Waited::Fault(fault) => {
                        // It did not load, so there is no VM to act on.
                        self.record(name, &fault);
                        fault.to_string()
                    }
                    Waited::Late => "no answer in time".to_string(),
                })
            }
        }
    }

    /// What an entry run for `plugin` came to. A fault is logged and
    /// recorded; one Log:Fail showed already, or one that turned the
    /// plugin off (which has its own notice), is not told again.
    fn answer(&self, plugin: &str, vm: &VmHandle, ran: Receiver<Result<bool, Fault>>) -> Ran {
        match wait(ran) {
            Ok(true) => Ran::Done,
            Ok(false) => Ran::Unhandled,
            Err(Waited::Late) => {
                log::write(format!("plugins v2: {plugin}: no answer in time"));
                Ran::Late
            }
            Err(Waited::Fault(fault)) => {
                let shown = self.log.was_failing(plugin, &fault.to_string());
                let verdict = self.fault(plugin, vm, &fault);
                if shown || matches!(verdict, Verdict::Off(_)) {
                    Ran::Done
                } else {
                    Ran::Failed(format!("{plugin} hit an error"))
                }
            }
        }
    }

    /// Logs `fault` of `plugin`'s VM `vm`, records it in the plugin's
    /// fault book and acts on the verdict (spec 7.4): a VM that died is
    /// made again; a plugin turned off loses its VM and its segments, and
    /// one notice says so. A late fault of a VM that is no longer the
    /// plugin's (it was made again since) is only logged. The verdict.
    fn fault(&self, plugin: &str, vm: &VmHandle, fault: &Fault) -> Verdict {
        log::write(format!("plugins v2: {plugin}: {fault}"));
        if !self.is_current(plugin, vm) {
            log::write(format!(
                "plugins v2: {plugin}: that VM is gone already; ignored"
            ));
            return Verdict::Ignored;
        }
        let verdict = self.record(plugin, fault);
        match &verdict {
            Verdict::Reload => self.reload(plugin, vm),
            Verdict::Off(notice) => {
                log::write(format!("plugins v2: {notice}"));
                // Its narrower, if it set one, is lost: requests ask
                // while it is off (spec 9.4).
                self.core.approvals.faulted(&Caller::new(plugin).id());
                self.stop(plugin);
                self.notice(notice.clone(), Level::Error);
            }
            Verdict::Logged | Verdict::Ignored => {}
        }
        verdict
    }

    /// Records `fault` in `plugin`'s fault book, and what the book wrote
    /// in the plugin's log (the one `Plugins:Log` reads): the verdict.
    fn record(&self, plugin: &str, fault: &Fault) -> Verdict {
        let (verdict, lines) = {
            let mut state = self.state();
            let Some(found) = state.plugins.get_mut(plugin) else {
                return Verdict::Ignored;
            };
            let dir = found.dir.clone();
            let verdict = found.book.record(fault, || stamps(&dir), Instant::now());
            (verdict, found.book.take_new())
        };
        for line in lines {
            let at_ms = (line.at.duration_since(std::time::UNIX_EPOCH))
                .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX));
            let level = match line.level {
                h7_api::rt::faults::Level::Info => Level::Info,
                h7_api::rt::faults::Level::Warn => Level::Warn,
                h7_api::rt::faults::Level::Error => Level::Error,
            };
            self.log.note(plugin, at_ms, level, &line.text);
        }
        verdict
    }

    /// Whether `vm` is `plugin`'s VM now.
    fn is_current(&self, plugin: &str, vm: &VmHandle) -> bool {
        let state = self.state();
        let found = state.plugins.get(plugin).and_then(|p| p.vm.as_ref());
        found.is_some_and(|now| now.same(vm))
    }

    /// Takes `plugin`'s VM away, whichever it is now, and its segments.
    fn stop(&self, plugin: &str) {
        let vm = (self.state().plugins.get_mut(plugin)).and_then(|found| found.vm.take());
        if let Some(vm) = vm {
            self.drop_vm(&vm);
        }
        self.unmount(plugin);
        self.core.close(plugin);
    }

    /// Makes `plugin`'s VM again after `vm` died. Calls meanwhile wait
    /// for it, as for a load. Nothing happens when `vm` is no longer the
    /// plugin's VM: another caller made it again already, or it is off.
    fn reload(&self, plugin: &str, vm: &VmHandle) {
        {
            let mut state = self.state();
            let Some(found) = state.plugins.get_mut(plugin) else {
                return;
            };
            if !found.vm.as_ref().is_some_and(|now| now.same(vm)) {
                return;
            }
            found.vm = None;
            found.reloading = true;
        }
        // Its narrower is lost while the VM is made again, and stays lost
        // if it does not load again.
        let id = Caller::new(plugin).id();
        self.core.approvals.faulted(&id);
        self.drop_vm(vm);
        self.unmount(plugin);
        self.core.close(plugin);
        let cause = (self.state().lazy.cause(plugin).cloned()).unwrap_or(Cause::Start);
        let made = self.boot(plugin, &cause);
        let mut state = self.state();
        let Some(found) = state.plugins.get_mut(plugin) else {
            return;
        };
        found.reloading = false;
        match made {
            Ok(vm) => {
                found.vm = Some(vm);
                drop(state);
                self.core.approvals.reloaded(&id);
                log::write(format!("plugins v2: {plugin} reloaded"));
            }
            Err(why) => {
                drop(state);
                log::write(format!("plugins v2: {plugin} did not load again: {why}"));
                self.notice(
                    format!("{plugin} stopped and did not load again (details in server.log)"),
                    Level::Error,
                );
            }
        }
    }

    /// Shows `text` as a warning now when a window has loaded, or keeps
    /// it for the next window that loads.
    fn tell(&self, text: String) {
        let shown = (self.hub.upgrade()).is_some_and(|hub| hub.has_loaded_window());
        match shown {
            true => self.notice(text, Level::Warn),
            false => self.state().notices.push(text),
        }
    }

    /// Shows `text` as a notice in every window.
    fn notice(&self, text: String, level: Level) {
        let Some(hub) = self.hub.upgrade() else {
            return;
        };
        hub.deliver(
            None,
            crate::plugins::Shown {
                session_id: None,
                ui: vec![h7_lua::Ui {
                    ui_id: h7_lua::next_ui_id(),
                    piece: h7_lua::UiPiece::Notice { text, level },
                    script: String::new(),
                }],
                windows: BTreeMap::new(),
            },
        );
    }

    /// Posts the handlers queued on each loaded VM, then its tasks when
    /// they may be due, without waiting: each answer is taken on a later
    /// tick, so a busy plugin holds up no other. A VM with nothing queued,
    /// no timer due and no job run on it since its last tasks pump gets
    /// no job. `pumped` is what the pump knows of each plugin's VM.
    fn pump(&self, pumped: &mut BTreeMap<String, Pumped>) {
        self.core.presence.tick();
        self.pump_decorations();
        self.sync_windows();
        for (plugin, p) in pumped.iter_mut() {
            if let Some(answer) = &p.handlers {
                match answer.try_recv() {
                    Ok(faults) => {
                        p.handlers = None;
                        for fault in faults {
                            self.fault(plugin, &p.vm, &fault);
                        }
                    }
                    Err(TryRecvError::Empty) => {}
                    Err(TryRecvError::Disconnected) => p.handlers = None,
                }
            }
            if let Some(answer) = &p.tasks {
                match answer.try_recv() {
                    Ok(Ok(ran)) => {
                        p.tasks = None;
                        p.seen = Some(ran.jobs + 1);
                        p.due_ms = ran.next_due_ms;
                        for why in ran.failed {
                            self.fault(plugin, &p.vm, &Fault::Error(why));
                        }
                        for why in ran.handled {
                            self.fault(plugin, &p.vm, &Fault::Handled(why));
                        }
                    }
                    Ok(Err(fault)) => {
                        p.tasks = None;
                        p.seen = None;
                        self.fault(plugin, &p.vm, &fault);
                    }
                    Err(TryRecvError::Empty) => {}
                    Err(TryRecvError::Disconnected) => p.tasks = None,
                }
            }
        }
        self.triggers();
        for (plugin, e) in self.core.storage.write_due() {
            log::write(format!("plugins v2: {plugin}: its storage: {e}"));
        }
        let loaded: BTreeMap<String, (VmHandle, Grant)> = (self.state().plugins.iter())
            .filter_map(|(name, p)| Some((name.clone(), (p.vm.clone()?, p.grant.clone()))))
            .collect();
        pumped.retain(|plugin, p| loaded.get(plugin).is_some_and(|(vm, _)| vm.same(&p.vm)));
        let now = self.tasks.mono_ms();
        // What reads a plugin log (`Plugins:Log`) hears of new lines.
        if self.core.watches.changed() || self.log.moved() {
            self.core.tell();
        }
        let news = self.core.news.load(std::sync::atomic::Ordering::Relaxed);
        for (plugin, (vm, grant)) in loaded {
            let queued = self.core.sessions.has_queued(&plugin);
            let p = pumped.entry(plugin).or_insert_with(|| Pumped::new(vm));
            if p.handlers.is_some() || p.tasks.is_some() {
                continue;
            }
            if p.vm.queued() {
                p.handlers = Some(p.vm.deliver());
            }
            let due = p.due_ms.is_some_and(|due| due <= now);
            let told = p.news != Some(news) || queued;
            if p.handlers.is_none() && p.seen == Some(p.vm.jobs()) && !due && !told {
                continue;
            }
            p.news = Some(news);
            let tasks = Arc::clone(&self.tasks);
            let core = self.core.clone();
            let me = p.vm.clone();
            p.tasks = Some(p.vm.run_as(Entry::Event, "tasks", move |lua| {
                let jobs = me.jobs();
                let mut failed: Vec<String> = (wired::pump(&core, lua, &grant).iter())
                    .map(ToString::to_string)
                    .collect();
                let pump = tasks.pump(lua)?;
                failed.extend(pump.failed.iter().map(ToString::to_string));
                // A tool call still running is polled at the next tick.
                let next_due_ms = match manage::poll_calls(lua) {
                    true => Some(tasks.mono_ms()),
                    false => pump.next_due_ms,
                };
                Ok(TasksRan {
                    jobs,
                    next_due_ms,
                    failed,
                    handled: pump.handled.iter().map(ToString::to_string).collect(),
                })
            }));
        }
    }

    /// Tells Settings when `config.toml [plugins]` or a folder's
    /// `.h7/config.toml` it has read changed.
    fn config_poll(&self, hub: &Hub) {
        self.dev_poll();
        if self.core.settings.poll_folders() {
            self.core.tell();
        }
        let now = wired::config(hub);
        let mut state = self.state();
        if state.config.as_ref() == Some(&now) {
            return;
        }
        let first = state.config.is_none();
        state.config = Some(now.clone());
        drop(state);
        if !first {
            self.core.settings.config_changed(&now);
            self.core.backends_changed(hub);
            self.core.tell();
        }
    }

    /// Loads the plugins an `event:` trigger names, for the service
    /// signals fired since the last pump. The signal that loaded a plugin
    /// is not delivered to it: it was not listening yet.
    ///
    /// A thread's folder seen for the first time fires the `file:` and
    /// `folder:` triggers.
    fn triggers(&self) {
        for name in self.core.sessions.take_fired() {
            let event = format!("Sessions.{name}");
            let fired = self.state().lazy.fire(&Happening::Event(&event));
            for plugin in fired {
                self.load(&plugin);
            }
        }
        for folder in self.core.thread_folders() {
            if !self.state().opened.insert(folder.clone()) {
                continue;
            }
            let fired = self.state().lazy.fire(&Happening::Opened(&folder));
            for plugin in fired {
                self.load(&plugin);
            }
        }
    }

    /// Shows or updates segment `id` of `plugin` in `window`; `None`
    /// takes it away there.
    fn publish(
        &self,
        segment: views::SegmentSpec,
        window: u64,
        node: Option<Node>,
    ) -> Result<(), String> {
        let hub = self.hub.upgrade().ok_or("the server is stopping")?;
        let key = (segment.plugin.clone(), segment.id.clone());
        let drawn = self.state().segments.get(&key).cloned();
        let set = |drawn: &Drawn| {
            let mut trees = drawn.lock().unwrap_or_else(|e| e.into_inner());
            match node {
                Some(node) => trees.insert(window, node),
                None => trees.remove(&window),
            };
        };
        match drawn {
            Some(drawn) => {
                set(&drawn);
                hub.surfaces.refresh(&segment.plugin, &segment.id);
            }
            None => {
                let drawn: Drawn = Arc::default();
                set(&drawn);
                let trees = Arc::clone(&drawn);
                hub.surfaces.set(crate::surfaces::Segment {
                    plugin: segment.plugin,
                    id: segment.id,
                    bar: segment.bar,
                    order: crate::surfaces::order(segment.order),
                    render: Arc::new(move |window| {
                        (trees.lock().unwrap_or_else(|e| e.into_inner()))
                            .get(&window)
                            .cloned()
                    }),
                })?;
                self.state().segments.insert(key, drawn);
            }
        }
        Ok(())
    }

    /// The windows open now, by id.
    fn window_ids(&self) -> Vec<u64> {
        let Some(hub) = self.hub.upgrade() else {
            return Vec::new();
        };
        let mut ids: Vec<u64> = (hub.clients().into_iter())
            .filter(|c| c.window)
            .map(|c| c.conn)
            .collect();
        ids.sort_unstable();
        ids
    }

    /// The keys bound to action `action` (`<plugin>.<action>`).
    fn keys_for(&self, action: &str) -> Vec<String> {
        let (map, _) = self.keymap(&[]);
        (map.bindings.into_iter())
            .filter(|b| b.action == action)
            .flat_map(|b| b.keys)
            .collect()
    }

    /// `Input.Leader`: the leader, `ctrl+space` unless `[keys] leader`
    /// moves it.
    fn leader(&self) -> String {
        self.keymap(&[]).0.leader
    }

    /// `Input.Bindings` of `plugin`: each action its manifest declares,
    /// after `config.toml [keys]`, with who else wanted its keys.
    fn bindings_of(&self, plugin: &str) -> Vec<views::PluginBinding> {
        let (map, owners) = self.keymap(&[]);
        (map.bindings.iter())
            .filter(|b| owners.get(&b.action).is_some_and(|(p, _)| p == plugin))
            .map(|b| {
                let mut conflicts: Vec<String> = Vec::new();
                for c in map.conflicts.iter().filter(|c| c.mode == b.mode) {
                    let other = if c.lost == b.action {
                        &c.kept
                    } else if c.kept == b.action {
                        &c.lost
                    } else {
                        continue;
                    };
                    if !conflicts.contains(other) {
                        conflicts.push(other.clone());
                    }
                }
                views::PluginBinding {
                    action: b.action.clone(),
                    keys: b.keys.clone(),
                    mode: b.mode.name(),
                    desc: b.desc.clone(),
                    source: b.source.name(),
                    conflicts,
                }
            })
            .collect()
    }

    /// When the windows open changed, each loaded plugin's segments
    /// follow: a window that came gets its own, one that went loses them.
    fn sync_windows(&self) {
        let now = self.window_ids();
        let vms: Vec<(String, VmHandle)> = {
            let mut state = self.state();
            if state.windows == now {
                return;
            }
            state.windows = now.clone();
            (state.plugins.iter())
                .filter_map(|(name, p)| Some((name.clone(), p.vm.clone()?)))
                .collect()
        };
        self.forget_closed_windows();
        for (plugin, vm) in vms {
            let ids = now.clone();
            let ran = vm.run_as(Entry::Event, "windows", move |lua| {
                let helpers: Option<mlua::Table> = lua.named_registry_value(views::HELPERS_KEY)?;
                match helpers {
                    Some(helpers) => helpers.get::<mlua::Function>("windows")?.call::<()>(ids),
                    None => Ok(()),
                }
            });
            let (weak, vm) = (self.me.clone(), vm.clone());
            let _ = thread::Builder::new()
                .name("plugins-v2-windows".into())
                .spawn(move || {
                    if let Err(Waited::Fault(fault)) = wait(ran)
                        && let Some(me) = weak.upgrade()
                    {
                        me.fault(&plugin, &vm, &fault);
                    }
                });
        }
    }

    /// Shows float `id` of `plugin` in window `window`; its events run in
    /// the plugin's VM. False when it is not shown: a window without the
    /// float surface gets a toast instead (design §6.6), and a window
    /// gone gets nothing.
    fn float_show(
        &self,
        plugin: &str,
        id: &str,
        window: u64,
        surface: h7_protocol::view::Surface,
        node: Node,
    ) -> Result<bool, String> {
        let hub = self.hub.upgrade().ok_or("the server is stopping")?;
        let name = match &surface {
            h7_protocol::view::Surface::Float { title: Some(t), .. }
            | h7_protocol::view::Surface::Screen { title: Some(t), .. }
                if !t.is_empty() =>
            {
                t.clone()
            }
            _ => id.to_string(),
        };
        let me = self.me.clone();
        let (owner, key) = (plugin.to_string(), format!("{id}#{window}"));
        let events: crate::surfaces::FloatEvents = Arc::new(move |path, kind, value| {
            let Some(me) = me.upgrade() else { return };
            let Some(vm) = (me.state().plugins.get(&owner)).and_then(|p| p.vm.clone()) else {
                return;
            };
            let kind = serde_json::to_value(kind)
                .ok()
                .and_then(|k| k.as_str().map(str::to_string))
                .unwrap_or_default();
            // A key with no node: if the surface has no use for it, the
            // plugin's own binding of it runs (a Toggle's key closes it).
            let unrouted = (kind == "key" && path.is_empty())
                .then(|| value.as_ref().and_then(|v| v.as_str()).map(str::to_string))
                .flatten();
            let ran = views::float_event(&vm, key.clone(), path, &kind, value);
            let (weak, owner) = (Arc::downgrade(&me), owner.clone());
            drop(me);
            // The answer is waited for apart: the window's request is not
            // held up by the plugin.
            let _ = thread::Builder::new()
                .name("plugins-v2-float".into())
                .spawn(move || match wait(ran) {
                    Err(Waited::Fault(fault)) => {
                        if let Some(me) = weak.upgrade() {
                            me.press_failed(&owner, &vm, &fault, window);
                        }
                    }
                    Ok(false) => {
                        if let (Some(me), Some(pressed)) = (weak.upgrade(), unrouted) {
                            me.own_key(&owner, &pressed, window);
                        }
                    }
                    _ => {}
                });
        });
        let shown = (hub.surfaces).float(window, (plugin, id), surface, node, events)?;
        if !shown {
            let text = format!("{name}: open in a full client");
            ports::toast(&hub, Some(window), None, text, Level::Info);
        }
        Ok(shown)
    }

    /// What the user did in a float of `plugin` in `window` ended with
    /// `fault`: acted on as any fault, and told in the window, as for a
    /// command (a key that failed in silence looks dead). Not again when
    /// Log:Fail showed it, or the notice that the plugin is off now.
    fn press_failed(&self, plugin: &str, vm: &VmHandle, fault: &Fault, window: u64) {
        let shown = self.log.was_failing(plugin, &fault.to_string());
        let verdict = self.fault(plugin, vm, fault);
        if shown || matches!(verdict, Verdict::Off(_) | Verdict::Ignored) {
            return;
        }
        if let Some(hub) = self.hub.upgrade() {
            let text = format!("{plugin} hit an error (details in server.log)");
            ports::toast(&hub, Some(window), None, text, Level::Warn);
        }
    }

    /// Runs `plugin`'s own action bound to `key` in `window`, if it binds
    /// it: a key its focused float or screen had no use for. Another
    /// plugin's binding never runs: the surface keeps the key.
    fn own_key(&self, plugin: &str, key: &str, window: u64) -> Option<Ran> {
        let (map, owners) = self.keymap(&[]);
        let action = (map.bindings.iter())
            .filter(|b| b.mode != Mode::Surface && b.keys.iter().any(|k| k == key))
            .find_map(|b| owners.get(&b.action).filter(|(p, _)| p == plugin))
            .map(|(_, action)| action.clone())?;
        let vm = (self.state().plugins.get(plugin)).and_then(|p| p.vm.clone())?;
        let invocation = self.invocation(plugin, window, "", None);
        let ran = views::run_key(&vm, &action, invocation);
        Some(self.answer(plugin, &vm, ran))
    }

    /// Whether the eager plugins loaded (or none will).
    fn loaded(&self) -> bool {
        self.core.ready.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// `Input:Idle` of `plugin`: its wait, or (`None`) none.
    /// Once the eager plugins loaded (`ui.load` waits for them), a window
    /// that loaded its keys is sent them again.
    fn set_idle(&self, plugin: &str, after_ms: Option<u64>) {
        let changed = {
            let mut state = self.state();
            let before = match after_ms {
                Some(ms) => state.idle.insert(plugin.to_string(), ms),
                None => state.idle.remove(plugin),
            };
            before != after_ms
        };
        if changed
            && self.loaded()
            && let Some(hub) = self.hub.upgrade()
        {
            crate::requests::send_keys_again(&hub);
        }
    }

    /// `UI:SetWorkingWords` of `plugin`: the words piece every window
    /// gets now, and each window that loads later.
    fn set_words(
        &self,
        plugin: &str,
        words: Vec<String>,
        every_ms: Option<u64>,
        anim: Option<String>,
    ) {
        let style = anim.map(|preset| h7_protocol::Style {
            anim: Some(h7_protocol::Anim {
                preset: Some(preset),
                ..h7_protocol::Anim::default()
            }),
            ..h7_protocol::Style::default()
        });
        let piece = h7_protocol::UiPiece::Words {
            words,
            every_ms,
            style,
        };
        self.state().words = Some((plugin.to_string(), piece.clone()));
        // While the eager plugins load, `ui.load` waits and gives them.
        if self.loaded()
            && let Some(hub) = self.hub.upgrade()
        {
            ports::to_all(&hub, piece);
        }
    }

    /// Closes float `id` of `plugin` in window `window`.
    fn float_close(&self, plugin: &str, id: &str, window: u64) {
        if let Some(hub) = self.hub.upgrade() {
            hub.surfaces.close_float(window, plugin, id);
        }
    }

    /// Removes segment `id` of `plugin`.
    fn remove_segment(&self, plugin: &str, id: &str) {
        let key = (plugin.to_string(), id.to_string());
        if self.state().segments.remove(&key).is_some()
            && let Some(hub) = self.hub.upgrade()
        {
            hub.surfaces.remove(plugin, id);
        }
    }

    /// Takes every surface of `plugin` away (it failed to load, or its VM
    /// went).
    fn unmount(&self, plugin: &str) {
        let idled = {
            let mut state = self.state();
            state.segments.retain(|(p, _), _| p != plugin);
            let idled = state.idle.remove(plugin).is_some();
            if state.words.as_ref().is_some_and(|(p, _)| p == plugin) {
                state.words = None;
            }
            idled
        };
        self.forget_decorations(plugin);
        if let Some(hub) = self.hub.upgrade() {
            hub.surfaces.remove_plugin(plugin);
            if idled && self.loaded() {
                crate::requests::send_keys_again(&hub);
            }
        }
    }

    /// Whether `plugin` declares the command or the key action.
    fn declares(&self, plugin: &str, command: Option<&str>, action: Option<&str>) -> bool {
        let state = self.state();
        state.plugins.get(plugin).is_some_and(|p| {
            command.is_some_and(|c| p.manifest.commands.contains_key(c))
                || action.is_some_and(|a| p.manifest.keys.contains_key(a))
        })
    }

    /// `h7/lazy_lasting` when a lazy plugin loading by a trigger makes a
    /// lasting call (spec 7.3).
    fn lasting(&self, plugin: &str, call: &str, bar: Option<&str>) -> mlua::Result<()> {
        self.state().lazy.lasting(plugin, call, bar)
    }
}

/// What `h7:About()` answers in this server.
fn about(home: &Path) -> h7_api::rt::About {
    let version = env!("CARGO_PKG_VERSION");
    let channel = if cfg!(debug_assertions) {
        "dev"
    } else if version.contains("nightly") {
        "nightly"
    } else if version.contains('-') {
        "pre"
    } else {
        "stable"
    };
    let os = match std::env::consts::OS {
        "macos" => "macos",
        "windows" => "windows",
        _ => "linux",
    };
    h7_api::rt::About {
        version: version.to_string(),
        channel: channel.to_string(),
        os: os.to_string(),
        arch: std::env::consts::ARCH.to_string(),
        home: home.display().to_string(),
    }
}

/// Why an entry gave no answer.
enum Waited {
    Fault(Fault),
    Late,
}

/// An entry's answer, or why there is none.
fn wait<T>(answer: Receiver<Result<T, Fault>>) -> Result<T, Waited> {
    match answer.recv_timeout(ANSWER) {
        Ok(Ok(out)) => Ok(out),
        Ok(Err(fault)) => Err(Waited::Fault(fault)),
        Err(RecvTimeoutError::Timeout) => Err(Waited::Late),
        Err(RecvTimeoutError::Disconnected) => Err(Waited::Fault(Fault::Dead)),
    }
}

/// What the pump knows of one plugin's VM.
struct Pumped {
    vm: VmHandle,
    /// Its jobs not answered yet.
    handlers: Option<Receiver<Vec<Fault>>>,
    tasks: Option<Receiver<Result<TasksRan, Fault>>>,
    /// [`VmHandle::jobs`] right after its last tasks pump: a job run on
    /// it since may have queued a task.
    seen: Option<u64>,
    /// When its next timer or wall cap is due, from its last tasks pump.
    due_ms: Option<u64>,
    /// [`wired::Core::news`] as its last tasks pump started.
    news: Option<u64>,
}

impl Pumped {
    fn new(vm: VmHandle) -> Pumped {
        Pumped {
            vm,
            handlers: None,
            tasks: None,
            seen: None,
            due_ms: None,
            news: None,
        }
    }
}

/// One tasks pump on a VM.
struct TasksRan {
    /// [`VmHandle::jobs`] as it started.
    jobs: u64,
    next_due_ms: Option<u64>,
    failed: Vec<String>,
    /// Spawned tasks' errors the plugin handled: logged, not counted.
    handled: Vec<String>,
}

/// The files of the plugin at `dir` and when they changed: one that is
/// off stays off until these differ.
fn stamps(dir: &Path) -> Stamps {
    let mut files = vec![dir.join("plugin.toml")];
    let mut dirs = vec![dir.join("src")];
    while let Some(at) = dirs.pop() {
        let entries = fs::read_dir(&at).into_iter().flatten();
        for path in entries.filter_map(|e| e.ok().map(|e| e.path())) {
            if path.is_dir() {
                dirs.push(path);
            } else {
                files.push(path);
            }
        }
    }
    files.sort();
    (files.into_iter())
        .map(|f| {
            let time = fs::metadata(&f).and_then(|m| m.modified()).ok();
            (f, time)
        })
        .collect()
}

/// The plugin of v1 action `id` (`agents.threads`).
fn v1_plugin(id: &str) -> &str {
    id.split('.').next().unwrap_or(id)
}

/// One key map over the v2 plugins' actions in `state` and a window's v1
/// keys `v1`, with the user's `[keys]`, and each v2 action's (plugin,
/// action) by id. Each action's tier comes from where it is from: H7's
/// built-ins and its defaults as shipped are official, the rest are not.
/// v1's keys come resolved already; the map's order then decides between
/// the two.
fn merged(
    state: &State,
    v1: &[KeyBinding],
    user: &Overrides,
) -> (Keymap, BTreeMap<String, (String, String)>) {
    let tier = |name: &str| match name == "builtin" || state.official.get(name) == Some(&true) {
        true => Tier::Official,
        false => Tier::Unverified,
    };
    let mut owners = BTreeMap::new();
    let mut actions: Vec<Action> = Vec::new();
    for (name, plugin) in &state.plugins {
        for (action, decl) in &plugin.manifest.keys {
            let id = format!("{name}.{action}");
            owners.insert(id.clone(), (name.clone(), action.clone()));
            actions.push(Action {
                id,
                plugin: name.clone(),
                tier: tier(name),
                mode: v2_mode(decl.mode.as_deref()),
                desc: decl.description.clone(),
                keys: decl.keys.clone(),
            });
        }
    }
    let v2 = actions.len();
    for binding in v1.iter().filter(|b| b.after_ms.is_none()) {
        let Some(id) = &binding.action else {
            continue;
        };
        if owners.contains_key(id) {
            continue;
        }
        match actions[v2..].iter_mut().find(|a| &a.id == id) {
            Some(action) => action.keys.push(binding.key.clone()),
            None => actions.push(Action {
                id: id.clone(),
                plugin: v1_plugin(id).to_string(),
                tier: tier(v1_plugin(id)),
                mode: Mode::Global,
                desc: binding.description.clone(),
                keys: vec![binding.key.clone()],
            }),
        }
    }
    // A folder's `.h7/config.toml [keys]` narrows neither runtime's keys
    // yet: it comes with per-window bindings.
    let map = keymap::resolve(&actions, user, &Overrides::default());
    (map, owners)
}

/// The mode a v2 key resolves in. Clients send no mode yet, and v1 keys
/// are all global, so a composer or transcript key resolves as global:
/// otherwise it would hold its key against no other and take it
/// everywhere. Surface keys stay apart, as clients never get them.
fn v2_mode(mode: Option<&str>) -> Mode {
    match mode.and_then(Mode::parse) {
        Some(Mode::Surface) => Mode::Surface,
        _ => Mode::Global,
    }
}

/// The runtime's thread: loads the eager plugins once the hub is whole,
/// then runs queued handlers and due tasks until the server stops.
fn run(inner: Weak<Inner>, eager: Vec<String>) {
    let since = Instant::now();
    loop {
        let Some(me) = inner.upgrade() else { return };
        if me.hub.upgrade().is_some() {
            break;
        }
        if since.elapsed() > HUB_WAIT {
            // Nothing loads: the gate must not wait for narrowers.
            me.core
                .ready
                .store(true, std::sync::atomic::Ordering::Relaxed);
            return log::write("plugins v2: the server did not start in time");
        }
        drop(me);
        thread::sleep(Duration::from_millis(5));
    }
    if let Some(me) = inner.upgrade() {
        // What config.toml says before anything loads: an edit made while
        // the eager plugins load is a change the first poll sees.
        if let Some(hub) = me.hub.upgrade() {
            me.config_poll(&hub);
        }
        let eager = linked::ordered(eager, |name| {
            (me.state().plugins.get(name))
                .map(|p| p.manifest.dependencies.keys().cloned().collect())
                .unwrap_or_default()
        });
        for name in eager {
            me.load(&name);
        }
        // Windows that loaded without waiting get the theme and motion now;
        // the rest get them in `ui.load`, so none had them piece by piece.
        ports::theme_to_loaded(&me);
        // The gate stops waiting for narrowers that load at start.
        me.core
            .ready
            .store(true, std::sync::atomic::Ordering::Relaxed);
    }
    let mut pumped = BTreeMap::new();
    let mut profiles = BTreeMap::new();
    let mut ticks: u32 = 0;
    loop {
        thread::sleep(PUMP);
        let Some(me) = inner.upgrade() else { return };
        let Some(hub) = me.hub.upgrade() else { return };
        ticks = ticks.wrapping_add(1);
        if ticks.is_multiple_of(CONFIG_EVERY) {
            me.config_poll(&hub);
            me.revive_all();
            me.extra.profile(&me, &mut profiles);
        }
        drop(hub);
        me.pump(&mut pumped);
    }
}

fn on(manifest: &Manifest) -> Vec<&str> {
    manifest.load.on.iter().map(String::as_str).collect()
}

/// The triggers in `on` that never fire, each with why: only Sessions
/// signals load a plugin by `event:` ([`Inner::triggers`]), and the
/// server fires no `row:` or `tool:` happening yet.
fn unheard<'a>(on: &[&'a str]) -> Vec<(&'a str, &'static str)> {
    (on.iter().copied())
        .filter_map(|t| {
            if (t.strip_prefix("event:")).is_some_and(|e| !e.starts_with("Sessions.")) {
                Some((t, "only Sessions signals load a plugin"))
            } else if t.starts_with("row:") || t.starts_with("tool:") {
                Some((t, "the server fires no row: or tool: trigger yet"))
            } else {
                None
            }
        })
        .collect()
}

/// Every schema 3 plugin in `scripts`, its manifest read and its grant
/// made, and the folders left out because they cannot be read (each has
/// its log lines). A folder named in `disabled` (`config.toml [plugins]
/// disabled`) is skipped with a log line: v1 does not run it either, as
/// it has no top-level `init.luau`.
fn discover(home: &Path, disabled: &[String]) -> (Vec<Plugin>, Vec<String>) {
    let scripts = &home.join("scripts");
    let record = consent::read(home);
    let lock = crate::seed::read_lock(home).unwrap_or_default();
    let mut dirs: Vec<PathBuf> = fs::read_dir(scripts)
        .into_iter()
        .flatten()
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| h7_lua::harness::is_v2_folder(p))
        .collect();
    dirs.sort();
    let mut out = Vec::new();
    let mut refused = Vec::new();
    for dir in dirs {
        let folder = dir
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        if disabled.contains(&folder) {
            log::write(format!(
                "plugins v2: {folder}: in [plugins] disabled; not loaded"
            ));
            continue;
        }
        match read_folder(home, &record, &lock, dir) {
            Ok(plugin) => out.push(plugin),
            Err(_) => refused.push(folder),
        }
    }
    (out, refused)
}

/// The schema 3 plugin in `dir`, its manifest read and its grant made
/// from the consent `record`; or why not, each problem logged already.
fn read_folder(
    home: &Path,
    record: &consent::Record,
    lock: &crate::seed::Lock,
    dir: PathBuf,
) -> Result<Plugin, String> {
    let folder = dir
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let manifest = match h7_manifest::parse_dir(&dir) {
        Ok(m) => m,
        Err(problems) => {
            for problem in &problems {
                log::write(format!("plugins v2: {folder}: {problem}"));
            }
            return Err("its plugin.toml was refused".to_string());
        }
    };
    if manifest.name != folder {
        log::write(format!(
            "plugins v2: {folder}: the manifest names it {:?}; not loaded",
            manifest.name
        ));
        return Err("its manifest names another plugin".to_string());
    }
    // H7's defaults as shipped were agreed to with H7 itself.
    let shipped = crate::seed::default_intact(home, &folder);
    let version = manifest.version.to_string();
    let tier = tier_of(lock, &folder, shipped);
    let made = consent::grant(&manifest, tier, |item| {
        shipped || record.agreed(&folder, &version, item)
    });
    let grant = match made {
        Ok((grant, left_out)) => {
            if !left_out.is_empty() {
                log::write(format!(
                    "plugins v2: {folder}: no consent recorded for {}; left out of its grant",
                    left_out.join(", ")
                ));
            }
            grant
        }
        Err(why) => {
            log::write(format!(
                "plugins v2: {folder}: [services] {why}; not loaded"
            ));
            return Err(format!("[services] {why}"));
        }
    };
    Ok(Plugin {
        dir,
        book: FaultBook::new(&folder),
        manifest,
        grant,
        vm: None,
        reloading: false,
    })
}

/// The trust tier of plugin `name` (spec 9.2): official for H7's default
/// as shipped, the tier `lock.json` recorded for a registry build (kept
/// when its files are edited by hand), else unverified: a folder the user
/// put there.
pub(crate) fn tier_of(
    lock: &crate::seed::Lock,
    name: &str,
    shipped: bool,
) -> h7_api::registry::Tier {
    use h7_api::registry::Tier as ApiTier;
    if shipped {
        return ApiTier::Official;
    }
    let recorded = (lock.plugins.get(name))
        .and_then(|e| e.other.get("tier"))
        .and_then(|t| t.as_str());
    match recorded {
        Some("official") => ApiTier::Official,
        Some("verified") => ApiTier::Verified,
        // Community, or a tier this H7 does not know: the least trusted
        // registry tier.
        Some(_) => ApiTier::Community,
        None => ApiTier::Unverified,
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    fn plugin(scripts: &Path, name: &str, extra: &str) {
        let dir = scripts.join(name);
        fs::create_dir_all(dir.join("src")).unwrap();
        fs::write(
            dir.join("plugin.toml"),
            format!(
                "schema = 3\nname = \"{name}\"\nversion = \"0.5.0\"\ndescription = \"d\"\n\
                 [services]\nui = \"^2.0\"\ninput = \"^2.0\"\n{extra}"
            ),
        )
        .unwrap();
        fs::write(dir.join("src/init.luau"), "").unwrap();
    }

    #[test]
    fn only_sessions_event_triggers_are_heard() {
        let on = [
            "event:Sessions.TurnEnded",
            "event:Git.Changed",
            "command:wt",
            "event:Sessionsx.All",
            "row:Diff",
            "tool:Bash",
        ];
        let heard: Vec<&str> = unheard(&on).into_iter().map(|(t, _)| t).collect();
        assert_eq!(
            heard,
            [
                "event:Git.Changed",
                "event:Sessionsx.All",
                "row:Diff",
                "tool:Bash"
            ]
        );
    }

    #[test]
    fn discovery_reads_schema_3_folders_and_their_grants() {
        let dir = tempfile::tempdir().unwrap();
        let scripts = &dir.path().join("scripts");
        plugin(scripts, "good", "[commands.hi]\ndescription = \"Hi\"\n");
        plugin(scripts, "misnamed", "");
        fs::rename(scripts.join("misnamed"), scripts.join("other")).unwrap();
        plugin(scripts, "broken", "[load]\non = [\"nope:x\"]\n");
        // A v1 plugin is not v2's.
        fs::create_dir_all(scripts.join("old")).unwrap();
        fs::write(scripts.join("old/init.luau"), "").unwrap();
        let (found, refused) = discover(dir.path(), &[]);
        let names: Vec<&str> = found.iter().map(|p| p.manifest.name.as_str()).collect();
        assert_eq!(names, ["good"]);
        assert_eq!(refused, ["broken", "other"]);
        let good = &found[0];
        assert!(good.grant.declares("UI") && good.grant.declares("Input"));
        assert!(!good.grant.declares("Sessions"));
        assert!(good.manifest.commands.contains_key("hi"));
    }

    #[test]
    fn a_grant_holds_only_what_the_consent_record_agreed_to() {
        let dir = tempfile::tempdir().unwrap();
        let scripts = &dir.path().join("scripts");
        let services = "sessions = { version = \"^2.0\", scopes = [\"bypass\"] }\n\
                        theme = { version = \"^2.0\", scopes = [\"define\"] }\n\
                        settings = \"^2.0\"\n";
        plugin(scripts, "asked", services);
        plugin(scripts, "agreed", services);
        fs::write(
            dir.path().join(consent::FILE),
            "[plugins.agreed]\nitems = [\"sessions\", \"sessions:bypass\", \"theme:define\"]\n",
        )
        .unwrap();
        let (found, refused) = discover(dir.path(), &[]);
        assert!(refused.is_empty(), "{refused:?}");
        let grant = |name: &str| {
            &found
                .iter()
                .find(|p| p.manifest.name == name)
                .unwrap()
                .grant
        };
        let asked = grant("asked");
        assert!(asked.declares("Settings") && asked.declares("Theme"));
        assert!(!asked.declares("Sessions") && !asked.has("Theme", "define"));
        let agreed = grant("agreed");
        assert!(agreed.has("Sessions", "bypass") && agreed.has("Theme", "define"));
    }

    #[test]
    fn a_registry_plugin_gets_its_tier_and_home_only_where_the_tier_allows() {
        use h7_api::registry::Tier as ApiTier;
        let dir = tempfile::tempdir().unwrap();
        let scripts = &dir.path().join("scripts");
        let services = "fs = { version = \"^2.0\", read = [\"$home/notes\"] }\n";
        for name in ["comm", "veri", "mine"] {
            plugin(scripts, name, services);
        }
        let items = "items = [\"fs\", \"fs(read=$home/notes)\"]\n";
        fs::write(
            dir.path().join(consent::FILE),
            format!("[plugins.comm]\n{items}[plugins.veri]\n{items}[plugins.mine]\n{items}"),
        )
        .unwrap();
        fs::write(
            scripts.join("lock.json"),
            r#"{"version": 2, "plugins": {
                "comm": {"version": "0.5.0", "source": "registry", "tier": "community"},
                "veri": {"version": "0.5.0", "source": "registry", "tier": "verified"}}}"#,
        )
        .unwrap();
        let (found, refused) = discover(dir.path(), &[]);
        assert!(refused.is_empty(), "{refused:?}");
        let grant = |name: &str| {
            &found
                .iter()
                .find(|p| p.manifest.name == name)
                .unwrap()
                .grant
        };
        assert_eq!(grant("comm").tier(), ApiTier::Community);
        assert!(
            !grant("comm").declares("Fs"),
            "a community plugin gets no $home"
        );
        assert_eq!(grant("veri").tier(), ApiTier::Verified);
        assert!(grant("veri").declares("Fs"));
        // A folder the user put there is unverified: its own, so $home.
        assert_eq!(grant("mine").tier(), ApiTier::Unverified);
        assert!(grant("mine").declares("Fs"));
    }

    #[test]
    fn a_plugin_in_plugins_disabled_is_not_run() {
        let dir = tempfile::tempdir().unwrap();
        let scripts = dir.path().join("scripts");
        let command = "[commands.hi]\ndescription = \"Hi\"\n";
        plugin(&scripts, "off", command);
        plugin(&scripts, "on", "");
        fs::write(
            dir.path().join("config.toml"),
            "[plugins]\ndisabled = [\"off\"]\n",
        )
        .unwrap();
        let runtime = Runtime::start(Weak::new(), dir.path());
        let state = runtime.inner.state();
        let names: Vec<&str> = state.plugins.keys().map(String::as_str).collect();
        assert_eq!(names, ["on"]);
        assert!(state.commands.is_empty());
        drop(state);
        assert!(runtime.take_notices().is_empty());
        assert_eq!(runtime.run_command("hi", "", 1), None);
    }

    #[test]
    fn h7s_own_commands_are_read_from_builtin_luau() {
        let names: Vec<&str> = builtin_commands().iter().map(String::as_str).collect();
        assert_eq!(names, ["help", "plugin", "quit", "version"]);
    }

    #[test]
    fn a_command_of_h7s_or_of_an_earlier_plugin_is_left_out() {
        let dir = tempfile::tempdir().unwrap();
        let scripts = dir.path().join("scripts");
        let command = |name: &str| format!("[commands.{name}]\ndescription = \"{name}\"\n");
        plugin(&scripts, "a", &(command("quit") + &command("x")));
        plugin(&scripts, "b", &(command("x") + &command("y")));
        let runtime = Runtime::start(Weak::new(), dir.path());
        let listed: Vec<(String, String)> = (runtime.commands().into_iter())
            .map(|c| (c.name, c.script))
            .collect();
        assert_eq!(
            listed,
            [
                ("x".to_string(), "a/src/init.luau".to_string()),
                ("y".to_string(), "b/src/init.luau".to_string()),
            ]
        );
        assert_eq!(runtime.inner.state().commands.get("quit"), None);
    }

    #[test]
    fn keys_follow_the_key_map_rules() {
        let dir = tempfile::tempdir().unwrap();
        let scripts = dir.path().join("scripts");
        let key = |action: &str, keys: &str| {
            format!("[keys.{action}]\nkeys = {keys}\ndescription = \"{action}\"\n")
        };
        let keys = [
            key("peek", "\"Ctrl+B\""),
            key("send", "\"enter\""),
            key("quit", "\"ctrl+c\""),
            key("type", "\"a\""),
            key("help", "[\"F7\", \"<leader>h\"]"),
        ]
        .concat();
        plugin(&scripts, "k", &keys);
        // An earlier plugin keeps a key; one that starts it loses too.
        plugin(&scripts, "j", &key("first", "\"ctrl+b\""));
        plugin(&scripts, "l", &key("chord", "\"ctrl+b x\""));
        let runtime = Runtime::start(Weak::new(), dir.path());
        let mut bound: Vec<(String, String)> = (runtime.bindings(&[]).into_iter())
            .map(|b| (b.key, b.action.unwrap_or_default()))
            .collect();
        bound.sort();
        let want = [
            ("ctrl+b", "j.first"),
            ("ctrl+space h", "k.help"),
            ("f7", "k.help"),
        ];
        let want: Vec<(String, String)> = (want.iter())
            .map(|(k, a)| (k.to_string(), a.to_string()))
            .collect();
        assert_eq!(bound, want);
    }

    #[test]
    fn input_gives_the_leader_and_the_plugin_s_bindings_and_refuses_other_members() {
        let dir = tempfile::tempdir().unwrap();
        let scripts = dir.path().join("scripts");
        // First by name, so it keeps f9.
        plugin(
            &scripts,
            "aaa",
            "[keys.hold]\nkeys = \"f9\"\ndescription = \"hold\"\n",
        );
        let init = r#"local Input = h7:GetService("Input")
local function find(list, action)
	for _, b in list do
		if b.Action == action then
			return b
		end
	end
	error("no binding " .. action)
end
Input:Command({ Name = "probe", Run = function(inv)
	assert(Input.Leader:Get() == "ctrl+space")
	local all = Input.Bindings:Get()
	assert(#all == 2)
	local go = find(all, "probe.go")
	assert(#go.Keys == 1 and go.Keys[1] == "ctrl+g")
	assert(go.Mode == "global" and go.Desc == "go" and go.Source == "default")
	assert(#go.Conflicts == 1 and go.Conflicts[1] == "h7")
	local quiet = find(all, "probe.quiet")
	assert(#quiet.Keys == 0 and quiet.Conflicts[1] == "aaa.hold")
	assert(#Input:BindingsIn(inv.Window):Get() == 2)
	assert(not pcall(Input.BindingsIn, Input, nil))
	local ok, err = pcall(function()
		return (Input :: any).Nope
	end)
	assert(not ok and string.find(tostring(err), "h7/unavailable", 1, true))
end })
"#;
        coded(
            &scripts,
            "probe",
            "[load]\non = [\"command:probe\"]\n[commands.probe]\ndescription = \"p\"\n\
             [keys.go]\nkeys = [\"ctrl+g\", \"ctrl+c\"]\ndescription = \"go\"\n\
             [keys.quiet]\nkeys = [\"f9\"]\ndescription = \"quiet\"\n",
            init,
        );
        let runtime = Runtime::start(Weak::new(), dir.path());
        assert_eq!(runtime.run_command("probe", "", 1), Some(Ran::Done));
    }

    /// A plugin `name` with `init` as its `src/init.luau`.
    fn coded(scripts: &Path, name: &str, extra: &str, init: &str) {
        plugin(scripts, name, extra);
        fs::write(scripts.join(name).join("src/init.luau"), init).unwrap();
    }

    #[test]
    fn a_refused_folder_and_an_eager_plugin_that_fails_each_leave_one_notice() {
        let dir = tempfile::tempdir().unwrap();
        let scripts = dir.path().join("scripts");
        plugin(&scripts, "broken", "[load]\non = [\"nope:x\"]\n");
        plugin(&scripts, "bad-load", "[load]\non = [\"command:none\"]\n");
        coded(
            &scripts,
            "throws",
            "[load]\neager = true\n",
            "error('secret')",
        );
        let runtime = Runtime::start(Weak::new(), dir.path());
        // The eager load runs once the hub is whole; load it here.
        runtime.inner.load("throws");
        let notices = runtime.take_notices();
        assert_eq!(notices.len(), 3, "{notices:?}");
        assert!(
            notices
                .iter()
                .any(|n| n.starts_with("plugin broken did not load"))
        );
        assert!(notices.iter().any(|n| n.starts_with("throws did not load")));
        assert!(notices.iter().all(|n| !n.contains("secret")), "{notices:?}");
        assert!(runtime.take_notices().is_empty());
        // v1 skips only the folders v2 runs.
        let folders = runtime.folders();
        assert!(folders.contains(&scripts.join("throws")));
        assert!(!folders.contains(&scripts.join("broken")));
    }

    #[test]
    fn a_vm_that_cannot_be_made_leaves_no_host_open() {
        let dir = tempfile::tempdir().unwrap();
        let scripts = dir.path().join("scripts");
        // 512KB passes the manifest but is below the VM's least heap.
        plugin(
            &scripts,
            "tiny",
            "exec = { version = \"^2.0\", programs = [\"git\"] }\n\
             [load]\neager = true\nmemory = \"512KB\"\n",
        );
        let runtime = Runtime::start(Weak::new(), dir.path());
        runtime.inner.load("tiny");
        let notices = runtime.take_notices();
        assert!(
            notices.iter().any(|n| n.starts_with("tiny did not load")),
            "{notices:?}"
        );
        let params = runtime.inner.core.exec_params.lock().unwrap();
        assert!(!params.contains_key("tiny"), "its exec params stay open");
    }

    #[test]
    fn a_manage_member_is_refused_without_the_scope_or_to_a_community_plugin() {
        let dir = tempfile::tempdir().unwrap();
        let scripts = dir.path().join("scripts");
        let probe = |want: &str| {
            // An official manager reads All and calls Detail; the others
            // are refused each manage member.
            let all = match want {
                "" => {
                    "local names = {}\n\
                     for _, p in Plugins.All:Get() do names[p.Name] = p.State .. \" \" .. p.Tier end\n\
                     assert(string.find(tostring(names.mgr), \" official$\"), tostring(names.mgr))\n\
                     assert(string.find(tostring(names.com), \" community$\"), tostring(names.com))\n\
                     assert(names.com ~= nil and names.other ~= nil)\n\
                     assert(Plugins.All == Plugins.All)\n\
                     assert(Plugins:Detail(\"x\") ~= nil, \"Detail is wired\")\n"
                }
                _ => {
                    "table.insert(errs, thrown(function() return Plugins.All end))\n\
                      table.insert(errs, thrown(function() return Plugins:Detail(\"x\") end))\n\
                      table.insert(errs, thrown(function() return Plugins:Revoke(\"x\", \"r\") end))\n"
                }
            };
            format!(
                "local Plugins = h7:GetService(\"Plugins\")\n\
                 local function thrown(f) local ok, err = pcall(f) assert(not ok) return tostring(err) end\n\
                 local errs = {{}}\n\
                 {all}\
                 for _, e in errs do\n\
                   assert(string.find(e, \"{want}\", 1, true), e)\n\
                 end\n\
                 assert(type(Plugins.Export) == \"function\" and Plugins.Nope == nil)\n"
            )
        };
        let manage =
            "plugins = { version = \"^2.0\", scopes = [\"manage\"] }\n[load]\neager = true\n";
        // Official, with manage: every member works.
        coded(&scripts, "mgr", manage, &probe(""));
        // A community plugin with manage: refused, as the wired ones are.
        coded(&scripts, "com", manage, &probe("h7/scope_denied"));
        // No manage scope at all: refused.
        coded(
            &scripts,
            "other",
            "plugins = \"^2.0\"\n[load]\neager = true\n",
            &probe("h7/scope_denied"),
        );
        fs::write(
            scripts.join("lock.json"),
            r#"{"version": 2, "plugins": {
                "mgr": {"version": "0.5.0", "source": "registry", "tier": "official"},
                "com": {"version": "0.5.0", "source": "registry", "tier": "community"}}}"#,
        )
        .unwrap();
        fs::write(
            dir.path().join(consent::FILE),
            "[plugins.mgr]\nversion = \"0.5.0\"\nitems = [\"plugins:manage\"]\n\
             [plugins.com]\nversion = \"0.5.0\"\nitems = [\"plugins:manage\"]\n",
        )
        .unwrap();
        let runtime = Runtime::start(Weak::new(), dir.path());
        for name in ["mgr", "com", "other"] {
            runtime.inner.load(name);
        }
        assert_eq!(runtime.take_notices(), Vec::<String>::new());
        let state = runtime.inner.state();
        for name in ["mgr", "com", "other"] {
            assert!(state.plugins[name].vm.is_some(), "{name} did not load");
        }
    }

    #[test]
    fn a_failing_command_shows_no_error_text() {
        let dir = tempfile::tempdir().unwrap();
        let scripts = dir.path().join("scripts");
        let init = "local Input = h7:GetService(\"Input\")\n\
             Input:Command({ Name = \"boom\", Run = function() error(\"the token is abc\") end })\n";
        coded(
            &scripts,
            "loud",
            "[load]\non = [\"command:boom\"]\n[commands.boom]\ndescription = \"b\"\n",
            init,
        );
        let runtime = Runtime::start(Weak::new(), dir.path());
        let ran = runtime.run_command("boom", "", 1);
        assert_eq!(ran, Some(Ran::Failed("loud hit an error".to_string())));
    }

    #[test]
    fn plugins_log_reads_what_a_plugin_logged_and_the_faults_the_runtime_saw() {
        let dir = tempfile::tempdir().unwrap();
        let scripts = dir.path().join("scripts");
        let writer = "local Input = h7:GetService(\"Input\")\n\
             local Log = h7:GetService(\"Log\")\n\
             Input:Command({ Name = \"write\", Run = function()\n\
               Log:Info(\"saved\", { n = 1 })\n\
               Log:Problem(\"no_repo\", { path = \"/x\" })\n\
             end })\n\
             Input:Command({ Name = \"boom\", Run = function() error(\"the token is abc\") end })\n";
        coded(
            &scripts,
            "writer",
            "log = \"^2.0\"\n\
             [load]\non = [\"command:write\", \"command:boom\"]\n\
             [commands.write]\ndescription = \"w\"\n[commands.boom]\ndescription = \"b\"\n\
             [errors.no_repo]\nlevel = \"warn\"\nmessage = \"no repository in {path}\"\n",
            writer,
        );
        // The manager reads the writer's log, newest first, and says what
        // it saw in its own log.
        let viewer = "local Input = h7:GetService(\"Input\")\n\
             local Log = h7:GetService(\"Log\")\n\
             local Plugins = h7:GetService(\"Plugins\")\n\
             Input:Command({ Name = \"read\", Run = function()\n\
               local ok, err = pcall(function()\n\
                 local lines = Plugins:Log({ Plugin = \"writer\" }):Get()\n\
                 assert(#lines == 3, \"lines: \" .. #lines)\n\
                 assert(lines[1].Level ~= \"info\" and string.find(lines[1].Text, \"error\"), lines[1].Text)\n\
                 assert(not string.find(lines[1].Text, \"abc\"), \"an error's text is not logged\")\n\
                 assert(lines[2].Text == \"writer/no_repo: no repository in /x\", lines[2].Text)\n\
                 assert(lines[2].Level == \"warn\" and lines[2].Plugin == \"writer\", lines[2].Level)\n\
                 assert(lines[3].Text == \"saved\" and lines[3].Level == \"info\", lines[3].Text)\n\
                 assert(lines[3].Fields.n == 1, \"fields\")\n\
                 assert(lines[1].Seq > lines[2].Seq and lines[2].Seq > lines[3].Seq, \"seq\")\n\
                 assert(type(lines[3].AtMs) == \"number\", \"at\")\n\
                 local warns = Plugins:Log({ Plugin = \"writer\", Level = \"warn\", Limit = 5 }):Get()\n\
                 assert(#warns == 1, \"warns: \" .. #warns)\n\
                 local bad = pcall(function() return Plugins:Log({ Level = \"loud\" }) end)\n\
                 assert(not bad, \"a bad level is refused\")\n\
               end)\n\
               Log:Info(if ok then \"ok\" else tostring(err))\n\
             end })\n";
        coded(
            &scripts,
            "viewer",
            "log = \"^2.0\"\nplugins = { version = \"^2.0\", scopes = [\"manage\"] }\n\
             [load]\non = [\"command:read\"]\n[commands.read]\ndescription = \"r\"\n",
            viewer,
        );
        // Without the manage scope, Plugins:Log is refused.
        let nosy = "local Input = h7:GetService(\"Input\")\n\
             local Log = h7:GetService(\"Log\")\n\
             local Plugins = h7:GetService(\"Plugins\")\n\
             Input:Command({ Name = \"peek\", Run = function()\n\
               local ok, err = pcall(function() return Plugins:Log() end)\n\
               Log:Info(if ok then \"read it\" else tostring(err))\n\
             end })\n";
        coded(
            &scripts,
            "nosy",
            "log = \"^2.0\"\nplugins = \"^2.0\"\n\
             [load]\non = [\"command:peek\"]\n[commands.peek]\ndescription = \"p\"\n",
            nosy,
        );
        fs::write(
            dir.path().join(consent::FILE),
            "[plugins.viewer]\nitems = [\"plugins:manage\"]\n",
        )
        .unwrap();
        // Only an Official plugin may hold manage: viewer is one.
        fs::write(
            scripts.join("lock.json"),
            r#"{"version": 2, "plugins": {"viewer": {"version": "0.5.0", "source": "registry", "tier": "official"}}}"#,
        )
        .unwrap();
        let runtime = Runtime::start(Weak::new(), dir.path());
        assert_eq!(runtime.run_command("write", "", 1), Some(Ran::Done));
        assert_eq!(
            runtime.run_command("boom", "", 1),
            Some(Ran::Failed("writer hit an error".to_string()))
        );
        assert_eq!(runtime.run_command("read", "", 1), Some(Ran::Done));
        let said = |plugin: &str| {
            let lines = runtime.inner.log.lines(plugin);
            lines.last().map(|l| l.message.clone()).unwrap_or_default()
        };
        assert_eq!(said("viewer"), "ok");
        assert_eq!(runtime.run_command("peek", "", 1), Some(Ran::Done));
        assert!(said("nosy").contains("h7/scope_denied"), "{}", said("nosy"));
        // A watched log tells the pump when it moves.
        assert!(runtime.inner.log.moved());
    }

    #[test]
    fn a_vm_that_runs_out_of_memory_is_made_again_then_turned_off() {
        let dir = tempfile::tempdir().unwrap();
        let scripts = dir.path().join("scripts");
        let init = "local Input = h7:GetService(\"Input\")\n\
             Input:Command({ Name = \"eat\", Run = function()\n\
               local t = {} for i = 1, 1e9 do t[i] = string.rep('x', 1024) .. i end\n\
             end })\n\
             Input:Command({ Name = \"ok\", Run = function() end })\n";
        let manifest = "[load]\non = [\"command:eat\", \"command:ok\"]\nmemory = \"4MB\"\n\
             [commands.eat]\ndescription = \"e\"\n[commands.ok]\ndescription = \"o\"\n";
        coded(&scripts, "eater", manifest, init);
        let runtime = Runtime::start(Weak::new(), dir.path());
        assert_eq!(runtime.run_command("ok", "", 1), Some(Ran::Done));
        // The first time, the VM is made again and works.
        let first = runtime.run_command("eat", "", 1);
        assert_eq!(first, Some(Ran::Failed("eater hit an error".to_string())));
        assert_eq!(runtime.run_command("ok", "", 1), Some(Ran::Done));
        // The second time soon after, the plugin is off, with its notice
        // (shown to every window, none here) in place of the failure.
        assert_eq!(runtime.run_command("eat", "", 1), Some(Ran::Done));
        let state = runtime.inner.state();
        let eater = &state.plugins["eater"];
        assert!(eater.book.is_off() && eater.vm.is_none());
        drop(state);
        assert_eq!(
            runtime.run_command("ok", "", 1),
            Some(Ran::Failed("eater is turned off".to_string()))
        );
    }

    /// `git push`, which a session rule the user made covers.
    fn covered_push() -> h7_core::gate::GateRequest {
        use h7_core::gate::{Eligible, GateRequest, RuleScope};
        let rule = h7_core::Rule::Command {
            tool: "Bash".into(),
            words: vec!["git".into(), "push".into()],
        };
        GateRequest {
            session_id: "s1".into(),
            request_id: "r1".into(),
            generation: 1,
            tool: "Bash".into(),
            input: serde_json::json!({"command": "git push"}),
            cwd: std::env::temp_dir(),
            agent_id: None,
            tool_use_id: None,
            mode: "default".into(),
            eligible: vec![Eligible {
                rule,
                scope: RuleScope::Session,
                label: "git push".into(),
            }],
            offer: None,
        }
    }

    /// A plugin `name` that may narrow, the user agreed to it, with `init`.
    fn narrowing(home: &Path, name: &str, init: &str) {
        let scripts = home.join("scripts");
        let extra = "approvals = { version = \"^2.0\", scopes = [\"narrow\"] }\n\
                     [load]\neager = true\n";
        coded(&scripts, name, extra, init);
        fs::write(
            home.join(consent::FILE),
            format!("[plugins.{name}]\nitems = [\"approvals\", \"approvals:narrow\"]\n"),
        )
        .unwrap();
    }

    fn decided(runtime: &Runtime) -> h7_core::gate::Final {
        let host = &runtime.inner.core.approvals;
        crate::services::approvals::decide(host, &covered_push(), Duration::from_secs(2))
    }

    fn is_ask(f: &h7_core::gate::Final) -> bool {
        matches!(f, h7_core::gate::Final::Ask { .. })
    }

    #[test]
    fn a_narrower_that_keeps_failing_turns_its_plugin_off_and_requests_ask() {
        let dir = tempfile::tempdir().unwrap();
        let init = "local Approvals = h7:GetService(\"Approvals\")\n\
                    Approvals:Narrow(function(_req) error(\"broken\") end)\n";
        narrowing(dir.path(), "guard", init);
        let runtime = Runtime::start(Weak::new(), dir.path());
        runtime.inner.load("guard");
        let off = || runtime.inner.state().plugins["guard"].book.is_off();
        let since = Instant::now();
        // Each failure asks, and goes to the plugin's fault book.
        while !off() {
            assert!(is_ask(&decided(&runtime)));
            assert!(
                since.elapsed() < Duration::from_secs(20),
                "never turned off"
            );
            thread::sleep(Duration::from_millis(20));
        }
        // Off for faults, its narrower is lost: the user's rule does not
        // auto-allow while it is off.
        let host = &runtime.inner.core.approvals;
        assert!(host.active());
        assert_eq!(
            host.verdicts(&covered_push(), Duration::from_secs(1)).lost,
            ["guard"]
        );
        assert!(is_ask(&decided(&runtime)), "{:?}", decided(&runtime));
    }

    #[test]
    fn a_narrower_plugin_turned_off_for_other_faults_holds_requests_to_ask() {
        let dir = tempfile::tempdir().unwrap();
        let init = "local Approvals = h7:GetService(\"Approvals\")\n\
                    Approvals:Narrow(function(_req) return { Verdict = \"deny\", Reason = \"no\" } end)\n";
        narrowing(dir.path(), "guard", init);
        let runtime = Runtime::start(Weak::new(), dir.path());
        runtime.inner.load("guard");
        assert!(matches!(
            decided(&runtime),
            h7_core::gate::Final::Deny { .. }
        ));
        let vm = runtime.inner.state().plugins["guard"].vm.clone().unwrap();
        let error = Fault::Error("boom".to_string());
        let mut verdict = Verdict::Logged;
        while !matches!(verdict, Verdict::Off(_)) {
            verdict = runtime.inner.fault("guard", &vm, &error);
        }
        assert!(is_ask(&decided(&runtime)), "{:?}", decided(&runtime));
    }

    #[test]
    fn a_narrower_plugin_that_does_not_load_holds_requests_to_ask() {
        let dir = tempfile::tempdir().unwrap();
        narrowing(dir.path(), "guard", "error('broken')");
        let runtime = Runtime::start(Weak::new(), dir.path());
        runtime.inner.load("guard");
        assert!(is_ask(&decided(&runtime)), "{:?}", decided(&runtime));
    }

    #[test]
    fn a_narrower_vm_made_again_narrows_again() {
        let dir = tempfile::tempdir().unwrap();
        let init = "local Approvals = h7:GetService(\"Approvals\")\n\
                    Approvals:Narrow(function(_req) return { Verdict = \"deny\", Reason = \"no\" } end)\n";
        narrowing(dir.path(), "guard", init);
        let runtime = Runtime::start(Weak::new(), dir.path());
        runtime.inner.load("guard");
        let vm = runtime.inner.state().plugins["guard"].vm.clone().unwrap();
        let crash = Fault::Panic("boom".to_string());
        assert!(matches!(
            runtime.inner.fault("guard", &vm, &crash),
            Verdict::Reload
        ));
        let host = &runtime.inner.core.approvals;
        assert!(
            host.verdicts(&covered_push(), Duration::from_secs(1))
                .lost
                .is_empty()
        );
        assert!(matches!(
            decided(&runtime),
            h7_core::gate::Final::Deny { .. }
        ));
    }

    #[test]
    fn a_late_fault_of_a_vm_made_again_leaves_the_new_vm_alone() {
        let dir = tempfile::tempdir().unwrap();
        let scripts = dir.path().join("scripts");
        let init = "local Input = h7:GetService(\"Input\")\n\
             Input:Command({ Name = \"ok\", Run = function() end })\n";
        let manifest = "[load]\non = [\"command:ok\"]\n[commands.ok]\ndescription = \"o\"\n";
        coded(&scripts, "late", manifest, init);
        let runtime = Runtime::start(Weak::new(), dir.path());
        assert_eq!(runtime.run_command("ok", "", 1), Some(Ran::Done));
        let current = || runtime.inner.state().plugins["late"].vm.clone().unwrap();
        let old = current();
        let crash = Fault::Panic("boom".to_string());
        assert!(matches!(
            runtime.inner.fault("late", &old, &crash),
            Verdict::Reload
        ));
        let new = current();
        assert!(!new.same(&old));
        // The old VM's fault comes again, late (from the pump, say): the
        // new VM stays, and the plugin is not turned off.
        assert!(matches!(
            runtime.inner.fault("late", &old, &crash),
            Verdict::Ignored
        ));
        runtime.inner.reload("late", &old);
        assert!(current().same(&new));
        assert!(!runtime.inner.state().plugins["late"].book.is_off());
        assert_eq!(runtime.run_command("ok", "", 1), Some(Ran::Done));
    }

    #[test]
    fn spawn_failures_the_plugin_awaits_leave_it_on() {
        use h7_api::rt::faults::Level;
        let dir = tempfile::tempdir().unwrap();
        let scripts = dir.path().join("scripts");
        // A retry loop: more handled failures than the error limit, well
        // inside its window.
        let init = "local Tasks = h7:GetService(\"Tasks\")\n\
             Tasks:Spawn(function()\n\
               for i = 1, 6 do\n\
                 local _, e = Tasks:Spawn(function() error(\"retry/flaky: try \" .. i, 0) end):Await()\n\
                 assert(e.code == \"retry/flaky\")\n\
               end\n\
             end)\n";
        let manifest = "tasks = \"^2.0\"\n[load]\neager = true\n";
        coded(&scripts, "retry", manifest, init);
        let runtime = Runtime::start(Weak::new(), dir.path());
        runtime.inner.load("retry");
        let lines = |level: Level| {
            let state = runtime.inner.state();
            let log = state.plugins["retry"].book.log();
            log.iter().filter(|l| l.level == level).count()
        };
        let mut pumped = BTreeMap::new();
        let since = Instant::now();
        while lines(Level::Warn) < 6 {
            assert!(
                since.elapsed() < Duration::from_secs(10),
                "the tasks never ran"
            );
            runtime.inner.pump(&mut pumped);
            thread::sleep(Duration::from_millis(5));
        }
        for _ in 0..3 {
            runtime.inner.pump(&mut pumped);
            thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(lines(Level::Error), 0);
        assert!(!runtime.inner.state().plugins["retry"].book.is_off());
    }

    #[test]
    fn a_task_awaits_under_pcall_and_xpcall() {
        use h7_api::rt::faults::Level;
        let dir = tempfile::tempdir().unwrap();
        let scripts = dir.path().join("scripts");
        // Each result is reported as the failure of an awaited spawn (a
        // warning), whose code the log keeps: probe/<catch>_ok or _failed.
        let init = "local Tasks = h7:GetService(\"Tasks\")\n\
             local function report(name, ok)\n\
               local code = \"probe/\" .. name .. (ok and \"_ok\" or \"_failed\")\n\
               Tasks:Spawn(function() error(code .. \": result\", 0) end):Await()\n\
             end\n\
             Tasks:Spawn(function()\n\
               report(\"pcall\", pcall(function() return Tasks:Sleep(1):Await() end))\n\
               report(\"xpcall\", xpcall(function() return Tasks:Sleep(1):Await() end,\n\
                 function(e) return e end))\n\
               report(\"done\", true)\n\
             end)\n";
        let manifest = "tasks = \"^2.0\"\n[load]\neager = true\n";
        coded(&scripts, "probe", manifest, init);
        let runtime = Runtime::start(Weak::new(), dir.path());
        runtime.inner.load("probe");
        let lines = || {
            let state = runtime.inner.state();
            let log = state.plugins["probe"].book.log();
            log.iter()
                .filter(|l| l.level == Level::Warn || l.level == Level::Error)
                .map(|l| l.text.clone())
                .collect::<Vec<_>>()
        };
        let mut pumped = BTreeMap::new();
        let since = Instant::now();
        while !lines().iter().any(|l| l.contains("probe/done_ok")) {
            assert!(
                since.elapsed() < Duration::from_secs(10),
                "the task never finished: {:?}",
                lines()
            );
            runtime.inner.pump(&mut pumped);
            thread::sleep(Duration::from_millis(5));
        }
        let lines = lines();
        for code in ["probe/pcall_ok", "probe/xpcall_ok"] {
            assert!(lines.iter().any(|l| l.contains(code)), "{code}: {lines:?}");
        }
        assert!(!lines.iter().any(|l| l.contains("_failed")), "{lines:?}");
    }

    #[test]
    fn the_pump_posts_no_job_to_an_idle_vm_but_runs_a_timer_when_due() {
        let dir = tempfile::tempdir().unwrap();
        let scripts = dir.path().join("scripts");
        let init = "local Input = h7:GetService(\"Input\")\n\
             local Tasks = h7:GetService(\"Tasks\")\n\
             Input:Command({ Name = \"soon\", Run = function()\n\
               Tasks:Delay(30, function() error(\"tick\") end)\n\
             end })\n";
        let manifest = "tasks = \"^2.0\"\n[load]\non = [\"command:soon\"]\n\
             [commands.soon]\ndescription = \"s\"\n";
        coded(&scripts, "idle", manifest, init);
        let runtime = Runtime::start(Weak::new(), dir.path());
        assert_eq!(runtime.run_command("soon", "", 1), Some(Ran::Done));
        let vm = runtime.inner.state().plugins["idle"].vm.clone().unwrap();
        // The timer's error lands in the plugin's fault book.
        let fired = || !runtime.inner.state().plugins["idle"].book.log().is_empty();
        let mut pumped = BTreeMap::new();
        let since = Instant::now();
        while !fired() {
            assert!(
                since.elapsed() < Duration::from_secs(5),
                "the timer never ran"
            );
            runtime.inner.pump(&mut pumped);
            thread::sleep(Duration::from_millis(5));
        }
        // Take the last answers; from then on the VM is idle.
        for _ in 0..3 {
            runtime.inner.pump(&mut pumped);
            thread::sleep(Duration::from_millis(20));
        }
        let jobs = vm.jobs();
        for _ in 0..5 {
            runtime.inner.pump(&mut pumped);
            thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(vm.jobs(), jobs);
    }

    #[test]
    fn v1_keys_win_by_the_key_maps_order() {
        let dir = tempfile::tempdir().unwrap();
        let scripts = dir.path().join("scripts");
        let key = |action: &str, keys: &str| {
            format!("[keys.{action}]\nkeys = \"{keys}\"\ndescription = \"{action}\"\n")
        };
        let keys = [
            key("tiered", "ctrl+b"),
            key("named", "ctrl+g"),
            key("rebound", "ctrl+k"),
        ]
        .concat();
        plugin(&scripts, "m", &keys);
        let runtime = Runtime::start(Weak::new(), dir.path());
        let v1 = |key: &str, action: &str| KeyBinding {
            key: key.to_string(),
            description: action.to_string(),
            after_ms: None,
            action: Some(action.to_string()),
        };
        let window = [
            // H7's own built-in: official, so it keeps ctrl+b.
            v1("ctrl+b", "builtin.top"),
            // A plugin named after `m`: v2 keeps ctrl+g.
            v1("ctrl+g", "zed.go"),
            // A plugin named before `m`, but the user bound it there.
            v1("ctrl+k", "zed.open"),
        ];
        let mut user = Overrides::default();
        user.keys
            .insert("zed.open".to_string(), vec!["ctrl+k".to_string()]);
        let state = runtime.inner.state();
        let (map, _) = merged(&state, &window, &user);
        let holder = |key: &str| {
            (map.bindings.iter())
                .find(|b| b.keys.iter().any(|k| k == key))
                .map(|b| b.action.clone())
        };
        assert_eq!(holder("ctrl+b").as_deref(), Some("builtin.top"));
        assert_eq!(holder("ctrl+g").as_deref(), Some("m.named"));
        assert_eq!(holder("ctrl+k").as_deref(), Some("zed.open"));
        drop(state);
        // What clients get and what `ui.key` runs follow it.
        let bound: Vec<String> = (runtime.bindings(&window).into_iter())
            .map(|b| b.key)
            .collect();
        assert_eq!(bound, ["ctrl+g", "ctrl+k"]);
        assert!(runtime.key("ctrl+b", &window, 1).is_none());
    }

    #[test]
    fn a_notice_goes_at_once_to_a_loaded_window_and_waits_when_there_is_none() {
        let home = tempfile::tempdir().unwrap();
        let h7 = home.path().join("h7");
        fs::create_dir_all(&h7).unwrap();
        let core = h7_core::Core::new(
            h7.clone(),
            home.path().join("claude"),
            Arc::new(crate::backends::Drivers),
        )
        .unwrap();
        let hub = crate::hub::Hub::new(
            core,
            &crate::kept::Held::default(),
            h7_lua::StoreBook::new(&h7),
        );
        let runtime = &hub.plugins_v2;
        // No window yet: kept for the first one that loads.
        runtime.inner.tell("early".to_string());
        assert_eq!(runtime.take_notices(), ["early"]);
        let view = serde_json::json!({"components":["Text"]});
        let (window, mut lines) = crate::conn::testing::window(1, &["view"], view);
        hub.greet(&window);
        hub.loaded(1, home.path().to_path_buf());
        lines.take();
        // A window has loaded: it hears it now, and nothing is kept.
        runtime.inner.tell("late".to_string());
        let heard = (lines.take().into_iter())
            .any(|m| m["piece"]["kind"] == "notice" && m["piece"]["text"] == "late");
        assert!(heard);
        assert!(runtime.take_notices().is_empty());
        window.leave();
        hub.disconnect(1);
    }

    #[test]
    fn a_v2_keys_mode_does_not_get_around_the_key_maps_order() {
        let dir = tempfile::tempdir().unwrap();
        let scripts = dir.path().join("scripts");
        let key = |action: &str, keys: &str, mode: &str| {
            format!(
                "[keys.{action}]\nkeys = \"{keys}\"\nmode = \"{mode}\"\n\
                 description = \"{action}\"\n"
            )
        };
        plugin(
            &scripts,
            "m",
            &(key("compose", "ctrl+b", "composer") + &key("scroll", "ctrl+g", "transcript")),
        );
        // An earlier plugin's global key wins over a later one's composer key.
        plugin(&scripts, "a", &key("first", "ctrl+t", "global"));
        plugin(&scripts, "n", &key("late", "ctrl+t", "composer"));
        let runtime = Runtime::start(Weak::new(), dir.path());
        let window = [KeyBinding {
            key: "ctrl+b".to_string(),
            description: "top".to_string(),
            after_ms: None,
            action: Some("builtin.top".to_string()),
        }];
        let mut bound: Vec<(String, String)> = (runtime.bindings(&window).into_iter())
            .map(|b| (b.key, b.action.unwrap_or_default()))
            .collect();
        bound.sort();
        let want = [("ctrl+g", "m.scroll"), ("ctrl+t", "a.first")];
        let want: Vec<(String, String)> = (want.iter())
            .map(|(k, a)| (k.to_string(), a.to_string()))
            .collect();
        assert_eq!(bound, want);
        // The official v1 key keeps ctrl+b: the composer key does not run.
        assert!(runtime.key("ctrl+b", &window, 1).is_none());
    }
}
