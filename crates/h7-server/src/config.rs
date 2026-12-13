//! `config.toml`: the user's settings for plugins.
//!
//! The file holds one `[plugins.<plugin>]` table per plugin, each with `key = value` lines;
//! values are booleans, numbers or strings. It is read when first needed and again whenever
//! its modification time (or size) changes, so hand edits take effect without a restart.
//!
//! A file that does not parse reads as "nothing is set" (defaults apply; logged once per
//! modification time at `warn`), and [`ConfigStore::set_plugin_value`] refuses to touch it
//! rather than overwrite what the user wrote. A change rewrites the whole file through a
//! temp file and a rename: comments are not kept.

use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use std::time::SystemTime;

use h7_protocol::plugin::{SettingInfo, SettingKind};
use serde_json::Value;

#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("config.toml cannot be read: {0}; fix or remove it")]
    Corrupt(String),
    #[error("config.toml cannot be written: {0}")]
    Io(String),
    #[error("plugins.{0}.allow_modes is the user's grant: edit config.toml by hand to change it")]
    Reserved(String),
}

/// What identifies one version of the file.
type Stamp = Option<(SystemTime, u64)>;

#[derive(Default)]
struct Cache {
    /// `None` until the first read.
    stamp: Option<Stamp>,
    table: toml::Table,
    corrupt: Option<String>,
}

pub struct ConfigStore {
    path: PathBuf,
    cache: Mutex<Cache>,
}

fn stamp_of(path: &Path) -> Stamp {
    let meta = std::fs::metadata(path).ok()?;
    Some((meta.modified().ok()?, meta.len()))
}

impl ConfigStore {
    pub fn new(path: PathBuf) -> Self {
        Self {
            path,
            cache: Mutex::new(Cache::default()),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Cache> {
        self.cache.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Re-reads the file if it changed since the last read.
    fn refresh(&self, cache: &mut Cache) {
        let stamp = stamp_of(&self.path);
        if cache.stamp == Some(stamp) {
            return;
        }
        cache.stamp = Some(stamp);
        cache.table = toml::Table::new();
        cache.corrupt = None;
        if stamp.is_none() {
            return;
        }
        let parsed = std::fs::read_to_string(&self.path)
            .map_err(|e| e.to_string())
            .and_then(|text| text.parse::<toml::Table>().map_err(|e| e.to_string()));
        match parsed {
            Ok(table) => cache.table = table,
            Err(error) => {
                tracing::warn!(
                    path = %self.path.display(),
                    %error,
                    "config.toml cannot be read; defaults apply"
                );
                cache.corrupt = Some(error);
            }
        }
    }

    /// The value of `key` in the file's `[section]` table, if one is set (and the file reads).
    pub fn value(&self, section: &str, key: &str) -> Option<Value> {
        let mut cache = self.lock();
        self.refresh(&mut cache);
        let value = cache.table.get(section)?.as_table()?.get(key)?;
        serde_json::to_value(value).ok()
    }

    /// The configured value of `plugin`'s `key`, if one is set (and the file reads).
    pub fn plugin_value(&self, plugin: &str, key: &str) -> Option<Value> {
        let mut cache = self.lock();
        self.refresh(&mut cache);
        let value = cache
            .table
            .get("plugins")?
            .as_table()?
            .get(plugin)?
            .as_table()?
            .get(key)?;
        serde_json::to_value(value).ok()
    }

    /// The classes of tunnel tools (`read`, `send`) the user lets H7 approve
    /// itself: `[tunnel] auto_approve = ["read", "send"]`. Only the user
    /// writes it; no plugin can.
    pub fn tunnel_auto_approve(&self) -> Vec<String> {
        let mut cache = self.lock();
        self.refresh(&mut cache);
        cache
            .table
            .get("tunnel")
            .and_then(|t| t.as_table())
            .and_then(|t| t.get("auto_approve"))
            .and_then(|v| v.as_array())
            .map(|list| {
                list.iter()
                    .filter_map(|v| v.as_str().map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default()
    }

    /// `[tunnel] trust_unasked = true`: sessions may start turns of each
    /// other even in modes that do not ask (see `plugins::send_gate`).
    pub fn tunnel_trust_unasked(&self) -> bool {
        let mut cache = self.lock();
        self.refresh(&mut cache);
        cache
            .table
            .get("tunnel")
            .and_then(|t| t.as_table())
            .and_then(|t| t.get("trust_unasked"))
            .and_then(|v| v.as_bool())
            .unwrap_or(false)
    }

    /// Sets (`Some`) or removes (`None`) a value, writing the file.
    pub fn set_plugin_value(
        &self,
        plugin: &str,
        key: &str,
        value: Option<Value>,
    ) -> Result<(), ConfigError> {
        // Whatever asks (a plugin's declared setting through `config.set`,
        // anything else), the grant of modes that never ask is not written.
        if key == h7_protocol::plugin::ALLOW_MODES {
            return Err(ConfigError::Reserved(plugin.to_owned()));
        }
        let mut cache = self.lock();
        self.refresh(&mut cache);
        if let Some(error) = &cache.corrupt {
            return Err(ConfigError::Corrupt(error.clone()));
        }
        let mut table = cache.table.clone();
        match value {
            Some(value) => {
                let value = toml::Value::try_from(value)
                    .map_err(|e| ConfigError::Io(format!("the value has no TOML form: {e}")))?;
                let not_a_table =
                    |what: &str| ConfigError::Corrupt(format!("{what} is not a table"));
                let plugins = table
                    .entry("plugins")
                    .or_insert_with(|| toml::Value::Table(toml::Table::new()))
                    .as_table_mut()
                    .ok_or_else(|| not_a_table("plugins"))?;
                plugins
                    .entry(plugin)
                    .or_insert_with(|| toml::Value::Table(toml::Table::new()))
                    .as_table_mut()
                    .ok_or_else(|| not_a_table(&format!("plugins.{plugin}")))?
                    .insert(key.to_string(), value);
            }
            None => {
                let Some(plugins) = table.get_mut("plugins").and_then(toml::Value::as_table_mut)
                else {
                    return Ok(());
                };
                if let Some(section) = plugins.get_mut(plugin).and_then(toml::Value::as_table_mut) {
                    section.remove(key);
                    if section.is_empty() {
                        plugins.remove(plugin);
                    }
                }
                if plugins.is_empty() {
                    table.remove("plugins");
                }
            }
        }
        let text = toml::to_string(&table).map_err(|e| ConfigError::Io(e.to_string()))?;
        self.write(&text)?;
        cache.table = table;
        cache.stamp = Some(stamp_of(&self.path));
        Ok(())
    }

    /// The theme the file picks (its top-level `theme`), if it names one.
    pub fn theme(&self) -> Option<String> {
        let mut cache = self.lock();
        self.refresh(&mut cache);
        cache
            .table
            .get("theme")?
            .as_str()
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .map(str::to_owned)
    }

    /// Sets the top-level `theme`, editing that one line (`themes::with_theme`): unlike a
    /// plugin setting, the rest of the file, comments included, stays as it is.
    pub fn set_theme(&self, name: &str) -> Result<(), ConfigError> {
        let mut cache = self.lock();
        self.refresh(&mut cache);
        if let Some(error) = &cache.corrupt {
            return Err(ConfigError::Corrupt(error.clone()));
        }
        let text = match std::fs::read_to_string(&self.path) {
            Ok(text) => text,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => String::new(),
            Err(error) => return Err(ConfigError::Io(error.to_string())),
        };
        let edited = crate::themes::with_theme(&text, name);
        let table: toml::Table = edited
            .parse()
            .map_err(|e| ConfigError::Io(format!("the edited file would not read: {e}")))?;
        if table.get("theme").and_then(toml::Value::as_str) != Some(name) {
            return Err(ConfigError::Io(
                "the theme line could not be set; set theme = \"...\" by hand".to_owned(),
            ));
        }
        self.write(&edited)?;
        cache.table = table;
        cache.stamp = Some(stamp_of(&self.path));
        Ok(())
    }

    fn write(&self, text: &str) -> Result<(), ConfigError> {
        let io = |e: std::io::Error| ConfigError::Io(e.to_string());
        if let Some(dir) = self.path.parent() {
            std::fs::create_dir_all(dir).map_err(io)?;
        }
        let temp = self.path.with_extension("toml.tmp");
        std::fs::write(&temp, text).map_err(io)?;
        std::fs::rename(&temp, &self.path).map_err(|e| {
            let _ = std::fs::remove_file(&temp);
            io(e)
        })
    }
}

/// True if `value` is a legal value of the setting: its type, and for an enum one of its values.
pub fn fits(info: &SettingInfo, value: &Value) -> bool {
    match info.kind {
        SettingKind::Boolean => value.is_boolean(),
        SettingKind::Number => value.is_number(),
        SettingKind::Enum => value
            .as_str()
            .is_some_and(|text| info.values.iter().any(|v| v == text)),
        SettingKind::String => value.is_string(),
    }
}

/// The value `text` stands for, for `h7 config set`; the error says what was expected.
pub fn parse_setting(info: &SettingInfo, text: &str) -> Result<Value, String> {
    match info.kind {
        SettingKind::Boolean => match text {
            "true" => Ok(Value::Bool(true)),
            "false" => Ok(Value::Bool(false)),
            _ => Err("expected true or false".to_string()),
        },
        SettingKind::Number => {
            if let Ok(int) = text.parse::<i64>() {
                return Ok(Value::from(int));
            }
            text.parse::<f64>()
                .ok()
                .and_then(serde_json::Number::from_f64)
                .map(Value::Number)
                .ok_or_else(|| "expected a number".to_string())
        }
        SettingKind::Enum => {
            if info.values.iter().any(|v| v == text) {
                Ok(Value::String(text.to_string()))
            } else {
                Err(format!("expected one of: {}", info.values.join(", ")))
            }
        }
        SettingKind::String => Ok(Value::String(text.to_string())),
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use serde_json::json;

    use super::*;

    fn store() -> (tempfile::TempDir, ConfigStore) {
        let dir = tempfile::tempdir().unwrap();
        let store = ConfigStore::new(dir.path().join("config.toml"));
        (dir, store)
    }

    fn info(kind: SettingKind, values: &[&str]) -> SettingInfo {
        SettingInfo {
            plugin: "p".into(),
            key: "k".into(),
            kind,
            default: Value::Null,
            description: String::new(),
            values: values.iter().map(|v| v.to_string()).collect(),
        }
    }

    #[test]
    fn missing_file_reads_nothing() {
        let (dir, store) = store();
        assert_eq!(store.plugin_value("p", "k"), None);
        assert!(!dir.path().join("config.toml").exists());
    }

    #[test]
    fn set_and_get() {
        let (dir, store) = store();
        store
            .set_plugin_value("git-status", "interval_ms", Some(json!(500)))
            .unwrap();
        assert_eq!(
            store.plugin_value("git-status", "interval_ms"),
            Some(json!(500))
        );
        let text = std::fs::read_to_string(dir.path().join("config.toml")).unwrap();
        let table: toml::Table = text.parse().unwrap();
        assert_eq!(
            table["plugins"]["git-status"]["interval_ms"].as_integer(),
            Some(500)
        );
        store
            .set_plugin_value("git-status", "interval_ms", None)
            .unwrap();
        assert_eq!(store.plugin_value("git-status", "interval_ms"), None);
        let text = std::fs::read_to_string(dir.path().join("config.toml")).unwrap();
        let table: toml::Table = text.parse().unwrap();
        assert!(table.is_empty(), "{text}");
    }

    #[test]
    fn the_theme_is_read_and_set_in_place() {
        let (dir, store) = store();
        assert_eq!(store.theme(), None);
        store.set_theme("paper").unwrap();
        assert_eq!(store.theme().as_deref(), Some("paper"));
        let path = dir.path().join("config.toml");
        std::fs::write(
            &path,
            "# my settings\ntheme = \"dusk\"\n\n[plugins.p]\nk = 1\n",
        )
        .unwrap();
        std::thread::sleep(Duration::from_millis(20));
        assert_eq!(store.theme().as_deref(), Some("dusk"));
        store.set_theme("frost").unwrap();
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "# my settings\ntheme = \"frost\"\n\n[plugins.p]\nk = 1\n",
            "the comment and the rest stay"
        );
        assert_eq!(store.plugin_value("p", "k"), Some(json!(1)));
        std::fs::write(&path, "not toml [").unwrap();
        std::thread::sleep(Duration::from_millis(20));
        assert!(matches!(store.set_theme("x"), Err(ConfigError::Corrupt(_))));
    }

    #[test]
    fn hand_edits_are_seen() {
        let (dir, store) = store();
        let path = dir.path().join("config.toml");
        std::fs::write(&path, "[plugins.p]\nk = 1\n").unwrap();
        assert_eq!(store.plugin_value("p", "k"), Some(json!(1)));
        std::thread::sleep(Duration::from_millis(20));
        std::fs::write(&path, "[plugins.p]\nk = \"two\"\n").unwrap();
        assert_eq!(store.plugin_value("p", "k"), Some(json!("two")));
    }

    #[test]
    fn a_corrupt_file_is_not_overwritten() {
        let (dir, store) = store();
        let path = dir.path().join("config.toml");
        std::fs::write(&path, "[[[").unwrap();
        assert_eq!(store.plugin_value("p", "k"), None);
        let error = store
            .set_plugin_value("p", "k", Some(json!(1)))
            .unwrap_err();
        assert!(matches!(error, ConfigError::Corrupt(_)));
        assert!(
            error
                .to_string()
                .starts_with("config.toml cannot be read: ")
        );
        assert!(error.to_string().ends_with("; fix or remove it"));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "[[[");
    }

    #[test]
    fn parse_setting_by_kind() {
        let boolean = info(SettingKind::Boolean, &[]);
        assert_eq!(parse_setting(&boolean, "true"), Ok(json!(true)));
        assert_eq!(parse_setting(&boolean, "false"), Ok(json!(false)));
        assert_eq!(
            parse_setting(&boolean, "yes"),
            Err("expected true or false".to_string())
        );
        let number = info(SettingKind::Number, &[]);
        assert_eq!(parse_setting(&number, "2.5"), Ok(json!(2.5)));
        assert_eq!(parse_setting(&number, "500"), Ok(json!(500)));
        assert!(parse_setting(&number, "x").is_err());
        assert!(parse_setting(&number, "NaN").is_err());
        let choice = info(SettingKind::Enum, &["a", "b"]);
        assert_eq!(parse_setting(&choice, "b"), Ok(json!("b")));
        assert_eq!(
            parse_setting(&choice, "c"),
            Err("expected one of: a, b".to_string())
        );
        let text = info(SettingKind::String, &[]);
        assert_eq!(parse_setting(&text, "any text"), Ok(json!("any text")));
    }

    #[test]
    fn fits_checks_type_and_enum_values() {
        let choice = info(SettingKind::Enum, &["a"]);
        assert!(fits(&choice, &json!("a")));
        assert!(!fits(&choice, &json!("z")));
        assert!(!fits(&info(SettingKind::Number, &[]), &json!("fast")));
        assert!(fits(&info(SettingKind::Boolean, &[]), &json!(false)));
    }
}
