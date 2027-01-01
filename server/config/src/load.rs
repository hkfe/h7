//! Loading settings: built-in defaults, then `<H7_HOME>/config.toml`,
//! then one layer per `H7_LIMITS_*` / `H7_ISOLATION_*` variable. Later
//! layers win key by key.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};

use serde::Deserialize;

use crate::{
    ConfigError, Hooks, Host, Isolation, Keys, Limits, Origins, Partial, PartialHooks,
    PartialIsolation, PartialLimits, PartialPlugins, Source,
};

/// `H7_LIMITS_MAILBOX=2048` sets `limits.mailbox`.
pub const ENV_LIMITS: &str = "H7_LIMITS_";
/// `H7_ISOLATION_DEFAULT=I1` sets `isolation.default`.
pub const ENV_ISOLATION: &str = "H7_ISOLATION_";

/// One layer: a TOML table and where it came from.
#[derive(Clone, Debug, PartialEq)]
pub struct Layer {
    pub at: Source,
    pub root: toml::Table,
}

impl Layer {
    /// The file at `path`, or `None` when there is none.
    ///
    /// # Errors
    ///
    /// [`ConfigError::Read`] when the file cannot be read,
    /// [`ConfigError::Toml`] when it is not TOML, and
    /// [`ConfigError::Shape`], naming the line, for an unknown key or a
    /// wrong type in `[limits]`, `[isolation]`, `[hooks]` or
    /// `[plugins] dev`. Ranges and isolation levels are checked later, by
    /// [`Config::from_layers`].
    pub fn file(path: &Path) -> Result<Option<Layer>, ConfigError> {
        let at = Source::File(path.to_path_buf());
        let text = match std::fs::read_to_string(path) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(ConfigError::Read { at, error }),
        };
        Layer::from_text(at, &text).map(Some)
    }

    /// A layer from TOML text, named `name` in errors and origins.
    ///
    /// # Errors
    ///
    /// [`ConfigError::Toml`] when `text` is not TOML, and
    /// [`ConfigError::Shape`], naming the line, for an unknown key or a
    /// wrong type in `[limits]`, `[isolation]`, `[hooks]` or
    /// `[plugins] dev`. Ranges and isolation levels are checked later, by
    /// [`Config::from_layers`].
    pub fn inline(name: &'static str, text: &str) -> Result<Layer, ConfigError> {
        Layer::from_text(Source::Inline(name), text)
    }

    /// Parses `text`. A bad key or type in `[limits]`, `[isolation]`,
    /// `[hooks]` or `[plugins] dev` is refused here, while the text is at
    /// hand, so the error names its line: the parsed table has no
    /// positions.
    fn from_text(at: Source, text: &str) -> Result<Layer, ConfigError> {
        let root = toml::from_str(text).map_err(|error| ConfigError::Toml {
            at: at.clone(),
            error: Box::new(error),
        })?;
        if let Err(ConfigError::Shape { section, error, .. }) = Partial::from_root(&root, &at) {
            let spanned = match section {
                "limits" => toml::from_str::<LimitsOnly>(text).err(),
                "isolation" => toml::from_str::<IsolationOnly>(text).err(),
                "plugins" => toml::from_str::<PluginsOnly>(text).err(),
                "hooks" => toml::from_str::<HooksOnly>(text).err(),
                _ => None,
            };
            return Err(ConfigError::Shape {
                at,
                section,
                error: spanned.map_or(error, Box::new),
            });
        }
        Ok(Layer { at, root })
    }

    /// One layer per `H7_LIMITS_*` / `H7_ISOLATION_*` variable, sorted by
    /// name (byte order, so on Unix `H7_LIMITS_X` comes before, and loses
    /// to, `h7_limits_x`). The prefix matches in any case (Windows names
    /// are case-insensitive). The rest of the name, lower-cased, is the
    /// key; nested tables such as `[limits.rate]` cannot be set one entry
    /// per variable. A value is read as one TOML value (`2048`, `"auto"`),
    /// or else as plain text (`auto`, `I1`). An empty value is the text
    /// `""`, not "unset", so it fails as a bad value naming the variable.
    /// A matching name or value that is not valid text is an error.
    pub fn env(
        vars: impl IntoIterator<Item = (OsString, OsString)>,
    ) -> Result<Vec<Layer>, ConfigError> {
        let mut found = Vec::new();
        for (name, value) in vars {
            let name = match name.into_string() {
                Ok(name) => name,
                Err(name) if has_env_prefix(name.as_encoded_bytes()) => {
                    return Err(ConfigError::EnvNotText {
                        var: name.to_string_lossy().into_owned(),
                    });
                }
                Err(_) => continue,
            };
            let upper = name.to_ascii_uppercase();
            let (section, key) = if let Some(key) = upper.strip_prefix(ENV_LIMITS) {
                ("limits", key.to_ascii_lowercase())
            } else if let Some(key) = upper.strip_prefix(ENV_ISOLATION) {
                ("isolation", key.to_ascii_lowercase())
            } else {
                continue;
            };
            let Ok(value) = value.into_string() else {
                return Err(ConfigError::EnvNotText { var: name });
            };
            let mut inner = toml::Table::new();
            inner.insert(key, env_value(&value));
            let mut root = toml::Table::new();
            root.insert(section.to_string(), toml::Value::Table(inner));
            found.push((
                name.clone(),
                Layer {
                    at: Source::Env(name),
                    root,
                },
            ));
        }
        found.sort_by(|a, b| a.0.cmp(&b.0));
        Ok(found.into_iter().map(|(_, layer)| layer).collect())
    }
}

/// `[limits]` alone, read from the text for an error with a position.
#[derive(Deserialize)]
struct LimitsOnly {
    #[serde(rename = "limits")]
    _limits: PartialLimits,
}

/// `[isolation]` alone, likewise.
#[derive(Deserialize)]
struct IsolationOnly {
    #[serde(rename = "isolation")]
    _isolation: PartialIsolation,
}

/// `[plugins]` alone, likewise.
#[derive(Deserialize)]
struct PluginsOnly {
    #[serde(rename = "plugins")]
    _plugins: PartialPlugins,
}

/// `[hooks]` alone, likewise.
#[derive(Deserialize)]
struct HooksOnly {
    #[serde(rename = "hooks")]
    _hooks: PartialHooks,
}

/// Whether a variable name starts with `H7_LIMITS_` or `H7_ISOLATION_`,
/// in any case.
fn has_env_prefix(name: &[u8]) -> bool {
    [ENV_LIMITS, ENV_ISOLATION].iter().any(|prefix| {
        name.get(..prefix.len())
            .is_some_and(|head| head.eq_ignore_ascii_case(prefix.as_bytes()))
    })
}

/// `raw` as one TOML value, or as a string when it is not exactly one
/// (so `1\nfoo = 2` is not half read).
fn env_value(raw: &str) -> toml::Value {
    toml::from_str::<toml::Table>(&format!("v = {raw}"))
        .ok()
        .filter(|t| t.len() == 1)
        .and_then(|mut t| t.remove("v"))
        .unwrap_or_else(|| toml::Value::String(raw.to_string()))
}

/// The settings the 0.6 core runs with. Load once at start; share as
/// `Arc<Config>`.
#[derive(Clone, Debug, PartialEq)]
pub struct Config {
    limits: Limits,
    isolation: Isolation,
    dev: Vec<PathBuf>,
    hooks: Hooks,
    keys: Keys,
    aliases: BTreeMap<String, String>,
    origins: Origins,
}

impl Config {
    /// Merges `layers` in order over the defaults, then checks every value.
    pub fn from_layers(layers: &[Layer], host: Host) -> Result<Config, ConfigError> {
        let mut merged = Partial::default();
        let mut origins = Origins::default();
        for layer in layers {
            let partial = Partial::from_root(&layer.root, &layer.at)?;
            merged.merge(partial, &layer.at, &mut origins);
        }
        let dev = merged.plugins.dev.take().unwrap_or_default();
        let hooks = merged.hooks.resolve(&origins)?;
        let keys = std::mem::take(&mut merged.keys);
        let aliases = std::mem::take(&mut merged.aliases);
        let (limits, isolation) = merged.resolve(&origins, host)?;
        Ok(Config {
            limits,
            isolation,
            dev,
            hooks,
            keys,
            aliases,
            origins,
        })
    }

    /// Defaults, `<home>/config.toml`, then this process's environment.
    pub fn load(home: &Path) -> Result<Config, ConfigError> {
        Config::load_with(home, std::env::vars_os(), Host::detect())
    }

    /// [`Config::load`] with the variables and host given.
    pub fn load_with(
        home: &Path,
        vars: impl IntoIterator<Item = (OsString, OsString)>,
        host: Host,
    ) -> Result<Config, ConfigError> {
        let mut layers = Vec::new();
        if let Some(file) = Layer::file(&config_path(home))? {
            layers.push(file);
        }
        layers.extend(Layer::env(vars)?);
        Config::from_layers(&layers, host)
    }

    pub fn limits(&self) -> &Limits {
        &self.limits
    }

    pub fn isolation(&self) -> &Isolation {
        &self.isolation
    }

    /// `[plugins] dev`: the folders loaded as dev plugins, placed (`~`
    /// and relative paths resolved) but not checked: a missing folder is
    /// the plugin host's to report.
    pub fn dev_plugins(&self) -> &[PathBuf] {
        &self.dev
    }

    /// `[hooks]`: what plugins' hook points may do.
    pub fn hooks(&self) -> &Hooks {
        &self.hooks
    }

    /// `[keys]`: the leader and the person's own bindings, by action id.
    /// Which keys H7 keeps is the catalog's to check.
    pub fn keys(&self) -> &Keys {
        &self.keys
    }

    /// `[aliases]`: each command alias, to the command it runs.
    pub fn aliases(&self) -> &BTreeMap<String, String> {
        &self.aliases
    }

    /// The layer that set `key` (`"limits.mailbox"`).
    pub fn origin(&self, key: &str) -> Source {
        self.origins.of(key)
    }
}

/// `<home>/config.toml`.
pub fn config_path(home: &Path) -> PathBuf {
    home.join("config.toml")
}

/// H7's folder: `$H7_HOME` when set and not empty, else `~/.h7` (the same
/// rule as 0.5; a relative `.h7` when there is no home folder).
pub fn h7_home() -> PathBuf {
    home_from(std::env::var_os("H7_HOME"), std::env::home_dir())
}

/// [`h7_home`] with `$H7_HOME` and the home folder given.
fn home_from(var: Option<OsString>, home: Option<PathBuf>) -> PathBuf {
    var.filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| home.unwrap_or_default().join(".h7"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn h7_home_set_wins() {
        let got = home_from(Some("/x/h7".into()), Some("/home/u".into()));
        assert_eq!(got, PathBuf::from("/x/h7"));
    }

    #[test]
    fn h7_home_empty_or_unset_falls_back_to_dot_h7() {
        let want = PathBuf::from("/home/u").join(".h7");
        assert_eq!(home_from(Some("".into()), Some("/home/u".into())), want);
        assert_eq!(home_from(None, Some("/home/u".into())), want);
    }

    #[test]
    fn h7_home_without_a_home_folder_is_relative() {
        assert_eq!(home_from(None, None), PathBuf::from(".h7"));
    }

    #[test]
    fn the_prefix_test_ignores_case_and_needs_the_whole_prefix() {
        assert!(has_env_prefix(b"H7_LIMITS_MAILBOX"));
        assert!(has_env_prefix(b"h7_isolation_\xff"));
        assert!(!has_env_prefix(b"H7_LIMITS"));
        assert!(!has_env_prefix(b"H7_HOME"));
    }
}
