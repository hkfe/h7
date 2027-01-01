//! `[keys]` and `[aliases]` (plugin API v3 spec 10.2), in the format
//! `docs/guide/config.md` documents: `leader`, an action id mapped to one
//! chord or a list of chords, `[]` to unbind; and command aliases. A
//! folder's `.h7/config.toml` `[keys]` may only unbind.
//!
//! Which keys H7 keeps for itself is not checked here: the catalog checks
//! each chord against the schema's `[reserved]` list when it applies them.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use crate::{ConfigError, Source};

/// The `[keys]` of one layer, or of the merged layers.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Keys {
    /// The key chords start with (`ctrl+g`). Unset keeps the client's.
    pub leader: Option<String>,
    /// Each action id the person bound (`git.status`), with its chords in
    /// order. An empty list unbinds the action.
    pub bind: BTreeMap<String, Vec<String>>,
}

impl Keys {
    /// Reads a `[keys]` table. A table inside it is an action id's prefix:
    /// `[keys.agents]` with `threads = "<leader>t"` is `agents.threads`.
    pub(crate) fn from_table(table: &toml::Table, at: &Source) -> Result<Keys, ConfigError> {
        let mut keys = Keys::default();
        for (name, value) in table {
            if name == "leader" {
                match value {
                    toml::Value::String(s) if !s.trim().is_empty() => {
                        keys.leader = Some(s.trim().to_string());
                    }
                    _ => return Err(bad(at, "keys.leader", "the leader is one key, as a string")),
                }
                continue;
            }
            ids(&mut keys.bind, name, value, at)?;
        }
        Ok(keys)
    }

    /// Lays `top` over `self`: its leader wins when set, and each id it
    /// binds replaces that id's chords.
    pub(crate) fn merge(&mut self, top: Keys) {
        if top.leader.is_some() {
            self.leader = top.leader;
        }
        self.bind.extend(top.bind);
    }
}

/// Adds `name = value` to `bind`, going into tables for dotted ids.
fn ids(
    bind: &mut BTreeMap<String, Vec<String>>,
    name: &str,
    value: &toml::Value,
    at: &Source,
) -> Result<(), ConfigError> {
    let key = format!("keys.{name}");
    let chords = match value {
        toml::Value::Table(inner) => {
            for (rest, value) in inner {
                ids(bind, &format!("{name}.{rest}"), value, at)?;
            }
            return Ok(());
        }
        toml::Value::String(s) => vec![s.as_str()],
        toml::Value::Array(list) => {
            let mut out = Vec::new();
            for item in list {
                match item {
                    toml::Value::String(s) => out.push(s.as_str()),
                    _ => return Err(bad(at, &key, "each chord is a string")),
                }
            }
            out
        }
        _ => {
            return Err(bad(
                at,
                &key,
                "an action takes a chord, a list of chords or []",
            ));
        }
    };
    let mut keep = Vec::new();
    for chord in chords {
        let chord = chord.split_whitespace().collect::<Vec<_>>().join(" ");
        if chord.is_empty() {
            return Err(bad(at, &key, "a chord cannot be blank: use [] to unbind"));
        }
        if !keep.contains(&chord) {
            keep.push(chord);
        }
    }
    bind.insert(name.to_string(), keep);
    Ok(())
}

/// Reads an `[aliases]` table: each alias to the command it runs, both
/// without the slash.
pub(crate) fn aliases(
    table: &toml::Table,
    at: &Source,
) -> Result<BTreeMap<String, String>, ConfigError> {
    let mut out = BTreeMap::new();
    for (alias, value) in table {
        let key = format!("aliases.{alias}");
        let toml::Value::String(command) = value else {
            return Err(bad(at, &key, "an alias names one command, as a string"));
        };
        let alias = bare(alias);
        let command = bare(command);
        if alias.is_empty() || command.is_empty() {
            return Err(bad(at, &key, "an alias and its command cannot be blank"));
        }
        if alias.contains(char::is_whitespace) || command.contains(char::is_whitespace) {
            return Err(bad(at, &key, "an alias and its command are one word each"));
        }
        out.insert(alias.to_string(), command.to_string());
    }
    Ok(out)
}

/// A command name without spaces around it or its slash.
fn bare(name: &str) -> &str {
    let name = name.trim();
    name.strip_prefix('/').unwrap_or(name)
}

fn bad(at: &Source, key: &str, problem: &'static str) -> ConfigError {
    ConfigError::Keys {
        at: at.clone(),
        key: key.to_string(),
        problem,
    }
}

/// `<root>/.h7/config.toml`: a folder's own file.
pub fn folder_config_path(root: &Path) -> PathBuf {
    root.join(".h7").join("config.toml")
}

/// The action ids a folder's `.h7/config.toml` `[keys]` unbinds, sorted.
/// No file, or no `[keys]`, unbinds none.
///
/// # Errors
///
/// [`ConfigError::Read`] or [`ConfigError::Toml`] when the file cannot be
/// read or is not TOML, [`ConfigError::Keys`] when `[keys]` is malformed,
/// and [`ConfigError::FolderBinds`] when it binds a key or sets the
/// leader: a folder's file came with a clone, so it may only turn keys
/// off. Nothing of the file's `[keys]` applies then.
pub fn folder_unbinds(root: &Path) -> Result<Vec<String>, ConfigError> {
    let path = folder_config_path(root);
    let at = Source::File(path.clone());
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(ConfigError::Read { at, error }),
    };
    let file: toml::Table = toml::from_str(&text).map_err(|error| ConfigError::Toml {
        at: at.clone(),
        error: Box::new(error),
    })?;
    let keys = match file.get("keys") {
        None => return Ok(Vec::new()),
        Some(toml::Value::Table(table)) => Keys::from_table(table, &at)?,
        Some(_) => {
            return Err(ConfigError::NotATable {
                at,
                section: "keys",
            });
        }
    };
    if keys.leader.is_some() {
        return Err(ConfigError::FolderBinds {
            at,
            key: "keys.leader".to_string(),
        });
    }
    if let Some((id, _)) = keys.bind.iter().find(|(_, chords)| !chords.is_empty()) {
        return Err(ConfigError::FolderBinds {
            at,
            key: format!("keys.{id}"),
        });
    }
    Ok(keys.bind.into_keys().collect())
}
