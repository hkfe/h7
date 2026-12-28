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

use std::collections::{BTreeMap, BTreeSet};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use h7_kernel::Ctx;
use h7_plugins_runtime::rt::CoreValue;
use h7_plugins_runtime::settings::{Declared, Getter, Values};
use serde_json::Value as Json;

use crate::manifest::{Kind, Manifest, effective_settings};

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
        Some(Ok(t)) => t,
        Some(Err(why)) => {
            warnings.push(why);
            toml::Table::new()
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

/// The saved table; a missing file is empty. The error is a log line that
/// never repeats the file's text (settings can hold tokens).
fn read_table(file: &Path) -> Result<toml::Table, String> {
    let opened = match std::fs::File::open(file) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(toml::Table::new()),
        Err(e) => {
            return Err(format!(
                "settings.toml could not be read ({e}); using the defaults"
            ));
        }
    };
    let mut text = String::new();
    if let Err(e) = opened.take(MAX_SETTINGS + 1).read_to_string(&mut text) {
        return Err(format!(
            "settings.toml could not be read ({e}); using the defaults"
        ));
    }
    if text.len() as u64 > MAX_SETTINGS {
        return Err(format!(
            "settings.toml is over the {MAX_SETTINGS} byte limit; using the defaults"
        ));
    }
    text.parse::<toml::Table>().map_err(|e| {
        format!(
            "settings.toml is not valid TOML: {}; using the defaults",
            e.message()
        )
    })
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
    Arc::new(
        m.settings
            .iter()
            .map(|s| {
                let value = loaded.values.get(&s.key).cloned().unwrap_or(Json::Null);
                let d = Declared {
                    getter: getter_of(&s.kind),
                    value: CoreValue::new(value),
                };
                (s.key.clone(), d)
            })
            .collect(),
    )
}

/// One running incarnation's settings.
struct Running {
    inc: u64,
    ctx: Ctx,
    values: Values,
    /// Keys changed since the incarnation last fired `Settings.Changed`.
    changed: BTreeSet<String>,
}

/// The settings of every running plugin of a node.
#[derive(Default)]
pub struct SettingsBook {
    home: Option<PathBuf>,
    running: Mutex<BTreeMap<String, Running>>,
}

impl SettingsBook {
    /// Over the files in `home`; `None` reads no file (defaults only).
    pub fn new(home: Option<PathBuf>) -> SettingsBook {
        SettingsBook {
            home,
            running: Mutex::default(),
        }
    }

    pub fn home(&self) -> Option<&Path> {
        self.home.as_deref()
    }

    fn lock(&self) -> MutexGuard<'_, BTreeMap<String, Running>> {
        self.running.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn started(&self, name: &str, inc: u64, ctx: Ctx, values: Values) {
        self.lock().insert(
            name.to_string(),
            Running {
                inc,
                ctx,
                values,
                changed: BTreeSet::new(),
            },
        );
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
        let mut running = self.lock();
        let r = running.get_mut(name)?;
        let mut any = false;
        for (k, d) in r.values.iter() {
            if d.value.set(new.get(k).cloned().unwrap_or(Json::Null)) {
                r.changed.insert(k.clone());
                any = true;
            }
        }
        any.then(|| (r.inc, r.ctx.clone()))
    }

    /// The keys changed since incarnation `inc` of `name` last asked.
    pub(crate) fn take_changed(&self, name: &str, inc: u64) -> Vec<String> {
        let mut running = self.lock();
        match running.get_mut(name) {
            Some(r) if r.inc == inc => std::mem::take(&mut r.changed).into_iter().collect(),
            _ => Vec::new(),
        }
    }
}
