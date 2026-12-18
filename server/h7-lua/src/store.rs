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
        if value.is_some() && bytes > self.quota {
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

/// All the stores, keyed by their directories under `plugin-data`.
#[derive(Default)]
struct Book {
    stores: BTreeMap<PathBuf, Store>,
    draining: bool,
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

/// A stable hash of the folder key's UTF-8 bytes (FNV-1a, 128 bits).
/// These directory names must stay the same across Rust versions.
fn folder_hash(folder: &Path) -> String {
    let mut hash = 0x6c62272e07bb014262b821756295c58d_u128;
    for byte in folder.to_string_lossy().bytes() {
        hash ^= u128::from(byte);
        hash = hash.wrapping_mul(0x0000000001000000000000000000013b);
    }
    format!("{hash:032x}")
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

    /// The shared state, including the writer's stop request.
    fn book(&self) -> MutexGuard<'_, Book> {
        self.0.book.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// A loose script's name also becomes a directory name. In particular
    /// a script named `...luau` must never take us up a directory.
    fn directory(&self, id: &PluginId) -> io::Result<PathBuf> {
        let name = &id.name;
        if name.is_empty()
            || name.ends_with(['.', ' '])
            || name.contains(['/', '\\', ':'])
            || name.eq_ignore_ascii_case("@folders")
        {
            return Err(io::Error::other("invalid plugin directory name"));
        }
        let mut dir = self.0.root.clone().unwrap_or_default();
        if let Origin::Folder(folder) = &id.origin {
            dir.push("@folders");
            dir.push(folder_hash(folder));
        }
        Ok(dir.join(name))
    }

    /// Load outside the lock. A runtime that got here first wins.
    fn with<T>(
        &self,
        id: &PluginId,
        f: impl FnOnce(&mut Store, bool) -> io::Result<T>,
    ) -> io::Result<T> {
        let dir = self.directory(id)?;
        let mut book = self.book();
        let draining = book.draining;
        if let Some(store) = book.stores.get_mut(&dir) {
            return f(store, draining);
        }
        drop(book);
        let path = self.0.root.as_ref().map(|_| dir.join("store.json"));
        let loaded = Store::load(path.as_deref())?;
        let mut book = self.book();
        let draining = book.draining;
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
        self.with(id, |store, draining| {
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
        book.draining = true;
        for store in book.stores.values_mut() {
            if store.retry {
                store.changed();
            }
        }
        self.0.wake.notify_one();
    }

    /// Wait for the next due store. A flush or drain bypasses both deadlines.
    fn snapshot(
        &self,
        delay: Duration,
        max_age: Duration,
    ) -> Option<(PathBuf, Arc<File>, Completion)> {
        self.0.root.as_ref()?;
        let mut book = self.book();
        loop {
            let draining = book.draining;
            let next = book
                .stores
                .iter_mut()
                .filter_map(|(dir, store)| {
                    let dirty = store.dirty.as_ref()?;
                    let due = if draining || dirty.flush {
                        dirty.first
                    } else {
                        (dirty.last + delay).min(dirty.first + max_age)
                    };
                    Some((due, dir, store))
                })
                .min_by_key(|(due, ..)| *due);
            let Some((due, dir, store)) = next else {
                if draining {
                    return None;
                }
                book = self.0.wake.wait(book).unwrap_or_else(|e| e.into_inner());
                continue;
            };
            let wait = due.saturating_duration_since(Instant::now());
            if wait.is_zero()
                && let Some(dirty) = store.dirty.take()
            {
                store.writing = Some(Arc::clone(&dirty.done));
                return Some((dir.clone(), Arc::clone(&store.file), dirty.done));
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
        let Some((dir, file, done)) = self.snapshot(delay, max_age) else {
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
