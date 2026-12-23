//! Chat (apis/chat, design spec 5.2): the stored conversation behind a
//! thread: its name, pin, fork and transcript.
//!
//! - Names and pins live in H7's `chats.json`, and forks are the hub's
//!   fork verb: both reached through [`ChatPort`].
//! - `Transcript` reads the thread's backend's files through History's
//!   per-backend ports and per-plugin queue, off the VM. A backend with no
//!   port (Codex, ACP: only Claude's today) is refused, `h7/unavailable`,
//!   and only Claude threads fork; names and pins work for any thread.
//! - `Changed` fires for every rename or pin, by anyone, once: this
//!   service's own `Rename` and `Pin` call [`ChatService::chat_changed`],
//!   and the hub calls it for the rest (the UI, the CLI), never for a
//!   write made through [`ChatPort`]. Signals run at [`ChatService::pump`],
//!   after the entry.
//! - `read` covers names and messages; `write` (renames, pins, forks)
//!   implies it.
//! - Per-plugin data about a chat lives in Storage's thread scope; Chat
//!   has none of its own.

use std::cell::RefCell;
use std::collections::{BTreeMap, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard};

use mlua::{Lua, Table, Value};

use super::api::{ChatHost, Grant, bad_argument, thrown};
use super::history::{HistoryService, is_positional, message_of};
use super::sessions::{SessionsService, UNAVAILABLE};
use super::tasks::promise;
use super::value::Signal;

pub const SERVICE: &str = "Chat";

/// The one backend whose threads fork.
const CLAUDE: &str = "claude";

/// Chats changed that wait for one plugin's pump. Past this, the oldest
/// go.
const QUEUE_CAP: usize = 256;

/// One chat as `chats.json` and the backend's files have it.
#[derive(Debug, Clone, PartialEq)]
pub struct ChatRecord {
    pub id: String,
    pub name: Option<String>,
    /// The plugin that set the name; `None` when the user did.
    pub named_by: Option<String>,
    pub pinned: bool,
    pub cwd: String,
    pub updated_at_ms: u64,
}

/// H7's chat records and the hub's fork verb.
pub trait ChatPort: Send + Sync {
    /// Chat `chat_id`, an earlier alias resolved.
    fn get(&self, chat_id: &str) -> Option<ChatRecord>;

    /// Names the chat ("" removes the name), recording `by`. The cleaned
    /// name, `None` once removed. It must not fire `Changed` itself (the
    /// hub must not call [`ChatService::chat_changed`] for it): the service
    /// does, once.
    fn rename(&self, chat_id: &str, name: &str, by: &str) -> Result<Option<String>, String>;

    /// Pins or unpins the chat. As for [`ChatPort::rename`], `Changed` is
    /// the service's to fire.
    fn pin(&self, chat_id: &str, pinned: bool) -> Result<(), String>;

    /// A new thread with session `session_id`'s transcript, named `name`,
    /// ending at message `at_entry` where the backend can (for Claude, the
    /// `uuid` `--resume-session-at` takes). Its session id.
    /// Runs on the plugin's VM thread, so it must not copy a long
    /// transcript before it returns (M4.5a).
    fn fork(&self, session_id: &str, name: &str, at_entry: Option<&str>) -> Result<String, String>;
}

/// The Chat host. Clones share the state.
#[derive(Clone)]
pub struct ChatService {
    port: Arc<dyn ChatPort>,
    sessions: SessionsService,
    history: HistoryService,
    /// Per plugin that connected to `Changed`: the chat ids changed since
    /// its last pump.
    queues: Arc<Mutex<BTreeMap<String, VecDeque<String>>>>,
}

/// A VM's `Changed` signal.
#[derive(Default)]
struct Vm {
    changed: RefCell<Option<Signal>>,
}

/// What a Session handle says about its thread.
struct Thread {
    id: String,
    chat: Option<String>,
    backend: Option<String>,
    title: String,
}

impl ChatService {
    pub fn new(
        port: Arc<dyn ChatPort>,
        sessions: SessionsService,
        history: HistoryService,
    ) -> Self {
        Self {
            port,
            sessions,
            history,
            queues: Arc::default(),
        }
    }

    fn queues(&self) -> MutexGuard<'_, BTreeMap<String, VecDeque<String>>> {
        self.queues.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Chat `chat_id` was renamed or pinned: `Changed` fires for every
    /// plugin connected to it.
    pub fn chat_changed(&self, chat_id: &str) {
        for queue in self.queues().values_mut() {
            if queue.len() >= QUEUE_CAP {
                queue.pop_front();
            }
            queue.push_back(chat_id.to_string());
        }
    }

    /// The plugin unloaded: its queue goes.
    pub fn unload(&self, plugin: &str) {
        self.queues().remove(plugin);
    }

    /// Runs the plugin's queued `Changed` handlers with each chat as it
    /// is now. Returns the handlers' errors.
    pub fn pump(&self, lua: &Lua, grant: &Grant) -> Vec<mlua::Error> {
        let ids: Vec<String> = match self.queues().get_mut(grant.plugin()) {
            Some(queue) => queue.drain(..).collect(),
            None => return Vec::new(),
        };
        let signal = lua
            .app_data_ref::<Vm>()
            .and_then(|vm| vm.changed.borrow().clone());
        let Some(signal) = signal else {
            return Vec::new();
        };
        let mut errors = Vec::new();
        for id in ids {
            let Some(record) = self.port.get(&id) else {
                continue;
            };
            match info(lua, &record) {
                Ok(info) => errors.extend(signal.deliver(info)),
                Err(err) => errors.push(err),
            }
        }
        errors
    }

    /// The thread behind a Session handle this VM's Sessions made.
    fn thread(lua: &Lua, method: &str, session: &Value) -> mlua::Result<Thread> {
        let Some(id) = SessionsService::id_of(lua, session) else {
            return Err(bad_argument(format!(
                "Chat:{method}: session is a Session from Sessions"
            )));
        };
        let Value::Table(handle) = session else {
            return Err(bad_argument(format!("Chat:{method}: session is a Session")));
        };
        let field = |name: &str| -> mlua::Result<Value> {
            crate::services::value::get(&handle.get::<Value>(name)?)
        };
        let chat = match field("ChatId")? {
            Value::String(s) => Some(s.to_str()?.to_string()),
            _ => None,
        };
        let title = match field("Title")? {
            Value::String(s) => s.to_str()?.to_string(),
            _ => String::new(),
        };
        Ok(Thread {
            id,
            chat,
            backend: handle.get("Backend")?,
            title,
        })
    }

    /// The thread's chat id, or `h7/unavailable` before it has one.
    fn chat_of(thread: &Thread, method: &str) -> mlua::Result<String> {
        (thread.chat.clone()).ok_or_else(|| {
            thrown(
                UNAVAILABLE,
                format!("Chat:{method}: the thread has no chat yet (it has not sent a message)"),
            )
        })
    }
}

/// A `ChatInfo` table. A name with no plugin behind it is the user's.
fn info(lua: &Lua, record: &ChatRecord) -> mlua::Result<Table> {
    let t = lua.create_table()?;
    t.set("Id", record.id.as_str())?;
    t.set("Name", record.name.as_deref())?;
    let named_by = (record.name.as_ref()).map(|_| record.named_by.as_deref().unwrap_or("user"));
    t.set("NamedBy", named_by)?;
    t.set("Pinned", record.pinned)?;
    t.set("Cwd", record.cwd.as_str())?;
    t.set("UpdatedAtMs", record.updated_at_ms)?;
    t.set_readonly(true);
    Ok(t)
}

impl ChatHost for ChatService {
    fn get(&self, lua: &Lua, grant: &Grant, chat_id: String) -> mlua::Result<Value> {
        grant.require(SERVICE, "read")?;
        match self.port.get(&chat_id) {
            Some(record) => Ok(Value::Table(info(lua, &record)?)),
            None => Ok(Value::Nil),
        }
    }

    fn of(&self, lua: &Lua, grant: &Grant, session: Value) -> mlua::Result<Value> {
        grant.require(SERVICE, "read")?;
        let thread = Self::thread(lua, "Of", &session)?;
        match thread.chat.and_then(|id| self.port.get(&id)) {
            Some(record) => Ok(Value::Table(info(lua, &record)?)),
            None => Ok(Value::Nil),
        }
    }

    fn transcript(
        &self,
        lua: &Lua,
        grant: &Grant,
        session: Value,
        limit: Option<f64>,
    ) -> mlua::Result<Value> {
        grant.require(SERVICE, "read")?;
        let thread = Self::thread(lua, "Transcript", &session)?;
        // Refused, never an empty list: a plugin must be able to tell a
        // chat it cannot read from a thread with nothing said yet.
        if let Some(backend) = (thread.backend.as_deref()).filter(|b| !self.history.reads(b)) {
            let (future, promise) = promise(lua)?;
            let why = format!("Chat:Transcript: {backend} chats cannot be read yet");
            promise.fail(lua, UNAVAILABLE, &why)?;
            return Ok(future);
        }
        let Some(chat) = thread.chat else {
            // Nothing is stored yet: an empty transcript.
            let (future, promise) = promise(lua)?;
            promise.resolve(lua, Value::Table(lua.create_table()?));
            return Ok(future);
        };
        // A chat id with no stored file yet (a first turn not written) is
        // empty too.
        let method = "Chat:Transcript";
        (self.history).read_entries(lua, grant, method, thread.backend, chat, limit, true)
    }

    fn rename(
        &self,
        lua: &Lua,
        grant: &Grant,
        session: Value,
        name: String,
    ) -> mlua::Result<Option<String>> {
        grant.require(SERVICE, "write")?;
        let thread = Self::thread(lua, "Rename", &session)?;
        let chat = Self::chat_of(&thread, "Rename")?;
        let cleaned = (self.port.rename(&chat, &name, grant.plugin()))
            .map_err(|why| thrown(UNAVAILABLE, format!("Chat:Rename: {why}")))?;
        self.chat_changed(&chat);
        Ok(cleaned)
    }

    fn pin(&self, lua: &Lua, grant: &Grant, session: Value, pinned: bool) -> mlua::Result<()> {
        grant.require(SERVICE, "write")?;
        let thread = Self::thread(lua, "Pin", &session)?;
        let chat = Self::chat_of(&thread, "Pin")?;
        (self.port.pin(&chat, pinned))
            .map_err(|why| thrown(UNAVAILABLE, format!("Chat:Pin: {why}")))?;
        self.chat_changed(&chat);
        Ok(())
    }

    fn fork(
        &self,
        lua: &Lua,
        grant: &Grant,
        session: Value,
        opts: Option<Table>,
    ) -> mlua::Result<Value> {
        grant.require(SERVICE, "write")?;
        let thread = Self::thread(lua, "Fork", &session)?;
        // Only Claude threads fork: the hub would start the fork on Claude
        // with another backend's chat id.
        if let Some(backend) = (thread.backend.as_deref()).filter(|b| *b != CLAUDE) {
            let (future, promise) = promise(lua)?;
            let why = format!("Chat:Fork: {backend} threads cannot be forked yet");
            promise.fail(lua, UNAVAILABLE, &why)?;
            return Ok(future);
        }
        let (name, at_entry) = match &opts {
            Some(o) => (
                o.get::<Option<String>>("Name")
                    .map_err(|_| bad_argument("Chat:Fork: Name is a string"))?,
                o.get::<Option<String>>("AtEntry")
                    .map_err(|_| bad_argument("Chat:Fork: AtEntry is an entry id"))?,
            ),
            None => (None, None),
        };
        let name = name.unwrap_or_else(|| {
            let current = (thread.chat.as_deref())
                .and_then(|id| self.port.get(id))
                .and_then(|r| r.name);
            format!("fork: {}", current.unwrap_or_else(|| thread.title.clone()))
        });
        // An entry id from `Transcript` names its message, a later block
        // of it with `#n` after: the fork ends at the whole message.
        let at_message = at_entry.as_deref().map(message_of);
        if let Some(at) = at_message.filter(|at| is_positional(at)) {
            return Err(bad_argument(format!(
                "Chat:Fork: AtEntry {at:?} names no message to fork at"
            )));
        }
        let (future, promise) = promise(lua)?;
        match self.port.fork(&thread.id, &name, at_message) {
            Ok(id) => {
                self.sessions.refresh();
                match self.sessions.handle(lua, grant, &id) {
                    Ok(handle) => promise.resolve(lua, Value::Table(handle)),
                    Err(err) => promise.fail(lua, UNAVAILABLE, &err.to_string())?,
                }
            }
            Err(why) => promise.fail(lua, UNAVAILABLE, &format!("Chat:Fork: {why}"))?,
        }
        Ok(future)
    }

    fn changed(&self, lua: &Lua, grant: &Grant) -> mlua::Result<Value> {
        grant.require(SERVICE, "read")?;
        self.queues().entry(grant.plugin().to_string()).or_default();
        if lua.app_data_ref::<Vm>().is_none() {
            lua.set_app_data(Vm::default());
        }
        let vm = lua.app_data_ref::<Vm>();
        let Some(vm) = vm else {
            return Err(thrown(UNAVAILABLE, "Chat.Changed: no VM state"));
        };
        let mut slot = vm.changed.borrow_mut();
        if let Some(signal) = &*slot {
            return Ok(Value::Table(signal.table()));
        }
        let signal = Signal::new(lua)?;
        let table = signal.table();
        *slot = Some(signal);
        Ok(Value::Table(table))
    }
}

#[cfg(test)]
mod tests;
