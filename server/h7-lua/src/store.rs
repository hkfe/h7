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
}

/// A plugin's latest data. It may change while a write is under way.
struct Store {
    file: Arc<File>,
    bytes: usize,
    quota: usize,
    dirty: Option<Dirty>,
    writing: Option<Completion>,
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
            retry: false,
        })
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
    /// The plugin was removed with its data. Forget the cached store too.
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

/// A reserved sibling, even if the store's name already fills a component.
fn purging(dir: &Path) -> PathBuf {
    let name = dir.file_name().unwrap_or_default().to_string_lossy();
    dir.with_file_name(format!(".purging-{}", stable_hash(&name)))
}

impl StoreBook {
    /// Stores below `home/plugin-data`, read on first use. The server
    /// runs [`Self::write_next`] on its writer thread.
    pub fn new(home: impl AsRef<Path>) -> Self {
        Self(Arc::new(Shared {
            root: Some(home.as_ref().join("plugin-data")),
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
        if dir.join(".purge").try_exists()? {
            fs::rename(dir, &retired)?;
        } else if !retired.try_exists()? {
            return Ok(false);
        }
        #[cfg(unix)]
        if let Some(parent) = dir.parent() {
            fs::File::open(parent)?.sync_all()?;
        }
        fs::remove_dir_all(retired)?;
        Ok(true)
    }

    /// The shared state, including the writer's stop request.
    fn book(&self) -> MutexGuard<'_, Book> {
        self.0.book.lock().unwrap_or_else(|e| e.into_inner())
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

    /// Load outside the lock. A runtime that got here first wins.
    fn with<T>(
        &self,
        id: &PluginId,
        f: impl FnOnce(&mut Store, bool) -> io::Result<T>,
    ) -> io::Result<T> {
        let dir = self.directory(id);
        let mut book = self.book();
        let draining = book.writer != WriterState::Running;
        if let Some(store) = book.stores.get_mut(&dir) {
            return f(store, draining);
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
        self.with(id, |store, draining| {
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
        let pending = self.with(id, |store, draining| {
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
        })?;
        if pending.is_some() || self.0.root.is_none() {
            return Ok(pending);
        }
        self.flush_purge(&self.directory(id))
    }

    /// A clean cached store can have been marked since its last
    /// write. Check outside the lock and let the writer delete it.
    fn flush_purge(&self, dir: &Path) -> io::Result<Option<Completion>> {
        if !dir.join(".purge").try_exists()? {
            return Ok(None);
        }
        let mut book = self.book();
        if book.writer != WriterState::Running {
            return Err(io::Error::other("the store writer is stopping"));
        }
        let store = book
            .stores
            .get_mut(dir)
            .ok_or_else(|| io::Error::other("the plugin's data was purged"))?;
        if store.writing.is_none() && store.dirty.is_none() {
            store.changed();
        }
        self.0.wake.notify_one();
        Ok(store.flush())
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

    /// The server's single writer calls this in a loop. Writes one due
    /// snapshot outside the lock. False when the book has drained.
    pub fn write_next(
        &self,
        delay: Duration,
        max_age: Duration,
        write: impl FnOnce(&Path, &[u8]) -> io::Result<StoreWrite>,
    ) -> bool {
        let Some(Snapshot { dir, file, done }) = self.snapshot(delay, max_age) else {
            return false;
        };
        let bytes = serde_json::to_vec(file.as_ref());
        // Let changes reuse the data while the writer waits on the disk.
        drop(file);
        let result = bytes
            .map_err(io::Error::other)
            .and_then(|bytes| write(&dir, &bytes));
        let mut book = self.book();
        let result = match result {
            Ok(StoreWrite::Purged) => {
                let why = "the plugin's data was purged";
                if let Some(store) = book.stores.remove(&dir)
                    && let Some(dirty) = store.dirty
                {
                    let _ = dirty.done.set(Err(why.into()));
                }
                Err(why.into())
            }
            other => {
                if let Some(store) = book.stores.get_mut(&dir) {
                    store.writing = None;
                    // A newer change already includes this snapshot.
                    store.retry = other.is_err() && store.dirty.is_none();
                }
                other.map(|_| ()).map_err(|e| e.to_string())
            }
        };
        let _ = done.set(result);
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
        .with(acting(r)?, |s, _| Ok(f(s)))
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
