//! Storage (apis/storage, design spec 5.2 and 8.2): typed, named stores,
//! replacing h7-lua's `store.rs` key/value book.
//!
//! - `plugin.toml` declares each store: its scope (`global`, `folder`,
//!   `thread`), version, schema, `record` and `inherit`. One quota covers
//!   all of a plugin's stores.
//! - A write is checked against the schema (`h7/store_schema`) and the
//!   quota (`h7/store_quota`) and refused whole: the old value stays.
//! - A folder or thread store is narrowed with `For` first. A thread
//!   store follows its chat: [`StorageService::chat_moved`] moves it when
//!   the chat's id changes, and [`StorageService::forked`] copies it to a
//!   fork when the store says `inherit = true`. A plugin that is not
//!   open is changed in its file, which keeps what it needs of the
//!   declarations (each store's scope and `inherit`, the quota).
//! - Values keep the version they were written at. Reading one from an
//!   older version runs the plugin's `Storage:Migrate` functions, one
//!   version at a time, and keeps the result. A migration that fails, is
//!   missing, or gives a value the schema refuses keeps the old data and
//!   turns the store off (`h7/store_off`) with a notice. A store that
//!   is off reads as empty (`Get` nil, `Keys` none), refuses writes with
//!   `(false, h7/store_off)` and ignores `Remove`: its data stays as it
//!   was, and never raises.
//! - A thread whose agent has not started has no chat yet: a thread store
//!   narrowed to it reads as empty and refuses writes with
//!   `(false, h7/store_no_chat)` until it has one.
//! - Version 0 is v1's data: a store with a migration from 0 takes in the
//!   plugin's v1 `h7.store` keys (a global store) or its per-chat meta (a
//!   thread store) once, on its first use, and migrates each value when
//!   it is read.
//! - Writes are in memory at once. [`StorageService::write_due`], on the
//!   server's writer, writes each changed plugin's file whole; a write
//!   that fails (a full disk) keeps the old file and the memory, and is
//!   tried again on the next call.

pub mod book;
mod schema;

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::sync::{Arc, Mutex, MutexGuard};

use h7_protocol::Level;
use mlua::{Function, Lua, Value};
use serde_json::Value as Json;

use book::{Book, Entry, FORMAT, File, Persist, V1Data};

use super::api::{Grant, StorageHost, Store, StoreUsage, bad_argument, thrown};
use super::log::Notices;
use super::value::read_value;
use super::{Targets, error_value};

pub const STORE_SCHEMA: &str = "h7/store_schema";
pub const STORE_QUOTA: &str = "h7/store_quota";
pub const STORE_OFF: &str = "h7/store_off";
pub const STORE_NO_CHAT: &str = "h7/store_no_chat";

/// Why a thread store refuses a thread with no chat yet.
const NO_CHAT: &str = "the thread has no chat yet: its agent has not started";

/// Whether `e` is the [`STORE_NO_CHAT`] a target lookup raises.
fn no_chat(e: &mlua::Error) -> bool {
    matches!(e, mlua::Error::RuntimeError(m) if m.starts_with(STORE_NO_CHAT))
}

/// What a write gives for a thread with no chat yet.
fn no_chat_answer(lua: &Lua, _e: mlua::Error) -> mlua::Result<(bool, Value)> {
    StorageService::answer(lua, Err((STORE_NO_CHAT, NO_CHAT.to_string())))
}

/// The Storage host. Clones share the books.
#[derive(Clone)]
pub struct StorageService {
    books: Arc<Mutex<BTreeMap<String, Book>>>,
    /// One lock per plugin, held from taking a book's bytes to marking
    /// them saved (so two writes of one plugin never land out of order),
    /// across a close, and across opening or changing a closed plugin's
    /// file. Taken before `books`, never while holding it.
    saving: Arc<Mutex<BTreeMap<String, Arc<Mutex<()>>>>>,
    /// Moves and forks for a plugin whose file could not be read when
    /// they came, in order: done when it is read next (an open, or the
    /// next move or fork). Changed under the plugin's own lock.
    pending: Arc<Mutex<BTreeMap<String, Waiting>>>,
    persist: Arc<dyn Persist>,
    v1: Arc<dyn V1Data>,
    targets: Arc<dyn Targets>,
    notices: Arc<dyn Notices>,
}

/// At most this many chat changes wait for one plugin's file.
const MAX_WAITING: usize = 10_000;

/// The chat changes waiting for one plugin's file to be read.
#[derive(Default)]
struct Waiting {
    changes: Vec<ChatChange>,
    /// The unreadable file was noticed: not again until it is read.
    told: bool,
    /// Changes were dropped over `MAX_WAITING`, with a notice.
    dropped: bool,
}

/// A change to every plugin's thread stores.
#[derive(Clone, PartialEq)]
enum ChatChange {
    /// Chat `.0` is now `.1`.
    Moved(String, String),
    /// Chat `.1` was forked from `.0`.
    Forked(String, String),
}

/// The VM's migrations, by store and the version they start from.
#[derive(Default)]
struct Migrations(RefCell<BTreeMap<(String, u32), Function>>);

/// Where a store's values go: the store and, once narrowed, the target.
#[derive(Clone)]
struct Place {
    plugin: String,
    store: String,
    target: Option<Target>,
}

/// A narrowed store's target.
#[derive(Clone)]
enum Target {
    /// Kept as is: a global store's `""`, a folder's key.
    Key(String),
    /// A chat (a Session or an id), looked up on each use, so the store
    /// follows the chat when its id changes.
    Chat(Value),
}

/// Why a write was refused: its code and message.
type Refused = (&'static str, String);

/// Looks a call's target up as it is now. Called again after Lua runs,
/// so a chat that moved meanwhile is followed.
type At<'a> = &'a dyn Fn(&Lua) -> mlua::Result<String>;

impl StorageService {
    pub fn new(
        persist: Arc<dyn Persist>,
        v1: Arc<dyn V1Data>,
        targets: Arc<dyn Targets>,
        notices: Arc<dyn Notices>,
    ) -> Self {
        Self {
            books: Arc::default(),
            saving: Arc::default(),
            pending: Arc::default(),
            persist,
            v1,
            targets,
            notices,
        }
    }

    fn books(&self) -> MutexGuard<'_, BTreeMap<String, Book>> {
        self.books.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn pending(&self) -> MutexGuard<'_, BTreeMap<String, Waiting>> {
        self.pending.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Plugin `plugin`'s own lock.
    fn saving(&self, plugin: &str) -> Arc<Mutex<()>> {
        let mut locks = self.saving.lock().unwrap_or_else(|e| e.into_inner());
        Arc::clone(locks.entry(plugin.to_string()).or_default())
    }

    /// Plugin `plugin` loads, with `[storage] quota` and its declared
    /// stores. Its file is read now. A file that cannot be read is left
    /// alone, never written, and its stores are off.
    ///
    /// A book still open with changes not yet written (a close that
    /// failed) is kept: only its quota and stores are new.
    pub fn open(&self, plugin: &str, quota: u64, stores: BTreeMap<String, Store>) {
        let lock = self.saving(plugin);
        let _saving = lock.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(book) = (self.books().get_mut(plugin))
            .filter(|b| b.unreadable.is_none() && b.changes != b.saved)
        {
            book.quota = quota;
            book.stores = stores;
            book.recount();
            book.off.clear();
            book.closed = false;
            return;
        }
        let loaded = match self.persist.load(plugin) {
            Ok(None) => Ok(File {
                format: FORMAT,
                ..File::default()
            }),
            Ok(Some(bytes)) => serde_json::from_slice::<File>(&bytes)
                .map_err(|e| e.to_string())
                .and_then(|f| match f.format {
                    FORMAT => Ok(f),
                    n => Err(format!("unknown format {n}")),
                }),
            Err(e) => Err(e.to_string()),
        };
        let book = match loaded {
            Ok(file) => {
                let mut book = Book::new(quota, stores, file);
                // A file from before the declarations were kept in it, or
                // from older ones, is written with the new ones.
                if book.stamp() {
                    book.changes += 1;
                }
                let pending = self.pending().remove(plugin).unwrap_or_default();
                for change in &pending.changes {
                    self.apply(plugin, &mut book, change);
                }
                book
            }
            Err(why) => {
                let why = format!("its storage.json cannot be read ({why})");
                self.notices
                    .notice(format!("{plugin}: {STORE_OFF}: {why}"), Level::Error);
                let mut book = Book::new(quota, stores, File::default());
                book.unreadable = Some(why);
                book
            }
        };
        self.books().insert(plugin.to_string(), book);
    }

    /// The plugin unloaded. Its changes are written first if they can be;
    /// a failure is returned and the book is kept for a later try. A
    /// change made while the file is written is written too, before the
    /// book goes.
    pub fn close(&self, plugin: &str) -> io::Result<()> {
        let lock = self.saving(plugin);
        let _saving = lock.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            let (changes, bytes) = {
                let mut books = self.books();
                let Some(book) = books.get_mut(plugin) else {
                    return Ok(());
                };
                let Some(due) = book.due() else {
                    books.remove(plugin);
                    return Ok(());
                };
                due
            };
            let saved = bytes.and_then(|b| self.persist.save(plugin, &b));
            let mut books = self.books();
            let Some(book) = books.get_mut(plugin) else {
                return saved;
            };
            if let Err(e) = saved {
                // Kept only until `write_due` writes it.
                book.closed = true;
                return Err(e);
            }
            book.saved = book.saved.max(changes);
        }
    }

    /// Writes every plugin with changes. Each failure is returned, and its
    /// changes stay in memory for the next call.
    pub fn write_due(&self) -> Vec<(String, io::Error)> {
        let plugins: Vec<String> = self.books().keys().cloned().collect();
        let mut failed = Vec::new();
        for plugin in plugins {
            if let Err(e) = self.write_one(&plugin) {
                failed.push((plugin, e));
            }
        }
        failed
    }

    fn write_one(&self, plugin: &str) -> io::Result<()> {
        let lock = self.saving(plugin);
        let _saving = lock.lock().unwrap_or_else(|e| e.into_inner());
        let Some((changes, bytes)) = self.books().get_mut(plugin).and_then(Book::due) else {
            return Ok(());
        };
        self.persist.save(plugin, &bytes?)?;
        let mut books = self.books();
        if let Some(book) = books.get_mut(plugin) {
            book.saved = book.saved.max(changes);
            // A closed plugin's book was kept only for this write.
            if book.closed && book.saved == book.changes {
                books.remove(plugin);
            }
        }
        Ok(())
    }

    /// A chat's id changed (a rename that re-keys it, or an alias settled):
    /// its thread stores move with it, in every plugin that has them,
    /// open or not. A key `to` has already keeps its value there, as it
    /// was written under the chat's current id.
    pub fn chat_moved(&self, from: &str, to: &str) {
        if from == to {
            return;
        }
        self.each_book(ChatChange::Moved(from.into(), to.into()));
    }

    /// Chat `to` was forked from `from`: thread stores that say
    /// `inherit = true` copy `from`'s values, in every plugin that has
    /// them, open or not. A copy that does not fit the plugin's quota is
    /// left out, with a notice.
    pub fn forked(&self, from: &str, to: &str) {
        self.each_book(ChatChange::Forked(from.into(), to.into()));
    }

    fn apply(&self, plugin: &str, book: &mut Book, change: &ChatChange) {
        match change {
            ChatChange::Moved(from, to) => {
                book.move_chat(from, to);
            }
            ChatChange::Forked(from, to) => {
                for store in book.fork_chat(from, to) {
                    self.notices.notice(
                        format!("{plugin}: {STORE_QUOTA}: the fork did not get all of {store}"),
                        Level::Warn,
                    );
                }
            }
        }
    }

    /// Runs `change` on each plugin's book: the open one, or for a
    /// plugin not open, one read from its file and written back. A file
    /// that cannot be read gives a notice and keeps the change pending
    /// until it is read. One that cannot be written gives a notice, and
    /// its book is kept in memory, as a failed close keeps it:
    /// `write_due` tries it again and `open` takes it up.
    fn each_book(&self, change: ChatChange) {
        let mut plugins: BTreeSet<String> = self.books().keys().cloned().collect();
        match self.persist.plugins() {
            Ok(found) => plugins.extend(found),
            Err(e) => self.notices.notice(
                format!("storage: closed plugins' thread stores were not changed: {e}"),
                Level::Error,
            ),
        }
        for plugin in plugins {
            let lock = self.saving(&plugin);
            let _saving = lock.lock().unwrap_or_else(|e| e.into_inner());
            let unreadable = {
                let mut books = self.books();
                match books.get_mut(&plugin) {
                    // Its file was not read: kept for when it is.
                    Some(book) if book.unreadable.is_some() => true,
                    Some(book) => {
                        self.apply(&plugin, book, &change);
                        continue;
                    }
                    None => false,
                }
            };
            if unreadable {
                self.wait(&plugin, &change);
                continue;
            }
            if let Err(why) = self.change_closed(&plugin, &change) {
                self.notices
                    .notice(format!("{plugin}: {why}"), Level::Error);
            }
        }
    }

    /// Keeps `change` until the plugin's file is read. The same change
    /// twice in a row is kept once; past `MAX_WAITING` changes are
    /// dropped, with one notice. The caller holds the plugin's lock.
    fn wait(&self, plugin: &str, change: &ChatChange) {
        let mut pending = self.pending();
        let waiting = pending.entry(plugin.to_string()).or_default();
        if waiting.changes.last() == Some(change) {
            return;
        }
        if waiting.changes.len() < MAX_WAITING {
            waiting.changes.push(change.clone());
            return;
        }
        if !std::mem::replace(&mut waiting.dropped, true) {
            drop(pending);
            self.notices.notice(
                format!(
                    "{plugin}: its storage.json cannot be read and {MAX_WAITING} chat changes wait: later ones are lost"
                ),
                Level::Error,
            );
        }
    }

    /// `change`, after any pending ones, on a closed plugin's file. The
    /// caller holds its lock. A file that cannot be read keeps the
    /// change waiting and is noticed once until it is read.
    fn change_closed(&self, plugin: &str, change: &ChatChange) -> Result<(), String> {
        let loaded = match self.persist.load(plugin) {
            // No file: no thread stores to change.
            Ok(None) => return Ok(()),
            Ok(Some(bytes)) => serde_json::from_slice::<File>(&bytes)
                .map_err(|e| e.to_string())
                .and_then(|f| match f.format {
                    FORMAT => Ok(f),
                    n => Err(format!("unknown format {n}")),
                }),
            Err(e) => Err(e.to_string()),
        };
        let file = match loaded {
            Ok(file) => file,
            Err(why) => {
                self.wait(plugin, change);
                let told = (self.pending().get_mut(plugin))
                    .is_some_and(|w| std::mem::replace(&mut w.told, true));
                if told {
                    return Ok(());
                }
                return Err(format!(
                    "its storage.json cannot be read ({why}): its thread stores change when it can"
                ));
            }
        };
        let mut changes = self.pending().remove(plugin).unwrap_or_default().changes;
        changes.push(change.clone());
        let mut book = Book::closed(file);
        for change in &changes {
            self.apply(plugin, &mut book, change);
        }
        let Some((_, bytes)) = book.due() else {
            return Ok(());
        };
        let saved = bytes.and_then(|b| self.persist.save(plugin, &b));
        if let Err(e) = saved {
            // Kept, so the change is not lost: written by `write_due`.
            self.books().insert(plugin.to_string(), book);
            return Err(format!("its thread stores' file was not written: {e}"));
        }
        Ok(())
    }

    /// The store's declaration, or why the plugin may not use it.
    fn declared(&self, plugin: &str, store: &str) -> mlua::Result<Store> {
        let books = self.books();
        let book = (books.get(plugin))
            .ok_or_else(|| bad_argument(format!("{plugin} has no storage open")))?;
        let decl = (book.stores.get(store))
            .ok_or_else(|| bad_argument(format!("{store} is not a declared store")))?;
        Ok(decl.clone())
    }

    /// Why the store is off, if it is.
    fn off(book: &Book, store: &str) -> Option<String> {
        if let Some(why) = &book.unreadable {
            return Some(why.clone());
        }
        (book.off.get(store)).map(|why| format!("{store} is off: {why}"))
    }

    /// [`Self::off`] for plugin `plugin`'s book.
    fn off_now(&self, plugin: &str, store: &str) -> Option<String> {
        (self.books().get(plugin)).and_then(|book| Self::off(book, store))
    }

    /// Turns the store off, with a notice: the data stays as it is.
    fn turn_off(&self, plugin: &str, store: &str, why: String) {
        if let Some(book) = self.books().get_mut(plugin) {
            book.off.insert(store.to_string(), why.clone());
        }
        let message = format!("{store} is off: {why}");
        self.notices
            .notice(format!("{plugin}: {STORE_OFF}: {message}"), Level::Error);
    }

    /// Takes in the v1 data once, if the store has a migration from 0.
    fn import(&self, lua: &Lua, plugin: &str, store: &str) -> mlua::Result<()> {
        let from_v1 = (lua.app_data_ref::<Migrations>())
            .is_some_and(|m| m.0.borrow().contains_key(&(store.to_string(), 0)));
        if !from_v1 {
            return Ok(());
        }
        let decl = self.declared(plugin, store)?;
        {
            let books = self.books();
            let done = (books.get(plugin))
                .and_then(|b| b.file.stores.get(store))
                .is_some_and(|d| d.imported);
            if done {
                return Ok(());
            }
        }
        // (target, key, value)
        let mut found: Vec<(String, String, Json)> = Vec::new();
        match decl.scope.as_str() {
            "global" => {
                let data = self.v1.store(plugin);
                if decl.record {
                    if !data.is_empty() {
                        found.push((String::new(), String::new(), Json::Object(data)));
                    }
                } else {
                    found.extend(data.into_iter().map(|(k, v)| (String::new(), k, v)));
                }
            }
            "thread" => {
                for (chat, meta) in self.v1.chat_meta(plugin) {
                    if decl.record {
                        found.push((chat, String::new(), Json::Object(meta)));
                    } else {
                        found.extend(meta.into_iter().map(|(k, v)| (chat.clone(), k, v)));
                    }
                }
            }
            _ => {}
        }
        // Each chat at its id now, so a chat moved since v1 is followed.
        // Looked up with no lock held, as a write's target is.
        if decl.scope == "thread" {
            for (chat, _, _) in &mut found {
                let id = Value::String(lua.create_string(chat.as_str())?);
                if let Some(now) = self.targets.chat(lua, &id) {
                    *chat = now;
                }
            }
        }
        let mut books = self.books();
        let Some(book) = books.get_mut(plugin) else {
            return Ok(());
        };
        for (target, key, d) in found {
            if book.entry(store, &target, &key).is_some() {
                continue;
            }
            // v1 data was within v1's quota: take it in whole.
            book.force(store, &target, &key, Entry { v: 0, d });
        }
        book.file
            .stores
            .entry(store.to_string())
            .or_default()
            .imported = true;
        book.changes += 1;
        Ok(())
    }

    /// The value at `key`, migrated to the store's version. None when the
    /// store is off.
    fn read(&self, lua: &Lua, place: &Place, at: At, key: &str) -> mlua::Result<Option<Json>> {
        let (plugin, store) = (place.plugin.as_str(), place.store.as_str());
        self.import(lua, plugin, store)?;
        let target = at(lua)?;
        let (entry, decl) = {
            let books = self.books();
            let book = (books.get(plugin))
                .ok_or_else(|| bad_argument(format!("{plugin} has no storage open")))?;
            if Self::off(book, store).is_some() {
                return Ok(None);
            }
            let decl = (book.stores.get(store))
                .ok_or_else(|| bad_argument(format!("{store} is not a declared store")))?;
            (book.entry(store, &target, key).cloned(), decl.clone())
        };
        let Some(entry) = entry else {
            return Ok(None);
        };
        if entry.v == decl.version {
            return Ok(Some(entry.d));
        }
        if entry.v > decl.version {
            let why = format!("its data is from a newer version ({})", entry.v);
            self.turn_off(plugin, store, why);
            return Ok(None);
        }
        let mut value = h7_lua::json::decode(lua, &entry.d)?;
        for from in entry.v..decl.version {
            let migration = (lua.app_data_ref::<Migrations>())
                .and_then(|m| m.0.borrow().get(&(store.to_string(), from)).cloned());
            let Some(migration) = migration else {
                let why = format!("no migration from version {from}");
                self.turn_off(plugin, store, why);
                return Ok(None);
            };
            value = match migration.call::<Value>(value) {
                Ok(v) => v,
                Err(e) => {
                    let why = format!("the migration from version {from} failed: {e}");
                    self.turn_off(plugin, store, why);
                    return Ok(None);
                }
            };
        }
        let checked = h7_lua::json::encode(lua, &value)
            .map_err(|e| e.to_string())
            .and_then(|json| schema::check(&decl.schema, &json));
        let json = match checked {
            Ok(json) => json,
            Err(e) => {
                let why = format!("a migrated value does not fit the schema: {e}");
                self.turn_off(plugin, store, why);
                return Ok(None);
            }
        };
        let migrated = Entry {
            v: decl.version,
            d: json.clone(),
        };
        // The migrations ran Lua with no lock held: the chat may have
        // moved, or the value changed, meanwhile. Keep the result only
        // where the value it came from still is.
        let target = at(lua)?;
        if let Some(book) = self.books().get_mut(plugin)
            && book.entry(store, &target, key) == Some(&entry)
        {
            // A migrated value may grow past the quota: keep it anyway, so
            // the plugin's data is never lost to a migration.
            book.force(store, &target, key, migrated);
        }
        Ok(Some(json))
    }

    /// Sets (`Some`) or removes the value at `key`. `Err` for an error to
    /// raise, `Ok(Err)` for a write refused.
    fn write(
        &self,
        lua: &Lua,
        place: &Place,
        target: &str,
        key: &str,
        value: Option<Value>,
    ) -> mlua::Result<Result<(), Refused>> {
        let (plugin, store) = (place.plugin.as_str(), place.store.as_str());
        self.import(lua, plugin, store)?;
        let decl = self.declared(plugin, store)?;
        let json = match value {
            None | Some(Value::Nil) => None,
            Some(value) => {
                let json = match h7_lua::json::encode(lua, &value) {
                    Ok(json) => json,
                    Err(e) => return Ok(Err((STORE_SCHEMA, e.to_string()))),
                };
                match schema::check(&decl.schema, &json) {
                    Ok(json) => Some(json),
                    Err(e) => return Ok(Err((STORE_SCHEMA, format!("{store}: {e}")))),
                }
            }
        };
        let mut books = self.books();
        let book = (books.get_mut(plugin))
            .ok_or_else(|| bad_argument(format!("{plugin} has no storage open")))?;
        if let Some(why) = Self::off(book, store) {
            return Ok(Err((STORE_OFF, why)));
        }
        let entry = json.map(|d| Entry { v: decl.version, d });
        if book.put(store, target, key, entry) {
            Ok(Ok(()))
        } else {
            let quota = book.quota;
            Ok(Err((
                STORE_QUOTA,
                format!("{store}: the plugin's stores would pass their quota ({quota} bytes)"),
            )))
        }
    }

    fn keys(
        &self,
        lua: &Lua,
        place: &Place,
        target: &str,
        prefix: &str,
    ) -> mlua::Result<Vec<String>> {
        self.import(lua, &place.plugin, &place.store)?;
        let books = self.books();
        let book = (books.get(&place.plugin))
            .ok_or_else(|| bad_argument(format!("{} has no storage open", place.plugin)))?;
        if Self::off(book, &place.store).is_some() {
            return Ok(Vec::new());
        }
        Ok((book.file.stores.get(&place.store))
            .and_then(|d| d.targets.get(target))
            .map(|keys| {
                keys.range(prefix.to_string()..)
                    .take_while(|(k, _)| k.starts_with(prefix))
                    .map(|(k, _)| k.clone())
                    .collect()
            })
            .unwrap_or_default())
    }

    /// The target a `For` or a record call names, as kept.
    fn target(&self, lua: &Lua, scope: &str, target: &Value) -> mlua::Result<String> {
        match (scope, target) {
            ("global", Value::String(s)) if s.as_bytes().is_empty() => Ok(String::new()),
            ("global", _) => Err(bad_argument("a global store's only target is \"\"")),
            ("thread", Value::String(_) | Value::Table(_)) => match self.targets.chat(lua, target) {
                Some(chat) => Ok(chat),
                None if self.targets.chat_pending(lua, target) => Err(thrown(STORE_NO_CHAT, NO_CHAT)),
                None => Err(bad_argument("a thread store takes a Session or a chat id")),
            },
            ("folder", Value::String(s)) => {
                let path = std::path::PathBuf::from(s.to_str()?.to_string());
                Ok(self.targets.folder_key(&path))
            }
            ("folder", Value::Table(_)) => (self.targets.folder(lua, target))
                .map(|f| self.targets.folder_key(&f))
                .ok_or_else(|| bad_argument("a folder store takes a folder path or a Session")),
            _ => Err(bad_argument(format!(
                "a {scope} store takes a Session or a string"
            ))),
        }
    }

    /// The `(ok, err)` a write returns.
    fn answer(lua: &Lua, result: Result<(), Refused>) -> mlua::Result<(bool, Value)> {
        match result {
            Ok(()) => Ok((true, Value::Nil)),
            Err((code, message)) => Ok((false, error_value(lua, code, &message, None)?)),
        }
    }

    /// `Update`: read, call `f`, write its result (nil removes).
    fn update(
        &self,
        lua: &Lua,
        place: &Place,
        at: At,
        key: &str,
        f: Function,
    ) -> mlua::Result<(bool, Value)> {
        let old = match self.read(lua, place, at, key)? {
            Some(json) => h7_lua::json::decode(lua, &json)?,
            None => Value::Nil,
        };
        // Off (or turned off by the read's migration): `f` is not run.
        if let Some(why) = self.off_now(&place.plugin, &place.store) {
            return Self::answer(lua, Err((STORE_OFF, why)));
        }
        let new = f.call::<Value>(old)?;
        // Looked up again: `f` may have run while the chat moved.
        let target = at(lua)?;
        let result = self.write(lua, place, &target, key, Some(new))?;
        Self::answer(lua, result)
    }

    fn decode(lua: &Lua, json: Option<Json>) -> mlua::Result<Value> {
        json.map_or(Ok(Value::Nil), |j| h7_lua::json::decode(lua, &j))
    }

    /// The target a narrowed `place` stands for now.
    fn narrowed(&self, lua: &Lua, place: &Place, scope: &str) -> mlua::Result<String> {
        match &place.target {
            Some(Target::Key(key)) => Ok(key.clone()),
            Some(Target::Chat(chat)) => self.target(lua, scope, chat),
            None => Err(bad_argument(format!(
                "{} is a {scope} store: narrow it with For first",
                place.store
            ))),
        }
    }

    /// The `Store` table for `place`.
    fn store_table(&self, lua: &Lua, place: Place) -> mlua::Result<Value> {
        let scope = self.declared(&place.plugin, &place.store)?.scope;
        let t = lua.create_table()?;
        // `$none` answers for a thread with no chat yet.
        macro_rules! method {
            ($name:literal, $args:ty, $none:expr, |$lua:ident, $a:pat_param, $me:ident, $place:ident, $at:ident| $body:expr) => {{
                let ($me, $place, scope) = (self.clone(), place.clone(), scope.clone());
                let f = lua.create_function(move |$lua, (_this, $a): (Value, $args)| {
                    let run = || {
                        // Checked now, so an unnarrowed store fails at the call.
                        $me.narrowed($lua, &$place, &scope)?;
                        let $at = |lua: &Lua| $me.narrowed(lua, &$place, &scope);
                        $body
                    };
                    match run() {
                        Err(e) if no_chat(&e) => ($none)($lua, e),
                        done => done,
                    }
                })?;
                t.set($name, f)?;
            }};
        }
        method!(
            "Get",
            String,
            |_: &Lua, _| Ok(Value::Nil),
            |lua, key, me, place, at| { Self::decode(lua, me.read(lua, &place, &at, &key)?) }
        );
        method!(
            "Set",
            (String, Value),
            no_chat_answer,
            |lua, (key, value), me, place, at| {
                let result = me.write(lua, &place, &at(lua)?, &key, Some(value))?;
                Self::answer(lua, result)
            }
        );
        method!(
            "Update",
            (String, Function),
            no_chat_answer,
            |lua, (key, f), me, place, at| me.update(lua, &place, &at, &key, f)
        );
        method!(
            "Remove",
            String,
            |_: &Lua, _| Ok(()),
            |lua, key, me, place, at| {
                me.write(lua, &place, &at(lua)?, &key, None).map(|_| ())
            }
        );
        method!(
            "Keys",
            Option<String>,
            |_: &Lua, _| Ok(Vec::new()),
            |lua, prefix, me, place, at| {
                me.keys(lua, &place, &at(lua)?, prefix.as_deref().unwrap_or(""))
            }
        );
        {
            // Watch looks its target up on each Get, so it follows a chat,
            // and reads nil while the thread has none yet.
            let (me, place, scope) = (self.clone(), place.clone(), scope.clone());
            let f = lua.create_function(move |lua, (_this, key): (Value, String)| {
                match me.narrowed(lua, &place, &scope) {
                    Err(e) if !no_chat(&e) => return Err(e),
                    _ => {}
                }
                let (me, place, scope) = (me.clone(), place.clone(), scope.clone());
                let get = lua.create_function(move |lua, ()| {
                    let at = |lua: &Lua| me.narrowed(lua, &place, &scope);
                    match me.read(lua, &place, &at, &key) {
                        Err(e) if no_chat(&e) => Ok(Value::Nil),
                        read => Self::decode(lua, read?),
                    }
                })?;
                read_value(lua, get)
            })?;
            t.set("Watch", f)?;
        }
        {
            let (me, place) = (self.clone(), place.clone());
            let f = lua.create_function(move |lua, (_this, target): (Value, Value)| {
                if scope == "global" {
                    return Err(bad_argument(format!(
                        "{} is a global store: it has no For",
                        place.store
                    )));
                }
                if place.target.is_some() {
                    return Err(bad_argument(format!("{} is narrowed already", place.store)));
                }
                // Checked now, so a wrong target fails at the call. A
                // thread with no chat yet is looked up again on each use.
                let target = match (scope.as_str(), me.target(lua, &scope, &target)) {
                    ("thread", Ok(_)) => Target::Chat(target),
                    ("thread", Err(e)) if no_chat(&e) => Target::Chat(target),
                    (_, Ok(key)) => Target::Key(key),
                    (_, Err(e)) => return Err(e),
                };
                let narrowed = Place {
                    target: Some(target),
                    ..place.clone()
                };
                me.store_table(lua, narrowed)
            })?;
            t.set("For", f)?;
        }
        t.set_readonly(true);
        Ok(Value::Table(t))
    }

    /// The `Record` table for `place`.
    fn record_table(&self, lua: &Lua, place: Place) -> mlua::Result<Value> {
        let scope = self.declared(&place.plugin, &place.store)?.scope;
        let t = lua.create_table()?;
        // `$none` answers for a thread with no chat yet.
        macro_rules! method {
            ($name:literal, $args:ty, $none:expr, |$lua:ident, $at:ident, $a:pat_param, $me:ident, $place:ident| $body:expr) => {{
                let ($me, $place, scope) = (self.clone(), place.clone(), scope.clone());
                let f = lua.create_function(
                    move |$lua, (_this, target, $a): (Value, Value, $args)| {
                        let run = || {
                            // Checked now, so a wrong target fails at the call.
                            $me.target($lua, &scope, &target)?;
                            let $at = |lua: &Lua| $me.target(lua, &scope, &target);
                            $body
                        };
                        match run() {
                            Err(e) if no_chat(&e) => ($none)($lua, e),
                            done => done,
                        }
                    },
                )?;
                t.set($name, f)?;
            }};
        }
        method!(
            "Get",
            (),
            |_: &Lua, _| Ok(Value::Nil),
            |lua, at, _a, me, place| { Self::decode(lua, me.read(lua, &place, &at, "")?) }
        );
        method!(
            "Set",
            Value,
            no_chat_answer,
            |lua, at, value, me, place| {
                let result = me.write(lua, &place, &at(lua)?, "", Some(value))?;
                Self::answer(lua, result)
            }
        );
        method!(
            "Update",
            Function,
            no_chat_answer,
            |lua, at, f, me, place| { me.update(lua, &place, &at, "", f) }
        );
        method!(
            "Remove",
            (),
            |_: &Lua, _| Ok(()),
            |lua, at, _a, me, place| {
                me.write(lua, &place, &at(lua)?, "", None).map(|_| ())
            }
        );
        {
            // Watch looks its target up on each Get, so it follows a chat,
            // and reads nil while the thread has none yet.
            let (me, place, scope) = (self.clone(), place.clone(), scope.clone());
            let f = lua.create_function(move |lua, (_this, given): (Value, Value)| {
                match me.target(lua, &scope, &given) {
                    Err(e) if !no_chat(&e) => return Err(e),
                    _ => {}
                }
                let (me, place, scope) = (me.clone(), place.clone(), scope.clone());
                let get = lua.create_function(move |lua, ()| {
                    let at = |lua: &Lua| me.target(lua, &scope, &given);
                    match me.read(lua, &place, &at, "") {
                        Err(e) if no_chat(&e) => Ok(Value::Nil),
                        read => Self::decode(lua, read?),
                    }
                })?;
                read_value(lua, get)
            })?;
            t.set("Watch", f)?;
        }
        t.set_readonly(true);
        Ok(Value::Table(t))
    }
}

impl StorageHost for StorageService {
    fn get_store(&self, lua: &Lua, grant: &Grant, name: String) -> mlua::Result<Value> {
        let decl = self.declared(grant.plugin(), &name)?;
        if decl.record {
            return Err(bad_argument(format!(
                "{name} is declared record = true: use GetRecord"
            )));
        }
        let target = (decl.scope == "global").then(|| Target::Key(String::new()));
        let place = Place {
            plugin: grant.plugin().to_string(),
            store: name,
            target,
        };
        self.store_table(lua, place)
    }

    fn get_record(&self, lua: &Lua, grant: &Grant, name: String) -> mlua::Result<Value> {
        let decl = self.declared(grant.plugin(), &name)?;
        if !decl.record {
            return Err(bad_argument(format!(
                "{name} is not declared record = true: use GetStore"
            )));
        }
        let place = Place {
            plugin: grant.plugin().to_string(),
            store: name,
            target: None,
        };
        self.record_table(lua, place)
    }

    fn migrate(
        &self,
        lua: &Lua,
        grant: &Grant,
        store: String,
        from_version: f64,
        fn_: Function,
    ) -> mlua::Result<()> {
        let decl = self.declared(grant.plugin(), &store)?;
        let whole = from_version.fract() == 0.0 && from_version >= 0.0;
        if !whole || from_version >= f64::from(decl.version) {
            return Err(bad_argument(format!(
                "{store} is at version {}: a migration starts from 0 to {}",
                decl.version,
                decl.version.saturating_sub(1)
            )));
        }
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let from = from_version as u32;
        if lua.app_data_ref::<Migrations>().is_none() {
            lua.set_app_data(Migrations::default());
        }
        let migrations = lua
            .app_data_ref::<Migrations>()
            .ok_or_else(|| bad_argument("no migrations"))?;
        let mut map = migrations.0.borrow_mut();
        if map.contains_key(&(store.clone(), from)) {
            return Err(bad_argument(format!(
                "{store} has a migration from version {from} already"
            )));
        }
        map.insert((store, from), fn_);
        Ok(())
    }

    fn usage(&self, _lua: &Lua, grant: &Grant) -> mlua::Result<StoreUsage> {
        let books = self.books();
        let book = (books.get(grant.plugin()))
            .ok_or_else(|| bad_argument(format!("{} has no storage open", grant.plugin())))?;
        #[allow(clippy::cast_precision_loss)]
        Ok(StoreUsage {
            bytes: book.bytes as f64,
            quota: book.quota as f64,
        })
    }
}

#[cfg(test)]
mod tests;
