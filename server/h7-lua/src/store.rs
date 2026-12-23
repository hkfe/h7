//! Each plugin's key/value data. The runtimes share a book, never Lua
//! values. The server's one writer takes a snapshot when a write is due,
//! leaving the book unlocked while it encodes and writes the file.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock, TryLockError};
use std::time::{Duration, Instant};

use mlua::{Lua, Table, Value};
use serde::{Deserialize, Serialize};
use serde_json::Value as Json;

use crate::error::{self, Code, H7Error};
use crate::task::{self, FutureState, LuaFuture};
use crate::{Origin, PluginId, Registry, json};

/// Bytes of compact JSON in `data`, until a manifest sets `[storage] quota`.
const DEFAULT_QUOTA: usize = 1024 * 1024;
/// serde_json rejects the 128th nested container. The file and its
/// `data` object already occupy two levels when the store is read back.
const VALUE_DEPTH: usize = 125;

/// Count the encoded bytes without allocating a second copy, especially
/// for a value too big to store.
fn size(value: &impl Serialize) -> io::Result<usize> {
    struct Count(usize);
    impl io::Write for Count {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.0 += bytes.len();
            Ok(bytes.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    let mut count = Count(0);
    serde_json::to_writer(&mut count, value)?;
    Ok(count.0)
}

/// On disk, including the version reserved for migrations.
#[derive(Clone, Default, Deserialize, Serialize)]
struct File {
    version: u32,
    data: BTreeMap<String, Json>,
}

/// One result per snapshot. Flushes that joined it keep its answer even
/// if another write finishes before the runtime next runs.
type Completion = Arc<OnceLock<Result<(), String>>>;

const PURGED: &str = "the plugin's data was purged";

/// The last purge that this data postdates. An old, empty marker is
/// still a purge, distinct from a store that has never been purged.
type Generation = Option<Vec<u8>>;

/// Bind the plugin's code, including callbacks, to the generation it
/// loaded in. Never let a callback adopt the id of a later install.
#[derive(Default)]
pub(crate) struct Generations(BTreeMap<PluginId, Generation>);

impl Generations {
    fn get(&self, id: &PluginId) -> Option<&[u8]> {
        self.0.get(id).and_then(Option::as_deref)
    }
}

/// Changes since the writer last took a snapshot.
struct Dirty {
    first: Instant,
    last: Instant,
    flush: bool,
    done: Completion,
}

struct Snapshot {
    dir: PathBuf,
    stage: WriteStage,
    done: Completion,
    generation: Generation,
}

enum WriteStage {
    Save(Arc<File>),
    CheckPurge(io::Result<StoreWrite>),
}

/// A plugin's latest data. It may change while a write is under way.
struct Store {
    file: Arc<File>,
    bytes: usize,
    quota: usize,
    dirty: Option<Dirty>,
    writing: Option<(Generation, Completion)>,
    generation: Generation,
    /// The last write failed. Retry on a change, flush or drain, so a
    /// persistent error cannot fill the server log every half second.
    retry: bool,
    /// The last write failed while the store was short of room: retried
    /// on its own then too, as freeing room changes nothing H7 sees.
    retry_at: Option<Instant>,
    /// A write failed for lack of room and none got through since: a
    /// later failure of another kind (a file held open for a moment) is
    /// retried on its own too.
    short_of_room: bool,
    /// Each store gets one retry during shutdown, even if others stall.
    retried_on_drain: bool,
}

impl Store {
    fn empty() -> Self {
        Self {
            file: Arc::default(),
            bytes: 2, // {}
            quota: DEFAULT_QUOTA,
            dirty: None,
            writing: None,
            generation: None,
            retry: false,
            retry_at: None,
            short_of_room: false,
            retried_on_drain: false,
        }
    }

    /// A missing file starts empty. Leave an unreadable file alone.
    fn load(path: &Path) -> io::Result<Self> {
        let file = match fs::read(path) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Self::empty()),
            Err(e) => return Err(e),
            Ok(bytes) => serde_json::from_slice::<File>(&bytes)?,
        };
        if file.version != 0 {
            return Err(io::Error::other("unsupported store version"));
        }
        Ok(Self {
            bytes: size(&file.data)?,
            file: Arc::new(file),
            ..Self::empty()
        })
    }

    /// Only changes made since this exact purge survive. The writer
    /// still owns its in-flight completion and will check its own id.
    fn observe(&mut self, id: Vec<u8>) {
        if self.generation.as_ref() == Some(&id) {
            return;
        }
        if let Some(dirty) = self.dirty.take() {
            let _ = dirty.done.set(Err(PURGED.into()));
        }
        *self = Self {
            writing: self.writing.take(),
            generation: Some(id),
            ..Self::empty()
        };
    }

    /// Set or delete a key. Count only the part of the encoding that
    /// changes. A replacement keeps its key, colon and any comma.
    fn edit(&mut self, key: String, value: Option<(usize, Json)>) -> io::Result<bool> {
        let data = &self.file.data;
        let mut bytes = self.bytes;
        match (data.get(&key), &value) {
            (None, None) => return Ok(true),
            (Some(old), Some((len, _))) => {
                bytes -= size(old)?;
                bytes += len;
            }
            (None, Some((len, _))) => {
                bytes += size(&key)? + 1 + len;
                bytes += usize::from(!data.is_empty());
            }
            (Some(old), None) => {
                bytes -= size(&key)? + 1 + size(old)?;
                bytes -= usize::from(data.len() > 1);
            }
        }
        // A store loaded over quota can still be reduced in steps.
        if bytes > self.quota && bytes > self.bytes {
            return Ok(false);
        }
        let data = &mut Arc::make_mut(&mut self.file).data;
        if let Some((_, value)) = value {
            data.insert(key, value);
        } else {
            data.remove(&key);
        }
        self.bytes = bytes;
        self.changed();
        Ok(true)
    }

    /// Keep the first change's deadline even if changes never stop.
    fn changed(&mut self) {
        self.retry = false;
        self.retry_at = None;
        let now = Instant::now();
        self.dirty
            .get_or_insert_with(|| Dirty {
                first: now,
                last: now,
                flush: false,
                done: Completion::default(),
            })
            .last = now;
    }

    /// Ask for an immediate write, or join the one already under way.
    fn flush(&mut self, generation: Option<&[u8]>) -> io::Result<Option<Completion>> {
        let writing = self
            .writing
            .as_ref()
            .filter(|(id, _)| id.as_deref() == generation)
            .map(|(_, done)| Arc::clone(done));
        if self.generation.as_deref() != generation {
            // A flush joining its old snapshot waits for deletion too.
            return writing.map(Some).ok_or_else(|| io::Error::other(PURGED));
        }
        if self.retry {
            self.changed();
        }
        if let Some(dirty) = &mut self.dirty {
            dirty.flush = true;
            Ok(Some(Arc::clone(&dirty.done)))
        } else {
            Ok(writing)
        }
    }
}

#[derive(Default, PartialEq)]
enum WriterState {
    #[default]
    Running,
    Draining,
    Stopped,
}

/// All the stores, keyed by their directories under `plugin-data`.
#[derive(Default)]
struct Book {
    stores: BTreeMap<PathBuf, Store>,
    /// Each store serializes its own loads and purges. Never wait for
    /// one of these locks or do filesystem work with the book locked.
    /// Count renames under the lock to distinguish successive empty markers.
    opening: BTreeMap<PathBuf, Arc<Mutex<u64>>>,
    /// Still in flight, waiting for this store's opening lock.
    deferred: BTreeMap<PathBuf, (Instant, Snapshot)>,
    writer: WriterState,
}

impl Book {
    /// Queue retries behind existing changes without waiting for deferred
    /// snapshots to finish. A deferred write can itself fail later.
    fn retry_failed(&mut self) {
        for store in self.stores.values_mut() {
            if store.retry && !store.retried_on_drain {
                store.retried_on_drain = true;
                store.changed();
            }
        }
    }

    /// Queue stores whose write failed for lack of room and whose
    /// [`FULL_RETRY`] is up; how long until the next one is, if any.
    fn retry_full(&mut self, now: Instant) -> Option<Duration> {
        let mut next = None::<Duration>;
        for store in self.stores.values_mut() {
            let Some(at) = store.retry_at.filter(|_| store.retry) else {
                continue;
            };
            if at <= now {
                store.changed();
            } else {
                let wait = at - now;
                next = Some(next.map_or(wait, |n| n.min(wait)));
            }
        }
        next
    }

    /// The next store and how long to wait for it. Keep overdue
    /// stores in deadline order, even when several are ready at once.
    fn next_write(
        &self,
        now: Instant,
        delay: Duration,
        max_age: Duration,
    ) -> Option<(&Path, Duration)> {
        if self.writer == WriterState::Stopped {
            return None;
        }
        self.stores
            .iter()
            .filter_map(|(dir, store)| {
                if let Some((due, _)) = self.deferred.get(dir) {
                    return Some((dir.as_path(), *due));
                }
                let dirty = store.dirty.as_ref()?;
                let due = if self.writer != WriterState::Running || dirty.flush {
                    dirty.first
                } else {
                    (dirty.last + delay).min(dirty.first + max_age)
                };
                Some((dir.as_path(), due))
            })
            .min_by_key(|(_, due)| *due)
            .map(|(dir, due)| (dir, due.saturating_duration_since(now)))
    }
}

/// The state shared by runtimes and their writer.
#[derive(Default)]
struct Shared {
    root: Option<PathBuf>,
    book: Mutex<Book>,
    wake: Condvar,
}

/// Plugin stores for one home. Clones share changes immediately. The
/// default book lives only in memory and needs no writer.
#[derive(Clone, Default)]
pub struct StoreBook(Arc<Shared>);

/// What the server did with a snapshot.
pub enum StoreWrite {
    /// The file is on disk.
    Written,
    /// A marker took precedence over writing this snapshot.
    Purged,
}

/// A stable hash of a folder key or plugin name (FNV-1a, 128 bits).
/// These directory names must stay the same across Rust versions.
fn stable_hash(key: &str) -> String {
    let mut hash = 0x6c62272e07bb014262b821756295c58d_u128;
    for byte in key.bytes() {
        hash ^= u128::from(byte);
        hash = hash.wrapping_mul(0x0000000001000000000000000000013b);
    }
    format!("{hash:032x}")
}

/// A leading `~` keeps escaped names separate from ordinary ones.
/// Keep in step with `directory_name` in tools/h7pkg/core.py.
fn directory_name(name: &str) -> String {
    let reserved = matches!(name, "con" | "prn" | "aux" | "nul")
        || matches!(
            name.as_bytes(),
            [b'c', b'o', b'm', b'1'..=b'9'] | [b'l', b'p', b't', b'1'..=b'9']
        );
    if !reserved
        && (1..=64).contains(&name.len())
        && !name.starts_with(['-', '_'])
        && name
            .bytes()
            .all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_'))
    {
        return name.to_owned();
    }
    // At 128 bytes the escape no longer fits a 255-byte component.
    // 'h' is not a hex digit, so no shorter escape can match.
    if name.len() > 127 {
        return format!("~h{}", stable_hash(name));
    }
    let hex: String = name.bytes().map(|b| format!("{b:02x}")).collect();
    format!("~{hex}")
}

/// A plugin's own folder under `root` (`<home>/plugin-data`): the user's
/// plugins by name, builtins under `@builtin`, a project folder's under
/// `@folders/<hash of the folder>`, so none can reach another's.
pub fn data_dir(root: &Path, id: &PluginId) -> PathBuf {
    let mut dir = root.to_path_buf();
    match &id.origin {
        // A dev plugin keeps the data of the plugin it stands in for.
        Origin::Home | Origin::Dev(_) => {}
        Origin::Builtin => dir.push("@builtin"),
        Origin::Folder(folder) => {
            dir.push("@folders");
            dir.push(stable_hash(&folder.to_string_lossy()));
        }
    }
    dir.push(directory_name(&id.name));
    dir
}

const PURGING: &str = ".purging-";

fn marker(dir: &Path, renames: u64) -> io::Result<Generation> {
    match fs::read(dir.join(".purge")) {
        // Keep the first empty id. Subsequent ones get the number of
        // preceding renames, distinct from h7pkg's 32 ASCII hex digits.
        Ok(id) if id.is_empty() && renames != 0 => Ok(Some(renames.to_le_bytes().to_vec())),
        Ok(id) => Ok(Some(id)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

/// A reserved sibling, even if the store's name already fills a component.
/// Keep in step with `_data_folders` in tools/h7pkg/core.py.
fn purging(dir: &Path) -> PathBuf {
    let name = dir.file_name().unwrap_or_default().to_string_lossy();
    dir.with_file_name(format!("{PURGING}{}", stable_hash(&name)))
}

/// `result`, of a purge of the store in `dir`, noted as any write's: a
/// full disk shows, and the room after it.
fn noted<T>(dir: &Path, result: io::Result<T>) -> io::Result<T> {
    h7_core::atomic::note(dir, &result);
    result
}

/// Persist the rename before deleting anything, even when resuming an
/// interrupted purge whose directory sync may not have succeeded.
fn remove_retired(retired: &Path) -> io::Result<()> {
    if !retired.symlink_metadata()?.is_dir() {
        return Err(io::Error::other("expected a retired store directory"));
    }
    #[cfg(unix)]
    if let Some(parent) = retired.parent() {
        fs::File::open(parent)?.sync_all()?;
    }
    fs::remove_dir_all(retired)
}

/// An uninstalled home plugin may never open its store again. Only
/// sweep the reserved names, never a link or a live plugin's directory.
fn finish_purges(root: &Path) {
    if !root.symlink_metadata().is_ok_and(|m| m.is_dir()) {
        return;
    }
    let Ok(entries) = fs::read_dir(root) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        if let Some(hash) = name.to_string_lossy().strip_prefix(PURGING)
            && hash.len() == 32
            && hash.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
        {
            // Opening the store or retrying --purge retries a failed delete.
            let _ = remove_retired(&entry.path());
        }
    }
}

impl StoreBook {
    /// Stores below `home/plugin-data`, read on first use. The server
    /// runs [`Self::write_next`] on its writer thread.
    pub fn new(home: impl AsRef<Path>) -> Self {
        let root = home.as_ref().join("plugin-data");
        finish_purges(&root);
        Self(Arc::new(Shared {
            root: Some(root),
            ..Shared::default()
        }))
    }

    /// The upper bound for syncing newly created directories.
    pub fn home(&self) -> Option<&Path> {
        self.0.root.as_deref()?.parent()
    }

    /// The shared state, including the writer's stop request.
    fn book(&self) -> MutexGuard<'_, Book> {
        self.0.book.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn opening(&self, dir: &Path) -> Arc<Mutex<u64>> {
        Arc::clone(self.book().opening.entry(dir.to_owned()).or_default())
    }

    /// On a read error keep the last known generation. Every operation
    /// retries the marker in `with` before allowing access to the store.
    fn generation(&self, id: &PluginId) -> Generation {
        let dir = self.directory(id);
        let opening = self.opening(&dir);
        let renames = opening.lock().unwrap_or_else(|e| e.into_inner());
        let pending = marker(&dir, *renames);
        if let Ok(Some(id)) = pending {
            return Some(id);
        }
        let cached = self.book().stores.get(&dir)?.generation.clone();
        if pending.is_err() {
            return cached;
        }
        // The rename may have succeeded before we could read the winning id.
        marker(&purging(&dir), renames.saturating_sub(1))
            .ok()
            .flatten()
            .or(cached)
    }

    /// Capture the marker before reading the plugin's code, even when
    /// its first store access will be from a timer much later.
    pub(super) fn generations(&self, found: &[crate::Found]) -> Generations {
        let mut ids = Generations::default();
        if self.0.root.is_some() {
            for file in found.iter().filter(|f| f.entry) {
                let id = PluginId {
                    name: file.name.clone(),
                    origin: file.origin.clone(),
                };
                let generation = self.generation(&id);
                ids.0.insert(id, generation);
            }
        }
        ids
    }

    fn directory(&self, id: &PluginId) -> PathBuf {
        data_dir(self.0.root.as_deref().unwrap_or(Path::new("")), id)
    }

    /// With this directory's opening lock held, invalidate the cache
    /// before touching the files. A runtime must leave the marker for
    /// an in-flight writer, which may still be installing the old file.
    fn check_purge(&self, dir: &Path, writer: bool, renames: &mut u64) -> io::Result<()> {
        if self.0.root.is_none() {
            return Ok(());
        }
        let pending = marker(dir, *renames)?;
        let marked = pending.is_some();
        if let Some(id) = pending {
            let mut book = self.book();
            let store = book
                .stores
                .entry(dir.to_owned())
                .or_insert_with(Store::empty);
            store.observe(id);
            if !writer && store.writing.is_some() {
                return Ok(());
            }
        }

        let retired = purging(dir);
        if marked {
            if retired.try_exists()? {
                noted(dir, remove_retired(&retired))?;
            }
            noted(dir, fs::rename(dir, &retired))?;
            *renames += 1;
        } else if !retired.try_exists()? {
            return Ok(());
        }
        // h7pkg can replace the marker between our read and rename.
        // Check the id we actually moved, even on retry if this read
        // failed. An interrupted deletion may have removed it already.
        if let Some(id) = marker(&retired, renames.saturating_sub(1))?
            && let Some(store) = self.book().stores.get_mut(dir)
        {
            store.observe(id);
        }
        noted(dir, remove_retired(&retired))
    }

    fn with<T>(
        &self,
        id: &PluginId,
        f: impl FnOnce(&mut Store, bool) -> io::Result<T>,
    ) -> io::Result<T> {
        let dir = self.directory(id);
        let opening = self.opening(&dir);
        let mut renames = opening.lock().unwrap_or_else(|e| e.into_inner());
        if let Err(e) = self.check_purge(&dir, false, &mut renames) {
            self.purge_failed(&dir, &e);
            return Err(e);
        }
        let mut book = self.book();
        let draining = book.writer != WriterState::Running;
        if let Some(store) = book.stores.get_mut(&dir) {
            return f(store, draining);
        }
        drop(book);
        let loaded = if self.0.root.is_some() {
            Store::load(&dir.join("store.json"))?
        } else {
            Store::empty()
        };
        let mut book = self.book();
        let draining = book.writer != WriterState::Running;
        f(book.stores.entry(dir).or_insert(loaded), draining)
    }

    /// Keep a failed purge visible to flush and shutdown, including a
    /// failure after the marker moved to the retired directory. One that
    /// found the disk full is tried again on its own, as a write is.
    fn purge_failed(&self, dir: &Path, error: &io::Error) {
        let mut book = self.book();
        let Some(store) = book.stores.get_mut(dir) else {
            return;
        };
        if store.dirty.is_some() || store.writing.is_some() {
            return;
        }
        store.retry = true;
        if h7_core::atomic::is_disk_full(error) {
            store.short_of_room = true;
        }
        if store.short_of_room {
            store.retry_at = Some(Instant::now() + FULL_RETRY);
            drop(book);
            self.0.wake.notify_one();
        }
    }

    /// Measure the new value outside the lock. Only the first change can
    /// bring the next write forward, so only that change wakes the writer.
    fn edit(
        &self,
        id: &PluginId,
        generation: Option<&[u8]>,
        key: String,
        value: Option<Json>,
    ) -> io::Result<bool> {
        let value = match value {
            Some(v) => Some((size(&v)?, v)),
            None => None,
        };
        self.with(id, |store, draining| {
            if draining {
                return Err(io::Error::other("the store writer is stopping"));
            }
            if store.generation.as_deref() != generation {
                return Err(io::Error::other(PURGED));
            }
            let clean = store.dirty.is_none();
            let fits = store.edit(key, value)?;
            if self.0.root.is_none() {
                store.dirty = None;
            } else if clean && store.dirty.is_some() {
                self.0.wake.notify_one();
            }
            Ok(fits)
        })
    }

    /// Bring a pending write forward and return its completion.
    fn flush(&self, id: &PluginId, generation: Option<&[u8]>) -> io::Result<Option<Completion>> {
        self.with(id, |store, draining| {
            if draining && store.retry {
                return Err(io::Error::other(
                    "the store could not be written before shutdown",
                ));
            }
            let pending = store.flush(generation)?;
            if store.dirty.is_some() {
                self.0.wake.notify_one();
            }
            Ok(pending)
        })
    }

    /// Wake the writer to write all remaining changes and stop.
    pub fn begin_drain(&self) {
        let mut book = self.book();
        if book.writer != WriterState::Running {
            return;
        }
        book.writer = WriterState::Draining;
        self.0.wake.notify_one();
    }

    /// Report failed, queued and in-flight writes. If the server timed
    /// out, the writer must take no further snapshots when it unblocks.
    pub fn finish_drain(&self) -> Vec<PathBuf> {
        let mut book = self.book();
        book.writer = WriterState::Stopped;
        book.stores
            .iter()
            .filter(|(_, s)| s.retry || s.dirty.is_some() || s.writing.is_some())
            .map(|(dir, _)| dir.clone())
            .collect()
    }

    /// Wait for the next due store. A flush or drain bypasses both deadlines.
    fn snapshot(&self, delay: Duration, max_age: Duration) -> Option<Snapshot> {
        self.0.root.as_ref()?;
        let mut book = self.book();
        loop {
            if book.writer == WriterState::Draining {
                book.retry_failed();
            }
            // A drain retries each failed store once, no more.
            let full = (book.writer == WriterState::Running)
                .then(|| book.retry_full(Instant::now()))
                .flatten();
            let Some((dir, wait)) = book.next_write(Instant::now(), delay, max_age) else {
                if book.writer != WriterState::Running {
                    return None;
                }
                book = match full {
                    Some(wait) => {
                        (self.0.wake.wait_timeout(book, wait))
                            .unwrap_or_else(|e| e.into_inner())
                            .0
                    }
                    None => self.0.wake.wait(book).unwrap_or_else(|e| e.into_inner()),
                };
                continue;
            };
            let wait = full.map_or(wait, |full| wait.min(full));
            if wait.is_zero() {
                let dir = dir.to_owned();
                if let Some((_, snapshot)) = book.deferred.remove(&dir) {
                    return Some(snapshot);
                }
                let store = book.stores.get_mut(&dir)?;
                let dirty = store.dirty.take()?;
                store.writing = Some((store.generation.clone(), Arc::clone(&dirty.done)));
                return Some(Snapshot {
                    dir,
                    stage: WriteStage::Save(Arc::clone(&store.file)),
                    done: dirty.done,
                    generation: store.generation.clone(),
                });
            }
            book = self
                .0
                .wake
                .wait_timeout(book, wait)
                .unwrap_or_else(|e| e.into_inner())
                .0;
        }
    }

    /// Writes one due snapshot. False when the book has drained.
    pub fn write_next(
        &self,
        delay: Duration,
        max_age: Duration,
        write: impl FnOnce(&Path, &[u8]) -> io::Result<StoreWrite>,
    ) -> bool {
        self.write_next_reporting(delay, max_age, write, |_, _| {})
    }

    /// The server's single writer reports both save and purge failures,
    /// even for a background write with no flush waiting for its answer:
    /// the error, and a line saying what failed.
    pub fn write_next_reporting(
        &self,
        delay: Duration,
        max_age: Duration,
        write: impl FnOnce(&Path, &[u8]) -> io::Result<StoreWrite>,
        report: impl FnOnce(&io::Error, String),
    ) -> bool {
        let Some(mut snapshot) = self.snapshot(delay, max_age) else {
            return false;
        };

        let opening = self.opening(&snapshot.dir);
        let try_open = || match opening.try_lock() {
            Ok(guard) => Some(guard),
            Err(TryLockError::Poisoned(e)) => Some(e.into_inner()),
            Err(TryLockError::WouldBlock) => None,
        };
        // Let other stores progress, keeping this snapshot and any joined
        // flushes ahead of the next change to the same store.
        let defer = |snapshot: Snapshot| {
            self.book()
                .deferred
                .insert(snapshot.dir.clone(), (Instant::now() + POLL, snapshot));
            true
        };
        let Some(mut guard) = try_open() else {
            return defer(snapshot);
        };
        let dir = &snapshot.dir;
        let mut cleanup = self.check_purge(dir, true, &mut guard);
        let current = self.book().stores[dir].generation == snapshot.generation;
        if cleanup.is_ok()
            && current
            && let WriteStage::Save(file) = snapshot.stage
        {
            drop(guard);
            let empty = file.data.is_empty();
            let bytes = serde_json::to_vec(file.as_ref());
            drop(file);
            let saved = bytes.map_err(io::Error::other).and_then(|bytes| {
                // A retry of deletion alone must not recreate the directory.
                if snapshot.generation.is_some() && empty && !dir.try_exists()? {
                    return Ok(StoreWrite::Written);
                }
                write(dir, &bytes)
            });
            // The marker can arrive during a save, even one whose final
            // directory sync failed. Always check before answering a flush.
            snapshot.stage = WriteStage::CheckPurge(saved);
            let Some(reopened) = try_open() else {
                return defer(snapshot);
            };
            guard = reopened;
            cleanup = self.check_purge(dir, true, &mut guard);
        }

        let Snapshot {
            dir,
            stage,
            done,
            generation,
        } = snapshot;
        let saved = match stage {
            WriteStage::CheckPurge(result) => result,
            WriteStage::Save(_) => Ok(StoreWrite::Purged),
        };
        let mut book = self.book();
        let mut purged = matches!(saved, Ok(StoreWrite::Purged));
        if let Some(store) = book.stores.get_mut(&dir) {
            purged |= store.generation != generation;
            store.writing = None;
            // A newer change already includes this snapshot. Never retry
            // a superseded save, only a deletion that still needs doing.
            store.retry =
                store.dirty.is_none() && (cleanup.is_err() || (!purged && saved.is_err()));
            let full = [cleanup.as_ref().err(), saved.as_ref().err()]
                .into_iter()
                .flatten()
                .any(h7_core::atomic::is_disk_full);
            if full {
                store.short_of_room = true;
            } else if cleanup.is_ok() && saved.is_ok() {
                store.short_of_room = false;
            }
            store.retry_at =
                (store.retry && store.short_of_room).then(|| Instant::now() + FULL_RETRY);
        }
        let operation = if cleanup.is_err() { "purge" } else { "save" };
        let result = cleanup.and(saved);
        let _ = done.set(match &result {
            Err(e) => Err(e.to_string()),
            Ok(_) if purged => Err(PURGED.into()),
            Ok(_) => Ok(()),
        });
        drop(book);
        drop(guard);
        if let Err(e) = result {
            let line = format!("cannot {operation} the store in {}: {e}", dir.display());
            report(&e, line);
        }
        true
    }
}

/// Who is calling, even when the `h7.store` table came from a library.
fn acting(r: &Registry) -> mlua::Result<&Rc<PluginId>> {
    r.acting
        .as_ref()
        .ok_or_else(|| error::throw(Code::Unavailable, "no plugin is running"))
}

/// Keys and prefixes are UTF-8. Only a prefix may be empty.
fn key(value: Value, prefix: bool) -> mlua::Result<String> {
    if let Value::String(s) = value
        && let Ok(text) = s.to_str()
        && (prefix || !text.is_empty())
    {
        return Ok(text.to_string());
    }
    Err(error::bad_argument(if prefix {
        "a store prefix must be a string"
    } else {
        "a store key must be a non-empty string"
    }))
}

/// The calls with no error return cannot safely use an unreadable store.
fn read<T>(r: &Registry, f: impl FnOnce(&Store) -> T) -> mlua::Result<T> {
    let owner = acting(r)?;
    let generation = r.store_generations.get(owner);
    r.store
        .with(owner, |s, _| {
            if generation == s.generation.as_deref() {
                Ok(f(s))
            } else {
                Ok(f(&Store::empty()))
            }
        })
        .map_err(|e| error::throw(Code::StoreIo, e))
}

fn edit(r: &Registry, owner: &PluginId, key: String, value: Option<Json>) -> io::Result<bool> {
    r.store
        .edit(owner, r.store_generations.get(owner), key, value)
}

/// `h7.store`. Only plain JSON crosses the book's lock.
pub(crate) fn table(lua: &Lua, registry: &Rc<RefCell<Registry>>) -> mlua::Result<Table> {
    let store = lua.create_table()?;
    let r = Rc::clone(registry);
    store.set(
        "get",
        lua.create_function(move |lua, k: Value| {
            let k = key(k, false)?;
            let file = read(&r.borrow(), |s| Arc::clone(&s.file))?;
            match file.data.get(&k) {
                Some(value) => json::decode(lua, value),
                None => Ok(Value::Nil),
            }
        })?,
    )?;
    let r = Rc::clone(registry);
    store.set(
        "set",
        lua.create_function(move |lua, (k, v): (Value, Value)| {
            let k = key(k, false)?;
            let value = match json::encode_with_depth(lua, &v, VALUE_DEPTH) {
                Ok(value) => value,
                Err(e) => {
                    return Ok((false, Some(e.to_h7(Code::StoreUnserializable).to_lua(lua)?)));
                }
            };
            let r = r.borrow();
            let error = match edit(&r, acting(&r)?, k, Some(value)) {
                Ok(true) => return Ok((true, None)),
                Ok(false) => H7Error::new(
                    Code::StoreQuota,
                    "the plugin's store would exceed its quota",
                ),
                Err(e) => H7Error::new(Code::StoreIo, e.to_string()),
            };
            Ok((false, Some(error.to_lua(lua)?)))
        })?,
    )?;
    let r = Rc::clone(registry);
    store.set(
        "delete",
        lua.create_function(move |_, k: Value| {
            let k = key(k, false)?;
            let r = r.borrow();
            edit(&r, acting(&r)?, k, None).map_err(|e| error::throw(Code::StoreIo, e))?;
            Ok(())
        })?,
    )?;
    let r = Rc::clone(registry);
    store.set(
        "keys",
        lua.create_function(move |lua, prefix: Value| {
            let prefix = match prefix {
                Value::Nil => String::new(),
                other => key(other, true)?,
            };
            let file = read(&r.borrow(), |s| Arc::clone(&s.file))?;
            let keys = file
                .data
                .keys()
                .filter(|k| k.starts_with(&prefix))
                .map(String::as_str);
            let keys = lua.create_sequence_from(keys)?;
            json::mark_array(lua, &keys)?;
            Ok(keys)
        })?,
    )?;
    let r = Rc::clone(registry);
    store.set(
        "usage",
        lua.create_function(move |lua, ()| {
            let (bytes, quota) = read(&r.borrow(), |s| (s.bytes, s.quota))?;
            let usage = lua.create_table()?;
            usage.set("bytes", bytes)?;
            usage.set("quota", quota)?;
            Ok(usage)
        })?,
    )?;
    let r = Rc::clone(registry);
    store.set("flush", lua.create_function(move |lua, ()| flush(lua, &r))?)?;
    store.set_readonly(true);
    Ok(store)
}

/// How soon a store that could not be written for lack of room is tried
/// again, with no change or flush to prompt it.
const FULL_RETRY: Duration = if cfg!(test) {
    Duration::from_millis(50)
} else {
    Duration::from_secs(5)
};

/// How soon to retry a busy opening lock or poll a pending flush.
const POLL: Duration = Duration::from_millis(10);

/// One runtime's future for a write. Keep the deadline fixed between
/// polls so the host sees it due when it wakes.
pub(crate) struct Flush {
    pub due: Instant,
    state: Rc<RefCell<FutureState>>,
    done: Completion,
}

/// A clean or in-memory store has nothing to wait for.
fn flush(lua: &Lua, registry: &Rc<RefCell<Registry>>) -> mlua::Result<LuaFuture> {
    let mut r = registry.borrow_mut();
    let owner = Rc::clone(acting(&r)?);
    let state = FutureState::new();
    let future = LuaFuture {
        state: Rc::clone(&state),
        registry: Rc::clone(registry),
    };
    match r.store.flush(&owner, r.store_generations.get(&owner)) {
        Ok(Some(done)) => {
            r.track(&owner, &state);
            r.flushes.push(Flush {
                due: Instant::now() + POLL,
                state,
                done,
            });
        }
        Ok(None) => {
            task::resolve(&mut r, &state, Value::Boolean(true), Value::Nil);
        }
        Err(e) => {
            let error = H7Error::new(Code::StoreIo, e.to_string()).to_lua(lua)?;
            task::resolve(&mut r, &state, Value::Boolean(false), Value::Table(error));
        }
    }
    Ok(future)
}

/// Resolve completed flushes before the runtime settles ready tasks.
/// Cancelling a future never cancels the write.
pub(crate) fn poll(lua: &Lua, r: &mut Registry, now: Instant) -> bool {
    let mut resolved = false;
    let mut pending = std::mem::take(&mut r.flushes);
    pending.retain_mut(|flush| {
        if flush.state.borrow().result.is_some() {
            return false;
        }
        flush.due = now + POLL;
        let Some(result) = flush.done.get() else {
            return true;
        };
        let error = match result {
            Ok(()) => Value::Nil,
            Err(why) => match H7Error::new(Code::StoreIo, why).to_lua(lua) {
                Ok(error) => Value::Table(error),
                Err(_) => return true,
            },
        };
        resolved |= task::resolve(r, &flush.state, Value::Boolean(result.is_ok()), error);
        false
    });
    r.flushes = pending;
    resolved
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    fn plugin(name: &str) -> PluginId {
        PluginId {
            name: name.into(),
            origin: Origin::Home,
        }
    }

    #[test]
    fn store_directories_are_distinct_even_when_case_is_ignored() {
        let book = StoreBook::default();
        let dir = |name| book.directory(&plugin(name));
        assert_eq!(dir("foo"), Path::new("foo"));
        assert_eq!(dir("Foo"), Path::new("~466f6f"));
        assert_ne!(dir("Foo"), dir("~466f6f"));
        let builtin = PluginId {
            origin: Origin::Builtin,
            ..plugin("foo")
        };
        assert_ne!(dir("foo"), book.directory(&builtin));
        assert_eq!(dir("con"), Path::new("~636f6e"));
        assert_eq!(dir("é"), Path::new("~c3a9"));
        for name in [
            "prn", "aux", "nul", "com1", "lpt9", "_p", "-p", "..", "@folders", "@builtin",
        ] {
            assert!(directory_name(name).starts_with('~'), "{name}");
        }
        for name in ["0_a-b", "com0", "lpt10"] {
            assert_eq!(directory_name(name), name);
        }
        assert_eq!(directory_name(&"a".repeat(64)), "a".repeat(64));
        assert!(directory_name(&"a".repeat(65)).starts_with('~'));
    }

    #[test]
    fn long_store_names_only_switch_to_a_hash_when_the_escape_would_overflow() {
        assert_eq!(
            directory_name(&"a".repeat(127)),
            format!("~{}", "61".repeat(127))
        );
        let long = directory_name(&"a".repeat(128));
        assert_eq!(long, "~hf1b498a676dd2d2bcba20b4a05a14e0d");
        assert_ne!(long, directory_name(&"A".repeat(128)));
        assert_ne!(long, directory_name(&long));
        assert_eq!(
            directory_name(&"é".repeat(64)),
            "~h465190c9500780fb8e8be9d95ecdc48d"
        );
    }

    #[test]
    fn startup_finishes_purges_even_if_the_plugin_never_opens_its_store() {
        let home = tempfile::tempdir().unwrap();
        let root = home.path().join("plugin-data");
        let retired = purging(&root.join("sparkle"));
        assert_eq!(
            retired,
            root.join(".purging-2251dfd32d4ff78df7860ee7140562a5")
        );
        fs::create_dir_all(&retired).unwrap();
        fs::write(retired.join("store.json"), "old").unwrap();
        let other = root.join(".purging-unrelated");
        fs::create_dir(&other).unwrap();
        let live = root.join("sparkle");
        fs::create_dir(&live).unwrap();
        fs::write(live.join("store.json"), "new").unwrap();

        let _book = StoreBook::new(home.path());
        assert!(!retired.exists());
        assert!(other.is_dir());
        assert_eq!(fs::read_to_string(live.join("store.json")).unwrap(), "new");
    }

    #[test]
    fn an_interrupted_purge_finishes_even_if_the_marker_is_gone() {
        let home = tempfile::tempdir().unwrap();
        let book = StoreBook::new(home.path());
        let p = plugin("p");
        let dir = book.directory(&p);
        let retired = purging(&dir);
        fs::create_dir_all(&retired).unwrap();
        fs::write(retired.join("store.json"), "old").unwrap();
        assert!(book.edit(&p, None, "new".into(), Some(Json::Null)).unwrap());
        assert!(!retired.exists());
        assert!(!dir.exists());
    }

    #[test]
    fn a_new_marker_and_an_interrupted_purge_are_both_consumed() {
        let home = tempfile::tempdir().unwrap();
        let book = StoreBook::new(home.path());
        let p = plugin("p");
        let dir = book.directory(&p);
        let retired = purging(&dir);
        fs::create_dir_all(&retired).unwrap();
        fs::write(retired.join("store.json"), "old").unwrap();
        fs::create_dir(&dir).unwrap();
        fs::write(dir.join(".purge"), "").unwrap();
        assert!(
            book.edit(&p, Some(b""), "new".into(), Some(Json::Null))
                .unwrap()
        );
        assert!(!retired.exists());
        assert!(!dir.exists());
    }

    #[test]
    fn a_flush_joining_a_write_after_a_purge_marker_cannot_succeed() {
        purge_during_write(Ok(StoreWrite::Written));
    }

    #[test]
    fn a_failed_directory_sync_does_not_skip_the_purge() {
        purge_during_write(Err(io::Error::other("directory sync failed")));
    }

    fn purge_during_write(result: io::Result<StoreWrite>) {
        let home = tempfile::tempdir().unwrap();
        let book = StoreBook::new(home.path());
        let p = plugin("p");
        assert!(book.edit(&p, None, "old".into(), Some(Json::Null)).unwrap());
        let first = book.flush(&p, None).unwrap().unwrap();
        let mut joined = None;
        assert!(
            book.write_next(Duration::ZERO, Duration::ZERO, |dir, bytes| {
                fs::create_dir_all(dir)?;
                fs::write(dir.join("store.json"), bytes)?;
                // The marker arrives after the writer's initial check, while
                // the old snapshot is still in flight.
                fs::write(dir.join(".purge"), "")?;
                joined = book.flush(&p, None)?;
                result
            })
        );
        assert!(joined.unwrap().get().unwrap().is_err());
        assert!(first.get().unwrap().is_err());
        assert!(!book.directory(&p).exists());
        book.begin_drain();
        assert!(!book.write_next(Duration::ZERO, Duration::ZERO, |_, _| panic!("stale retry")));
        assert!(book.finish_drain().is_empty());
    }

    #[test]
    fn a_replacement_write_survives_the_old_snapshot_and_its_purge() {
        let home = tempfile::tempdir().unwrap();
        let book = StoreBook::new(home.path());
        let p = plugin("p");
        assert!(book.edit(&p, None, "old".into(), Some(Json::Null)).unwrap());
        let mut replacement = None;
        assert!(
            book.write_next(Duration::ZERO, Duration::ZERO, |dir, bytes| {
                fs::create_dir_all(dir)?;
                // Both the in-flight and queued snapshots predate the purge.
                assert!(book.edit(&p, None, "queued".into(), Some(Json::Null))?);
                let queued = book.flush(&p, None)?.unwrap();
                fs::write(dir.join(".purge"), "")?;
                assert!(book.edit(&p, Some(b""), "new".into(), Some(Json::Null))?);
                assert!(queued.get().unwrap().is_err());
                replacement = book.flush(&p, Some(b""))?;
                fs::write(dir.join("store.json"), bytes)?;
                Ok(StoreWrite::Written)
            })
        );
        assert!(!book.directory(&p).exists());
        book.begin_drain();
        assert!(book.write_next(Duration::ZERO, Duration::ZERO, |_, bytes| {
            let saved: File = serde_json::from_slice(bytes)?;
            assert_eq!(saved.data, BTreeMap::from([("new".into(), Json::Null)]));
            Ok(StoreWrite::Written)
        }));
        assert!(replacement.unwrap().get().unwrap().is_ok());
        assert!(book.finish_drain().is_empty());
    }

    #[test]
    fn a_second_purge_discards_the_replacement_queued_during_a_write() {
        let home = tempfile::tempdir().unwrap();
        let book = StoreBook::new(home.path());
        let p = plugin("p");
        assert!(book.edit(&p, None, "old".into(), Some(Json::Null)).unwrap());
        let mut replacement = None;
        assert!(
            book.write_next(Duration::ZERO, Duration::ZERO, |dir, bytes| {
                fs::create_dir_all(dir)?;
                fs::write(dir.join(".purge"), "first")?;
                assert!(book.edit(&p, Some(b"first"), "new".into(), Some(Json::Null))?);
                replacement = book.flush(&p, Some(b"first"))?;
                fs::write(dir.join(".purge"), "second")?;
                fs::write(dir.join("store.json"), bytes)?;
                Ok(StoreWrite::Written)
            })
        );
        assert!(replacement.unwrap().get().unwrap().is_err());
        assert!(!book.directory(&p).exists());
        book.begin_drain();
        assert!(
            !book.write_next(Duration::ZERO, Duration::ZERO, |_, _| panic!(
                "stale replacement"
            ))
        );
        assert!(book.finish_drain().is_empty());
    }

    #[test]
    fn a_retry_checks_the_marker_that_was_actually_renamed() {
        let home = tempfile::tempdir().unwrap();
        let book = StoreBook::new(home.path());
        let p = plugin("p");
        let dir = book.directory(&p);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join(".purge"), "first").unwrap();
        assert!(
            book.edit(&p, Some(b"first"), "new".into(), Some(Json::Null))
                .unwrap()
        );
        let queued = book.flush(&p, Some(b"first")).unwrap().unwrap();

        // The second marker won the race with rename, but the server
        // stopped processing the purge before it could read the moved id.
        let retired = purging(&dir);
        fs::create_dir(&retired).unwrap();
        fs::write(retired.join(".purge"), "second").unwrap();
        book.begin_drain();
        assert!(book.write_next(Duration::ZERO, Duration::ZERO, |_, _| panic!("stale write")));
        assert!(queued.get().unwrap().is_err());
        assert!(!retired.exists());
        assert!(!dir.exists());
        assert!(book.finish_drain().is_empty());
    }

    #[test]
    fn a_replacement_loaded_before_retry_sees_the_retired_purge() {
        let home = tempfile::tempdir().unwrap();
        let book = StoreBook::new(home.path());
        let p = plugin("p");
        let dir = book.directory(&p);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join(".purge"), "first").unwrap();
        book.edit(&p, Some(b"first"), "old".into(), Some(Json::Null))
            .unwrap();
        let queued = book.flush(&p, Some(b"first")).unwrap().unwrap();

        // The writer moved a second marker but failed to read its id.
        let retired = purging(&dir);
        fs::create_dir(&retired).unwrap();
        fs::write(retired.join(".purge"), "second").unwrap();
        fs::write(
            home.path().join("p.luau"),
            r#"
            assert(h7.store.get("old") == nil)
            assert(h7.store.set("fresh", true))
        "#,
        )
        .unwrap();
        let mut scripts = crate::Scripts::load_with(crate::Setup {
            dirs: vec![home.path().into()],
            store: Some(book.clone()),
            ..crate::Setup::default()
        });
        let output = scripts.take_output();
        assert!(output.is_empty(), "{output:?}");
        assert!(queued.get().unwrap().is_err());
        book.begin_drain();
        assert!(book.write_next(Duration::ZERO, Duration::ZERO, |_, bytes| {
            let saved: File = serde_json::from_slice(bytes)?;
            assert_eq!(
                saved.data,
                BTreeMap::from([("fresh".into(), Json::Bool(true))])
            );
            Ok(StoreWrite::Written)
        }));
        assert!(book.finish_drain().is_empty());
    }

    #[test]
    fn successive_empty_markers_discard_writes_from_each_previous_install() {
        let home = tempfile::tempdir().unwrap();
        let book = StoreBook::new(home.path());
        let p = plugin("p");
        let dir = book.directory(&p);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join(".purge"), "").unwrap();
        let first = book.generation(&p);
        book.edit(&p, first.as_deref(), "old".into(), Some(Json::Null))
            .unwrap();
        let queued = book.flush(&p, first.as_deref()).unwrap().unwrap();
        // An older h7pkg marks the reinstalled store again during debounce.
        fs::create_dir(&dir).unwrap();
        fs::write(dir.join(".purge"), "").unwrap();
        book.begin_drain();
        assert!(book.write_next(Duration::ZERO, Duration::ZERO, |_, _| panic!("stale write")));
        assert!(queued.get().unwrap().is_err());
        assert!(!dir.exists());
        assert_ne!(book.generation(&p), first);
        assert!(book.with(&p, |s, _| Ok(s.file.data.is_empty())).unwrap());
        assert!(book.finish_drain().is_empty());
    }

    #[test]
    fn a_stalled_load_does_not_block_other_stores_finishing_or_draining() {
        let home = tempfile::tempdir().unwrap();
        let book = StoreBook::new(home.path());
        for id in [plugin("a"), plugin("b"), plugin("c")] {
            assert!(book.edit(&id, None, "k".into(), Some(Json::Null)).unwrap());
        }
        let opening = book.opening(&book.directory(&plugin("a")));
        let stalled = opening.lock().unwrap();
        let (send, receive) = std::sync::mpsc::channel();
        let (resume, wait) = std::sync::mpsc::channel();
        let writer = book.clone();
        book.begin_drain();
        let thread = std::thread::spawn(move || {
            while writer.write_next(Duration::ZERO, Duration::ZERO, |dir, _| {
                send.send(dir.to_owned()).unwrap();
                if dir.ends_with("b") {
                    wait.recv_timeout(Duration::from_secs(5)).unwrap();
                }
                Ok(StoreWrite::Written)
            }) {}
        });
        let next = || receive.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(next(), book.directory(&plugin("b")));
        // B stalls at the final marker check. C must still reach disk.
        let finishing = book.opening(&book.directory(&plugin("b")));
        let busy = finishing.lock().unwrap();
        resume.send(()).unwrap();
        assert_eq!(next(), book.directory(&plugin("c")));
        drop(busy);
        drop(stalled);
        assert_eq!(next(), book.directory(&plugin("a")));
        thread.join().unwrap();
        assert!(receive.try_recv().is_err(), "wrote B twice");
        assert!(book.finish_drain().is_empty());
    }

    #[test]
    fn a_failed_read_triggered_purge_is_retried_and_reported_at_shutdown() {
        for blocked in [false, true] {
            let home = tempfile::tempdir().unwrap();
            let book = StoreBook::new(home.path());
            let p = plugin("p");
            let dir = book.directory(&p);
            assert!(book.edit(&p, None, "old".into(), Some(Json::Null)).unwrap());
            fs::create_dir_all(&dir).unwrap();
            fs::write(dir.join(".purge"), "remove").unwrap();
            fs::write(purging(&dir), "blocks the rename").unwrap();
            assert!(book.with(&p, |_, _| Ok(())).is_err());
            if !blocked {
                fs::remove_file(purging(&dir)).unwrap();
            }
            book.begin_drain();
            assert!(book.write_next(Duration::ZERO, Duration::ZERO, |_, _| panic!("stale write")));
            assert!(!book.write_next(Duration::ZERO, Duration::ZERO, |_, _| panic!("extra retry")));
            if blocked {
                assert_eq!(book.finish_drain(), [dir]);
            } else {
                assert!(book.finish_drain().is_empty());
                assert!(!dir.exists());
            }
        }
    }

    #[test]
    fn a_read_triggered_purge_that_found_the_disk_full_is_tried_again_on_its_own() {
        let home = tempfile::tempdir().unwrap();
        let book = StoreBook::new(home.path());
        let p = plugin("p");
        let dir = book.directory(&p);
        assert!(book.edit(&p, None, "old".into(), Some(Json::Null)).unwrap());
        assert!(book.write_next(Duration::ZERO, Duration::ZERO, |_, _| {
            Ok(StoreWrite::Written)
        }));
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join(".purge"), "remove").unwrap();
        fs::write(purging(&dir), "blocks the rename").unwrap();
        assert!(book.with(&p, |_, _| Ok(())).is_err());
        // The purge failed for lack of room (the rename above stands in).
        book.purge_failed(&dir, &io::ErrorKind::StorageFull.into());
        {
            let book = book.book();
            let store = &book.stores[&dir];
            assert!(store.retry && store.short_of_room && store.retry_at.is_some());
        }
        // Tried again with no access, no flush and no stop.
        fs::remove_file(purging(&dir)).unwrap();
        assert!(book.write_next(Duration::ZERO, Duration::ZERO, |_, _| {
            Ok(StoreWrite::Written)
        }));
        assert!(!dir.exists());
    }

    #[test]
    fn a_store_the_disk_had_no_room_for_is_tried_again_on_its_own() {
        let home = tempfile::tempdir().unwrap();
        let book = StoreBook::new(home.path());
        let p = plugin("p");
        assert!(book.edit(&p, None, "k".into(), Some(Json::Null)).unwrap());
        assert!(book.write_next(Duration::ZERO, Duration::ZERO, |_, _| {
            Err(io::ErrorKind::StorageFull.into())
        }));
        // No change, no flush: the room came back, and that is all.
        let mut written = false;
        assert!(book.write_next(Duration::ZERO, Duration::ZERO, |_, _| {
            written = true;
            Ok(StoreWrite::Written)
        }));
        assert!(written);
        book.begin_drain();
        assert!(!book.write_next(Duration::ZERO, Duration::ZERO, |_, _| panic!("saved")));
        assert!(book.finish_drain().is_empty());
    }

    #[test]
    fn a_store_short_of_room_is_tried_again_on_its_own_after_another_error() {
        let home = tempfile::tempdir().unwrap();
        let book = StoreBook::new(home.path());
        let p = plugin("p");
        assert!(book.edit(&p, None, "k".into(), Some(Json::Null)).unwrap());
        assert!(book.write_next(Duration::ZERO, Duration::ZERO, |_, _| {
            Err(io::ErrorKind::StorageFull.into())
        }));
        // The timed retry meets a file held open for a moment.
        assert!(book.write_next(Duration::ZERO, Duration::ZERO, |_, _| {
            Err(io::ErrorKind::PermissionDenied.into())
        }));
        // Still tried again on its own.
        let mut written = false;
        assert!(book.write_next(Duration::ZERO, Duration::ZERO, |_, _| {
            written = true;
            Ok(StoreWrite::Written)
        }));
        assert!(written);
        let book = book.book();
        let store = book.stores.values().next().unwrap();
        assert!(!store.short_of_room && store.retry_at.is_none());
    }

    #[test]
    fn a_store_that_failed_otherwise_waits_for_a_change() {
        let home = tempfile::tempdir().unwrap();
        let book = StoreBook::new(home.path());
        let p = plugin("p");
        assert!(book.edit(&p, None, "k".into(), Some(Json::Null)).unwrap());
        assert!(book.write_next(Duration::ZERO, Duration::ZERO, |_, _| {
            Err(io::ErrorKind::PermissionDenied.into())
        }));
        let book = book.book();
        let store = book.stores.values().next().unwrap();
        assert!(store.retry);
        assert!(store.retry_at.is_none());
    }

    #[test]
    fn a_background_purge_failure_is_logged_without_a_flush() {
        let home = tempfile::tempdir().unwrap();
        let book = StoreBook::new(home.path());
        let p = plugin("p");
        let dir = book.directory(&p);
        assert!(book.edit(&p, None, "old".into(), Some(Json::Null)).unwrap());
        let mut log = Vec::new();
        assert!(book.write_next_reporting(
            Duration::ZERO,
            Duration::ZERO,
            |dir, _| {
                fs::create_dir_all(dir)?;
                fs::write(dir.join(".purge"), "remove")?;
                fs::write(purging(dir), "blocks the rename")?;
                Ok(StoreWrite::Written)
            },
            |_, line| log.push(line)
        ));
        assert_eq!(log.len(), 1);
        assert!(log[0].contains("cannot purge"));
        assert!(log[0].contains(&dir.display().to_string()));
        assert!(log[0].contains("expected a retired store directory"));
    }

    #[test]
    fn shutdown_retries_and_reports_a_purge_that_cannot_finish() {
        let home = tempfile::tempdir().unwrap();
        let book = StoreBook::new(home.path());
        let p = plugin("p");
        let dir = book.directory(&p);
        assert!(book.edit(&p, None, "old".into(), Some(Json::Null)).unwrap());
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join(".purge"), "").unwrap();
        fs::write(purging(&dir), "blocks the rename").unwrap();
        book.begin_drain();
        assert!(book.write_next(Duration::ZERO, Duration::ZERO, |_, _| Ok(
            StoreWrite::Purged
        )));
        assert!(
            book.write_next(Duration::ZERO, Duration::ZERO, |_, _| panic!(
                "still marked"
            ))
        );
        assert!(!book.write_next(Duration::ZERO, Duration::ZERO, |_, _| panic!("extra retry")));
        assert_eq!(book.finish_drain(), [dir]);
    }

    #[test]
    fn a_failed_purge_is_retried_before_writing_replacement_data() {
        let home = tempfile::tempdir().unwrap();
        let book = StoreBook::new(home.path());
        let p = plugin("p");
        let retired = purging(&book.directory(&p));
        assert!(book.edit(&p, None, "old".into(), Some(Json::Null)).unwrap());
        let old = book.flush(&p, None).unwrap().unwrap();
        assert!(book.write_next(Duration::ZERO, Duration::ZERO, |dir, _| {
            fs::create_dir_all(dir)?;
            fs::write(dir.join(".purge"), "")?;
            assert!(book.edit(&p, Some(b""), "new".into(), Some(Json::Null))?);
            fs::write(&retired, "blocks the rename")?;
            Ok(StoreWrite::Written)
        }));
        assert!(old.get().unwrap().is_err());
        fs::remove_file(retired).unwrap();
        let new = book.flush(&p, Some(b"")).unwrap().unwrap();
        book.begin_drain();
        assert!(
            book.write_next(Duration::ZERO, Duration::ZERO, |dir, bytes| {
                assert!(!dir.exists());
                assert!(
                    serde_json::from_slice::<File>(bytes)?
                        .data
                        .contains_key("new")
                );
                Ok(StoreWrite::Written)
            })
        );
        assert!(new.get().unwrap().is_ok());
    }

    #[test]
    fn earliest_write_follows_the_last_change_but_is_capped_by_the_first() {
        fn next(book: &Book, now: Instant) -> Option<(&Path, Duration)> {
            book.next_write(now, Duration::from_millis(500), Duration::from_secs(2))
        }

        let start = Instant::now();
        let ms = Duration::from_millis;
        let at = |n| start + ms(n);
        let changed = |first, last| {
            let mut store = Store::empty();
            store.dirty = Some(Dirty {
                first: at(first),
                last: at(last),
                flush: false,
                done: Completion::default(),
            });
            store
        };
        let mut book = Book::default();
        let quiet = Path::new("quiet");
        let busy = Path::new("busy");
        book.stores.insert(quiet.into(), changed(1100, 1450));
        book.stores.insert(busy.into(), changed(0, 1900));
        assert_eq!(next(&book, at(1900)), Some((quiet, ms(50))));
        assert_eq!(next(&book, at(1950)), Some((quiet, Duration::ZERO)));
        assert_eq!(next(&book, at(2100)), Some((quiet, Duration::ZERO)));
        book.stores.remove(quiet);
        assert_eq!(next(&book, at(1900)), Some((busy, ms(100))));
        assert_eq!(next(&book, at(2000)), Some((busy, Duration::ZERO)));
        book.writer = WriterState::Draining;
        assert_eq!(next(&book, at(1900)), Some((busy, Duration::ZERO)));
    }

    #[test]
    fn drain_retries_a_preexisting_or_in_flight_failure_once() {
        for in_flight in [false, true] {
            let home = tempfile::tempdir().unwrap();
            let book = StoreBook::new(home.path());
            let p = plugin("p");
            assert!(book.edit(&p, None, "k".into(), Some(Json::Null)).unwrap());
            let flush = book.flush(&p, None).unwrap().unwrap();
            assert!(book.write_next(Duration::ZERO, Duration::ZERO, |_, _| {
                if in_flight {
                    book.begin_drain();
                }
                Err(io::Error::other("first failure"))
            }));
            if !in_flight {
                book.begin_drain();
            }
            assert!(book.write_next(Duration::ZERO, Duration::ZERO, |_, _| {
                Err(io::Error::other("still failing"))
            }));
            assert!(!book.write_next(Duration::ZERO, Duration::ZERO, |_, _| panic!("extra retry")));
            assert_eq!(flush.get().unwrap(), &Err("first failure".into()));
            assert_eq!(book.finish_drain(), [book.directory(&p)]);
        }
    }

    #[test]
    fn drain_retries_a_failed_store_while_another_is_deferred() {
        let home = tempfile::tempdir().unwrap();
        let book = StoreBook::new(home.path());
        let (a, b) = (plugin("a"), plugin("b"));
        assert!(book.edit(&b, None, "k".into(), Some(Json::Null)).unwrap());
        assert!(book.write_next(Duration::ZERO, Duration::ZERO, |_, _| {
            Err(io::Error::other("transient failure"))
        }));
        assert!(book.edit(&a, None, "k".into(), Some(Json::Null)).unwrap());
        let opening = book.opening(&book.directory(&a));
        let _stalled = opening.lock().unwrap();
        book.begin_drain();
        assert!(book.write_next(Duration::ZERO, Duration::ZERO, |_, _| panic!("locked")));
        assert!(book.write_next(Duration::ZERO, Duration::ZERO, |dir, _| {
            assert_eq!(dir, book.directory(&b));
            Ok(StoreWrite::Written)
        }));
        assert_eq!(book.finish_drain(), [book.directory(&a)]);
    }

    #[test]
    fn drain_tries_queued_stores_before_retrying_each_failure_once() {
        let home = tempfile::tempdir().unwrap();
        let book = StoreBook::new(home.path());
        let (p, q) = (plugin("p"), plugin("q"));
        for id in [&p, &q] {
            assert!(book.edit(id, None, "k".into(), Some(Json::Null)).unwrap());
        }
        book.begin_drain();
        for id in [&p, &q] {
            assert!(book.write_next(Duration::ZERO, Duration::ZERO, |dir, _| {
                assert_eq!(dir, book.directory(id));
                Err(io::Error::other("first failure"))
            }));
        }
        assert!(book.write_next(Duration::ZERO, Duration::ZERO, |dir, _| {
            assert_eq!(dir, book.directory(&p));
            Ok(StoreWrite::Written)
        }));
        assert!(book.write_next(Duration::ZERO, Duration::ZERO, |dir, _| {
            assert_eq!(dir, book.directory(&q));
            Err(io::Error::other("still failing"))
        }));
        assert!(!book.write_next(Duration::ZERO, Duration::ZERO, |_, _| panic!("extra retry")));
        assert_eq!(book.finish_drain(), [book.directory(&q)]);
    }

    #[test]
    fn an_interrupted_drain_reports_in_flight_and_queued_stores() {
        let home = tempfile::tempdir().unwrap();
        let book = StoreBook::new(home.path());
        let (p, q) = (plugin("p"), plugin("q"));
        for id in [&p, &q] {
            assert!(book.edit(id, None, "k".into(), Some(Json::Null)).unwrap());
        }
        book.begin_drain();
        assert!(book.write_next(Duration::ZERO, Duration::ZERO, |_, _| {
            assert_eq!(
                book.finish_drain(),
                [book.directory(&p), book.directory(&q)]
            );
            Ok(StoreWrite::Written)
        }));
        assert!(!book.write_next(Duration::ZERO, Duration::ZERO, |_, _| panic!("late write")));
    }
}
