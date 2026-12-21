//! A plugin's stores as data: what is kept, its size against the quota,
//! and where it is written.
//!
//! One file per plugin, `<home>/plugin-data/<plugin>/storage.json`,
//! beside v1's `store.json` (which the version 0 migration reads, and
//! which `h7 plugin remove --purge` removes with it). Every value keeps
//! the store version it was written at, so a migration runs per value.

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value as Json};

use crate::services::api::Store;

/// The file's `format`.
pub const FORMAT: u32 = 2;

/// On disk.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct File {
    pub format: u32,
    pub stores: BTreeMap<String, StoreData>,
}

/// One store: target, then key, then the value. A global store has the
/// one target `""`; a record has the one key `""` per target.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct StoreData {
    /// The v1 data was taken in (the version 0 migration).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub imported: bool,
    #[serde(default)]
    pub targets: BTreeMap<String, BTreeMap<String, Entry>>,
}

/// A value and the store version it was written at.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Entry {
    pub v: u32,
    pub d: Json,
}

/// What an entry counts against the quota: its names and its JSON.
pub fn cost(store: &str, target: &str, key: &str, entry: &Entry) -> u64 {
    let json = serde_json::to_vec(entry).map_or(0, |b| b.len());
    (store.len() + target.len() + key.len() + json) as u64
}

/// One plugin's stores in memory.
pub struct Book {
    pub quota: u64,
    pub stores: BTreeMap<String, Store>,
    pub file: File,
    pub bytes: u64,
    /// Changes made, and the count when the file was last written.
    pub changes: u64,
    pub saved: u64,
    /// Stores turned off, with why.
    pub off: BTreeMap<String, String>,
    /// The file could not be read: nothing is used or written.
    pub unreadable: Option<String>,
}

impl Book {
    pub fn new(quota: u64, stores: BTreeMap<String, Store>, file: File) -> Self {
        let mut book = Self {
            quota,
            stores,
            file,
            bytes: 0,
            changes: 0,
            saved: 0,
            off: BTreeMap::new(),
            unreadable: None,
        };
        book.recount();
        book
    }

    /// Counts `bytes` again from the data, after a change that moved
    /// entries rather than set them.
    pub fn recount(&mut self) {
        self.bytes = (self.file.stores.iter())
            .flat_map(|(store, data)| {
                (data.targets.iter()).flat_map(move |(target, keys)| {
                    keys.iter()
                        .map(move |(key, entry)| cost(store, target, key, entry))
                })
            })
            .sum();
    }

    pub fn entry(&self, store: &str, target: &str, key: &str) -> Option<&Entry> {
        self.file.stores.get(store)?.targets.get(target)?.get(key)
    }

    /// Sets or removes a value. False, and nothing changed, when a set
    /// would go over the quota (a book over it may still shrink).
    pub fn put(&mut self, store: &str, target: &str, key: &str, entry: Option<Entry>) -> bool {
        let old = self
            .entry(store, target, key)
            .map(|e| cost(store, target, key, e));
        let new = entry.as_ref().map(|e| cost(store, target, key, e));
        let bytes = self.bytes.saturating_sub(old.unwrap_or(0)) + new.unwrap_or(0);
        if bytes > self.quota && bytes > self.bytes {
            return false;
        }
        let data = self.file.stores.entry(store.to_string()).or_default();
        match entry {
            Some(entry) => {
                let keys = data.targets.entry(target.to_string()).or_default();
                keys.insert(key.to_string(), entry);
            }
            None => {
                if old.is_none() {
                    return true;
                }
                if let Some(keys) = data.targets.get_mut(target) {
                    keys.remove(key);
                    if keys.is_empty() {
                        data.targets.remove(target);
                    }
                }
            }
        }
        self.bytes = bytes;
        self.changes += 1;
        true
    }

    /// Sets a value whatever the quota: data taken in or migrated is
    /// never lost to it.
    pub fn force(&mut self, store: &str, target: &str, key: &str, entry: Entry) {
        let old = self
            .entry(store, target, key)
            .map(|e| cost(store, target, key, e));
        let new = cost(store, target, key, &entry);
        let data = self.file.stores.entry(store.to_string()).or_default();
        let keys = data.targets.entry(target.to_string()).or_default();
        keys.insert(key.to_string(), entry);
        self.bytes = self.bytes.saturating_sub(old.unwrap_or(0)) + new;
        self.changes += 1;
    }

    /// The bytes to write, if there are changes since the last write.
    pub fn due(&self) -> Option<(u64, io::Result<Vec<u8>>)> {
        if self.unreadable.is_some() || self.changes == self.saved {
            return None;
        }
        Some((
            self.changes,
            serde_json::to_vec(&self.file).map_err(io::Error::from),
        ))
    }
}

/// Where each plugin's file is read and written.
pub trait Persist: Send + Sync {
    /// `None` when there is no file yet.
    fn load(&self, plugin: &str) -> io::Result<Option<Vec<u8>>>;

    /// Writes the whole file. A failure (a full disk above all) must
    /// leave the old file as it was.
    fn save(&self, plugin: &str, bytes: &[u8]) -> io::Result<()>;
}

/// The real files, below `<home>/plugin-data`.
pub struct DiskPersist {
    root: PathBuf,
}

impl DiskPersist {
    pub fn new(home: &std::path::Path) -> Self {
        Self {
            root: home.join("plugin-data"),
        }
    }

    fn path(&self, plugin: &str) -> PathBuf {
        self.root.join(plugin).join("storage.json")
    }
}

impl Persist for DiskPersist {
    fn load(&self, plugin: &str) -> io::Result<Option<Vec<u8>>> {
        match fs::read(self.path(plugin)) {
            Ok(bytes) => Ok(Some(bytes)),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e),
        }
    }

    fn save(&self, plugin: &str, bytes: &[u8]) -> io::Result<()> {
        let path = self.path(plugin);
        if let Some(dir) = path.parent() {
            let made = fs::create_dir_all(dir);
            if made.is_err() {
                h7_core::atomic::note(dir, &made);
            }
            made?;
        }
        h7_core::atomic::write(&path, bytes)
    }
}

/// A plugin's v1 data, which a `Storage:Migrate(store, 0, fn)` takes in.
pub trait V1Data: Send + Sync {
    /// Its `h7.store` keys.
    fn store(&self, plugin: &str) -> Map<String, Json>;

    /// Its per-chat meta (`Session:meta`), by chat id.
    fn chat_meta(&self, plugin: &str) -> BTreeMap<String, Map<String, Json>>;
}

/// No v1 data.
pub struct NoV1;

impl V1Data for NoV1 {
    fn store(&self, _plugin: &str) -> Map<String, Json> {
        Map::new()
    }

    fn chat_meta(&self, _plugin: &str) -> BTreeMap<String, Map<String, Json>> {
        BTreeMap::new()
    }
}
