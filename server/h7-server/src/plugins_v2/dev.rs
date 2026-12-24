//! Dev folders in the v2 runtime (`h7 plugin dev`, `config.toml [plugins]
//! dev`, design spec 15.8): a schema 3 plugin loaded from where its author
//! works on it.
//!
//! - A dev folder replaces an installed plugin of its name, at start and
//!   when it is added to the list while the server runs.
//! - It is Unverified whatever its name: never official (its keys are not
//!   in the official tier), and granted nothing from the consent record,
//!   which is kept by plugin name (a service or scope that needs consent is
//!   left out). It can never hold Plugins `manage`: a folder that asks for
//!   it is refused, as `h7 plugin dev` refuses it.
//! - Its files are watched (`plugin.toml` and `src/`), as v1 watched its
//!   scripts: a save reloads that plugin alone, its manifest read again.
//!   Taking the folder out of the list (`h7 plugin dev --off`) unloads it
//!   and puts back the installed plugin of its name, if there is one.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;

use h7_api::registry::Tier as ApiTier;
use h7_api::rt::faults::{FaultBook, Stamps};
use h7_api::rt::lazy::Load;
use h7_manifest::Manifest;

use super::{Inner, Plugin, consent, discover, stamps};
use crate::log;
use crate::services::Caller;

/// The dev folders as the runtime last read them: each plugin's folder and
/// its files' stamps, by plugin name.
#[derive(Default)]
pub(super) struct Watch {
    folders: BTreeMap<String, (PathBuf, Stamps)>,
}

impl Watch {
    /// Whether plugin `name` runs from a dev folder.
    #[cfg(test)]
    pub(super) fn has(&self, name: &str) -> bool {
        self.folders.contains_key(name)
    }
}

/// The dev folders in `home`'s `config.toml` that hold a schema 3 plugin
/// and that `disabled` does not name, by plugin name (its folder's): the
/// last folder of a name wins. `None` when config.toml cannot be read.
fn wanted(home: &Path, disabled: &[String]) -> Option<BTreeMap<String, PathBuf>> {
    let listed = crate::plugin_cmd::dev_in(home)?;
    let mut out = BTreeMap::new();
    for dir in listed {
        if !h7_lua::harness::is_v2_folder(&dir) {
            continue;
        }
        let name = folder_name(&dir);
        if disabled.contains(&name) {
            log::write(format!(
                "plugins v2: {name}: in [plugins] disabled; its dev folder is not loaded"
            ));
            continue;
        }
        out.insert(name, dir);
    }
    Some(out)
}

fn folder_name(dir: &Path) -> String {
    (dir.file_name())
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// Whether `manifest` asks for Plugins `manage`.
fn asks_manage(manifest: &Manifest) -> bool {
    (manifest.services.get("plugins")).is_some_and(|d| d.scopes.iter().any(|s| s == "manage"))
        || manifest.permissions.has("manage")
}

/// The plugin in dev folder `dir`, or why not (logged already).
fn read(dir: &Path) -> Result<Plugin, String> {
    let folder = folder_name(dir);
    let manifest = match h7_manifest::parse_dir(dir) {
        Ok(m) => m,
        Err(problems) => {
            for problem in problems {
                log::write(format!("plugins v2: {folder} (dev): {problem}"));
            }
            return Err("its plugin.toml was refused".to_string());
        }
    };
    if manifest.name != folder {
        log::write(format!(
            "plugins v2: {folder} (dev): the manifest names it {:?}; not loaded",
            manifest.name
        ));
        return Err("its manifest names another plugin".to_string());
    }
    if asks_manage(&manifest) {
        log::write(format!(
            "plugins v2: {folder} (dev): a dev plugin can never hold Plugins manage; not loaded"
        ));
        return Err("it asks for Plugins manage".to_string());
    }
    // Consent is recorded by plugin name, and a dev folder is never
    // granted by its name.
    let grant = match consent::grant(&manifest, ApiTier::Unverified, |_| false) {
        Ok((grant, left_out)) => {
            if !left_out.is_empty() {
                log::write(format!(
                    "plugins v2: {folder} (dev): left out of its grant, as a dev plugin: {}",
                    left_out.join(", ")
                ));
            }
            grant
        }
        Err(why) => {
            log::write(format!(
                "plugins v2: {folder} (dev): [services] {why}; not loaded"
            ));
            return Err(format!("[services] {why}"));
        }
    };
    log::write(format!(
        "plugins v2: {folder}: from the dev folder {}",
        dir.display()
    ));
    Ok(Plugin {
        dir: dir.to_path_buf(),
        book: FaultBook::new(&folder),
        manifest,
        grant,
        vm: None,
        reloading: false,
    })
}

/// What [`discover`] found in `<home>/scripts`, with the dev folders: each
/// replaces an installed plugin of its name, and one refused here is
/// refused. With the dev folders' watch.
pub(super) fn overlay(
    home: &Path,
    disabled: &[String],
    (mut found, mut refused): (Vec<Plugin>, Vec<String>),
) -> (Vec<Plugin>, Vec<String>, Watch) {
    let mut watch = Watch::default();
    for (name, dir) in wanted(home, disabled).unwrap_or_default() {
        found.retain(|p| p.manifest.name != name);
        refused.retain(|f| *f != name);
        watch
            .folders
            .insert(name.clone(), (dir.clone(), stamps(&dir)));
        match read(&dir) {
            Ok(plugin) => found.push(plugin),
            Err(_) => refused.push(name),
        }
    }
    found.sort_by(|a, b| a.manifest.name.cmp(&b.manifest.name));
    (found, refused, watch)
}

impl Inner {
    /// Keeps `watch` (from [`overlay`]): its plugins are never official.
    pub(super) fn dev_started(&self, watch: Watch) {
        let mut state = self.state();
        for name in watch.folders.keys() {
            state.official.insert(name.clone(), false);
        }
        state.dev = watch;
    }

    /// Takes in what changed in the dev folders since the last poll: a
    /// folder added to or taken out of the list, or a file of one saved.
    /// Each plugin that changed is unloaded and read again; it loads again
    /// when it is eager or was loaded. Waits for the eager plugins' first
    /// loads, so none loads twice.
    pub(super) fn dev_poll(&self) {
        if !self.core.ready.load(Ordering::Relaxed) {
            return;
        }
        let disabled = crate::plugins::disabled_in(&self.home).unwrap_or_default();
        let Some(wanted) = wanted(&self.home, &disabled) else {
            return;
        };
        let now: BTreeMap<String, (PathBuf, Stamps)> = (wanted.into_iter())
            .map(|(name, dir)| {
                let stamps = stamps(&dir);
                (name, (dir, stamps))
            })
            .collect();
        let changed: Vec<String> = {
            let mut state = self.state();
            if state.dev.folders == now {
                return;
            }
            let was = std::mem::replace(&mut state.dev.folders, now.clone());
            (was.keys().chain(now.keys()))
                .filter(|name| was.get(*name) != now.get(*name))
                .cloned()
                .collect::<std::collections::BTreeSet<String>>()
                .into_iter()
                .collect()
        };
        for name in changed {
            self.dev_swap(&name, now.get(&name).map(|(dir, _)| dir.as_path()));
        }
    }

    /// Unloads plugin `name` and reads it again: from dev folder `dir`, or
    /// without one, the installed plugin of that name, if there is one.
    fn dev_swap(&self, name: &str, dir: Option<&Path>) {
        let id = Caller::new(name).id();
        let was_loaded = (self.state().plugins.get(name)).is_some_and(|p| p.vm.is_some());
        if was_loaded {
            // Its narrower, if it set one, is lost until it loads again.
            self.core.approvals.faulted(&id);
        }
        self.stop(name);
        {
            let mut state = self.state();
            state.plugins.remove(name);
            state.commands.retain(|_, owner| owner != name);
            // Nothing loads it until it is added again.
            state.lazy.add(name, Load::Library);
            state.official.remove(name);
        }
        let read = match dir {
            Some(dir) => read(dir).map(|plugin| vec![plugin]),
            None => {
                let disabled = crate::plugins::disabled_in(&self.home).unwrap_or_default();
                let (found, refused) = discover(&self.home, &disabled);
                match refused.iter().any(|f| f == name) {
                    true => Err("its plugin.toml was refused".to_string()),
                    false => Ok((found.into_iter())
                        .filter(|p| p.manifest.name == name)
                        .collect()),
                }
            }
        };
        let found = match read {
            Ok(found) => found,
            Err(_) => {
                log::write(format!("plugins v2: {name}: not loaded again"));
                self.tell(format!(
                    "plugin {name} did not load: its plugin.toml was refused (details in server.log)"
                ));
                return;
            }
        };
        if found.is_empty() {
            log::write(format!(
                "plugins v2: {name}: its dev folder is no longer loaded"
            ));
            return;
        }
        if dir.is_some() {
            self.state().official.insert(name.to_string(), false);
        }
        let mut load = self.add(found, Vec::new());
        if load.is_empty() && was_loaded && self.state().lazy.get(name, "h7 plugin dev") {
            load.push(name.to_string());
        }
        for plugin in load {
            self.load(&plugin);
        }
        let back = (self.state().plugins.get(name)).is_some_and(|p| p.vm.is_some());
        if was_loaded && back {
            self.core.approvals.reloaded(&id);
        }
        log::write(format!("plugins v2: {name}: read again (dev)"));
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use std::fs;
    use std::sync::Weak;

    use super::super::Runtime;
    use super::*;

    /// A schema 3 plugin folder `name` in `parent`, eager, with command
    /// `command`, whose `src/init.luau` is `code`.
    fn plugin(parent: &Path, name: &str, command: &str, extra: &str, code: &str) -> PathBuf {
        let dir = parent.join(name);
        fs::create_dir_all(dir.join("src")).unwrap();
        fs::write(
            dir.join("plugin.toml"),
            format!(
                "schema = 3\nname = \"{name}\"\nversion = \"0.1.0\"\ndescription = \"d\"\n\
                 [services]\nui = \"^2.0\"\ninput = \"^2.0\"\n{extra}\n[load]\neager = true\n\
                 [commands.{command}]\ndescription = \"c\"\n"
            ),
        )
        .unwrap();
        fs::write(dir.join("src/init.luau"), code).unwrap();
        dir
    }

    fn dev_list(home: &Path, dirs: &[&Path]) {
        let list: Vec<String> = (dirs.iter())
            .map(|d| toml::Value::String(d.to_string_lossy().into_owned()).to_string())
            .collect();
        fs::write(
            home.join("config.toml"),
            format!("[plugins]\ndev = [{}]\n", list.join(", ")),
        )
        .unwrap();
    }

    fn commands(runtime: &Runtime) -> Vec<String> {
        (runtime.commands().into_iter()).map(|c| c.name).collect()
    }

    #[test]
    fn a_dev_folder_replaces_the_installed_plugin_and_is_unverified() {
        let home = tempfile::tempdir().unwrap();
        let code = tempfile::tempdir().unwrap();
        plugin(
            &home.path().join("scripts"),
            "hello",
            "hello-installed",
            "",
            "",
        );
        let dev = plugin(code.path(), "hello", "hello-dev", "", "");
        dev_list(home.path(), &[&dev]);
        let (found, refused, watch) = overlay(home.path(), &[], discover(home.path(), &[]));
        assert!(refused.is_empty(), "{refused:?}");
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].dir, dev);
        assert_eq!(found[0].grant.tier(), ApiTier::Unverified);
        assert!(found[0].manifest.commands.contains_key("hello-dev"));
        assert!(watch.has("hello"));
    }

    #[test]
    fn a_dev_folder_never_holds_manage_or_consent_by_its_name() {
        let home = tempfile::tempdir().unwrap();
        let code = tempfile::tempdir().unwrap();
        let manage = plugin(
            code.path(),
            "mgr",
            "mgr",
            "plugins = { version = \"^2.0\", scopes = [\"manage\"] }\n",
            "",
        );
        let notify = plugin(code.path(), "noisy", "noisy", "notify = \"^2.0\"\n", "");
        // A record for the name does not count for a dev folder.
        fs::write(
            home.path().join(consent::FILE),
            "[plugins.noisy]\nitems = [\"notify\"]\n[plugins.mgr]\nitems = [\"plugins:manage\"]\n",
        )
        .unwrap();
        dev_list(home.path(), &[&manage, &notify]);
        let (found, refused, _) = overlay(home.path(), &[], (Vec::new(), Vec::new()));
        assert_eq!(refused, ["mgr"]);
        assert_eq!(found.len(), 1);
        assert!(
            !found[0].grant.declares("Notify"),
            "a dev folder gets no consent by name"
        );
    }

    #[test]
    fn saving_a_dev_plugin_reloads_it_and_taking_it_out_puts_the_installed_one_back() {
        let home = tempfile::tempdir().unwrap();
        let code = tempfile::tempdir().unwrap();
        plugin(
            &home.path().join("scripts"),
            "hello",
            "hello-installed",
            "",
            "",
        );
        let dev = plugin(code.path(), "hello", "hello-one", "", "");
        dev_list(home.path(), &[&dev]);
        let runtime = Runtime::start(Weak::new(), home.path());
        runtime.inner.load("hello");
        runtime.inner.core.ready.store(true, Ordering::Relaxed);
        assert_eq!(commands(&runtime), ["hello-one"]);
        assert!(runtime.inner.state().official.get("hello") == Some(&false));
        let first = runtime.inner.state().plugins["hello"].vm.clone().unwrap();

        // Nothing changed: nothing reloads.
        runtime.inner.dev_poll();
        let same = runtime.inner.state().plugins["hello"].vm.clone().unwrap();
        assert!(same.same(&first));

        // A save: the manifest is read again and the plugin loads again.
        let manifest = fs::read_to_string(dev.join("plugin.toml")).unwrap();
        save(
            &dev.join("plugin.toml"),
            &manifest.replace("hello-one", "hello-two"),
        );
        runtime.inner.dev_poll();
        assert_eq!(commands(&runtime), ["hello-two"]);
        let again = runtime.inner.state().plugins["hello"].vm.clone().unwrap();
        assert!(!again.same(&first));
        save(&dev.join("src/init.luau"), "-- edited\n");
        runtime.inner.dev_poll();
        let third = runtime.inner.state().plugins["hello"].vm.clone().unwrap();
        assert!(!third.same(&again));

        // Off: the installed plugin is back, not from the dev folder.
        dev_list(home.path(), &[]);
        runtime.inner.dev_poll();
        assert_eq!(commands(&runtime), ["hello-installed"]);
        let state = runtime.inner.state();
        assert_eq!(
            state.plugins["hello"].dir,
            home.path().join("scripts").join("hello")
        );
        assert!(!state.dev.has("hello"));
    }

    #[test]
    fn a_dev_folder_added_while_the_server_runs_loads() {
        let home = tempfile::tempdir().unwrap();
        let code = tempfile::tempdir().unwrap();
        let runtime = Runtime::start(Weak::new(), home.path());
        runtime.inner.core.ready.store(true, Ordering::Relaxed);
        assert!(commands(&runtime).is_empty());
        let dev = plugin(code.path(), "late", "late", "", "");
        dev_list(home.path(), &[&dev]);
        runtime.inner.dev_poll();
        assert_eq!(commands(&runtime), ["late"]);
        assert!(
            runtime.inner.state().plugins["late"].vm.is_some(),
            "eager: loaded"
        );
    }

    /// Writes `path` with a change time no earlier write had.
    fn save(path: &Path, text: &str) {
        use std::sync::atomic::AtomicU64;
        static LATER: AtomicU64 = AtomicU64::new(10);
        fs::write(path, text).unwrap();
        let later = std::time::SystemTime::now()
            + std::time::Duration::from_secs(LATER.fetch_add(10, Ordering::Relaxed));
        fs::File::options()
            .write(true)
            .open(path)
            .unwrap()
            .set_modified(later)
            .unwrap();
    }
}
