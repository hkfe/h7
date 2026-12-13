//! `plugins.json` (which plugins the user turned off, and which permissions they approved) and plugin discovery.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use h7_protocol::plugin::{PermissionSet, is_plugin_name};
use serde::{Deserialize, Serialize};

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginsFile {
    #[serde(default)]
    pub disabled: BTreeSet<String>,
    /// What the user approved for each plugin, normalized.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub approved: BTreeMap<String, PermissionSet>,
    /// For each approved plugin with `[dependencies]`: the exact library versions in use when the
    /// user approved it. For one that holds other grants too, another version asks again.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub approved_libraries: BTreeMap<String, BTreeMap<String, String>>,
}

impl PluginsFile {
    /// Missing: empty. Unreadable: renamed to `plugins.json.corrupt-<ms>`, empty.
    pub fn load(path: &Path) -> Self {
        let bytes = match std::fs::read(path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Self::default(),
            Err(error) => {
                tracing::warn!(path = %path.display(), %error, "cannot read plugins.json");
                return Self::default();
            }
        };
        match serde_json::from_slice(&bytes) {
            Ok(file) => file,
            Err(error) => {
                let millis = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map_or(0, |d| d.as_millis());
                let mut moved = path.as_os_str().to_owned();
                moved.push(format!(".corrupt-{millis}"));
                let moved = PathBuf::from(moved);
                tracing::warn!(path = %path.display(), %error, moved = %moved.display(),
                    "plugins.json is not valid; set aside");
                if let Err(error) = std::fs::rename(path, &moved) {
                    tracing::warn!(%error, "cannot set plugins.json aside");
                }
                Self::default()
            }
        }
    }

    /// Temp file in the same directory, then rename.
    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        let mut temp = path.as_os_str().to_owned();
        temp.push(".tmp");
        let temp = PathBuf::from(temp);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let text = serde_json::to_vec_pretty(self).map_err(std::io::Error::other)?;
        let written = std::fs::write(&temp, text).and_then(|()| std::fs::rename(&temp, path));
        if written.is_err() {
            let _ = std::fs::remove_file(&temp);
        }
        written
    }
}

/// Plugin directories under `dir`, sorted by name; names failing `is_plugin_name` and dot-directories skipped (logged).
pub fn discover(dir: &Path) -> Vec<(String, PathBuf)> {
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(error) => {
            if error.kind() != std::io::ErrorKind::NotFound {
                tracing::warn!(dir = %dir.display(), %error, "cannot read the plugins directory");
            }
            return Vec::new();
        }
    };
    let mut found = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
            tracing::warn!(path = %path.display(), "plugin directory skipped: name is not UTF-8");
            continue;
        };
        if name.starts_with('.') {
            continue;
        }
        if !is_plugin_name(&name) {
            tracing::warn!(%name, "plugin directory skipped: not a valid plugin name");
            continue;
        }
        found.push((name, path));
    }
    found.sort();
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_missing_file_is_empty() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(
            PluginsFile::load(&dir.path().join("plugins.json")),
            PluginsFile::default()
        );
    }

    #[test]
    fn save_then_load_round_trips_sorted() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("plugins.json");
        let file = PluginsFile {
            disabled: ["b", "a"].into_iter().map(String::from).collect(),
            ..Default::default()
        };
        file.save(&path).unwrap();
        assert_eq!(PluginsFile::load(&path), file);
        let value: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(value, serde_json::json!({"disabled": ["a", "b"]}));
        let names: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        assert_eq!(names, ["plugins.json"], "no temp file is left");
    }

    #[test]
    fn approvals_round_trip_and_an_m4_file_has_none() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("plugins.json");
        std::fs::write(
            &path,
            r#"{"disabled":["a"],"approved":{"g":{"exec":["git"],"sessions":"none"}}}"#,
        )
        .unwrap();
        let file = PluginsFile::load(&path);
        assert_eq!(file.approved["g"].exec, ["git"]);
        file.save(&path).unwrap();
        assert_eq!(PluginsFile::load(&path), file);

        std::fs::write(&path, r#"{"disabled":["a"]}"#).unwrap();
        let old = PluginsFile::load(&path);
        assert!(old.approved.is_empty());
        old.save(&path).unwrap();
        let value: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(value, serde_json::json!({"disabled": ["a"]}));
    }

    #[test]
    fn approved_libraries_round_trip_and_are_optional() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("plugins.json");
        std::fs::write(&path, r#"{"disabled": []}"#).unwrap();
        assert!(PluginsFile::load(&path).approved_libraries.is_empty());
        let mut file = PluginsFile::default();
        file.approved_libraries.insert(
            "app".into(),
            [("mylib".to_string(), "1.4.0".to_string())].into(),
        );
        file.save(&path).unwrap();
        assert_eq!(PluginsFile::load(&path), file);
        let empty = serde_json::to_value(PluginsFile::default()).unwrap();
        assert!(empty.get("approved_libraries").is_none());
    }

    #[test]
    fn a_corrupt_file_is_set_aside() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("plugins.json");
        std::fs::write(&path, "not json").unwrap();
        assert_eq!(PluginsFile::load(&path), PluginsFile::default());
        assert!(!path.exists());
        let names: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        assert_eq!(names.len(), 1);
        let digits = names[0].strip_prefix("plugins.json.corrupt-").unwrap();
        assert!(!digits.is_empty() && digits.chars().all(|c| c.is_ascii_digit()));
    }

    #[test]
    fn discover_lists_valid_directories_sorted() {
        let dir = tempfile::tempdir().unwrap();
        for name in ["b-c", "a", ".git", "Bad", &"x".repeat(33)] {
            std::fs::create_dir(dir.path().join(name)).unwrap();
        }
        std::fs::write(dir.path().join("plain"), "").unwrap();
        let found = discover(dir.path());
        let names: Vec<_> = found.iter().map(|(n, _)| n.as_str()).collect();
        assert_eq!(names, ["a", "b-c"]);
        assert_eq!(found[0].1, dir.path().join("a"));
        assert!(discover(&dir.path().join("missing")).is_empty());
    }
}
