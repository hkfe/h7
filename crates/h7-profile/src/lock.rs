//! `plugins.lock`: exactly which tree of which plugin is installed, shareable.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::fsutil::write_atomic;
use crate::index::Resolved;

pub const LOCK_FORMAT: u32 = 1;
const LOCK_HEADER: &str = "\
# Written by h7. `h7 plugin sync` installs exactly these trees on another
# machine; commit it with the profile. Do not edit by hand.

";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Lockfile {
    pub format: u32,
    #[serde(default)]
    pub plugins: BTreeMap<String, Locked>,
}

impl Default for Lockfile {
    fn default() -> Self {
        Self {
            format: LOCK_FORMAT,
            plugins: BTreeMap::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Locked {
    pub version: String,
    /// The registry it was installed from (by name); updates look there.
    pub registry: String,
    pub source: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub path: String,
    pub commit: String,
    pub sha256: String,
}

impl Locked {
    pub fn from_resolved(resolved: &Resolved) -> Self {
        Self {
            version: resolved.version.version.clone(),
            registry: resolved.registry.clone(),
            source: resolved.entry.source.clone(),
            path: resolved.entry.path.clone(),
            commit: resolved.version.commit.clone(),
            sha256: resolved.version.sha256.clone(),
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum LockError {
    #[error("{}: {message}; fix it or restore it from git", .path.display())]
    Invalid { path: PathBuf, message: String },
    #[error("{} has format {format}; this h7 reads format {LOCK_FORMAT}: update h7", .path.display())]
    TooNew { path: PathBuf, format: u32 },
    #[error("{}: {source}", .path.display())]
    Io {
        path: PathBuf,
        source: std::io::Error,
    },
}

impl Lockfile {
    /// Missing: empty. Unreadable or a newer format: an error (never silently empty).
    pub fn load(path: &Path) -> Result<Self, LockError> {
        let text = match std::fs::read_to_string(path) {
            Ok(text) => text,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(Self::default());
            }
            Err(source) => {
                return Err(LockError::Io {
                    path: path.to_owned(),
                    source,
                });
            }
        };
        let lock: Lockfile = toml::from_str(&text).map_err(|e| LockError::Invalid {
            path: path.to_owned(),
            message: e.to_string(),
        })?;
        if lock.format > LOCK_FORMAT {
            return Err(LockError::TooNew {
                path: path.to_owned(),
                format: lock.format,
            });
        }
        Ok(lock)
    }

    pub fn save(&self, path: &Path) -> Result<(), LockError> {
        let body = toml::to_string(self).map_err(|e| LockError::Invalid {
            path: path.to_owned(),
            message: e.to_string(),
        })?;
        write_atomic(path, format!("{LOCK_HEADER}{body}").as_bytes()).map_err(|source| {
            LockError::Io {
                path: path.to_owned(),
                source,
            }
        })
    }
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct LockDiff {
    pub added: Vec<String>,
    pub changed: Vec<String>,
    pub removed: Vec<String>,
}

impl LockDiff {
    pub fn is_empty(&self) -> bool {
        self.added.is_empty() && self.changed.is_empty() && self.removed.is_empty()
    }
}

pub fn diff(old: &Lockfile, new: &Lockfile) -> LockDiff {
    let mut diff = LockDiff::default();
    for (name, locked) in &new.plugins {
        match old.plugins.get(name) {
            None => diff.added.push(name.clone()),
            Some(before) if before != locked => diff.changed.push(name.clone()),
            Some(_) => {}
        }
    }
    diff.removed = old
        .plugins
        .keys()
        .filter(|name| !new.plugins.contains_key(*name))
        .cloned()
        .collect();
    diff
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    fn locked(commit: char) -> Locked {
        Locked {
            version: "1.0.0".into(),
            registry: "default".into(),
            source: "https://example.invalid/p.git".into(),
            path: String::new(),
            commit: commit.to_string().repeat(40),
            sha256: "2".repeat(64),
        }
    }

    #[test]
    fn missing_is_empty_and_save_round_trips_with_a_header() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("plugins.lock");
        assert_eq!(Lockfile::load(&path).unwrap(), Lockfile::default());
        let mut lock = Lockfile::default();
        lock.plugins.insert("hello".into(), locked('1'));
        lock.save(&path).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.starts_with("# Written by h7."), "{text}");
        assert!(text.contains("[plugins.hello]"), "{text}");
        assert!(!text.contains("path ="), "an empty path is omitted: {text}");
        assert_eq!(Lockfile::load(&path).unwrap(), lock);
    }

    #[test]
    fn a_newer_format_or_garbage_is_an_error_not_an_empty_lock() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("plugins.lock");
        std::fs::write(&path, "format = 2\n").unwrap();
        assert!(matches!(
            Lockfile::load(&path),
            Err(LockError::TooNew { format: 2, .. })
        ));
        std::fs::write(&path, "not toml [").unwrap();
        assert!(matches!(
            Lockfile::load(&path),
            Err(LockError::Invalid { .. })
        ));
    }

    #[test]
    fn diff_names_added_changed_removed() {
        let mut old = Lockfile::default();
        old.plugins.insert("a".into(), locked('1'));
        old.plugins.insert("b".into(), locked('1'));
        let mut new = Lockfile::default();
        new.plugins.insert("b".into(), locked('3'));
        new.plugins.insert("c".into(), locked('1'));
        assert_eq!(
            diff(&old, &new),
            LockDiff {
                added: vec!["c".into()],
                changed: vec!["b".into()],
                removed: vec!["a".into()]
            }
        );
        assert!(diff(&new, &new).is_empty());
    }
}
