//! Where a plugin's setting values live: `<home>/plugins/<name>/settings.toml`,
//! a file the user owns. The catalog reads the values into the settings
//! list and writes the one a `set` changes, so the file stays the one
//! source of truth for plugin settings.

use std::collections::BTreeMap;
use std::io::Read;
use std::path::{Path, PathBuf};

use h7_services_api::pb::catalog::OptionKind;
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

/// A plugin name as H7 accepts it: a-z first, then a-z, 0-9 and `-`, at
/// most 40 bytes. It is a folder name, so nothing else may reach a path.
pub fn valid_plugin(name: &str) -> bool {
    let b = name.as_bytes();
    matches!(b.first(), Some(c) if c.is_ascii_lowercase())
        && b.len() <= 40
        && b.iter()
            .all(|&c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-')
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
