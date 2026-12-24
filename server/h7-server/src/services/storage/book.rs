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
    /// The plugin's quota when last written, so a chat that moves or
    /// forks while the plugin is closed keeps to it.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub quota: u64,
    pub stores: BTreeMap<String, StoreData>,
}

/// One store: target, then key, then the value. A global store has the
/// one target `""`; a record has the one key `""` per target.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct StoreData {
    /// The v1 data was taken in (the version 0 migration).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub imported: bool,
    /// The store's scope is `thread`, and it says `inherit = true`, as
    /// declared when last written: a closed plugin's thread stores still
    /// follow their chats.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub thread: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub inherit: bool,
    #[serde(default)]
    pub targets: BTreeMap<String, BTreeMap<String, Entry>>,
}

#[allow(clippy::trivially_copy_pass_by_ref)]
fn is_zero(n: &u64) -> bool {
    *n == 0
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
    /// A closed plugin's book, kept only until its changes are written.
    pub closed: bool,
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
            closed: false,
        };
        book.recount();
        book
    }

    /// A closed plugin's book, to change its file while it is not open.
    /// Its stores are known only by what the file says of them.
    pub fn closed(file: File) -> Self {
        let quota = if file.quota == 0 {
            u64::MAX
        } else {
            file.quota
        };
        Self {
            closed: true,
            ..Self::new(quota, BTreeMap::new(), file)
        }
    }

    /// Writes the declarations the file keeps (the quota, each store's
    /// `thread` and `inherit`) into it. True when that changed the file
    /// of a plugin that has data.
    pub fn stamp(&mut self) -> bool {
        if self.stores.is_empty() {
            return false;
        }
        let mut changed = self.file.quota != self.quota;
        self.file.quota = self.quota;
        for (name, data) in &mut self.file.stores {
            let Some(decl) = self.stores.get(name) else {
                continue;
            };
            let (thread, inherit) = (decl.scope == "thread", decl.inherit);
            changed |= data.thread != thread || data.inherit != inherit;
            data.thread = thread;
            data.inherit = inherit;
        }
        changed && !self.file.stores.is_empty()
    }

    /// The thread stores, with whether each says `inherit = true`: from
    /// the declarations, or for a closed plugin from the file.
    fn thread_stores(&self) -> Vec<(String, bool)> {
        (self.file.stores.iter())
            .filter_map(|(name, data)| match self.stores.get(name) {
                Some(decl) => (decl.scope == "thread").then_some((name.clone(), decl.inherit)),
                None if self.stores.is_empty() => {
                    data.thread.then_some((name.clone(), data.inherit))
                }
                None => None,
            })
            .collect()
    }

    /// Chat `from` is now `to`: its thread stores move. A key `to` has
    /// already keeps its value there. True when anything moved.
    pub fn move_chat(&mut self, from: &str, to: &str) -> bool {
        let mut moved = false;
        for (name, _) in self.thread_stores() {
            let Some(data) = self.file.stores.get_mut(&name) else {
                continue;
            };
            if let Some(keys) = data.targets.remove(from) {
                let there = data.targets.entry(to.to_string()).or_default();
                for (key, entry) in keys {
                    there.entry(key).or_insert(entry);
                }
                moved = true;
            }
        }
        if moved {
            // The ids may differ in length, and dropped keys no longer
            // count.
            self.recount();
            self.changes += 1;
        }
        moved
    }

    /// Chat `to` was forked from `from`: thread stores that say
    /// `inherit = true` copy `from`'s values. Returns the stores whose
    /// copy did not all fit the quota.
    pub fn fork_chat(&mut self, from: &str, to: &str) -> Vec<String> {
        let mut cut = Vec::new();
        for (store, inherit) in self.thread_stores() {
            if !inherit {
                continue;
            }
            let keys: Vec<(String, Entry)> = (self.file.stores.get(&store))
                .and_then(|d| d.targets.get(from))
                .map(|k| k.iter().map(|(k, e)| (k.clone(), e.clone())).collect())
                .unwrap_or_default();
            for (key, entry) in keys {
                if !self.put(&store, to, &key, Some(entry)) {
                    cut.push(store);
                    break;
                }
            }
        }
        cut
    }

    /// Counts `bytes` again from the data, after a change that moved
    /// entries rather than set them. A store the plugin no longer
    /// declares does not count: its data stays in the file, but the
    /// plugin cannot remove it. A closed plugin's book, which knows no
    /// declarations, counts every store.
    pub fn recount(&mut self) {
        let stores = &self.stores;
        self.bytes = (self.file.stores.iter())
            .filter(|(store, _)| stores.is_empty() || stores.contains_key(*store))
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
    pub fn due(&mut self) -> Option<(u64, io::Result<Vec<u8>>)> {
        if self.unreadable.is_some() || self.changes == self.saved {
            return None;
        }
        self.stamp();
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

    /// The plugins that have a file.
    fn plugins(&self) -> io::Result<Vec<String>>;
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

    fn plugins(&self) -> io::Result<Vec<String>> {
        let dirs = match fs::read_dir(&self.root) {
            Ok(dirs) => dirs,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(e),
        };
        let mut plugins = Vec::new();
        for dir in dirs {
            let dir = dir?;
            if dir.path().join("storage.json").is_file()
                && let Some(name) = dir.file_name().to_str()
            {
                plugins.push(name.to_string());
            }
        }
        Ok(plugins)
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

/// The v1 data a 0.4 home kept, read where v1 left it (spec 20.1): a
/// plugin's `h7.store` keys in `<home>/plugin-data/<plugin>/store.json`,
/// and its per-chat meta under `plugins.<plugin>` in `chats.json`. Neither
/// file is changed: a store takes its v1 data in once, and marks it so.
pub struct HomeV1 {
    home: PathBuf,
}

impl HomeV1 {
    pub fn new(home: &std::path::Path) -> Self {
        Self {
            home: home.to_path_buf(),
        }
    }
}

/// v1's `store.json`.
#[derive(Deserialize)]
struct V1Store {
    version: u32,
    data: Map<String, Json>,
}

impl V1Data for HomeV1 {
    fn store(&self, plugin: &str) -> Map<String, Json> {
        let path = self
            .home
            .join("plugin-data")
            .join(plugin)
            .join("store.json");
        let read = fs::read(&path)
            .map_err(|e| e.to_string())
            .and_then(|bytes| serde_json::from_slice::<V1Store>(&bytes).map_err(|e| e.to_string()));
        match read {
            Ok(file) if file.version == 0 => file.data,
            Ok(file) => {
                crate::log::write(format!(
                    "{}: store version {} is not v1's; nothing taken in",
                    path.display(),
                    file.version
                ));
                Map::new()
            }
            Err(_) if !path.exists() => Map::new(),
            Err(e) => {
                crate::log::write(format!(
                    "{} cannot be read ({e}); nothing taken in",
                    path.display()
                ));
                Map::new()
            }
        }
    }

    fn chat_meta(&self, plugin: &str) -> BTreeMap<String, Map<String, Json>> {
        (h7_core::load_extras(&self.home).iter())
            .map(|(chat, extras)| (chat.clone(), h7_core::plugin_meta(extras, plugin)))
            .filter(|(_, meta)| !meta.is_empty())
            .collect()
    }
}
