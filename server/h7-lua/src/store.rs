//! Each plugin's key/value data. The runtimes share a book, never Lua
//! values. The server's one writer takes a snapshot when a write is due,
//! leaving the book unlocked while it encodes and writes the file.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock};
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

/// Changes since the writer last took a snapshot.
struct Dirty {
    first: Instant,
    last: Instant,
    flush: bool,
    done: Completion,
}

struct Snapshot {
    dir: PathBuf,
    file: Arc<File>,
    done: Completion,
    retry_purge: bool,
}

/// A plugin's latest data. It may change while a write is under way.
struct Store {
    file: Arc<File>,
    bytes: usize,
    quota: usize,
    dirty: Option<Dirty>,
    writing: Option<Completion>,
    /// The cache is fresh. The writer must purge the old store before
    /// it can save any of these changes.
    replacing: bool,
    /// The last write failed. Retry on a change, flush or drain, so a
    /// persistent error cannot fill the server log every half second.
    retry: bool,
}

impl Store {
    /// A missing file starts empty. Leave an unreadable file alone.
    fn load(path: Option<&Path>) -> io::Result<Self> {
        let file = match path.map(fs::read) {
            None => File::default(),
            Some(Err(e)) if e.kind() == io::ErrorKind::NotFound => File::default(),
            Some(Err(e)) => return Err(e),
            Some(Ok(bytes)) => serde_json::from_slice::<File>(&bytes)?,
        };
        if file.version != 0 {
            return Err(io::Error::other("unsupported store version"));
        }
        Ok(Self {
            bytes: size(&file.data)?,
            file: Arc::new(file),
            quota: DEFAULT_QUOTA,
            dirty: None,
            writing: None,
            replacing: false,
            retry: false,
        })
    }

    /// Retire the old cache and fail any queued flush. The writer still
    /// owns its in-flight completion and will finish the purge on disk.
    fn replace(&mut self) -> io::Result<()> {
        let mut fresh = Self::load(None)?;
        fresh.writing = self.writing.take();
        fresh.replacing = true;
        if let Some(dirty) = self.dirty.take() {
            let _ = dirty.done.set(Err(PURGED.into()));
        }
        *self = fresh;
        Ok(())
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
    fn flush(&mut self) -> Option<Completion> {
        if self.retry {
            self.changed();
        }
        if let Some(dirty) = &mut self.dirty {
            dirty.flush = true;
            Some(Arc::clone(&dirty.done))
        } else {
            self.writing.clone()
        }
    }
}

#[derive(Default, PartialEq)]
enum WriterState {
    #[default]
    Running,
    Draining,
    Retrying,
    Stopped,
}

/// All the stores, keyed by their directories under `plugin-data`.
#[derive(Default)]
struct Book {
    stores: BTreeMap<PathBuf, Store>,
    writer: WriterState,
}

impl Book {
    /// Once the queue is empty, the writer has seen every failure,
    /// even a write in flight when shutdown started.
    fn retry_failed(&mut self) {
        self.writer = WriterState::Retrying;
        for store in self.stores.values_mut() {
            if store.retry {
                store.changed();
            }
        }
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
    /// Serialize first loads and purges without holding the book across
    /// disk I/O. Never held while a snapshot is written or synced.
    opening: Mutex<()>,
    book: Mutex<Book>,
    wake: Condvar,
}

/// Plugin stores for one home. Clones share changes immediately. The
/// default book lives only in memory and needs no writer.
#[derive(Clone, Default)]
pub struct StoreBook(Arc<Shared>);

#[derive(PartialEq)]
enum Access {
    Read,
    Edit,
    Flush,
}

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

const PURGING: &str = ".purging-";

/// A reserved sibling, even if the store's name already fills a component.
/// Keep in step with `_data_folders` in tools/h7pkg/core.py.
fn purging(dir: &Path) -> PathBuf {
    let name = dir.file_name().unwrap_or_default().to_string_lossy();
    dir.with_file_name(format!("{PURGING}{}", stable_hash(&name)))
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

    /// Honour `h7 plugin remove --purge` before loading or writing.
    /// Move the store aside first so a crash halfway through deletion
    /// cannot leave readable data without its marker.
    pub fn purge_pending(dir: &Path) -> io::Result<bool> {
        let retired = purging(dir);
        // A previous deletion may have stopped after the rename. Its
        // contents are unrelated to any new data at the live path.
        if retired.try_exists()? {
            remove_retired(&retired)?;
        }
        if !dir.join(".purge").try_exists()? {
            return Ok(false);
        }
        fs::rename(dir, &retired)?;
        remove_retired(&retired)?;
        Ok(true)
    }

    /// The shared state, including the writer's stop request.
    fn book(&self) -> MutexGuard<'_, Book> {
        self.0.book.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn opening(&self) -> MutexGuard<'_, ()> {
        self.0.opening.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn directory(&self, id: &PluginId) -> PathBuf {
        let mut dir = self.0.root.clone().unwrap_or_default();
        match &id.origin {
            Origin::Home => {}
            Origin::Builtin => dir.push("@builtin"),
            Origin::Folder(folder) => {
                dir.push("@folders");
                dir.push(stable_hash(&folder.to_string_lossy()));
            }
        }
        dir.push(directory_name(&id.name));
        dir
    }

    /// Check the marker even on cache hits. A flush waits for the writer
    /// to purge and report failure. Reads and edits need a fresh store.
    fn with<T>(
        &self,
        id: &PluginId,
        access: Access,
        f: impl FnOnce(&mut Store, bool) -> io::Result<T>,
    ) -> io::Result<T> {
        let dir = self.directory(id);
        // A cache hit need not wait for another plugin's load or purge.
        let marker = dir.join(".purge");
        if self.0.root.is_none() || !marker.try_exists()? {
            let mut book = self.book();
            let draining = book.writer != WriterState::Running;
            if let Some(store) = book.stores.get_mut(&dir) {
                return f(store, draining);
            }
        }
        // Another runtime or the writer may have finished the purge
        // while we waited. Recheck before evicting any cached data.
        let _opening = self.opening();
        let marked = self.0.root.is_some() && marker.try_exists()?;
        let mut book = self.book();
        let draining = book.writer != WriterState::Running;
        if let Some(store) = book.stores.get_mut(&dir) {
            if !marked || store.replacing {
                return f(store, draining);
            }
            if access == Access::Flush {
                if draining {
                    return Err(io::Error::other("the store writer is stopping"));
                }
                if store.writing.is_none() && store.dirty.is_none() {
                    store.changed();
                }
                return f(store, draining);
            }
            // Do not remove the marker from under an old snapshot. Give
            // the caller an empty store and let that writer retire the
            // directory before it takes any of the new changes.
            store.replace()?;
            if store.writing.is_some() {
                return f(store, draining);
            }
            book.stores.remove(&dir);
        }
        drop(book);
        let path = match self.0.root {
            Some(_) => {
                Self::purge_pending(&dir)?;
                Some(dir.join("store.json"))
            }
            None => None,
        };
        let loaded = Store::load(path.as_deref())?;
        let mut book = self.book();
        let draining = book.writer != WriterState::Running;
        f(book.stores.entry(dir).or_insert(loaded), draining)
    }

    /// Measure the new value outside the lock. Only the first change can
    /// bring the next write forward, so only that change wakes the writer.
    fn edit(&self, id: &PluginId, key: String, value: Option<Json>) -> io::Result<bool> {
        let value = match value {
            Some(v) => Some((size(&v)?, v)),
            None => None,
        };
        self.with(id, Access::Edit, |store, draining| {
            if draining {
                return Err(io::Error::other("the store writer is stopping"));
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
    fn flush(&self, id: &PluginId) -> io::Result<Option<Completion>> {
        self.with(id, Access::Flush, |store, draining| {
            if draining && store.retry {
                return Err(io::Error::other(
                    "the store could not be written before shutdown",
                ));
            }
            let pending = store.flush();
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
            let Some((dir, wait)) = book.next_write(Instant::now(), delay, max_age) else {
                match book.writer {
                    WriterState::Running => {
                        book = self.0.wake.wait(book).unwrap_or_else(|e| e.into_inner());
                    }
                    WriterState::Draining => book.retry_failed(),
                    WriterState::Retrying | WriterState::Stopped => return None,
                }
                continue;
            };
            if wait.is_zero() {
                let dir = dir.to_owned();
                let store = book.stores.get_mut(&dir)?;
                let dirty = store.dirty.take()?;
                store.writing = Some(Arc::clone(&dirty.done));
                return Some(Snapshot {
                    dir,
                    file: Arc::clone(&store.file),
                    done: dirty.done,
                    retry_purge: store.replacing,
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

    /// The previous write failed to delete a store that a plugin has
    /// already started replacing. Finish the deletion before saving it.
    fn retry_purge(&self, dir: &Path) -> io::Result<()> {
        let _opening = self.opening();
        Self::purge_pending(dir)?;
        if let Some(store) = self.book().stores.get_mut(dir) {
            store.replacing = false;
        }
        Ok(())
    }

    /// A marker can arrive while a file is syncing. Check before
    /// publishing success, including to a flush which joined mid-write.
    fn finish_write(&self, dir: &Path, saved: StoreWrite) -> io::Result<StoreWrite> {
        if matches!(saved, StoreWrite::Written) && !dir.join(".purge").try_exists()? {
            return Ok(saved);
        }
        // Forget stale data even if deletion fails after the rename.
        // A replacement opened during this write is already fresh.
        if let Some(store) = self.book().stores.get_mut(dir)
            && !store.replacing
        {
            store.replace()?;
        }
        Self::purge_pending(dir)?;
        Ok(StoreWrite::Purged)
    }

    /// The server's single writer calls this in a loop. Writes one due
    /// snapshot outside the lock. False when the book has drained.
    pub fn write_next(
        &self,
        delay: Duration,
        max_age: Duration,
        write: impl FnOnce(&Path, &[u8]) -> io::Result<StoreWrite>,
    ) -> bool {
        let Some(Snapshot {
            dir,
            file,
            done,
            retry_purge,
        }) = self.snapshot(delay, max_age)
        else {
            return false;
        };
        let empty = file.data.is_empty();
        let bytes = serde_json::to_vec(file.as_ref());
        // Let changes reuse the data while the writer waits on the disk.
        drop(file);
        let result = bytes.map_err(io::Error::other).and_then(|bytes| {
            if retry_purge {
                self.retry_purge(&dir)?;
                // A failed deletion with no replacement data has nothing
                // to write. Do not recreate the directory we just removed.
                if empty {
                    return Ok(StoreWrite::Written);
                }
            }
            write(&dir, &bytes)
        });
        let _opening = self.opening();
        let result = result.and_then(|saved| self.finish_write(&dir, saved));
        let mut book = self.book();
        if matches!(result, Ok(StoreWrite::Purged))
            && book.stores.get(&dir).is_some_and(|s| s.dirty.is_none())
        {
            book.stores.remove(&dir);
        } else if let Some(store) = book.stores.get_mut(&dir) {
            store.writing = None;
            if result.is_ok() {
                store.replacing = false;
            }
            // A newer change already includes this snapshot.
            store.retry = result.is_err() && store.dirty.is_none();
        }
        let _ = done.set(match result {
            Ok(StoreWrite::Purged) => Err(PURGED.into()),
            Ok(StoreWrite::Written) => Ok(()),
            Err(e) => Err(e.to_string()),
        });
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
    r.store
        .with(acting(r)?, Access::Read, |s, _| Ok(f(s)))
        .map_err(|e| error::throw(Code::StoreIo, e))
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
            let error = match r.store.edit(acting(&r)?, k, Some(value)) {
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
            r.store
                .edit(acting(&r)?, k, None)
                .map_err(|e| error::throw(Code::StoreIo, e))?;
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

/// How soon to check back when the writer has not answered yet.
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
    match r.store.flush(&owner) {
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
        assert!(book.edit(&p, "new".into(), Some(Json::Null)).unwrap());
        assert!(!retired.exists());
        assert!(!StoreBook::purge_pending(&dir).unwrap());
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
        assert!(book.edit(&p, "new".into(), Some(Json::Null)).unwrap());
        assert!(!retired.exists());
        assert!(!dir.exists());
    }

    #[test]
    fn a_flush_joining_a_write_after_a_purge_marker_cannot_succeed() {
        let home = tempfile::tempdir().unwrap();
        let book = StoreBook::new(home.path());
        let p = plugin("p");
        assert!(book.edit(&p, "old".into(), Some(Json::Null)).unwrap());
        let first = book.flush(&p).unwrap().unwrap();
        let mut joined = None;
        assert!(
            book.write_next(Duration::ZERO, Duration::ZERO, |dir, bytes| {
                fs::create_dir_all(dir)?;
                fs::write(dir.join("store.json"), bytes)?;
                // The marker arrives after the writer's initial check, while
                // the old snapshot is still in flight.
                fs::write(dir.join(".purge"), "")?;
                joined = book.flush(&p)?;
                Ok(StoreWrite::Written)
            })
        );
        assert!(joined.unwrap().get().unwrap().is_err());
        assert!(first.get().unwrap().is_err());
        assert!(!book.directory(&p).exists());
    }

    #[test]
    fn a_replacement_write_survives_the_old_snapshot_and_its_purge() {
        let home = tempfile::tempdir().unwrap();
        let book = StoreBook::new(home.path());
        let p = plugin("p");
        assert!(book.edit(&p, "old".into(), Some(Json::Null)).unwrap());
        let mut replacement = None;
        assert!(
            book.write_next(Duration::ZERO, Duration::ZERO, |dir, bytes| {
                fs::create_dir_all(dir)?;
                // Both the in-flight and queued snapshots predate the purge.
                assert!(book.edit(&p, "queued".into(), Some(Json::Null))?);
                let queued = book.flush(&p)?.unwrap();
                fs::write(dir.join(".purge"), "")?;
                assert!(book.edit(&p, "new".into(), Some(Json::Null))?);
                assert!(queued.get().unwrap().is_err());
                replacement = book.flush(&p)?;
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
    fn shutdown_retries_and_reports_a_purge_that_cannot_finish() {
        let home = tempfile::tempdir().unwrap();
        let book = StoreBook::new(home.path());
        let p = plugin("p");
        let dir = book.directory(&p);
        assert!(book.edit(&p, "old".into(), Some(Json::Null)).unwrap());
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
        assert!(book.edit(&p, "old".into(), Some(Json::Null)).unwrap());
        let old = book.flush(&p).unwrap().unwrap();
        assert!(book.write_next(Duration::ZERO, Duration::ZERO, |dir, _| {
            fs::create_dir_all(dir)?;
            fs::write(dir.join(".purge"), "")?;
            assert!(book.edit(&p, "new".into(), Some(Json::Null))?);
            fs::write(&retired, "blocks the rename")?;
            Ok(StoreWrite::Written)
        }));
        assert!(old.get().unwrap().is_err());
        fs::remove_file(retired).unwrap();
        let new = book.flush(&p).unwrap().unwrap();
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
            let mut store = Store::load(None).unwrap();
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
            assert!(book.edit(&p, "k".into(), Some(Json::Null)).unwrap());
            let flush = book.flush(&p).unwrap().unwrap();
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
    fn drain_tries_queued_stores_before_retrying_each_failure_once() {
        let home = tempfile::tempdir().unwrap();
        let book = StoreBook::new(home.path());
        let (p, q) = (plugin("p"), plugin("q"));
        for id in [&p, &q] {
            assert!(book.edit(id, "k".into(), Some(Json::Null)).unwrap());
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
            assert!(book.edit(id, "k".into(), Some(Json::Null)).unwrap());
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
