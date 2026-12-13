//! The durable memory store behind plugin memory and the `memory_changed` topic.
//!
//! Three scopes: `global`, `project` (one per project root) and `session` (one
//! per session, dropped when the session exits). A scope holds JSON values
//! under string keys: a key is 1 to [`KEY_BYTES`] bytes without control
//! characters, a value at most [`VALUE_BYTES`] as JSON, and all keys and values
//! of one scope instance at most [`GLOBAL_BYTES`], [`PROJECT_BYTES`] or
//! [`SESSION_BYTES`]. A change that does not grow a scope is always allowed.
//!
//! Every entry carries a version. Versions are per scope instance and grow by
//! one per change, so [`MemoryStore::compare_and_set`] is a correct
//! compare-and-swap: one `std::sync::Mutex` per scope instance is held for the
//! whole operation, file write included. The topic is published after the lock
//! is released.
//!
//! Files, under the memory directory: `global.json`, `project/<hash>.json`
//! (FNV-1a of the root; the file also holds the root, and a different root
//! under the same hash moves on to `-1`, `-2`, ...) and `session/<id>.json`.
//! Every change rewrites the file through a temp file in the same directory and
//! a rename. A file that does not parse is renamed `<file>.corrupt-<ms>` and
//! the scope starts empty (logged at `warn`), as `plugins.json` is.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use h7_protocol::plugin::MemoryScope;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::bus::{ServerTopic, Topics};

/// A key: 1 to 256 bytes, no control characters.
pub const KEY_BYTES: usize = 256;
/// One value, as JSON.
pub const VALUE_BYTES: usize = 64 * 1024;
/// Everything in one scope instance, as JSON (keys and values).
pub const GLOBAL_BYTES: usize = 4 * 1024 * 1024;
pub const PROJECT_BYTES: usize = 4 * 1024 * 1024;
pub const SESSION_BYTES: usize = 1024 * 1024;
/// Keys returned by one `list`.
pub const LIST_LIMIT: usize = 1000;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Scope {
    Global,
    Project(PathBuf),
    Session(String),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Entry {
    pub value: Value,
    pub version: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct MemoryChange {
    pub scope: MemoryScope,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub project: Option<PathBuf>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session: Option<String>,
    pub key: String,
    pub deleted: bool,
    /// The plugin that made the change; `None` for H7 itself.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub by: Option<String>,
}

impl MemoryChange {
    fn new(scope: &Scope, key: &str, deleted: bool, by: Option<&str>) -> Self {
        let (kind, project, session) = match scope {
            Scope::Global => (MemoryScope::Global, None, None),
            Scope::Project(root) => (MemoryScope::Project, Some(root.clone()), None),
            Scope::Session(id) => (MemoryScope::Session, None, Some(id.clone())),
        };
        Self {
            scope: kind,
            project,
            session,
            key: key.to_string(),
            deleted,
            by: by.map(str::to_string),
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum MemoryError {
    #[error("invalid key: {0}")]
    KeyInvalid(String),
    #[error("value is {0} bytes as JSON; at most {VALUE_BYTES}")]
    ValueTooLarge(usize),
    #[error("memory scope is full: at most {0} bytes")]
    ScopeFull(usize),
    #[error("the value changed meanwhile")]
    Conflict,
    #[error("memory store: {0}")]
    Io(String),
}

#[derive(Default, Serialize, Deserialize)]
struct FileData {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    root: Option<String>,
    #[serde(default)]
    next_version: u64,
    #[serde(default)]
    entries: BTreeMap<String, StoredEntry>,
}

#[derive(Clone, Serialize, Deserialize)]
struct StoredEntry {
    value: Value,
    version: u64,
}

fn entry_bytes(key: &str, value: &Value) -> usize {
    // A `Value` always serialises.
    key.len() + serde_json::to_vec(value).map_or(0, |v| v.len())
}

struct ScopeFile {
    path: PathBuf,
    limit: usize,
    data: FileData,
    bytes: usize,
}

impl ScopeFile {
    /// Reads `path`, setting a file that does not parse aside.
    fn open(path: PathBuf, limit: usize) -> Result<Self, MemoryError> {
        let data = match std::fs::read_to_string(&path) {
            Ok(text) => match serde_json::from_str::<FileData>(&text) {
                Ok(data) => data,
                Err(error) => {
                    set_aside(&path, &error.to_string());
                    FileData::default()
                }
            },
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => FileData::default(),
            Err(error) => return Err(MemoryError::Io(format!("{}: {error}", path.display()))),
        };
        let mut file = Self {
            path,
            limit,
            data,
            bytes: 0,
        };
        file.recount();
        Ok(file)
    }

    fn recount(&mut self) {
        self.bytes = self
            .data
            .entries
            .iter()
            .map(|(k, e)| entry_bytes(k, &e.value))
            .sum();
    }

    /// Writes the data through a temp file and a rename. On failure the data
    /// is read back from disk, so memory and file agree.
    fn save(&mut self) -> Result<(), MemoryError> {
        match self.write() {
            Ok(()) => Ok(()),
            Err(error) => {
                if let Ok(text) = std::fs::read_to_string(&self.path)
                    && let Ok(data) = serde_json::from_str::<FileData>(&text)
                {
                    self.data = data;
                } else {
                    self.data = FileData {
                        root: self.data.root.clone(),
                        ..FileData::default()
                    };
                }
                self.recount();
                Err(error)
            }
        }
    }

    fn write(&self) -> Result<(), MemoryError> {
        let io =
            |error: std::io::Error| MemoryError::Io(format!("{}: {error}", self.path.display()));
        if let Some(parent) = self.path.parent() {
            std::fs::create_dir_all(parent).map_err(io)?;
        }
        let text = serde_json::to_vec(&self.data).map_err(|e| MemoryError::Io(e.to_string()))?;
        let mut tmp = self.path.clone().into_os_string();
        tmp.push(".tmp");
        let tmp = PathBuf::from(tmp);
        std::fs::write(&tmp, text).map_err(io)?;
        if let Err(error) = std::fs::rename(&tmp, &self.path) {
            let _ = std::fs::remove_file(&tmp);
            return Err(io(error));
        }
        Ok(())
    }

    /// Stores `value` under `key` as the next version.
    fn put(&mut self, key: &str, value: Value) -> Result<u64, MemoryError> {
        check_key(key)?;
        let size = entry_bytes(key, &value);
        if serde_json::to_vec(&value).map_or(0, |v| v.len()) > VALUE_BYTES {
            let json = serde_json::to_vec(&value).map_or(0, |v| v.len());
            return Err(MemoryError::ValueTooLarge(json));
        }
        let old = self
            .data
            .entries
            .get(key)
            .map_or(0, |e| entry_bytes(key, &e.value));
        let total = self.bytes - old + size;
        if total > self.limit && total > self.bytes {
            return Err(MemoryError::ScopeFull(self.limit));
        }
        let version = self.data.next_version + 1;
        self.data.next_version = version;
        self.data
            .entries
            .insert(key.to_string(), StoredEntry { value, version });
        self.bytes = total;
        Ok(version)
    }

    fn remove(&mut self, key: &str) -> Option<u64> {
        let old = self.data.entries.remove(key)?;
        self.bytes -= entry_bytes(key, &old.value);
        let version = self.data.next_version + 1;
        self.data.next_version = version;
        Some(version)
    }
}

fn set_aside(path: &Path, why: &str) {
    let ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis());
    let mut aside = path.to_path_buf().into_os_string();
    aside.push(format!(".corrupt-{ms}"));
    tracing::warn!(file = %path.display(), %why, "memory file does not parse; set aside");
    if let Err(error) = std::fs::rename(path, PathBuf::from(aside)) {
        tracing::warn!(file = %path.display(), %error, "cannot set the memory file aside");
    }
}

fn check_key(key: &str) -> Result<(), MemoryError> {
    if key.is_empty() || key.len() > KEY_BYTES || key.chars().any(char::is_control) {
        return Err(MemoryError::KeyInvalid(format!(
            "1 to {KEY_BYTES} bytes, no control characters"
        )));
    }
    Ok(())
}

/// FNV-1a, 64 bits: a stable file name for a project root (std's hashers are
/// not stable across builds).
fn fnv64(text: &str) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in text.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

pub struct MemoryStore {
    dir: PathBuf,
    topics: Topics,
    open: Mutex<HashMap<Scope, Arc<Mutex<ScopeFile>>>>,
}

type Apply<'a> = &'a mut dyn FnMut(&mut ScopeFile) -> Result<Option<(u64, bool)>, MemoryError>;

impl MemoryStore {
    pub fn new(dir: PathBuf, topics: Topics) -> Self {
        Self {
            dir,
            topics,
            open: Mutex::new(HashMap::new()),
        }
    }

    /// The file of a scope, opened (and read) on first use. A project file whose
    /// `root` names another project (a hash collision) moves on to `-1`, `-2`, ...
    fn scope(&self, scope: &Scope) -> Result<Arc<Mutex<ScopeFile>>, MemoryError> {
        let mut open = self.open.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(file) = open.get(scope) {
            return Ok(Arc::clone(file));
        }
        let file = match scope {
            Scope::Global => ScopeFile::open(self.dir.join("global.json"), GLOBAL_BYTES)?,
            Scope::Session(id) => ScopeFile::open(
                self.dir.join("session").join(format!("{id}.json")),
                SESSION_BYTES,
            )?,
            Scope::Project(root) => {
                let root_text = root.display().to_string();
                let hash = format!("{:016x}", fnv64(&root_text));
                let mut n = 0u32;
                loop {
                    let name = if n == 0 {
                        format!("{hash}.json")
                    } else {
                        format!("{hash}-{n}.json")
                    };
                    let mut file =
                        ScopeFile::open(self.dir.join("project").join(name), PROJECT_BYTES)?;
                    match &file.data.root {
                        Some(other) if *other != root_text => n += 1,
                        _ => {
                            file.data.root = Some(root_text);
                            break file;
                        }
                    }
                }
            }
        };
        let file = Arc::new(Mutex::new(file));
        open.insert(scope.clone(), Arc::clone(&file));
        Ok(file)
    }

    fn change(
        &self,
        scope: &Scope,
        key: &str,
        apply: Apply<'_>,
        by: Option<&str>,
    ) -> Result<Option<u64>, MemoryError> {
        let file = self.scope(scope)?;
        let outcome = {
            let mut file = file.lock().unwrap_or_else(PoisonError::into_inner);
            let outcome = apply(&mut file)?;
            if outcome.is_some() {
                file.save()?;
            }
            outcome
        };
        Ok(outcome.map(|(version, deleted)| {
            self.topics
                .publish(ServerTopic::MemoryChanged(MemoryChange::new(
                    scope, key, deleted, by,
                )));
            version
        }))
    }

    pub fn get(&self, scope: &Scope, key: &str) -> Result<Option<Entry>, MemoryError> {
        let file = self.scope(scope)?;
        let file = file.lock().unwrap_or_else(PoisonError::into_inner);
        Ok(file.data.entries.get(key).map(|e| Entry {
            value: e.value.clone(),
            version: e.version,
        }))
    }

    /// Keys starting with `prefix`, sorted, at most [`LIST_LIMIT`].
    pub fn list(&self, scope: &Scope, prefix: &str) -> Result<Vec<String>, MemoryError> {
        let file = self.scope(scope)?;
        let file = file.lock().unwrap_or_else(PoisonError::into_inner);
        Ok(file
            .data
            .entries
            .keys()
            .filter(|k| k.starts_with(prefix))
            .take(LIST_LIMIT)
            .cloned()
            .collect())
    }

    /// Sets `key`; returns its new version.
    pub fn set(
        &self,
        scope: &Scope,
        key: &str,
        value: Value,
        by: Option<&str>,
    ) -> Result<u64, MemoryError> {
        let mut value = Some(value);
        let outcome = self.change(
            scope,
            key,
            &mut |file| {
                let value = value.take().unwrap_or(Value::Null);
                Ok(Some((file.put(key, value)?, false)))
            },
            by,
        )?;
        Ok(outcome.unwrap_or(0))
    }

    /// Deletes `key`; `false`, and nothing published, if it was absent.
    pub fn delete(&self, scope: &Scope, key: &str, by: Option<&str>) -> Result<bool, MemoryError> {
        check_key(key)?;
        let outcome = self.change(
            scope,
            key,
            &mut |file| Ok(file.remove(key).map(|version| (version, true))),
            by,
        )?;
        Ok(outcome.is_some())
    }

    /// Sets (`Some`) or deletes (`None`) `key` if its version is still
    /// `expected` (0: the key is absent). Returns the new version.
    pub fn compare_and_set(
        &self,
        scope: &Scope,
        key: &str,
        expected: u64,
        value: Option<Value>,
        by: Option<&str>,
    ) -> Result<u64, MemoryError> {
        check_key(key)?;
        let mut value = value;
        let outcome = self.change(
            scope,
            key,
            &mut |file| {
                let current = file.data.entries.get(key).map_or(0, |e| e.version);
                if current != expected {
                    return Err(MemoryError::Conflict);
                }
                match value.take() {
                    Some(value) => Ok(Some((file.put(key, value)?, false))),
                    None => Ok(file.remove(key).map(|version| (version, true))),
                }
            },
            by,
        )?;
        Ok(outcome.unwrap_or(0))
    }

    /// Forgets a session's scope and deletes its file.
    pub fn drop_session(&self, id: &str) {
        let scope = Scope::Session(id.to_string());
        let file = self
            .open
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&scope);
        // Wait for an operation still running on it.
        if let Some(file) = file {
            drop(file.lock().unwrap_or_else(PoisonError::into_inner));
        }
        let path = self.dir.join("session").join(format!("{id}.json"));
        match std::fs::remove_file(&path) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => {
                tracing::warn!(file = %path.display(), %error, "cannot delete session memory");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn store() -> (tempfile::TempDir, MemoryStore, Topics) {
        let dir = tempfile::tempdir().unwrap();
        let topics = Topics::new();
        let store = MemoryStore::new(dir.path().join("memory"), topics.clone());
        (dir, store, topics)
    }

    #[test]
    fn set_get_delete_list() {
        let (_dir, store, _) = store();
        let g = Scope::Global;
        assert_eq!(store.get(&g, "a").unwrap(), None);
        let v1 = store.set(&g, "notes/1", json!("x"), Some("p")).unwrap();
        let v2 = store.set(&g, "notes/2", json!({"n": 2}), None).unwrap();
        assert!(v2 > v1);
        store.set(&g, "other", json!(true), None).unwrap();
        assert_eq!(
            store.get(&g, "notes/2").unwrap().unwrap().value,
            json!({"n": 2})
        );
        assert_eq!(store.list(&g, "notes/").unwrap(), ["notes/1", "notes/2"]);
        assert!(store.delete(&g, "notes/1", None).unwrap());
        assert!(!store.delete(&g, "notes/1", None).unwrap());
        assert_eq!(store.list(&g, "").unwrap(), ["notes/2", "other"]);
    }

    #[test]
    fn scopes_are_separate() {
        let (_dir, store, _) = store();
        let p1 = Scope::Project(PathBuf::from("/repo/one"));
        let p2 = Scope::Project(PathBuf::from("/repo/two"));
        let s = Scope::Session("s1".into());
        for (scope, value) in [(&Scope::Global, 1), (&p1, 2), (&p2, 3), (&s, 4)] {
            store.set(scope, "k", json!(value), None).unwrap();
        }
        for (scope, value) in [(&Scope::Global, 1), (&p1, 2), (&p2, 3), (&s, 4)] {
            assert_eq!(store.get(scope, "k").unwrap().unwrap().value, json!(value));
        }
    }

    #[test]
    fn values_survive_a_restart() {
        let dir = tempfile::tempdir().unwrap();
        let p = Scope::Project(PathBuf::from("/repo/one"));
        {
            let store = MemoryStore::new(dir.path().to_path_buf(), Topics::new());
            store.set(&p, "k", json!("kept"), None).unwrap();
        }
        let store = MemoryStore::new(dir.path().to_path_buf(), Topics::new());
        assert_eq!(store.get(&p, "k").unwrap().unwrap().value, json!("kept"));
        // No temp file is left behind.
        let leftovers: Vec<_> = walk(dir.path())
            .into_iter()
            .filter(|p| {
                p.file_name()
                    .is_some_and(|n| n.to_string_lossy().contains(".tmp"))
            })
            .collect();
        assert!(leftovers.is_empty(), "{leftovers:?}");
    }

    #[test]
    fn compare_and_set_is_a_cas() {
        let (_dir, store, _) = store();
        let g = Scope::Global;
        let v = store
            .compare_and_set(&g, "n", 0, Some(json!(1)), None)
            .unwrap();
        assert!(matches!(
            store.compare_and_set(&g, "n", 0, Some(json!(9)), None),
            Err(MemoryError::Conflict)
        ));
        let v2 = store
            .compare_and_set(&g, "n", v, Some(json!(2)), None)
            .unwrap();
        assert!(matches!(
            store.compare_and_set(&g, "n", v, None, None),
            Err(MemoryError::Conflict)
        ));
        store.compare_and_set(&g, "n", v2, None, None).unwrap();
        assert_eq!(store.get(&g, "n").unwrap(), None);
    }

    /// Eight threads add one to the same counter 50 times each through CAS loops.
    #[test]
    fn concurrent_updates_lose_nothing() {
        let (_dir, store, _) = store();
        let store = Arc::new(store);
        let threads: Vec<_> = (0..8)
            .map(|_| {
                let store = store.clone();
                std::thread::spawn(move || {
                    for _ in 0..50 {
                        loop {
                            let current = store.get(&Scope::Global, "n").unwrap();
                            let (version, n) =
                                current.map_or((0, 0), |e| (e.version, e.value.as_u64().unwrap()));
                            if store
                                .compare_and_set(
                                    &Scope::Global,
                                    "n",
                                    version,
                                    Some(json!(n + 1)),
                                    None,
                                )
                                .is_ok()
                            {
                                break;
                            }
                        }
                    }
                })
            })
            .collect();
        for t in threads {
            t.join().unwrap();
        }
        assert_eq!(
            store.get(&Scope::Global, "n").unwrap().unwrap().value,
            json!(400)
        );
    }

    #[test]
    fn limits() {
        let (_dir, store, _) = store();
        let g = Scope::Global;
        assert!(matches!(
            store.set(&g, "", json!(1), None),
            Err(MemoryError::KeyInvalid(_))
        ));
        assert!(matches!(
            store.set(&g, &"k".repeat(KEY_BYTES + 1), json!(1), None),
            Err(MemoryError::KeyInvalid(_))
        ));
        assert!(matches!(
            store.set(&g, "a\nb", json!(1), None),
            Err(MemoryError::KeyInvalid(_))
        ));
        assert!(matches!(
            store.set(&g, "big", json!("x".repeat(VALUE_BYTES)), None),
            Err(MemoryError::ValueTooLarge(_))
        ));
        let s = Scope::Session("s".into());
        let chunk = json!("x".repeat(VALUE_BYTES - 100));
        let mut wrote = 0;
        let error = loop {
            match store.set(&s, &format!("k{wrote}"), chunk.clone(), None) {
                Ok(_) => wrote += 1,
                Err(error) => break error,
            }
        };
        assert!(
            matches!(error, MemoryError::ScopeFull(SESSION_BYTES)),
            "{error}"
        );
        assert!((14..=16).contains(&wrote), "{wrote}");
        // Replacing a value with a smaller one is always allowed.
        store.set(&s, "k0", json!(1), None).unwrap();
    }

    #[test]
    fn every_change_is_published() {
        let (_dir, store, topics) = store();
        let mut rx = topics.subscribe();
        let p = Scope::Project(PathBuf::from("/r"));
        store.set(&p, "k", json!(1), Some("plug")).unwrap();
        store.delete(&p, "k", None).unwrap();
        store.delete(&p, "k", None).unwrap(); // nothing deleted: nothing published
        let first = rx.try_recv().unwrap();
        assert_eq!(
            first,
            ServerTopic::MemoryChanged(MemoryChange {
                scope: MemoryScope::Project,
                project: Some(PathBuf::from("/r")),
                session: None,
                key: "k".into(),
                deleted: false,
                by: Some("plug".into()),
            })
        );
        let ServerTopic::MemoryChanged(second) = rx.try_recv().unwrap() else {
            panic!("not a memory change")
        };
        assert!(second.deleted);
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn a_corrupt_file_is_set_aside() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("global.json"), "not json").unwrap();
        let store = MemoryStore::new(dir.path().to_path_buf(), Topics::new());
        assert_eq!(store.get(&Scope::Global, "k").unwrap(), None);
        let names: Vec<String> = std::fs::read_dir(dir.path())
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert!(
            names.iter().any(|n| n.starts_with("global.json.corrupt-")),
            "{names:?}"
        );
    }

    #[test]
    fn dropping_a_session_scope_deletes_its_file() {
        let (dir, store, _) = store();
        let s = Scope::Session("s1".into());
        store.set(&s, "k", json!(1), None).unwrap();
        store.drop_session("s1");
        assert_eq!(store.get(&s, "k").unwrap(), None);
        assert!(
            !dir.path()
                .join("memory")
                .join("session")
                .join("s1.json")
                .exists()
        );
    }

    #[test]
    fn project_files_hold_their_root() {
        let (dir, store, _) = store();
        store
            .set(
                &Scope::Project(PathBuf::from("/repo/one")),
                "k",
                json!(1),
                None,
            )
            .unwrap();
        let files: Vec<_> = std::fs::read_dir(dir.path().join("memory").join("project"))
            .unwrap()
            .map(|e| e.unwrap().path())
            .collect();
        assert_eq!(files.len(), 1);
        let text = std::fs::read_to_string(&files[0]).unwrap();
        let value: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(
            value["root"],
            PathBuf::from("/repo/one").display().to_string()
        );
    }

    fn walk(dir: &Path) -> Vec<PathBuf> {
        let mut out = Vec::new();
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                out.extend(walk(&path));
            } else {
                out.push(path);
            }
        }
        out
    }
}
