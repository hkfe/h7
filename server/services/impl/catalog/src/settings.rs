//! Where a plugin's setting values live: `<home>/plugins/<name>/settings.toml`,
//! a file the user owns. The catalog reads the values into the settings
//! list and writes the one a `set` changes, so the file stays the one
//! source of truth for plugin settings.
//!
//! Also the built-in settings the catalog itself checks: `seed_fill`
//! (routes spec 7.3) and `context/max_per_turn` (plugin API v3 23.3).
//! `claude_session_file` (spec 7.8) is config-only and never listed
//! here; the session file trial (R13) reads it.

use std::collections::BTreeMap;
use std::io::Read;
use std::ops::RangeInclusive;
use std::path::{Path, PathBuf};

use h7_services_api::pb::catalog::{LayerValue, Option as CatOption, OptionKind, SettingLayer};
use h7_services_api::rt::ServiceError;
use h7_services_host::{bad_argument, internal};

/// The largest settings file read, in bytes.
pub const MAX_SETTINGS: u64 = 1 << 20;

/// A plugin's stored setting values. Blocking: call it from
/// `spawn_blocking`.
pub trait PluginSettings: Send + Sync + 'static {
    /// The values by option id; a plugin with no file has none.
    fn load(&self, plugin: &str) -> Result<BTreeMap<String, String>, ServiceError>;
    /// Stores `value` for `id` (typed by `kind`; with `list`, one item per
    /// line, stored as an array); an empty value removes it.
    fn save(
        &self,
        plugin: &str,
        id: &str,
        value: &str,
        kind: OptionKind,
        list: bool,
    ) -> Result<(), ServiceError>;
}

/// The built-in setting that sizes a moved thread's history: the share of
/// the target model's window it may fill (routes spec 7.3).
pub const SEED_FILL: &str = "seed_fill";
/// `seed_fill` when none is set.
pub const SEED_FILL_DEFAULT: f64 = 0.8;
/// The values `seed_fill` takes. The new model needs room to work, and
/// CLIs compact on their own near the top of the window.
pub const SEED_FILL_RANGE: RangeInclusive<f64> = 0.5..=0.9;

/// The `seed_fill` setting as H7 offers it.
pub fn seed_fill() -> CatOption {
    CatOption {
        id: SEED_FILL.to_owned(),
        label: "History sent on a move".to_owned(),
        help: "How much of the new model's window a moved thread's history may fill, \
               from 0.5 to 0.9."
            .to_owned(),
        kind: OptionKind::Number as i32,
        choices: Vec::new(),
        value: None,
        default: Some(SEED_FILL_DEFAULT.to_string()),
        enabled: true,
        reason: None,
        source: "builtin".to_owned(),
        list: None,
        secret: None,
        origin: None,
        layers: Vec::new(),
    }
}

/// The built-in setting that caps the context items the agent fetches in
/// one turn (plugin API v3 23.3). A thread may set its own.
pub const MAX_PER_TURN: &str = "context/max_per_turn";
/// `context/max_per_turn` when none is set.
pub const MAX_PER_TURN_DEFAULT: u32 = 16;
/// The values `context/max_per_turn` takes.
pub const MAX_PER_TURN_RANGE: RangeInclusive<u32> = 1..=256;

/// The `context/max_per_turn` setting as H7 offers it.
pub fn max_per_turn() -> CatOption {
    CatOption {
        id: MAX_PER_TURN.to_owned(),
        label: "Context fetched per turn".to_owned(),
        help: "How many items the agent may fetch from your plugins' context sources in one \
               turn, from 1 to 256."
            .to_owned(),
        kind: OptionKind::Number as i32,
        choices: Vec::new(),
        value: None,
        default: Some(MAX_PER_TURN_DEFAULT.to_string()),
        enabled: true,
        reason: None,
        source: "builtin".to_owned(),
        list: None,
        secret: None,
        origin: None,
        layers: vec![LayerValue {
            layer: SettingLayer::Thread as i32,
            value: None,
        }],
    }
}

/// Why `value` does not fit the built-in setting `id`'s range; `None`
/// when it fits, when it is empty (the default applies), or when `id`
/// has no range.
pub fn out_of_range(id: &str, value: &str) -> Option<String> {
    if value.is_empty() {
        return None;
    }
    match id {
        SEED_FILL => {
            let fits = value
                .trim()
                .parse::<f64>()
                .is_ok_and(|v| SEED_FILL_RANGE.contains(&v));
            (!fits).then(|| {
                format!(
                    "{SEED_FILL} is from {} to {}",
                    SEED_FILL_RANGE.start(),
                    SEED_FILL_RANGE.end()
                )
            })
        }
        MAX_PER_TURN => max_per_turn_in(value).is_none().then(|| {
            format!(
                "{MAX_PER_TURN} is a whole number from {} to {}",
                MAX_PER_TURN_RANGE.start(),
                MAX_PER_TURN_RANGE.end()
            )
        }),
        _ => None,
    }
}

/// `value` as a `context/max_per_turn`, when it is one.
fn max_per_turn_in(value: &str) -> Option<u32> {
    value
        .trim()
        .parse::<u32>()
        .ok()
        .filter(|n| MAX_PER_TURN_RANGE.contains(n))
}

/// The `context/max_per_turn` of a thread's own value and the global
/// one: the first that is set and in range, else the default.
pub fn max_per_turn_of(thread: Option<&str>, global: Option<&str>) -> u32 {
    (thread.and_then(max_per_turn_in))
        .or_else(|| global.and_then(max_per_turn_in))
        .unwrap_or(MAX_PER_TURN_DEFAULT)
}

/// The `seed_fill` a stored value gives: the default when it is unset or
/// out of range.
pub fn seed_fill_of(value: Option<&str>) -> f64 {
    value
        .and_then(|v| v.trim().parse::<f64>().ok())
        .filter(|v| SEED_FILL_RANGE.contains(v))
        .unwrap_or(SEED_FILL_DEFAULT)
}

/// A plugin name as H7 accepts it: a-z first, then a-z, 0-9 and `-`, at
/// most 40 bytes. It is a folder name, so nothing else may reach a path.
pub fn valid_plugin(name: &str) -> bool {
    let b = name.as_bytes();
    matches!(b.first(), Some(c) if c.is_ascii_lowercase())
        && b.len() <= 40
        && b.iter()
            .all(|&c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-')
}

/// A plugin setting's id in the catalog: `<plugin>/<key>` (contract spec
/// 8.8), such as `dispatch/model`. Built-in settings keep bare ids. The
/// plugin and its settings file know the setting by `key` alone.
pub fn setting_id(plugin: &str, key: &str) -> String {
    format!("{plugin}/{key}")
}

/// The key plugin `plugin` knows the catalog setting `id` by: `id`
/// without its `<plugin>/` part. `None` when `id` is not one of its.
pub fn local_key<'a>(plugin: &str, id: &'a str) -> Option<&'a str> {
    id.strip_prefix(plugin)?
        .strip_prefix('/')
        .filter(|k| !k.is_empty())
}

/// The settings files under an H7 home.
pub struct TomlSettings {
    home: PathBuf,
}

impl TomlSettings {
    pub fn new(home: PathBuf) -> TomlSettings {
        TomlSettings { home }
    }

    fn dir(&self, plugin: &str) -> Result<PathBuf, ServiceError> {
        if !valid_plugin(plugin) {
            return Err(bad_argument(format!("{plugin:?} is not a plugin name")));
        }
        Ok(self.home.join("plugins").join(plugin))
    }

    fn table(file: &Path) -> Result<toml::Table, ServiceError> {
        let opened = match std::fs::File::open(file) {
            Ok(f) => f,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(toml::Table::new()),
            Err(e) => return Err(internal(format!("{}: {e}", file.display()))),
        };
        let mut text = String::new();
        opened
            .take(MAX_SETTINGS + 1)
            .read_to_string(&mut text)
            .map_err(|e| internal(format!("{}: {e}", file.display())))?;
        if text.len() as u64 > MAX_SETTINGS {
            return Err(bad_argument(format!(
                "{} is over the {MAX_SETTINGS} byte limit; fix or delete it by hand",
                file.display()
            )));
        }
        // Only the message: settings can hold tokens, and toml's Display
        // quotes the offending line.
        text.parse::<toml::Table>().map_err(|e| {
            bad_argument(format!(
                "{} is not valid TOML: {}; fix or delete it by hand",
                file.display(),
                e.message()
            ))
        })
    }
}

/// A TOML value as an Option value string: an array of plain values is
/// one item per line; tables, and arrays of anything else, have none.
fn text_of(v: &toml::Value) -> Option<String> {
    match v {
        toml::Value::Array(items) => items
            .iter()
            .map(|i| match i {
                toml::Value::Array(_) | toml::Value::Table(_) => None,
                i => text_of(i),
            })
            .collect::<Option<Vec<_>>>()
            .map(|items| items.join("\n")),
        toml::Value::String(s) => Some(s.clone()),
        toml::Value::Integer(i) => Some(i.to_string()),
        toml::Value::Float(f) => Some(f.to_string()),
        toml::Value::Boolean(b) => Some(b.to_string()),
        _ => None,
    }
}

/// An Option value as the TOML value its kind stores.
fn toml_of(value: &str, kind: OptionKind) -> toml::Value {
    match kind {
        OptionKind::Toggle => toml::Value::Boolean(value == "true"),
        OptionKind::Number => match value.parse::<i64>() {
            Ok(i) => toml::Value::Integer(i),
            Err(_) => value.parse::<f64>().map_or_else(
                |_| toml::Value::String(value.to_owned()),
                toml::Value::Float,
            ),
        },
        _ => toml::Value::String(value.to_owned()),
    }
}

impl PluginSettings for TomlSettings {
    fn load(&self, plugin: &str) -> Result<BTreeMap<String, String>, ServiceError> {
        let file = self.dir(plugin)?.join("settings.toml");
        Ok(Self::table(&file)?
            .iter()
            .filter_map(|(k, v)| text_of(v).map(|t| (k.clone(), t)))
            .collect())
    }

    fn save(
        &self,
        plugin: &str,
        id: &str,
        value: &str,
        kind: OptionKind,
        list: bool,
    ) -> Result<(), ServiceError> {
        let dir = self.dir(plugin)?;
        let file = dir.join("settings.toml");
        let mut table = Self::table(&file)?;
        if value.is_empty() {
            table.remove(id);
        } else {
            let stored = if list {
                toml::Value::Array(value.split('\n').map(|item| toml_of(item, kind)).collect())
            } else {
                toml_of(value, kind)
            };
            table.insert(id.to_owned(), stored);
        }
        let text =
            toml::to_string(&table).map_err(|e| internal(format!("{}: {e}", file.display())))?;
        std::fs::create_dir_all(&dir).map_err(|e| internal(format!("{}: {e}", dir.display())))?;
        h7_store::atomic::write(&file, text.as_bytes())
            .map_err(|e| internal(format!("{}: {e}", file.display())))?;
        h7_store::atomic::sync_dir(&dir).map_err(|e| internal(format!("{}: {e}", dir.display())))
    }
}
