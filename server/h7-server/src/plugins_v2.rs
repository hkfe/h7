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
//! a log line.
//!
//! A command that names one of H7's built-ins is refused; of two plugins
//! that declare one command, the first by name keeps it. Keys go through
//! the same key map rules as v1's ([`h7_lua::keymap`]): written the way
//! clients send them, never one of H7's own, and `config.toml [keys]`
//! rebinds them.
//!
//! The services wired so far are UI (segments, the simple components)
//! and Input (commands and key maps), in [`views`], and the generated
//! Log and Tasks hosts, in [`hosts`]. The other hosts in
//! [`crate::services`] are not wired yet: `h7:GetService` refuses them
//! with `h7/unavailable`.

mod hosts;
mod views;

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::sync::{Arc, Mutex, MutexGuard, Weak};
use std::thread;
use std::time::{Duration, Instant};

use h7_api::rt::lazy::{self, Cause, Happening, Lazy};
use h7_api::rt::{Budgets, Entry, Fault, Pool, VmConfig, VmHandle};
use h7_api::{Grant, ServiceRegistry};
use h7_lua::ScriptCommand;
use h7_lua::keymap::{self, Action, Keymap, Mode, Overrides, Tier};
use h7_manifest::Manifest;
use h7_protocol::KeyBinding;
use h7_protocol::view::Node;

use crate::hub::Hub;
use crate::log;
use crate::services::log::LogService;
use crate::services::tasks::TasksService;

/// How long a caller waits for a VM's answer: a load, a command, a key.
const ANSWER: Duration = Duration::from_secs(5);

/// How often queued handlers (an Observer's OnChange, say) and due tasks
/// are run.
const PUMP: Duration = Duration::from_millis(50);

/// How long the runtime waits for the hub it belongs to.
const HUB_WAIT: Duration = Duration::from_secs(10);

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
}

/// A segment's latest tree, which the surface manager draws.
type Drawn = Arc<Mutex<Option<Node>>>;

#[derive(Default)]
struct State {
    plugins: BTreeMap<String, Plugin>,
    lazy: Lazy,
    /// Each command a v2 plugin runs, and that plugin.
    commands: BTreeMap<String, String>,
    /// Each segment's tree, by (plugin, id).
    segments: BTreeMap<(String, String), Drawn>,
    /// The key map lines logged already, so each is said once.
    said: BTreeSet<String>,
}

struct Inner {
    hub: Weak<Hub>,
    pool: Pool,
    registry: Arc<ServiceRegistry>,
    log: Arc<LogService>,
    tasks: Arc<TasksService>,
    state: Mutex<State>,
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
    /// The plugin did not load, or its `Run` threw: why.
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
            let wired = hosts::install(&mut registry, me);
            Inner {
                hub: hub.clone(),
                pool: Pool::default(),
                registry: Arc::new(registry),
                log: wired.log,
                tasks: wired.tasks,
                state: Mutex::default(),
            }
        });
        let eager = inner.add(discover(&home.join("scripts")));
        let runner = Arc::downgrade(&inner);
        thread::Builder::new()
            .name("plugins-v2".into())
            .spawn(move || run(runner, eager))
            .map_err(|e| log::write(format!("plugins v2: cannot start: {e}")))
            .ok();
        Runtime { inner }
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
    pub fn run_command(&self, name: &str, args: &str, window: u64) -> Option<Ran> {
        let plugin = self.inner.state().commands.get(name).cloned()?;
        let vm = match self.inner.ensure(&plugin, &Happening::Command(name)) {
            Ok(vm) => vm,
            Err(ran) => return Some(ran),
        };
        let invocation = views::Invocation {
            window,
            args: args.to_string(),
        };
        let ran = views::run_command(&vm, name, invocation);
        Some(self.inner.answer(&plugin, &vm, ran))
    }

    /// The keys v2 plugins bind, after the key map's rules: their
    /// manifests' `[keys]`, or what `config.toml [keys]` binds instead.
    pub fn bindings(&self) -> Vec<KeyBinding> {
        let (map, owners) = self.inner.keymap();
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
        out
    }

    /// Runs the action bound to `key`, if a v2 plugin binds it: `None`
    /// when none does.
    pub fn key(&self, key: &str, window: u64) -> Option<Ran> {
        let (map, owners) = self.inner.keymap();
        let id = (map.bindings.iter())
            .filter(|b| b.mode != Mode::Surface)
            .find(|b| b.keys.iter().any(|k| k == key))
            .map(|b| b.action.clone())?;
        let (plugin, action) = owners.get(&id).cloned()?;
        let vm = match self.inner.ensure(&plugin, &Happening::Key(&id)) {
            Ok(vm) => vm,
            Err(ran) => return Some(ran),
        };
        let invocation = views::Invocation {
            window,
            args: String::new(),
        };
        let ran = views::run_key(&vm, &action, invocation);
        Some(self.inner.answer(&plugin, &vm, ran))
    }
}

impl Inner {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The plugin's VM, loading it first if `happening` is one of its
    /// triggers (or waiting for a load already under way). Otherwise why
    /// there is none: it failed to load, or did not load in time.
    fn ensure(&self, plugin: &str, happening: &Happening<'_>) -> Result<VmHandle, Ran> {
        let fired = {
            let mut state = self.state();
            if let Some(vm) = state.plugins.get(plugin).and_then(|p| p.vm.clone()) {
                return Ok(vm);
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
            if let Some(vm) = state.plugins.get(plugin).and_then(|p| p.vm.clone()) {
                return Ok(vm);
            }
            if !state.lazy.is_loading(plugin) {
                let why = match state.lazy.failure(plugin) {
                    Some(why) => format!("{plugin} did not load: {why}"),
                    None => format!("{plugin} is not loaded"),
                };
                return Err(Ran::Failed(why));
            }
            if since.elapsed() > ANSWER {
                return Err(Ran::Late);
            }
            drop(state);
            thread::sleep(Duration::from_millis(5));
        }
    }

    /// Reads the plugins found, plans their loads and gives each command
    /// its plugin: the eager plugins, to load once the hub is whole.
    fn add(&self, found: Vec<Plugin>) -> Vec<String> {
        let mut state = self.state();
        for plugin in found {
            let name = plugin.manifest.name.clone();
            match lazy::plan(
                &on(&plugin.manifest),
                plugin.manifest.load.eager,
                &plugin.grant,
            ) {
                Ok(load) => state.lazy.add(name.clone(), load),
                Err(why) => {
                    log::write(format!("plugins v2: {name}: [load] {why}"));
                    continue;
                }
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
        state.lazy.start()
    }

    /// The v2 plugins' key map, with `config.toml [keys]`, and each
    /// action's (plugin, action) by id. What is wrong in it is logged,
    /// once.
    fn keymap(&self) -> (Keymap, BTreeMap<String, (String, String)>) {
        let user = (self.hub.upgrade())
            .and_then(|hub| hub.core.setting("keys"))
            .map(|keys| Overrides::read(&keys).0)
            .unwrap_or_default();
        let mut owners = BTreeMap::new();
        let mut actions = Vec::new();
        let mut state = self.state();
        for (name, plugin) in &state.plugins {
            for (action, decl) in &plugin.manifest.keys {
                let id = format!("{name}.{action}");
                owners.insert(id.clone(), (name.clone(), action.clone()));
                actions.push(Action {
                    id,
                    plugin: name.clone(),
                    tier: Tier::Unverified,
                    mode: (decl.mode.as_deref())
                        .and_then(Mode::parse)
                        .unwrap_or(Mode::Global),
                    desc: decl.description.clone(),
                    keys: decl.keys.clone(),
                });
            }
        }
        let map = keymap::resolve(&actions, &user, &Overrides::default());
        let lines = (map.problems.iter().cloned()).chain(
            map.conflicts
                .iter()
                .map(|c| format!("{}: {} is {}'s, so it is not bound", c.lost, c.keys, c.kept)),
        );
        for line in lines {
            if state.said.insert(line.clone()) {
                log::write(format!("plugins v2: keys: {line}"));
            }
        }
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

    /// Loads plugin `name`, which [`Lazy`] has marked as loading: a VM
    /// with its grant, then `src/init.luau`.
    fn load(&self, name: &str) {
        let (dir, grant, memory, cause) = {
            let state = self.state();
            let Some(plugin) = state.plugins.get(name) else {
                return;
            };
            let cause = state.lazy.cause(name).cloned().unwrap_or(Cause::Start);
            (
                plugin.dir.clone(),
                plugin.grant.clone(),
                plugin.manifest.load.memory,
                cause,
            )
        };
        let mut budgets = Budgets::default();
        if let Some(memory) = memory {
            budgets.heap = usize::try_from(memory).unwrap_or(budgets.heap);
        }
        let config = VmConfig::new(budgets).with_services(Arc::clone(&self.registry), grant);
        let vm = match self.pool.spawn(name, config) {
            Ok(vm) => vm,
            Err(why) => return self.failed(name, &why),
        };
        vm.loaded_by(cause.clone());
        let loaded = views::load(&vm, &dir.join("src"));
        match wait(loaded) {
            Ok(()) => {
                let mut state = self.state();
                state.lazy.done(name);
                if let Some(plugin) = state.plugins.get_mut(name) {
                    plugin.vm = Some(vm.clone());
                }
                drop(state);
                log::write(format!("plugins v2: {name} loaded ({cause})"));
                self.deliver(name, &vm);
            }
            Err(waited) => {
                let why = match waited {
                    Waited::Fault(why) => why,
                    Waited::Late => "no answer in time".to_string(),
                };
                self.pool.remove(&vm);
                self.unmount(name);
                self.failed(name, &why);
            }
        }
    }

    fn failed(&self, name: &str, why: &str) {
        log::write(format!("plugins v2: {name} did not load: {why}"));
        self.state().lazy.fail(name, why);
    }

    /// What an entry run for `plugin` came to, after its queued
    /// handlers. A fault is logged; one Log:Fail showed already is not
    /// told again.
    fn answer(&self, plugin: &str, vm: &VmHandle, ran: Receiver<Result<bool, Fault>>) -> Ran {
        let out = match wait(ran) {
            Ok(true) => Ran::Done,
            Ok(false) => Ran::Unhandled,
            Err(Waited::Late) => {
                log::write(format!("plugins v2: {plugin}: no answer in time"));
                Ran::Late
            }
            Err(Waited::Fault(why)) => {
                log::write(format!("plugins v2: {plugin}: {why}"));
                if self.log.was_failing(plugin, &why) {
                    Ran::Done
                } else {
                    Ran::Failed(why)
                }
            }
        };
        self.deliver(plugin, vm);
        out
    }

    /// Runs the handlers queued on the VM, then its tasks that are due.
    fn deliver(&self, plugin: &str, vm: &VmHandle) {
        if let Ok(faults) = vm.deliver().recv_timeout(ANSWER) {
            for fault in faults {
                log::write(format!("plugins v2: {plugin}: a handler: {fault}"));
            }
        }
        let tasks = Arc::clone(&self.tasks);
        let pumped = vm.run_as(Entry::Event, "tasks", move |lua| {
            let pump = tasks.pump(lua)?;
            Ok(pump
                .failed
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>())
        });
        match wait(pumped) {
            Ok(failed) => {
                for why in failed {
                    log::write(format!("plugins v2: {plugin}: a task: {why}"));
                }
            }
            Err(Waited::Fault(why)) => log::write(format!("plugins v2: {plugin}: tasks: {why}")),
            Err(Waited::Late) => {}
        }
    }

    /// Shows or updates segment `id` of `plugin`.
    fn publish(&self, segment: views::SegmentSpec, node: Option<Node>) -> Result<(), String> {
        let hub = self.hub.upgrade().ok_or("the server is stopping")?;
        let key = (segment.plugin.clone(), segment.id.clone());
        let drawn = self.state().segments.get(&key).cloned();
        match drawn {
            Some(drawn) => {
                *drawn.lock().unwrap_or_else(|e| e.into_inner()) = node;
                hub.surfaces.refresh(&segment.plugin, &segment.id);
            }
            None => {
                let drawn: Drawn = Arc::new(Mutex::new(node));
                let tree = Arc::clone(&drawn);
                hub.surfaces.set(crate::surfaces::Segment {
                    plugin: segment.plugin,
                    id: segment.id,
                    bar: segment.bar,
                    order: crate::surfaces::order(segment.order),
                    render: Arc::new(move |_| {
                        tree.lock().unwrap_or_else(|e| e.into_inner()).clone()
                    }),
                })?;
                self.state().segments.insert(key, drawn);
            }
        }
        Ok(())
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

    /// Takes every surface of `plugin` away (it failed to load).
    fn unmount(&self, plugin: &str) {
        self.state().segments.retain(|(p, _), _| p != plugin);
        if let Some(hub) = self.hub.upgrade() {
            hub.surfaces.remove_plugin(plugin);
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

/// Why an entry gave no answer.
enum Waited {
    Fault(String),
    Late,
}

/// An entry's answer, or why there is none.
fn wait<T>(answer: Receiver<Result<T, Fault>>) -> Result<T, Waited> {
    match answer.recv_timeout(ANSWER) {
        Ok(Ok(out)) => Ok(out),
        Ok(Err(fault)) => Err(Waited::Fault(fault.to_string())),
        Err(RecvTimeoutError::Timeout) => Err(Waited::Late),
        Err(RecvTimeoutError::Disconnected) => Err(Waited::Fault("the VM is gone".to_string())),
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
            return log::write("plugins v2: the server did not start in time");
        }
        drop(me);
        thread::sleep(Duration::from_millis(5));
    }
    if let Some(me) = inner.upgrade() {
        for name in eager {
            me.load(&name);
        }
    }
    loop {
        thread::sleep(PUMP);
        let Some(me) = inner.upgrade() else { return };
        if me.hub.upgrade().is_none() {
            return;
        }
        let loaded: Vec<(String, VmHandle)> = (me.state().plugins.iter())
            .filter_map(|(name, p)| Some((name.clone(), p.vm.clone()?)))
            .collect();
        for (name, vm) in loaded {
            me.deliver(&name, &vm);
        }
    }
}

fn on(manifest: &Manifest) -> Vec<&str> {
    manifest.load.on.iter().map(String::as_str).collect()
}

/// Every schema 3 plugin in `scripts`, its manifest read and its grant
/// made. One that cannot be read is left out, with a log line.
fn discover(scripts: &Path) -> Vec<Plugin> {
    let mut dirs: Vec<PathBuf> = fs::read_dir(scripts)
        .into_iter()
        .flatten()
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| h7_lua::harness::is_v2_folder(p))
        .collect();
    dirs.sort();
    let mut out = Vec::new();
    for dir in dirs {
        let folder = dir
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let manifest = match h7_manifest::parse_dir(&dir) {
            Ok(m) => m,
            Err(problems) => {
                for problem in problems {
                    log::write(format!("plugins v2: {folder}: {problem}"));
                }
                continue;
            }
        };
        if manifest.name != folder {
            log::write(format!(
                "plugins v2: {folder}: the manifest names it {:?}; not loaded",
                manifest.name
            ));
            continue;
        }
        if scripts.join(format!("{folder}.luau")).is_file() || dir.join("init.luau").is_file() {
            log::write(format!(
                "plugins v2: {folder}: the v2 plugin wins over the v1 one"
            ));
        }
        let mut grant = Grant::new(folder.clone());
        let mut refused = None;
        for (key, decl) in &manifest.services {
            let scopes: Vec<&str> = decl.scopes.iter().map(String::as_str).collect();
            if let Err(why) = grant.declare(key, &decl.range.to_string(), &scopes) {
                refused = Some(why);
            }
        }
        if let Some(why) = refused {
            log::write(format!(
                "plugins v2: {folder}: [services] {why}; not loaded"
            ));
            continue;
        }
        out.push(Plugin {
            dir,
            manifest,
            grant,
            vm: None,
        });
    }
    out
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
    fn discovery_reads_schema_3_folders_and_their_grants() {
        let dir = tempfile::tempdir().unwrap();
        let scripts = dir.path();
        plugin(scripts, "good", "[commands.hi]\ndescription = \"Hi\"\n");
        plugin(scripts, "misnamed", "");
        fs::rename(scripts.join("misnamed"), scripts.join("other")).unwrap();
        plugin(scripts, "broken", "[load]\non = [\"nope:x\"]\n");
        // A v1 plugin is not v2's.
        fs::create_dir_all(scripts.join("old")).unwrap();
        fs::write(scripts.join("old/init.luau"), "").unwrap();
        let found = discover(scripts);
        let names: Vec<&str> = found.iter().map(|p| p.manifest.name.as_str()).collect();
        assert_eq!(names, ["good"]);
        let good = &found[0];
        assert!(good.grant.declares("UI") && good.grant.declares("Input"));
        assert!(!good.grant.declares("Sessions"));
        assert!(good.manifest.commands.contains_key("hi"));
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
        let mut bound: Vec<(String, String)> = (runtime.bindings().into_iter())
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
}
