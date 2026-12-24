//! Settings (apis/settings, design spec 5.2): a plugin's own declared
//! settings as live values, from h7-lua's `settings.rs`.
//!
//! - The values come from `config.toml` through
//!   `h7_manifest::effective_settings`, as in v1: `[plugins.<name>]`, a
//!   `renamed_from` key, the default.
//! - A plugin reads only its own declared keys, each with the getter of
//!   its kind (`Bool` for bool, `Number` for int and float, `String` for
//!   string, enum, path and model, `List` for list). An optional setting
//!   with no default is read with a `Maybe` getter. A secret is never
//!   read here: Secrets reads it.
//! - `For(folder)` applies the `.h7/config.toml` of the folder's
//!   repository root (the folder itself outside a repository) on top,
//!   only for settings declared `folder = true`, never a secret, never
//!   one with hosts. A folder outside `$workspace` gets the plain
//!   settings, and its file is not read.
//! - `Changed` fires with the key after config.toml or a folder's file
//!   changes the value. The runtime calls [`SettingsService::pump`] after
//!   the entry that noticed it, so handlers never run inside it. A
//!   folder's file is read once, then [`SettingsService::poll_folders`]
//!   (the runtime's config tick) reads it again to notice edits.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};

use h7_manifest::{Kind, Manifest, Setting, effective_settings, validate_value};
use mlua::{Lua, Value};

use super::Targets;
use super::api::{Grant, SettingsHost, bad_argument};
use super::value::{Signal, read_value};

/// Reads a folder's `.h7/config.toml`.
pub trait FolderFiles: Send + Sync {
    /// The file as a table; `None` when there is none or it does not
    /// parse.
    fn read(&self, folder: &Path) -> Option<toml::Table>;

    /// The folder whose file `folder` uses: its repository root, or
    /// `folder` itself outside a repository.
    fn root(&self, folder: &Path) -> PathBuf {
        folder.to_path_buf()
    }
}

/// The real files.
pub struct DiskFolderFiles;

impl FolderFiles for DiskFolderFiles {
    fn read(&self, folder: &Path) -> Option<toml::Table> {
        let text = std::fs::read_to_string(folder.join(".h7").join("config.toml")).ok()?;
        toml::from_str(&text).ok()
    }

    fn root(&self, folder: &Path) -> PathBuf {
        crate::git::Layout::find(folder).map_or_else(|| folder.to_path_buf(), |l| l.root)
    }
}

/// One plugin's settings.
struct Plugin {
    manifest: Manifest,
    /// The keys a folder's file may set (`folder = true`; M2.1 adds the
    /// flag to `Setting`).
    folder_keys: BTreeSet<String>,
    values: BTreeMap<String, Option<toml::Value>>,
    /// Keys changed and not yet delivered to `Changed`.
    changed: Vec<String>,
}

impl Plugin {
    fn setting(&self, key: &str) -> Option<&Setting> {
        self.manifest.settings.iter().find(|s| s.key == key)
    }

    /// What `folder`'s file sets for this plugin, checked: only the keys
    /// a folder may set.
    fn overlay(&self, file: Option<&toml::Table>) -> BTreeMap<String, toml::Value> {
        let own = file
            .and_then(|f| f.get("plugins"))
            .and_then(toml::Value::as_table)
            .and_then(|p| p.get(&self.manifest.name))
            .and_then(toml::Value::as_table);
        let mut out = BTreeMap::new();
        for (key, value) in own.into_iter().flatten() {
            let Some(s) = self.setting(key) else { continue };
            if !self.folder_keys.contains(key) || s.secret || !s.hosts.is_empty() {
                continue;
            }
            if let Ok(value) = validate_value(s, value) {
                out.insert(key.clone(), value);
            }
        }
        out
    }
}

#[derive(Default)]
struct State {
    plugins: BTreeMap<String, Plugin>,
    /// Each folder's file as last read, by Workspace's folder key, so
    /// every spelling of a folder shares one entry.
    folders: BTreeMap<String, Option<toml::Table>>,
    /// The folder each kept file was read from, by folder key: what
    /// [`SettingsService::poll_folders`] reads again.
    paths: BTreeMap<String, PathBuf>,
    /// How many times each folder's file changed, by folder key: a read
    /// that a change overtook is not kept.
    generations: BTreeMap<String, u64>,
}

impl State {
    fn generation(&self, key: &str) -> u64 {
        self.generations.get(key).copied().unwrap_or(0)
    }
}

/// The Settings host. Clones share the state.
#[derive(Clone)]
pub struct SettingsService {
    state: Arc<Mutex<State>>,
    files: Arc<dyn FolderFiles>,
    targets: Arc<dyn Targets>,
}

/// What a getter reads.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Getter {
    Bool,
    Number,
    String,
    List,
}

impl Getter {
    fn name(self, maybe: bool) -> String {
        let base = match self {
            Getter::Bool => "Bool",
            Getter::Number => "Number",
            Getter::String => "String",
            Getter::List => "List",
        };
        if maybe {
            format!("Maybe{base}")
        } else {
            base.to_string()
        }
    }

    fn of(kind: &Kind) -> Self {
        match kind {
            Kind::Bool => Getter::Bool,
            Kind::Int { .. } | Kind::Float { .. } => Getter::Number,
            Kind::List { .. } => Getter::List,
            Kind::String { .. } | Kind::Enum { .. } | Kind::Path { .. } | Kind::Model => {
                Getter::String
            }
        }
    }
}

/// A per-VM `Changed` signal, kept in the VM's app data.
struct Changed(Signal);

impl SettingsService {
    pub fn new(files: Arc<dyn FolderFiles>, targets: Arc<dyn Targets>) -> Self {
        Self {
            state: Arc::default(),
            files,
            targets,
        }
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Plugin `manifest.name` loads: its settings from `config`.
    /// `folder_keys` are the keys declared `folder = true`.
    pub fn load(&self, manifest: Manifest, folder_keys: BTreeSet<String>, config: &toml::Table) {
        let values = effective_settings(&manifest, config).values;
        let name = manifest.name.clone();
        self.state().plugins.insert(
            name,
            Plugin {
                manifest,
                folder_keys,
                values,
                changed: Vec::new(),
            },
        );
    }

    /// The text the user set in config.toml for `plugin`'s `key`, a
    /// declared path or string setting that is not secret; None when unset
    /// or empty. A folder's `.h7/config.toml` does not count: a repository
    /// could set it (Git's `dir` worktree root).
    pub fn user_text(&self, plugin: &str, key: &str) -> Option<String> {
        let state = self.state();
        let p = state.plugins.get(plugin)?;
        let s = p.setting(key)?;
        let text = matches!(s.kind, Kind::String { .. } | Kind::Path { .. });
        if s.secret || !text {
            return None;
        }
        let value = p.values.get(key)?.as_ref()?.as_str()?.trim();
        (!value.is_empty()).then(|| value.to_string())
    }

    /// The plugin unloaded.
    pub fn unload(&self, plugin: &str) {
        self.state().plugins.remove(plugin);
    }

    /// config.toml changed (or /plugins set a value): each plugin whose
    /// values differ gets `Changed` for each key that did.
    pub fn config_changed(&self, config: &toml::Table) {
        let mut state = self.state();
        for plugin in state.plugins.values_mut() {
            let values = effective_settings(&plugin.manifest, config).values;
            for (key, value) in &values {
                if plugin.values.get(key) != Some(value) && !plugin.changed.contains(key) {
                    plugin.changed.push(key.clone());
                }
            }
            plugin.values = values;
        }
    }

    /// A folder's `.h7/config.toml` changed: read it again. Each plugin
    /// whose folder keys it changes gets `Changed` for them. A folder no
    /// one has read yet is left to be read when first used.
    pub fn folder_changed(&self, folder: &Path) {
        if !self.targets.in_workspace(folder) {
            return;
        }
        self.reread(&self.files.root(folder));
    }

    /// Reads every kept folder file again, as `folder_changed` would for
    /// each that differs from what is kept. Returns whether any did, so
    /// the runtime pumps `Changed`.
    pub fn poll_folders(&self) -> bool {
        let kept: Vec<(PathBuf, Option<toml::Table>)> = {
            let state = self.state();
            (state.paths.iter())
                .filter_map(|(key, path)| Some((path.clone(), state.folders.get(key)?.clone())))
                .collect()
        };
        let mut any = false;
        for (path, old) in kept {
            if self.files.read(&path) != old {
                self.reread(&path);
                any = true;
            }
        }
        any
    }

    /// `root`'s file changed: read it again if it is kept.
    fn reread(&self, root: &Path) {
        let key = self.targets.folder_key(root);
        let generation = {
            let mut state = self.state();
            let generation = state.generations.entry(key.clone()).or_default();
            *generation += 1;
            let generation = *generation;
            if !state.folders.contains_key(&key) {
                return;
            }
            generation
        };
        let file = self.files.read(root);
        let mut state = self.state();
        if state.generation(&key) != generation {
            // A later change reads it again.
            return;
        }
        let old = state.folders.insert(key, file.clone());
        let old = old.flatten();
        for plugin in state.plugins.values_mut() {
            let (before, after) = (plugin.overlay(old.as_ref()), plugin.overlay(file.as_ref()));
            let keys: BTreeSet<&String> = before.keys().chain(after.keys()).collect();
            for key in keys {
                if before.get(key) != after.get(key) && !plugin.changed.contains(key) {
                    plugin.changed.push(key.clone());
                }
            }
        }
    }

    /// Delivers `Changed` to the handlers of the plugin's VM, for each key
    /// changed since the last pump. Returns the handlers' errors.
    pub fn pump(&self, lua: &Lua, grant: &Grant) -> Vec<mlua::Error> {
        let keys = match self.state().plugins.get_mut(grant.plugin()) {
            Some(plugin) => std::mem::take(&mut plugin.changed),
            None => return Vec::new(),
        };
        let Some(signal) = lua.app_data_ref::<Changed>().map(|c| c.0.clone()) else {
            return Vec::new();
        };
        keys.into_iter()
            .flat_map(|key| signal.deliver(key))
            .collect()
    }

    /// The file of `folder` (a root, see [`FolderFiles::root`]), read
    /// once and then kept until it changes. A change that lands while it
    /// is read makes it read again.
    fn folder_file(&self, folder: &Path) -> Option<toml::Table> {
        let key = self.targets.folder_key(folder);
        loop {
            let generation = {
                let state = self.state();
                if let Some(file) = state.folders.get(&key) {
                    return file.clone();
                }
                state.generation(&key)
            };
            let file = self.files.read(folder);
            let mut state = self.state();
            if let Some(kept) = state.folders.get(&key) {
                return kept.clone();
            }
            if state.generation(&key) == generation {
                state.paths.insert(key.clone(), folder.to_path_buf());
                state.folders.insert(key, file.clone());
                return file;
            }
        }
    }

    /// The value of `key` as the plugin (and `folder`, if given) sees it,
    /// checked against the getter.
    fn read(
        &self,
        plugin: &str,
        key: &str,
        getter: Getter,
        maybe: bool,
        folder: Option<&Path>,
    ) -> mlua::Result<Option<toml::Value>> {
        let file = folder.and_then(|f| self.folder_file(f));
        let state = self.state();
        let p = (state.plugins.get(plugin))
            .ok_or_else(|| bad_argument(format!("{plugin} has no settings loaded")))?;
        let s = (p.setting(key))
            .ok_or_else(|| bad_argument(format!("{key} is not a declared setting")))?;
        if s.secret {
            return Err(bad_argument(format!(
                "{key} is a secret: read it with Secrets"
            )));
        }
        let kind = Getter::of(&s.kind);
        if kind != getter {
            return Err(bad_argument(format!(
                "{key} is a setting of type {}: read it with {}",
                s.kind.name(),
                kind.name(maybe)
            )));
        }
        if !maybe && s.optional && s.default.is_none() {
            return Err(bad_argument(format!(
                "{key} is optional with no default: read it with {}",
                getter.name(true)
            )));
        }
        let mut value = p.values.get(key).cloned().flatten();
        if let Some(over) = p.overlay(file.as_ref()).remove(key) {
            value = Some(over);
        }
        // MaybeString: a text setting set to "" is unset.
        let text = matches!(
            s.kind,
            Kind::String { .. } | Kind::Path { .. } | Kind::Model
        );
        if maybe && text && value.as_ref().and_then(toml::Value::as_str) == Some("") {
            value = None;
        }
        Ok(value)
    }

    /// The getter's ReadValue. The key is checked now, so a wrong one
    /// fails at the call.
    fn getter(
        &self,
        lua: &Lua,
        grant: &Grant,
        key: String,
        getter: Getter,
        maybe: bool,
        folder: Option<PathBuf>,
    ) -> mlua::Result<Value> {
        let plugin = grant.plugin().to_string();
        self.read(&plugin, &key, getter, maybe, folder.as_deref())?;
        let me = self.clone();
        let get = lua.create_function(move |lua, ()| {
            let value = me.read(&plugin, &key, getter, maybe, folder.as_deref())?;
            to_lua(lua, value, getter)
        })?;
        read_value(lua, get)
    }

    /// The folder whose file `For` applies (the repository root of the
    /// one given), or `None` for the plain settings.
    fn folder_of(&self, lua: &Lua, folder: &Value) -> mlua::Result<Option<PathBuf>> {
        let path = match folder {
            Value::String(s) => PathBuf::from(s.to_str()?.to_string()),
            Value::Table(_) => (self.targets.folder(lua, folder))
                .ok_or_else(|| bad_argument("For takes a folder path or a Session"))?,
            _ => return Err(bad_argument("For takes a folder path or a Session")),
        };
        if !self.targets.in_workspace(&path) {
            return Ok(None);
        }
        Ok(Some(self.files.root(&path)))
    }
}

fn to_lua(lua: &Lua, value: Option<toml::Value>, getter: Getter) -> mlua::Result<Value> {
    use toml::Value as T;
    let Some(value) = value else {
        return Ok(Value::Nil);
    };
    Ok(match (getter, value) {
        (Getter::Bool, T::Boolean(b)) => Value::Boolean(b),
        #[allow(clippy::cast_precision_loss)]
        (Getter::Number, T::Integer(n)) => Value::Number(n as f64),
        (Getter::Number, T::Float(f)) => Value::Number(f),
        (Getter::String, T::String(s)) => Value::String(lua.create_string(&s)?),
        (Getter::List, T::Array(items)) => {
            let list = lua.create_table()?;
            for item in items {
                let text = match item {
                    T::String(s) => s,
                    other => other.to_string(),
                };
                list.raw_push(text)?;
            }
            Value::Table(list)
        }
        (Getter::String, other) => Value::String(lua.create_string(other.to_string())?),
        _ => Value::Nil,
    })
}

macro_rules! getters {
    ($($fn:ident => $getter:ident, $maybe:literal;)*) => {
        $(fn $fn(&self, lua: &Lua, grant: &Grant, key: String) -> mlua::Result<Value> {
            self.getter(lua, grant, key, Getter::$getter, $maybe, None)
        })*
    };
}

impl SettingsHost for SettingsService {
    getters! {
        bool => Bool, false;
        maybe_bool => Bool, true;
        number => Number, false;
        maybe_number => Number, true;
        string => String, false;
        maybe_string => String, true;
        list => List, false;
        maybe_list => List, true;
    }

    fn for_(&self, lua: &Lua, grant: &Grant, folder: Value) -> mlua::Result<Value> {
        let folder = self.folder_of(lua, &folder)?;
        let view = lua.create_table()?;
        for (name, getter, maybe) in [
            ("Bool", Getter::Bool, false),
            ("MaybeBool", Getter::Bool, true),
            ("Number", Getter::Number, false),
            ("MaybeNumber", Getter::Number, true),
            ("String", Getter::String, false),
            ("MaybeString", Getter::String, true),
            ("List", Getter::List, false),
            ("MaybeList", Getter::List, true),
        ] {
            let me = self.clone();
            let (grant, folder) = (grant.clone(), folder.clone());
            let f = lua.create_function(move |lua, (_this, key): (Value, String)| {
                me.getter(lua, &grant, key, getter, maybe, folder.clone())
            })?;
            view.set(name, f)?;
        }
        view.set_readonly(true);
        Ok(Value::Table(view))
    }

    fn changed(&self, lua: &Lua, _grant: &Grant) -> mlua::Result<Value> {
        if let Some(changed) = lua.app_data_ref::<Changed>() {
            return Ok(Value::Table(changed.0.table()));
        }
        let signal = Signal::new(lua)?;
        let table = signal.table();
        lua.set_app_data(Changed(signal));
        Ok(Value::Table(table))
    }
}

#[cfg(test)]
mod tests;
