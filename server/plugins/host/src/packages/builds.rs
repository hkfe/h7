//! Kept builds (plugin API v3 17.1): the last [`KEPT`] builds of each
//! registry plugin, by hash, in `<home>/plugins/.builds/<name>/<sha256>/`,
//! so `plugins.rollback` can move back without the registry.
//!
//! Next to each build folder, `<sha256>.json` says what it is: its
//! version, the lock entry it was installed with, and `seq`, which orders
//! the builds. Keeping a build again moves it to the front. A rollback
//! does not: rolling back twice goes back twice.
//!
//! [`Fresh`] holds the plugins an update just moved, for the window in
//! which a failure rolls one back once.

use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use super::lockfile::{self, Entry};

/// How many builds of a plugin are kept.
pub const KEPT: usize = 3;

/// How long after an update a failure rolls it back.
pub const WINDOW: Duration = Duration::from_secs(600);

/// One kept build.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Kept {
    pub sha256: String,
    pub version: String,
    /// Higher is newer.
    pub seq: u64,
    /// The lock entry it was installed with, before any consent.
    pub entry: Entry,
}

/// `<home>/plugins/.builds`.
pub fn builds_dir(home: &Path) -> PathBuf {
    lockfile::plugins_dir(home).join(".builds")
}

fn plugin_dir(home: &Path, name: &str) -> PathBuf {
    builds_dir(home).join(name)
}

fn meta_path(home: &Path, name: &str, sha: &str) -> PathBuf {
    plugin_dir(home, name).join(format!("{sha}.json"))
}

/// The kept builds of `name`, oldest first. A build whose folder or
/// description is missing or unreadable is left out.
pub fn list(home: &Path, name: &str) -> Vec<Kept> {
    let dir = plugin_dir(home, name);
    let mut kept: Vec<Kept> = (std::fs::read_dir(&dir).into_iter().flatten().flatten())
        .filter_map(|e| {
            let file = e.file_name().to_str()?.to_string();
            let sha = file.strip_suffix(".json")?;
            let text = std::fs::read_to_string(e.path()).ok()?;
            let k: Kept = serde_json::from_str(&text).ok()?;
            (k.sha256 == sha && dir.join(sha).is_dir()).then_some(k)
        })
        .collect();
    kept.sort_by_key(|k| k.seq);
    kept
}

/// The build kept just before `sha`: the newest one older than it, or,
/// when `sha` is not kept (or unknown), the newest other one.
pub fn before(home: &Path, name: &str, sha: Option<&str>) -> Option<Kept> {
    let kept = list(home, name);
    let at = sha.and_then(|sha| kept.iter().find(|k| k.sha256 == sha));
    match at {
        Some(at) => kept.iter().rev().find(|k| k.seq < at.seq).cloned(),
        None => kept
            .into_iter()
            .rev()
            .find(|k| Some(k.sha256.as_str()) != sha),
    }
}

/// Keeps the build `entry` describes with `files`, as the newest. An
/// entry without a hash is not kept.
pub fn keep(home: &Path, name: &str, entry: &Entry, files: &[(String, Vec<u8>)]) -> io::Result<()> {
    let Some(sha) = entry.sha256() else {
        return Ok(());
    };
    let folder = plugin_dir(home, name).join(sha);
    if !folder.is_dir() {
        write_files(&folder, files)?;
    }
    describe(home, name, sha, entry)
}

/// Keeps the installed folder `from` as the build `entry` describes, as
/// the newest; the folder is copied only when that build is not kept yet.
/// For a build installed before builds were kept. The person's saved
/// settings (`settings.toml`) are not part of the build.
pub fn keep_folder(home: &Path, name: &str, entry: &Entry, from: &Path) -> io::Result<()> {
    let Some(sha) = entry.sha256() else {
        return Ok(());
    };
    let folder = plugin_dir(home, name).join(sha);
    if !folder.is_dir() {
        let mut files = files_in(from)?;
        files.retain(|(rel, _)| rel != "settings.toml");
        write_files(&folder, &files)?;
    }
    describe(home, name, sha, entry)
}

/// Writes `<sha>.json` with the next `seq`.
fn describe(home: &Path, name: &str, sha: &str, entry: &Entry) -> io::Result<()> {
    let seq = list(home, name).iter().map(|k| k.seq).max().unwrap_or(0) + 1;
    let kept = Kept {
        sha256: sha.to_string(),
        version: entry.version.clone(),
        seq,
        entry: entry.clone(),
    };
    let text = serde_json::to_string_pretty(&kept).map_err(io::Error::other)?;
    std::fs::create_dir_all(plugin_dir(home, name))?;
    h7_store::atomic::write(&meta_path(home, name, sha), text.as_bytes())
}

/// Writes `files` into a new `folder`, through a staging folder, so a
/// half-written build is never kept.
fn write_files(folder: &Path, files: &[(String, Vec<u8>)]) -> io::Result<()> {
    let staging = folder.with_extension("part");
    let _ = std::fs::remove_dir_all(&staging);
    for (rel, bytes) in files {
        let path = staging.join(rel);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(path, bytes)?;
    }
    std::fs::create_dir_all(&staging)?;
    let _ = std::fs::remove_dir_all(folder);
    std::fs::rename(&staging, folder)
}

/// The files of the kept build `sha` of `name`, as the installer places
/// them.
pub fn files(home: &Path, name: &str, sha: &str) -> io::Result<Vec<(String, Vec<u8>)>> {
    files_in(&plugin_dir(home, name).join(sha))
}

/// Every file under `dir`, by its path from `dir` with `/` between parts.
fn files_in(dir: &Path) -> io::Result<Vec<(String, Vec<u8>)>> {
    let mut out = Vec::new();
    let mut todo = vec![(dir.to_path_buf(), String::new())];
    while let Some((at, rel)) = todo.pop() {
        for e in std::fs::read_dir(&at)? {
            let e = e?;
            let name = e.file_name().to_string_lossy().into_owned();
            let path = if rel.is_empty() {
                name
            } else {
                format!("{rel}/{name}")
            };
            if e.file_type()?.is_dir() {
                todo.push((e.path(), path));
            } else {
                out.push((path, std::fs::read(e.path())?));
            }
        }
    }
    out.sort();
    Ok(out)
}

/// Removes all but the newest [`KEPT`] builds of `name`; `current`, the
/// one installed, always stays.
pub fn prune(home: &Path, name: &str, current: Option<&str>) {
    let kept = list(home, name);
    let old = kept.len().saturating_sub(KEPT);
    for k in kept.iter().take(old) {
        if Some(k.sha256.as_str()) == current {
            continue;
        }
        let _ = std::fs::remove_file(meta_path(home, name, &k.sha256));
        let _ = std::fs::remove_dir_all(plugin_dir(home, name).join(&k.sha256));
    }
}

/// Forgets every kept build of `name`: it was removed.
pub fn forget(home: &Path, name: &str) {
    let _ = std::fs::remove_dir_all(plugin_dir(home, name));
}

/// The plugins an update just moved, each with the version it moved to
/// and when (plugin API v3 17.1). A failure within [`WINDOW`] rolls it
/// back once: [`Fresh::take`] gives it once.
#[derive(Default)]
pub struct Fresh(Mutex<BTreeMap<String, (String, Instant)>>);

impl Fresh {
    fn lock(&self) -> std::sync::MutexGuard<'_, BTreeMap<String, (String, Instant)>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// `name` moved to `version` at `at`.
    pub fn watch(&self, name: &str, version: &str, at: Instant) {
        (self.lock()).insert(name.to_string(), (version.to_string(), at));
    }

    /// The version `name` moved to, when it moved less than [`WINDOW`]
    /// before `now`. Either way it is no longer watched.
    pub fn take(&self, name: &str, now: Instant) -> Option<String> {
        let (version, at) = self.lock().remove(name)?;
        (now.saturating_duration_since(at) < WINDOW).then_some(version)
    }

    /// Stops watching `name`: the person moved it by hand.
    pub fn forget(&self, name: &str) {
        self.lock().remove(name);
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    fn entry(version: &str, sha: &str) -> Entry {
        let mut e = Entry {
            version: version.into(),
            hash: String::new(),
            source: "registry".into(),
            requires: Vec::new(),
            other: BTreeMap::new(),
        };
        e.other.insert("sha256".into(), sha.into());
        e
    }

    fn build(version: &str) -> Vec<(String, Vec<u8>)> {
        vec![
            (
                "plugin.toml".into(),
                format!("version = \"{version}\"").into(),
            ),
            ("src/init.luau".into(), b"return nil".to_vec()),
        ]
    }

    fn versions(home: &Path) -> Vec<String> {
        list(home, "git").into_iter().map(|k| k.version).collect()
    }

    #[test]
    fn builds_are_kept_by_hash_and_read_back() {
        let home = tempfile::tempdir().unwrap();
        keep(home.path(), "git", &entry("1.0.0", "aa"), &build("1.0.0")).unwrap();
        assert!(
            builds_dir(home.path())
                .join("git/aa/src/init.luau")
                .is_file()
        );
        assert_eq!(files(home.path(), "git", "aa").unwrap(), build("1.0.0"));
        let kept = list(home.path(), "git");
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].entry, entry("1.0.0", "aa"));
        // Without a hash there is nothing to keep it by.
        let mut none = entry("0.9.0", "");
        none.other.clear();
        keep(home.path(), "git", &none, &build("0.9.0")).unwrap();
        assert_eq!(versions(home.path()), ["1.0.0"]);
    }

    #[test]
    fn before_is_the_build_kept_earlier() {
        let home = tempfile::tempdir().unwrap();
        for (v, sha) in [("1.0.0", "aa"), ("1.1.0", "bb"), ("1.2.0", "cc")] {
            keep(home.path(), "git", &entry(v, sha), &build(v)).unwrap();
        }
        let before = |sha| before(home.path(), "git", sha).map(|k| k.version);
        assert_eq!(before(Some("cc")).as_deref(), Some("1.1.0"));
        assert_eq!(before(Some("bb")).as_deref(), Some("1.0.0"));
        assert_eq!(before(Some("aa")), None);
        // Not kept: the newest.
        assert_eq!(before(Some("zz")).as_deref(), Some("1.2.0"));
        assert_eq!(before(None).as_deref(), Some("1.2.0"));
        // Kept again, a build moves to the front.
        keep(home.path(), "git", &entry("1.0.0", "aa"), &build("1.0.0")).unwrap();
        assert_eq!(versions(home.path()), ["1.1.0", "1.2.0", "1.0.0"]);
        assert_eq!(before(Some("aa")).as_deref(), Some("1.2.0"));
    }

    #[test]
    fn an_installed_folder_is_kept_as_it_is() {
        let home = tempfile::tempdir().unwrap();
        let folder = home.path().join("plugins/git");
        std::fs::create_dir_all(folder.join("src")).unwrap();
        std::fs::write(folder.join("plugin.toml"), "version = \"1.0.0\"").unwrap();
        std::fs::write(folder.join("src/init.luau"), "return nil").unwrap();
        std::fs::write(folder.join("settings.toml"), "mine = 1").unwrap();
        keep_folder(home.path(), "git", &entry("1.0.0", "aa"), &folder).unwrap();
        assert_eq!(files(home.path(), "git", "aa").unwrap(), build("1.0.0"));
    }

    #[test]
    fn old_builds_are_pruned_past_three_and_the_installed_one_stays() {
        let home = tempfile::tempdir().unwrap();
        let all = [
            ("1.0.0", "aa"),
            ("1.1.0", "bb"),
            ("1.2.0", "cc"),
            ("1.3.0", "dd"),
        ];
        for (v, sha) in all {
            keep(home.path(), "git", &entry(v, sha), &build(v)).unwrap();
        }
        prune(home.path(), "git", Some("aa"));
        assert_eq!(versions(home.path()), ["1.0.0", "1.1.0", "1.2.0", "1.3.0"]);
        prune(home.path(), "git", Some("dd"));
        assert_eq!(versions(home.path()), ["1.1.0", "1.2.0", "1.3.0"]);
        assert!(!builds_dir(home.path()).join("git/aa").exists());
        assert!(!builds_dir(home.path()).join("git/aa.json").exists());
        forget(home.path(), "git");
        assert!(list(home.path(), "git").is_empty());
    }

    #[test]
    fn a_fresh_update_is_taken_once_within_the_window() {
        let fresh = Fresh::default();
        let at = Instant::now();
        fresh.watch("git", "1.1.0", at);
        assert_eq!(
            fresh.take("git", at + Duration::from_secs(5)).as_deref(),
            Some("1.1.0")
        );
        assert_eq!(fresh.take("git", at + Duration::from_secs(6)), None);
        // Past the window, it is let go.
        fresh.watch("git", "1.1.0", at);
        assert_eq!(fresh.take("git", at + WINDOW), None);
        assert_eq!(fresh.take("git", at), None);
        fresh.watch("git", "1.1.0", at);
        fresh.forget("git");
        assert_eq!(fresh.take("git", at), None);
    }
}
