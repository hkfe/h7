//! Each plugin's `Settings` table: the manifest's declared settings with
//! their defaults, under the values saved in
//! `<home>/plugins/<name>/settings.toml` (written by `catalog.set` and
//! `config.save_plugin_settings`). The host reads the file, so a plugin
//! needs no TOML decoder and no `config` grant.
//!
//! A saved value is checked against its declared type: a bad one, or a
//! key the plugin does not declare, keeps the default and writes one
//! warning line to the plugin's log. When the file is saved again the
//! running incarnation gets the new values in place and
//! `Settings.Changed` fires; a change to a setting declared
//! `reload = true` reloads the plugin instead.
//!
//! The folder layer (plugin API v3 spec 11): `Settings:For(folder)` reads
//! the values the repo's `.h7/config.toml` sets and the person accepted
//! ([`crate::folders`]) over the values above. Only a setting declared
//! `folder = true` that is not `loosens`, a secret or a `hosts` one takes
//! a folder value. A value that does not check keeps the layer below and
//! is reported once (`h7/plugin_setting_invalid`). A change to the folder file
//! fires `Settings.Changed` with the layer `folder`.
//!
//! The thread layer (spec 11.2): `Settings:For(thread)` reads the values
//! the thread sets for itself (its Selection.options, under
//! `<plugin>/<key>`) over its folder's, over the global ones. Only a
//! setting declared `thread = true` that is not a secret takes a thread
//! value. The server tells the book each thread's folder and values
//! ([`SettingsBook::threads_are`]); a change fires `Settings.Changed` with
//! the layer `thread` and the thread.

use std::collections::{BTreeMap, BTreeSet};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};

use h7_kernel::Ctx;
use h7_plugins_runtime::rt::CoreValue;
use h7_plugins_runtime::settings::{Declared, Getter, Values, ViewFn};
use serde_json::Value as Json;

use crate::folders::{self, Answered, Proposal};
use crate::manifest::{Kind, Manifest, Setting, effective_settings, validate_value};

/// The layer a value came from, as `Settings.Changed` names it.
pub const GLOBAL: &str = "global";
/// See [`GLOBAL`].
pub const FOLDER: &str = "folder";
/// See [`GLOBAL`].
pub const THREAD: &str = "thread";

/// A key that changed, the layer that changed it, and the thread whose
/// view it changed in (none for the plain values or a folder view).
pub type Change = (String, &'static str, Option<String>);

/// The largest settings file read, in bytes (the config service's limit).
pub const MAX_SETTINGS: u64 = 1 << 20;

/// A plugin's settings file under `home`.
pub fn file_of(home: &Path, plugin: &str) -> PathBuf {
    home.join("plugins").join(plugin).join("settings.toml")
}

/// What [`load`] read: each declared key's value as JSON (`null` while
/// unset), and one warning line per saved value it did not use.
#[derive(Debug, Clone, Default)]
pub struct Loaded {
    pub values: BTreeMap<String, Json>,
    pub warnings: Vec<String>,
}

/// The settings of `m`: its defaults under the file in `home` (none read
/// when `home` is `None`). Blocking: it reads the file.
pub fn load(m: &Manifest, home: Option<&Path>) -> Loaded {
    let mut warnings = Vec::new();
    let saved = match home.map(|h| read_table(&file_of(h, &m.name))) {
        Some((t, why)) => {
            warnings.extend(why);
            t
        }
        None => toml::Table::new(),
    };
    let mut plugins = toml::Table::new();
    plugins.insert(m.name.clone(), toml::Value::Table(saved));
    let mut cfg = toml::Table::new();
    cfg.insert("plugins".into(), toml::Value::Table(plugins));
    let eff = effective_settings(m, &cfg);
    warnings.extend(
        eff.problems
            .into_iter()
            .map(|p| format!("settings.toml: {}", p.message)),
    );
    let values = eff
        .values
        .into_iter()
        .map(|(k, v)| (k, v.as_ref().map_or(Json::Null, json_of)))
        .collect();
    Loaded { values, warnings }
}

/// The saved table, and a log line when it cannot be used (the table is
/// then empty, so every default holds). A missing file is empty with no
/// line. The line never repeats the file's text (settings can hold tokens).
fn read_table(file: &Path) -> (toml::Table, Option<String>) {
    let empty = |why: String| {
        (
            toml::Table::new(),
            Some(format!("settings.toml {why}; using the defaults")),
        )
    };
    let opened = match std::fs::File::open(file) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return (toml::Table::new(), None),
        Err(e) => return empty(format!("could not be read ({e})")),
    };
    let mut text = String::new();
    if let Err(e) = opened.take(MAX_SETTINGS + 1).read_to_string(&mut text) {
        return empty(format!("could not be read ({e})"));
    }
    if text.len() as u64 > MAX_SETTINGS {
        return empty(format!("is over the {MAX_SETTINGS} byte limit"));
    }
    match text.parse::<toml::Table>() {
        Ok(t) => (t, None),
        Err(e) => empty(format!("is not valid TOML: {}", e.message())),
    }
}

/// A checked TOML value as the plugin reads it; a list's items as text.
fn json_of(v: &toml::Value) -> Json {
    match v {
        toml::Value::Boolean(b) => Json::Bool(*b),
        toml::Value::Integer(i) => Json::from(*i),
        toml::Value::Float(f) => serde_json::Number::from_f64(*f).map_or(Json::Null, Json::Number),
        toml::Value::String(s) => Json::String(s.clone()),
        toml::Value::Array(items) => Json::Array(
            items
                .iter()
                .map(|x| match x {
                    toml::Value::String(s) => Json::String(s.clone()),
                    other => Json::String(other.to_string()),
                })
                .collect(),
        ),
        toml::Value::Datetime(d) => Json::String(d.to_string()),
        toml::Value::Table(_) => Json::Null,
    }
}

fn getter_of(kind: &Kind) -> Getter {
    match kind {
        Kind::Bool => Getter::Bool,
        Kind::Int { .. } | Kind::Float { .. } => Getter::Number,
        Kind::List { .. } => Getter::List,
        Kind::String { .. } | Kind::Enum { .. } | Kind::Path { .. } | Kind::Model => Getter::String,
    }
}

/// The live values a new incarnation of `m` reads.
pub fn declare(m: &Manifest, loaded: &Loaded) -> Values {
    values_of(&m.settings, &loaded.values)
}

fn values_of(settings: &[Setting], values: &BTreeMap<String, Json>) -> Values {
    Arc::new(
        settings
            .iter()
            .map(|s| {
                let value = values.get(&s.key).cloned().unwrap_or(Json::Null);
                let d = Declared {
                    getter: getter_of(&s.kind),
                    value: CoreValue::new(value),
                };
                (s.key.clone(), d)
            })
            .collect(),
    )
}

/// One folder the host knows: what its file proposes and what the person
/// answered for it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Folder {
    pub proposal: Proposal,
    pub answered: Option<Answered>,
}

impl Folder {
    /// The folder at `root` as its files are now. Blocking: it reads the
    /// folder file and the trust file of `home`.
    pub fn read(root: &Path, home: Option<&Path>) -> Folder {
        let proposal = folders::read(root);
        let answered = home.and_then(|h| folders::Trust::load(h).get(root).cloned());
        Folder { proposal, answered }
    }
}

/// The folder layer of a plugin whose settings are `settings`: each value
/// the folder sets, the person accepted, and the setting lets a folder
/// set, by key. Each value refused for another reason (a bad value, a
/// `loosens` setting) gives one line saying why, never the value.
pub fn folder_layer(
    plugin: &str,
    settings: &[Setting],
    folder: &Folder,
) -> (BTreeMap<String, Json>, Vec<String>) {
    let mut values = BTreeMap::new();
    let mut refused = Vec::new();
    let accepted = folders::accepted_for(&folder.proposal, folder.answered.as_ref(), plugin);
    for (key, v) in accepted {
        let id = format!("{plugin}/{key}");
        let setting = settings.iter().find(|s| s.key == key);
        if let Some(why) = folders::quiet_refusal(&id, &v, setting) {
            refused.push(format!(
                ".h7/config.toml sets {id}, which is not used: {why}; the value below it holds"
            ));
        } else if let Some(s) = setting
            && let Ok(checked) = validate_value(s, &v)
        {
            values.insert(key, json_of(&checked));
        }
    }
    (values, refused)
}

/// What the server knows of one thread: the repo root of its folder, and
/// the setting values it sets for itself, by catalog id
/// (`<plugin>/<key>`), as the catalog keeps them (text).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ThreadInfo {
    pub root: Option<PathBuf>,
    pub values: BTreeMap<String, String>,
}

/// `text`, a catalog value, as the TOML value of a setting of `kind`: a
/// list holds one item per line. `None` when it is not one.
fn toml_of_text(kind: &Kind, text: &str) -> Option<toml::Value> {
    Some(match kind {
        Kind::Bool => toml::Value::Boolean(text.parse().ok()?),
        Kind::Int { .. } => toml::Value::Integer(text.trim().parse().ok()?),
        Kind::Float { .. } => toml::Value::Float(text.trim().parse().ok()?),
        Kind::List { item, .. } => toml::Value::Array(if text.is_empty() {
            Vec::new()
        } else {
            (text.split('\n'))
                .map(|t| toml_of_text(item, t))
                .collect::<Option<Vec<_>>>()?
        }),
        Kind::String { .. } | Kind::Enum { .. } | Kind::Path { .. } | Kind::Model => {
            toml::Value::String(text.to_string())
        }
    })
}

/// The thread layer of a plugin whose settings are `settings`: each value
/// the thread sets that a thread may set, by key. Each value that does not
/// check gives one line saying why, never the value.
pub fn thread_layer(
    plugin: &str,
    settings: &[Setting],
    thread: &ThreadInfo,
) -> (BTreeMap<String, Json>, Vec<String>) {
    let mut values = BTreeMap::new();
    let mut refused = Vec::new();
    let prefix = format!("{plugin}/");
    for (id, text) in &thread.values {
        let Some(key) = id.strip_prefix(&prefix) else {
            continue;
        };
        let Some(s) = settings.iter().find(|s| s.key == key) else {
            continue;
        };
        if !s.thread || s.secret {
            continue;
        }
        match toml_of_text(&s.kind, text).map(|v| validate_value(s, &v)) {
            Some(Ok(checked)) => {
                values.insert(key.to_string(), json_of(&checked));
            }
            _ => refused.push(format!(
                "the thread sets {id} to a value that is not a valid {}; the value below it holds",
                s.kind.name()
            )),
        }
    }
    (values, refused)
}

/// `global` with `layer` over it.
fn over(global: &BTreeMap<String, Json>, layer: &BTreeMap<String, Json>) -> BTreeMap<String, Json> {
    let mut out = global.clone();
    out.extend(layer.iter().map(|(k, v)| (k.clone(), v.clone())));
    out
}

/// One running incarnation's settings.
struct Running {
    inc: u64,
    ctx: Ctx,
    values: Values,
    /// Its declared settings, for the folder views.
    settings: Arc<Vec<Setting>>,
    /// The values it reads with no folder, by key.
    global: BTreeMap<String, Json>,
    /// The views `Settings:For` gave, by repo root.
    views: BTreeMap<PathBuf, Values>,
    /// The views `Settings:For(thread)` gave, by thread address.
    thread_views: BTreeMap<String, Values>,
    /// Keys changed since the incarnation last fired `Settings.Changed`,
    /// with the layer that changed them and the thread.
    changed: BTreeSet<Change>,
}

impl Running {
    /// Sets `view`'s values to `new`, noting each key that changed in
    /// `layer` (for `thread`); true when one did.
    fn set_view(
        changed: &mut BTreeSet<Change>,
        view: &Values,
        new: &BTreeMap<String, Json>,
        layer: &'static str,
        thread: Option<&str>,
    ) -> bool {
        let mut any = false;
        for (k, d) in view.iter() {
            if d.value.set(new.get(k).cloned().unwrap_or(Json::Null)) {
                changed.insert((k.clone(), layer, thread.map(str::to_string)));
                any = true;
            }
        }
        any
    }

    /// The values `name` reads in `thread`: the thread's over its
    /// folder's over the global ones.
    fn thread_values(
        &self,
        name: &str,
        thread: Option<&ThreadInfo>,
        folders: &BTreeMap<PathBuf, Folder>,
    ) -> BTreeMap<String, Json> {
        let folder = (thread.and_then(|t| t.root.as_ref()))
            .and_then(|root| folders.get(root))
            .map(|f| folder_layer(name, &self.settings, f).0)
            .unwrap_or_default();
        let own = thread
            .map(|t| thread_layer(name, &self.settings, t).0)
            .unwrap_or_default();
        over(&over(&self.global, &folder), &own)
    }
}

/// Shows a folder setting problem of a plugin to the person: the host's
/// `note_folder`.
pub(crate) type NoteFn = Arc<dyn Fn(&str, &str) + Send + Sync>;

/// What a change to a folder does to one running plugin.
pub(crate) struct FolderWake {
    pub inc: u64,
    pub ctx: Ctx,
}

/// The settings of every running plugin of a node, and the folders they
/// read.
#[derive(Default)]
pub struct SettingsBook {
    home: Option<PathBuf>,
    running: Mutex<BTreeMap<String, Running>>,
    /// The folders `Settings:For` or a thread named, by repo root.
    folders: Mutex<BTreeMap<PathBuf, Folder>>,
    /// Each thread's folder and own values, by thread address.
    threads: Mutex<BTreeMap<String, ThreadInfo>>,
    /// Where a problem a `Settings:For` read finds goes.
    notes: OnceLock<NoteFn>,
}

impl SettingsBook {
    /// Over the files in `home`; `None` reads no file (defaults only).
    pub fn new(home: Option<PathBuf>) -> SettingsBook {
        SettingsBook {
            home,
            running: Mutex::default(),
            folders: Mutex::default(),
            threads: Mutex::default(),
            notes: OnceLock::new(),
        }
    }

    /// Sends the problems a `Settings:For` read finds to `note`.
    pub(crate) fn set_notes(&self, note: NoteFn) {
        let _ = self.notes.set(note);
    }

    pub fn home(&self) -> Option<&Path> {
        self.home.as_deref()
    }

    fn lock(&self) -> MutexGuard<'_, BTreeMap<String, Running>> {
        self.running.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn started(
        &self,
        name: &str,
        inc: u64,
        ctx: Ctx,
        values: Values,
        m: &Manifest,
        loaded: &Loaded,
    ) {
        self.lock().insert(
            name.to_string(),
            Running {
                inc,
                ctx,
                values,
                settings: Arc::new(m.settings.clone()),
                global: loaded.values.clone(),
                views: BTreeMap::new(),
                thread_views: BTreeMap::new(),
                changed: BTreeSet::new(),
            },
        );
    }

    fn lock_folders(&self) -> MutexGuard<'_, BTreeMap<PathBuf, Folder>> {
        self.folders.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn lock_threads(&self) -> MutexGuard<'_, BTreeMap<String, ThreadInfo>> {
        self.threads.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Shows a problem a read finds to the person, once per line.
    fn note(&self, name: &str, line: &str) {
        match self.notes.get() {
            Some(note) => note(name, line),
            None => tracing::warn!(plugin = %name, "{line}"),
        }
    }

    /// The repo roots of the folders known.
    pub fn folder_roots(&self) -> Vec<PathBuf> {
        self.lock_folders().keys().cloned().collect()
    }

    /// The folder at `root` as last read; `None` when it is not known.
    pub fn folder(&self, root: &Path) -> Option<Folder> {
        self.lock_folders().get(root).cloned()
    }

    /// The folder at `root`, read now when it is not known yet. Blocking
    /// the first time.
    fn folder_or_read(&self, root: &Path) -> Folder {
        if let Some(f) = self.folder(root) {
            return f;
        }
        let f = Folder::read(root, self.home());
        self.lock_folders()
            .entry(root.to_path_buf())
            .or_insert(f)
            .clone()
    }

    /// Keeps `folder` as the folder at `root` and gives each running plugin
    /// that has a view of it the new values. Returns the plugins to wake.
    pub(crate) fn folder_set(&self, root: &Path, folder: Folder) -> Vec<FolderWake> {
        self.lock_folders()
            .insert(root.to_path_buf(), folder.clone());
        let mut out = Vec::new();
        let mut running = self.lock();
        for (name, r) in running.iter_mut() {
            let Some(view) = r.views.get(root).cloned() else {
                continue;
            };
            // The host shows the refused lines (`folder_is`).
            let (layer, _) = folder_layer(name, &r.settings, &folder);
            let new = over(&r.global, &layer);
            if Running::set_view(&mut r.changed, &view, &new, FOLDER, None) {
                out.push(FolderWake {
                    inc: r.inc,
                    ctx: r.ctx.clone(),
                });
            }
        }
        drop(running);
        // A thread in that folder reads it under its own values.
        let folders = self.lock_folders().clone();
        let threads = self.lock_threads().clone();
        let mut running = self.lock();
        for (name, r) in running.iter_mut() {
            let views: Vec<(String, Values)> = (r.thread_views.iter())
                .filter(|(t, _)| threads.get(*t).and_then(|i| i.root.as_deref()) == Some(root))
                .map(|(t, v)| (t.clone(), Arc::clone(v)))
                .collect();
            let mut any = false;
            for (thread, view) in views {
                let new = r.thread_values(name, threads.get(&thread), &folders);
                any |= Running::set_view(&mut r.changed, &view, &new, FOLDER, Some(&thread));
            }
            if any && !out.iter().any(|w| w.inc == r.inc) {
                out.push(FolderWake {
                    inc: r.inc,
                    ctx: r.ctx.clone(),
                });
            }
        }
        out
    }

    /// Each thread's folder and own values now, by thread address: the
    /// running plugins' thread views take them. A thread left out is gone.
    /// Returns the plugins to wake.
    pub(crate) fn threads_are(&self, now: BTreeMap<String, ThreadInfo>) -> Vec<FolderWake> {
        let before = std::mem::replace(&mut *self.lock_threads(), now.clone());
        // A thread's new folder is read once, as `Settings:For` reads it.
        for root in now.values().filter_map(|t| t.root.as_ref()) {
            let _ = self.folder_or_read(root);
        }
        let folders = self.lock_folders().clone();
        let mut out = Vec::new();
        let mut notes = Vec::new();
        let mut running = self.lock();
        for (name, r) in running.iter_mut() {
            r.thread_views.retain(|t, _| now.contains_key(t));
            let views: Vec<(String, Values)> = (r.thread_views.iter())
                .filter(|(t, _)| before.get(*t) != now.get(*t))
                .map(|(t, v)| (t.clone(), Arc::clone(v)))
                .collect();
            let mut any = false;
            for (thread, view) in views {
                let info = now.get(&thread);
                if let Some(info) = info {
                    let refused = thread_layer(name, &r.settings, info).1;
                    notes.extend(refused.into_iter().map(|l| (name.clone(), l)));
                }
                let layer = match (before.get(&thread), info) {
                    (Some(b), Some(n)) if b.root != n.root => FOLDER,
                    _ => THREAD,
                };
                let new = r.thread_values(name, info, &folders);
                any |= Running::set_view(&mut r.changed, &view, &new, layer, Some(&thread));
            }
            if any {
                out.push(FolderWake {
                    inc: r.inc,
                    ctx: r.ctx.clone(),
                });
            }
        }
        drop(running);
        for (name, line) in notes {
            self.note(&name, &line);
        }
        out
    }

    /// The values incarnation `inc` of `name` reads in `thread` (an
    /// address): the thread's own values over its folder's over the
    /// global ones. A thread the server has not told of yet reads the
    /// global values until it does. `None` when `name` is not running.
    pub fn thread_view(&self, name: &str, inc: u64, thread: &str) -> Option<Values> {
        {
            let running = self.lock();
            let r = running.get(name).filter(|r| r.inc == inc)?;
            if let Some(v) = r.thread_views.get(thread) {
                return Some(Arc::clone(v));
            }
        }
        let info = self.lock_threads().get(thread).cloned();
        if let Some(root) = info.as_ref().and_then(|t| t.root.clone()) {
            let _ = self.folder_or_read(&root);
        }
        let folders = self.lock_folders().clone();
        let mut running = self.lock();
        let r = running.get_mut(name).filter(|r| r.inc == inc)?;
        let new = r.thread_values(name, info.as_ref(), &folders);
        let refused = info
            .as_ref()
            .map(|t| thread_layer(name, &r.settings, t).1)
            .unwrap_or_default();
        let values = values_of(&r.settings, &new);
        let view = Arc::clone(r.thread_views.entry(thread.to_string()).or_insert(values));
        drop(running);
        for line in refused {
            self.note(name, &line);
        }
        Some(view)
    }

    /// The values incarnation `inc` of `name` reads in the folder `dir`:
    /// the folder's accepted values over its own. `None` outside a repo,
    /// or when `name` is not running. The first call for a folder reads
    /// its files; later ones give the same live view.
    pub fn view(&self, name: &str, inc: u64, dir: &Path) -> Option<Values> {
        let root = folders::repo_root(dir)?;
        let (settings, global) = {
            let running = self.lock();
            let r = running.get(name).filter(|r| r.inc == inc)?;
            if let Some(v) = r.views.get(&root) {
                return Some(Arc::clone(v));
            }
            (Arc::clone(&r.settings), r.global.clone())
        };
        let folder = self.folder_or_read(&root);
        let (layer, refused) = folder_layer(name, &settings, &folder);
        for line in refused {
            self.note(name, &line);
        }
        let values = values_of(&settings, &over(&global, &layer));
        let mut running = self.lock();
        let r = running.get_mut(name).filter(|r| r.inc == inc)?;
        Some(Arc::clone(r.views.entry(root).or_insert(values)))
    }

    /// `Settings:For` for incarnation `inc` of `name`: a thread address
    /// (`h7://...`) gives the thread's view, anything else is a folder.
    pub(crate) fn view_fn(self: &Arc<Self>, name: &str, inc: u64) -> ViewFn {
        let book = Arc::downgrade(self);
        let name = name.to_string();
        Arc::new(move |place: &str| {
            let book = book.upgrade()?;
            if place.starts_with("h7://") {
                book.thread_view(&name, inc, place)
            } else {
                book.view(&name, inc, Path::new(place))
            }
        })
    }

    /// Forgets incarnation `inc` of `name`; a later one is kept.
    pub(crate) fn stopped(&self, name: &str, inc: u64) {
        let mut running = self.lock();
        if running.get(name).is_some_and(|r| r.inc == inc) {
            running.remove(name);
        }
    }

    /// The keys whose value in `new` differs from what the running `name`
    /// reads; `None` when `name` is not running.
    pub(crate) fn differ(&self, name: &str, new: &BTreeMap<String, Json>) -> Option<Vec<String>> {
        let running = self.lock();
        let r = running.get(name)?;
        Some(
            r.values
                .iter()
                .filter(|(k, d)| new.get(*k).unwrap_or(&Json::Null) != &d.value.get())
                .map(|(k, _)| k.clone())
                .collect(),
        )
    }

    /// Sets the running `name`'s values to `new`; the incarnation and its
    /// context, to wake it, when a value changed.
    pub(crate) fn apply(&self, name: &str, new: &BTreeMap<String, Json>) -> Option<(u64, Ctx)> {
        let folders: BTreeMap<PathBuf, Folder> = self.lock_folders().clone();
        let mut running = self.lock();
        let r = running.get_mut(name)?;
        let values = Arc::clone(&r.values);
        let mut any = Running::set_view(&mut r.changed, &values, new, GLOBAL, None);
        r.global = new.clone();
        // Each folder view keeps the folder's values over the new ones.
        let views: Vec<(PathBuf, Values)> = r
            .views
            .iter()
            .map(|(k, v)| (k.clone(), Arc::clone(v)))
            .collect();
        for (root, view) in views {
            let layer = folders
                .get(&root)
                .map(|f| folder_layer(name, &r.settings, f).0)
                .unwrap_or_default();
            any |= Running::set_view(&mut r.changed, &view, &over(new, &layer), GLOBAL, None);
        }
        // Each thread view keeps its thread's and folder's values over them.
        let threads = self.lock_threads().clone();
        let views: Vec<(String, Values)> = (r.thread_views.iter())
            .map(|(t, v)| (t.clone(), Arc::clone(v)))
            .collect();
        for (thread, view) in views {
            let new = r.thread_values(name, threads.get(&thread), &folders);
            any |= Running::set_view(&mut r.changed, &view, &new, GLOBAL, Some(&thread));
        }
        any.then(|| (r.inc, r.ctx.clone()))
    }

    /// The keys changed since incarnation `inc` of `name` last asked, with
    /// the layer that changed each and the thread.
    pub(crate) fn take_changed(&self, name: &str, inc: u64) -> Vec<Change> {
        let mut running = self.lock();
        match running.get_mut(name) {
            Some(r) if r.inc == inc => std::mem::take(&mut r.changed).into_iter().collect(),
            _ => Vec::new(),
        }
    }
}
