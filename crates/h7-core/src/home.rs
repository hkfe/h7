//! H7's own folder (`~/.h7` or `$H7_HOME`): settings and per-chat extras.

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// `config.toml`. Keys H7 does not know are ignored: the folder may be
/// shared with other H7 versions.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct Config {
    /// The `claude` executable (default: `claude` on the PATH).
    pub claude: Option<PathBuf>,
    /// Model for new chats.
    pub model: Option<String>,
    /// Permission mode for new chats.
    pub permission_mode: Option<String>,
}

impl Config {
    /// Reads `config.toml` in `home`; a missing file is the default config.
    pub fn load(home: &Path) -> io::Result<Config> {
        let path = home.join("config.toml");
        match fs::read_to_string(&path) {
            Ok(text) => toml::from_str(&text).map_err(|e| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("{}: {e}", path.display()),
                )
            }),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Config::default()),
            Err(e) => Err(e),
        }
    }
}

/// A value of `config.toml` by its dotted key (`thinking.summary`), read
/// now so edits apply without a restart. `None` when missing or unreadable.
pub fn setting(home: &Path, key: &str) -> Option<toml::Value> {
    let text = fs::read_to_string(home.join("config.toml")).ok()?;
    let table: toml::Table = toml::from_str(&text).ok()?;
    let mut parts = key.split('.');
    let mut value = table.get(parts.next()?)?;
    for part in parts {
        value = value.get(part)?;
    }
    Some(value.clone())
}

/// What H7 keeps about a chat, keyed by Claude's session id in `chats.json`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ChatExtras {
    pub name: Option<String>,
    pub pinned: bool,
}

pub type AllExtras = BTreeMap<String, ChatExtras>;

pub fn load_extras(home: &Path) -> AllExtras {
    fs::read_to_string(home.join("chats.json"))
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

pub fn save_extras(home: &Path, extras: &AllExtras) -> io::Result<()> {
    fs::create_dir_all(home)?;
    let text = serde_json::to_string_pretty(extras).map_err(io::Error::other)?;
    let tmp = home.join("chats.json.tmp");
    fs::write(&tmp, text)?;
    fs::rename(tmp, home.join("chats.json"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_setting_is_found_by_its_dotted_key() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(setting(dir.path(), "thinking.summary"), None);
        fs::write(
            dir.path().join("config.toml"),
            "model = 'haiku'\n[thinking]\nsummary = 'off'\n",
        )
        .unwrap();
        let summary = setting(dir.path(), "thinking.summary");
        assert_eq!(
            summary
                .and_then(|v| v.as_str().map(str::to_owned))
                .as_deref(),
            Some("off")
        );
        assert_eq!(setting(dir.path(), "thinking.nope"), None);
    }

    #[test]
    fn a_missing_config_is_the_default_unknown_keys_are_ignored_and_a_bad_one_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(Config::load(dir.path()).unwrap(), Config::default());
        fs::write(
            dir.path().join("config.toml"),
            "model = \"haiku\"\ntheme = \"light\"\n[plugins.other]\nrepo = \"r\"\n",
        )
        .unwrap();
        let config = Config::load(dir.path()).unwrap();
        assert_eq!(config.model.as_deref(), Some("haiku"));
        fs::write(dir.path().join("config.toml"), "model = 1\n").unwrap();
        assert!(Config::load(dir.path()).is_err());
    }

    #[test]
    fn extras_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("h7");
        assert!(load_extras(&home).is_empty());
        let mut extras = AllExtras::new();
        extras.insert(
            "id1".into(),
            ChatExtras {
                name: Some("Mine".into()),
                pinned: true,
            },
        );
        save_extras(&home, &extras).unwrap();
        assert_eq!(load_extras(&home), extras);
    }
}
