//! The plugin API v2 runtime in the server (design spec 7): schema 3
//! plugins in `<home>/scripts` run here, each in its own VM on the
//! h7-api worker pool, next to the v1 runtime ([`crate::plugins`]) until
//! M8 has ported every v1 plugin.
//!
//! At start the runtime reads each schema 3 folder's manifest and grants
//! the plugin the services it declares. Eager plugins load at once; a
//! lazy one when one of its `[load] on` triggers happens (spec 7.3): so
//! far a command or a key. Its declared commands and keys are listed and
//! bound before it loads. A v2 plugin wins over a v1 plugin or loose
//! script of the same name (h7-lua skips those), with a log line.
//!
//! The services wired so far are UI (segments, the simple components)
//! and Input (commands and key maps), in [`views`]. The other hosts in
//! [`crate::services`] are not wired yet: `h7:GetService` refuses them
//! with `h7/unavailable`.

mod views;

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex, MutexGuard, Weak};
use std::thread;
use std::time::{Duration, Instant};

use h7_api::rt::lazy::{self, Cause, Happening, Lazy};
use h7_api::rt::{Budgets, Fault, Pool, VmConfig, VmHandle};
use h7_api::{Grant, ServiceRegistry};
use h7_lua::ScriptCommand;
use h7_manifest::Manifest;
use h7_protocol::KeyBinding;
use h7_protocol::view::Node;

use crate::hub::Hub;
use crate::log;

/// How long a caller waits for a VM's answer: a load, a command, a key.
const ANSWER: Duration = Duration::from_secs(5);

/// How often queued handlers (an Observer's OnChange, say) are run.
const PUMP: Duration = Duration::from_millis(50);

/// How long the runtime waits for the hub it belongs to.
const HUB_WAIT: Duration = Duration::from_secs(10);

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
    /// Each segment's tree, by (plugin, id).
    segments: BTreeMap<(String, String), Drawn>,
}

struct Inner {
    hub: Weak<Hub>,
    pool: Pool,
    registry: Arc<ServiceRegistry>,
    state: Mutex<State>,
}

/// The v2 runtime: one per server.
pub struct Runtime {
    inner: Arc<Inner>,
}

impl Runtime {
    /// Starts the runtime for the hub being built: it loads the eager
    /// plugins of `<home>/scripts` once the hub is whole.
    pub fn start(hub: Weak<Hub>, home: &Path) -> Runtime {
        let inner = Arc::new_cyclic(|me: &Weak<Inner>| {
            let mut registry = ServiceRegistry::new();
            views::install(&mut registry, me);
            Inner {
                hub: hub.clone(),
                pool: Pool::default(),
                registry: Arc::new(registry),
                state: Mutex::default(),
            }
        });
        let scripts = home.join("scripts");
        let runner = Arc::downgrade(&inner);
        thread::Builder::new()
            .name("plugins-v2".into())
            .spawn(move || run(runner, &scripts))
            .map_err(|e| log::write(format!("plugins v2: cannot start: {e}")))
            .ok();
        Runtime { inner }
    }

    /// The commands of every v2 plugin, loaded or not, by name.
    pub fn commands(&self) -> Vec<ScriptCommand> {
        let state = self.inner.state();
        let mut out = Vec::new();
        for (name, plugin) in &state.plugins {
            for (command, decl) in &plugin.manifest.commands {
                out.push(ScriptCommand {
                    name: command.clone(),
                    description: decl.description.clone(),
                    script: format!("{name}/src/init.luau"),
                    builtin: false,
                });
            }
        }
        out
    }

    /// Runs `/name args` if a v2 plugin declares it: `None` when none
    /// does; whether the plugin took it otherwise.
    pub fn run_command(&self, name: &str, args: &str, window: u64) -> Option<bool> {
        let plugin = {
            let state = self.inner.state();
            (state.plugins.iter())
                .find(|(_, p)| p.manifest.commands.contains_key(name))
                .map(|(n, _)| n.clone())?
        };
        let Some(vm) = self.inner.ensure(&plugin, &Happening::Command(name)) else {
            return Some(false);
        };
        let invocation = views::Invocation {
            window,
            args: args.to_string(),
        };
        let ran = views::run_command(&vm, name, invocation);
        Some(self.inner.answer(&plugin, &vm, ran).unwrap_or(false))
    }

    /// The keys v2 plugins bind, from their manifests' `[keys]`.
    pub fn bindings(&self) -> Vec<KeyBinding> {
        let state = self.inner.state();
        let mut out = Vec::new();
        for (name, plugin) in &state.plugins {
            for (action, decl) in &plugin.manifest.keys {
                for key in &decl.keys {
                    out.push(KeyBinding {
                        key: key.clone(),
                        description: decl.description.clone(),
                        after_ms: None,
                        action: Some(format!("{name}.{action}")),
                    });
                }
            }
        }
        out
    }

    /// Runs the action bound to `key`, if a v2 plugin binds it: `None`
    /// when none does; whether the plugin took it otherwise.
    pub fn key(&self, key: &str, window: u64) -> Option<bool> {
        let (plugin, action) = {
            let state = self.inner.state();
            state.plugins.iter().find_map(|(name, p)| {
                (p.manifest.keys.iter())
                    .find(|(_, decl)| decl.keys.iter().any(|k| k == key))
                    .map(|(action, _)| (name.clone(), action.clone()))
            })?
        };
        let id = format!("{plugin}.{action}");
        let Some(vm) = self.inner.ensure(&plugin, &Happening::Key(&id)) else {
            return Some(false);
        };
        let invocation = views::Invocation {
            window,
            args: String::new(),
        };
        let ran = views::run_key(&vm, &action, invocation);
        Some(self.inner.answer(&plugin, &vm, ran).unwrap_or(false))
    }
}

impl Inner {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The plugin's VM, loading it first if `happening` is one of its
    /// triggers (or waiting for a load already under way). `None` when it
    /// is not loaded and does not load.
    fn ensure(&self, plugin: &str, happening: &Happening<'_>) -> Option<VmHandle> {
        let fired = {
            let mut state = self.state();
            if let Some(vm) = state.plugins.get(plugin).and_then(|p| p.vm.clone()) {
                return Some(vm);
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
                return Some(vm);
            }
            if !state.lazy.is_loading(plugin) || since.elapsed() > ANSWER {
                return None;
            }
            drop(state);
            thread::sleep(Duration::from_millis(5));
        }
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
            Err(why) => {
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

    /// The answer of an entry run for `plugin`, after its queued handlers.
    fn answer(
        &self,
        plugin: &str,
        vm: &VmHandle,
        ran: Receiver<Result<bool, Fault>>,
    ) -> Result<bool, String> {
        let out = wait(ran);
        if let Err(why) = &out {
            log::write(format!("plugins v2: {plugin}: {why}"));
        }
        self.deliver(plugin, vm);
        out
    }

    /// Runs the handlers queued on the VM.
    fn deliver(&self, plugin: &str, vm: &VmHandle) {
        let Ok(faults) = vm.deliver().recv_timeout(ANSWER) else {
            return;
        };
        for fault in faults {
            log::write(format!("plugins v2: {plugin}: a handler: {fault}"));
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

/// An entry's answer, or why there is none.
fn wait<T>(answer: Receiver<Result<T, Fault>>) -> Result<T, String> {
    match answer.recv_timeout(ANSWER) {
        Ok(Ok(out)) => Ok(out),
        Ok(Err(fault)) => Err(fault.to_string()),
        Err(_) => Err("no answer in time".to_string()),
    }
}

/// The runtime's thread: finds the plugins once the hub is whole, loads
/// the eager ones, then runs queued handlers until the server stops.
fn run(inner: Weak<Inner>, scripts: &Path) {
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
        let eager = {
            let mut state = me.state();
            for plugin in discover(scripts) {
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
                state.plugins.insert(name, plugin);
            }
            state.lazy.start()
        };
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
}
