//! History (apis/history, design spec 5.5): the chats every backend
//! stored on disk, not only H7's.
//!
//! - Each backend reads its own files through a [`HistoryPort`]: Claude's
//!   is [`ClaudeHistory`]. Another backend adds a port; nothing here
//!   knows a backend's file layout.
//! - Every method returns a Future. The read runs off the plugin's VM,
//!   one at a time per plugin, in the order asked; [`HistoryService::pump`]
//!   settles the futures of the reads that finished.
//! - `Usage` and `PluginUsage` need the `usage` scope (no text); `Scan`
//!   and `Read` need `read`, which implies `usage`.
//! - Search, index and purge are gone with the search plugin (spec 16.3).
//! - `PluginUsage` reads Model's per-plugin ledger through
//!   [`PluginLedger`]; the ledger itself comes with Model (M4.8).
//!
//! Chat's `Transcript` reads through the same ports and queue
//! ([`HistoryService::read_entries`]).

use std::collections::{BTreeMap, VecDeque};
use std::io;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard};

use mlua::{Lua, LuaSerdeExt, Table, Value};

use super::api::{Grant, HistoryHost, bad_argument, thrown};
use super::sessions::tool_view;
use super::tasks::{Promise, TOO_MANY, promise};

pub const SERVICE: &str = "History";

/// A chat no backend has.
pub const NOT_FOUND: &str = "h7/not_found";
/// A backend's files could not be read.
pub const FAILED: &str = "h7/history_failed";

/// Chat summaries one `Scan` returns at most.
pub const SCAN_BATCH: usize = 200;
/// Entries `Read` and `Transcript` keep when no limit is given.
pub const DEFAULT_LIMIT: usize = 500;
/// The most entries one read returns.
pub const MAX_LIMIT: usize = 5_000;
/// Reads one plugin may have waiting behind the running one.
pub const MAX_WAITING: usize = 64;
/// What a plugin may read of a tool result's output (as Sessions).
const OUTPUT_CAP: usize = 4096;

/// Tokens of one UTC day, model and backend, each reply counted once.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct UsageRow {
    pub day: String,
    pub model: String,
    pub backend: String,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cache_creation_tokens: u64,
    pub cache_read_tokens: u64,
}

/// Model calls one plugin made on one day with one model.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PluginUsageRow {
    pub day: String,
    pub plugin: String,
    pub model: String,
    pub calls: u64,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cost_usd: f64,
}

/// One stored chat, without its text.
#[derive(Debug, Clone, PartialEq)]
pub struct ChatSummary {
    pub chat_id: String,
    pub backend: String,
    pub cwd: String,
    pub title: String,
    pub updated_at_ms: u64,
}

/// A tool call's stored result.
#[derive(Debug, Clone, PartialEq)]
pub struct ToolOutcome {
    pub output: String,
    pub is_error: bool,
}

/// A stored transcript entry, backend-neutral.
#[derive(Debug, Clone, PartialEq)]
pub enum Entry {
    User {
        id: String,
        text: String,
        at_ms: Option<u64>,
    },
    Text {
        id: String,
        text: String,
        at_ms: Option<u64>,
    },
    Tool {
        /// The entry id, like a text entry's.
        id: String,
        /// The backend's id for the call (Claude's `toolu_...`).
        call_id: String,
        name: String,
        input: serde_json::Value,
        at_ms: Option<u64>,
        result: Option<ToolOutcome>,
    },
    Compacted {
        pre_tokens: u64,
        post_tokens: u64,
        at_ms: Option<u64>,
    },
}

/// One backend's stored chats. Calls run off the VM and may be slow.
pub trait HistoryPort: Send + Sync {
    /// The backend id: `claude`, `codex`.
    fn backend(&self) -> &str;

    /// Token rows since `since_ms` (Unix ms; all with `None`).
    fn usage(&self, since_ms: Option<u64>) -> io::Result<Vec<UsageRow>>;

    /// Every stored chat, in any order.
    fn chats(&self) -> io::Result<Vec<ChatSummary>>;

    /// A chat's entries, oldest first; `None` when this backend has no
    /// chat `chat_id`.
    fn read(&self, chat_id: &str) -> io::Result<Option<Vec<Entry>>>;
}

/// Model's per-plugin usage ledger (M4.8 builds it).
pub trait PluginLedger: Send + Sync {
    fn rows(&self, since_ms: Option<u64>) -> Vec<PluginUsageRow>;
}

/// The ledger until Model keeps one: no calls.
pub struct NoLedger;

impl PluginLedger for NoLedger {
    fn rows(&self, _since_ms: Option<u64>) -> Vec<PluginUsageRow> {
        Vec::new()
    }
}

/// Where slow work runs: a thread each ([`Threads`]), or inline in tests.
pub trait Spawn: Send + Sync {
    /// Starts `job`; an error when it cannot (the OS refused a thread).
    fn spawn(&self, job: Box<dyn FnOnce() + Send>) -> io::Result<()>;
}

/// A thread each, of this name.
pub struct Threads(pub &'static str);

impl Spawn for Threads {
    fn spawn(&self, job: Box<dyn FnOnce() + Send>) -> io::Result<()> {
        std::thread::Builder::new()
            .name(self.0.into())
            .spawn(job)
            .map(drop)
    }
}

/// Claude Code's chats under its folder (`~/.claude`).
pub struct ClaudeHistory {
    pub dir: PathBuf,
}

impl HistoryPort for ClaudeHistory {
    fn backend(&self) -> &str {
        "claude"
    }

    fn usage(&self, since_ms: Option<u64>) -> io::Result<Vec<UsageRow>> {
        let rows = h7_history::usage(&self.dir, since_ms)?;
        Ok((rows.into_iter())
            .map(|r| UsageRow {
                day: r.day,
                model: r.model,
                backend: "claude".into(),
                input_tokens: r.input_tokens,
                output_tokens: r.output_tokens,
                cache_creation_tokens: r.cache_creation_tokens,
                cache_read_tokens: r.cache_read_tokens,
            })
            .collect())
    }

    fn chats(&self) -> io::Result<Vec<ChatSummary>> {
        let chats = h7_history::list_chats(&self.dir, std::path::Path::new(""));
        Ok((chats.into_iter())
            .map(|c| ChatSummary {
                chat_id: c.id,
                backend: "claude".into(),
                cwd: (c.cwd).map_or_else(String::new, |p| p.to_string_lossy().into_owned()),
                title: c.title,
                updated_at_ms: (c.modified.duration_since(std::time::UNIX_EPOCH))
                    .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX)),
            })
            .collect())
    }

    fn read(&self, chat_id: &str) -> io::Result<Option<Vec<Entry>>> {
        let Some(chat) = h7_history::find_chat(&self.dir, chat_id) else {
            return Ok(None);
        };
        let marked = h7_history::load_marked_transcript(&chat.path)?;
        Ok(Some(claude_entries(marked)))
    }
}

/// Claude's entries as History's: a tool result joins its call. A user,
/// text or tool entry's id is its message's `uuid`, which `Chat:Fork`'s `AtEntry`
/// hands to `claude --resume-session-at`; a later block of the same
/// message gets `#2`, `#3`... after it (see [`message_of`]). A line with no
/// uuid gives its place in the whole transcript, the same however many
/// entries a read keeps.
pub fn claude_entries(marked: Vec<h7_history::MarkedEntry>) -> Vec<Entry> {
    use h7_history::Entry as E;
    let mut out: Vec<Entry> = Vec::with_capacity(marked.len());
    let mut calls: BTreeMap<String, usize> = BTreeMap::new();
    // The last message given an id, and how many of its blocks had one.
    let mut last: Option<(String, usize)> = None;
    for (n, (at_ms, uuid, entry)) in marked.into_iter().enumerate() {
        let mut id = || match &uuid {
            Some(uuid) => match &mut last {
                Some((seen, count)) if seen == uuid => {
                    *count += 1;
                    format!("{uuid}#{count}")
                }
                _ => {
                    last = Some((uuid.clone(), 1));
                    uuid.clone()
                }
            },
            None => (n + 1).to_string(),
        };
        match entry {
            E::User(text) => out.push(Entry::User {
                id: id(),
                text,
                at_ms,
            }),
            E::Text(text) => out.push(Entry::Text {
                id: id(),
                text,
                at_ms,
            }),
            E::ToolCall {
                id: call_id,
                name,
                input,
            } => {
                calls.insert(call_id.clone(), out.len());
                out.push(Entry::Tool {
                    id: id(),
                    call_id,
                    name,
                    input,
                    at_ms,
                    result: None,
                });
            }
            E::ToolResult {
                id,
                output,
                is_error,
            } => {
                if let Some(Entry::Tool { result, .. }) =
                    calls.remove(&id).and_then(|i| out.get_mut(i))
                {
                    *result = Some(ToolOutcome { output, is_error });
                }
            }
            // Claude's file does not keep the token counts around a
            // compaction.
            E::Compacted => out.push(Entry::Compacted {
                pre_tokens: 0,
                post_tokens: 0,
                at_ms,
            }),
            // For the subagents' states; nothing the chat shows.
            E::TaskEnded { .. } => {}
        }
    }
    out
}

/// Whether an entry id is a place in the transcript, given to a line
/// with no uuid: no message a fork can end at.
pub fn is_positional(entry_id: &str) -> bool {
    entry_id.bytes().all(|b| b.is_ascii_digit())
}

/// The message an entry id names: the id without a `#n` block number.
/// A fork ends at a whole message.
pub fn message_of(entry_id: &str) -> &str {
    entry_id
        .split_once('#')
        .map_or(entry_id, |(message, _)| message)
}

/// What a finished read hands back.
#[derive(Debug, Clone, PartialEq)]
pub enum Answer {
    Usage(Vec<UsageRow>),
    PluginUsage(Vec<PluginUsageRow>),
    Batch(Vec<ChatSummary>, Option<String>),
    Entries(Vec<Entry>),
}

/// A read's failure: its code and message.
type Failure = (&'static str, String);
type Job = Box<dyn FnOnce() -> Result<Answer, Failure> + Send>;

/// One plugin's reads.
#[derive(Default)]
struct Queue {
    /// Set when the queue is made. A read that finishes after its plugin
    /// reloaded finds a queue with another generation and drops its answer.
    generation: u64,
    running: bool,
    waiting: VecDeque<(u64, Job)>,
    done: Vec<(u64, Result<Answer, Failure>)>,
}

#[derive(Default)]
struct State {
    next: u64,
    plugins: BTreeMap<String, Queue>,
}

/// The promises a VM waits on, by read id.
#[derive(Default)]
struct Pending(std::cell::RefCell<BTreeMap<u64, Promise>>);

/// The History host. Clones share the state.
#[derive(Clone)]
pub struct HistoryService {
    ports: Arc<Vec<Arc<dyn HistoryPort>>>,
    ledger: Arc<dyn PluginLedger>,
    spawn: Arc<dyn Spawn>,
    state: Arc<Mutex<State>>,
    /// Called with the plugin's name when one of its reads finished, so
    /// the runtime pumps it.
    wake: Arc<dyn Fn(&str) + Send + Sync>,
}

impl HistoryService {
    pub fn new(
        ports: Vec<Arc<dyn HistoryPort>>,
        ledger: Arc<dyn PluginLedger>,
        spawn: Arc<dyn Spawn>,
        wake: Arc<dyn Fn(&str) + Send + Sync>,
    ) -> Self {
        Self {
            ports: Arc::new(ports),
            ledger,
            spawn,
            state: Arc::default(),
            wake,
        }
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Queues `job` for the plugin and returns its future.
    fn start(&self, lua: &Lua, grant: &Grant, method: &str, job: Job) -> mlua::Result<Value> {
        let plugin = grant.plugin().to_string();
        let id = {
            let mut st = self.state();
            st.next += 1;
            let id = st.next;
            let queue = st.plugins.entry(plugin.clone()).or_insert_with(|| Queue {
                generation: id,
                ..Queue::default()
            });
            if queue.waiting.len() >= MAX_WAITING {
                return Err(thrown(
                    TOO_MANY,
                    format!("{method}: a plugin has at most {MAX_WAITING} reads waiting"),
                ));
            }
            queue.waiting.push_back((id, job));
            id
        };
        let (future, promise) = promise(lua)?;
        if lua.app_data_ref::<Pending>().is_none() {
            lua.set_app_data(Pending::default());
        }
        if let Some(pending) = lua.app_data_ref::<Pending>() {
            pending.0.borrow_mut().insert(id, promise);
        }
        self.run_next(&plugin);
        Ok(future)
    }

    /// Starts the plugin's next read unless one is running. A read that
    /// cannot start fails, and the next one tries.
    fn run_next(&self, plugin: &str) {
        loop {
            let (generation, (id, job)) = {
                let mut st = self.state();
                let Some(queue) = st.plugins.get_mut(plugin) else {
                    return;
                };
                if queue.running {
                    return;
                }
                let Some(next) = queue.waiting.pop_front() else {
                    return;
                };
                queue.running = true;
                (queue.generation, next)
            };
            let Err(why) = self.spawn_read(plugin, generation, id, job) else {
                return;
            };
            {
                let mut st = self.state();
                let queue = match st.plugins.get_mut(plugin) {
                    Some(queue) if queue.generation == generation => queue,
                    _ => return,
                };
                queue.running = false;
                let message = format!("the read could not start: {why}");
                queue.done.push((id, Err((FAILED, message))));
            }
            (self.wake)(plugin);
        }
    }

    /// Runs read `id` off the VM; when it ends, its answer is kept and
    /// the plugin's next read starts.
    fn spawn_read(&self, plugin: &str, generation: u64, id: u64, job: Job) -> io::Result<()> {
        let me = self.clone();
        let plugin = plugin.to_string();
        self.spawn.spawn(Box::new(move || {
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(job))
                .unwrap_or_else(|_| Err((FAILED, "the read stopped on an internal error".into())));
            {
                let mut st = me.state();
                // An unloaded plugin's queue is gone, or a reload made a
                // new one: drop the answer.
                let queue = match st.plugins.get_mut(&plugin) {
                    Some(queue) if queue.generation == generation => queue,
                    _ => return,
                };
                queue.running = false;
                queue.done.push((id, result));
            }
            (me.wake)(&plugin);
            me.run_next(&plugin);
        }))
    }

    /// Settles the futures of the plugin's finished reads. Their waiting
    /// tasks run at the next Tasks pump.
    pub fn pump(&self, lua: &Lua, grant: &Grant) -> mlua::Result<()> {
        let done = match self.state().plugins.get_mut(grant.plugin()) {
            Some(queue) => std::mem::take(&mut queue.done),
            None => return Ok(()),
        };
        let mut first = None;
        for (id, result) in done {
            let promise =
                (lua.app_data_ref::<Pending>()).and_then(|p| p.0.borrow_mut().remove(&id));
            let Some(promise) = promise else { continue };
            // One read that cannot be handed over fails alone; the
            // others still settle.
            let failed = match result.map(|answer| answer_value(lua, answer)) {
                Ok(Ok(value)) => {
                    promise.resolve(lua, value);
                    None
                }
                Ok(Err(err)) => Some((FAILED, err.to_string())),
                Err(failure) => Some(failure),
            };
            if let Some((code, message)) = failed
                && let Err(err) = promise.fail(lua, code, &message)
            {
                first.get_or_insert(err);
            }
        }
        first.map_or(Ok(()), Err)
    }

    /// The plugin unloaded: its waiting reads go, and a running one's
    /// answer is dropped, also when the plugin loads again before it ends.
    pub fn unload(&self, plugin: &str) {
        self.state().plugins.remove(plugin);
    }

    /// Whether some port reads `backend`'s chats.
    pub fn reads(&self, backend: &str) -> bool {
        self.ports.iter().any(|p| p.backend() == backend)
    }

    /// The entries of chat `chat_id` (in `backend`'s files when given,
    /// else any backend's), the newest `limit` kept: a future, for
    /// `History:Read` and `Chat:Transcript`. A chat no backend has fails
    /// with [`NOT_FOUND`], or is empty when `missing_is_empty`. The caller
    /// checks the scope.
    #[allow(clippy::too_many_arguments)]
    pub fn read_entries(
        &self,
        lua: &Lua,
        grant: &Grant,
        method: &str,
        backend: Option<String>,
        chat_id: String,
        limit: Option<f64>,
        missing_is_empty: bool,
    ) -> mlua::Result<Value> {
        let limit = limit_of(method, limit)?;
        let ports = Arc::clone(&self.ports);
        self.start(
            lua,
            grant,
            method,
            Box::new(move || {
                let ports =
                    (ports.iter()).filter(|p| backend.as_deref().is_none_or(|b| p.backend() == b));
                for port in ports {
                    match port.read(&chat_id) {
                        Ok(Some(mut entries)) => {
                            let cut = entries.len().saturating_sub(limit);
                            entries.drain(..cut);
                            return Ok(Answer::Entries(entries));
                        }
                        Ok(None) => {}
                        Err(e) => return Err((FAILED, format!("{}: {e}", port.backend()))),
                    }
                }
                if missing_is_empty {
                    return Ok(Answer::Entries(Vec::new()));
                }
                Err((NOT_FOUND, format!("no stored chat {chat_id}")))
            }),
        )
    }

    /// One batch of every backend's chats after `cursor`, in a stable
    /// order (backend, then chat id).
    fn scan_job(ports: &[Arc<dyn HistoryPort>], cursor: Option<&str>) -> Result<Answer, Failure> {
        let mut all = Vec::new();
        for port in ports {
            let chats = port
                .chats()
                .map_err(|e| (FAILED, format!("{}: {e}", port.backend())))?;
            all.extend(chats);
        }
        let key = |c: &ChatSummary| format!("{}\t{}", c.backend, c.chat_id);
        all.sort_by_key(key);
        all.dedup_by_key(|c| key(c));
        let after: Vec<ChatSummary> = match cursor {
            Some(cursor) => all
                .into_iter()
                .filter(|c| key(c).as_str() > cursor)
                .collect(),
            None => all,
        };
        let more = after.len() > SCAN_BATCH;
        let batch: Vec<ChatSummary> = after.into_iter().take(SCAN_BATCH).collect();
        let next = more.then(|| batch.last().map(key)).flatten();
        Ok(Answer::Batch(batch, next))
    }
}

/// A read's limit: default [`DEFAULT_LIMIT`], at most [`MAX_LIMIT`].
fn limit_of(method: &str, limit: Option<f64>) -> mlua::Result<usize> {
    match limit {
        None => Ok(DEFAULT_LIMIT),
        Some(n) if n.is_finite() && n >= 1.0 => Ok((n as usize).min(MAX_LIMIT)),
        Some(_) => Err(bad_argument(format!(
            "{method}: limit is a number, 1 or more"
        ))),
    }
}

/// `{SinceMs = n}`, or nothing.
fn since_of(method: &str, opts: Option<Table>) -> mlua::Result<Option<u64>> {
    let Some(opts) = opts else { return Ok(None) };
    match opts.get::<Value>("SinceMs")? {
        Value::Nil => Ok(None),
        Value::Integer(n) if n >= 0 => Ok(Some(n as u64)),
        Value::Number(n) if n.is_finite() && n >= 0.0 => Ok(Some(n as u64)),
        _ => Err(bad_argument(format!(
            "{method}: SinceMs is a time in Unix milliseconds"
        ))),
    }
}

impl HistoryHost for HistoryService {
    fn usage(&self, lua: &Lua, grant: &Grant, opts: Option<Table>) -> mlua::Result<Value> {
        grant.require(SERVICE, "usage")?;
        let since = since_of("History:Usage", opts)?;
        let ports = Arc::clone(&self.ports);
        self.start(
            lua,
            grant,
            "History:Usage",
            Box::new(move || {
                let mut rows = Vec::new();
                for port in ports.iter() {
                    let found = port
                        .usage(since)
                        .map_err(|e| (FAILED, format!("{}: {e}", port.backend())))?;
                    rows.extend(found);
                }
                rows.sort_by(|a, b| {
                    (&a.day, &a.backend, &a.model).cmp(&(&b.day, &b.backend, &b.model))
                });
                Ok(Answer::Usage(rows))
            }),
        )
    }

    fn plugin_usage(&self, lua: &Lua, grant: &Grant, opts: Option<Table>) -> mlua::Result<Value> {
        grant.require(SERVICE, "usage")?;
        let since = since_of("History:PluginUsage", opts)?;
        let ledger = Arc::clone(&self.ledger);
        self.start(
            lua,
            grant,
            "History:PluginUsage",
            Box::new(move || Ok(Answer::PluginUsage(ledger.rows(since)))),
        )
    }

    fn scan(&self, lua: &Lua, grant: &Grant, cursor: Option<String>) -> mlua::Result<Value> {
        grant.require(SERVICE, "read")?;
        let ports = Arc::clone(&self.ports);
        self.start(
            lua,
            grant,
            "History:Scan",
            Box::new(move || Self::scan_job(&ports, cursor.as_deref())),
        )
    }

    fn read(
        &self,
        lua: &Lua,
        grant: &Grant,
        chat_id: String,
        limit: Option<f64>,
    ) -> mlua::Result<Value> {
        grant.require(SERVICE, "read")?;
        self.read_entries(lua, grant, "History:Read", None, chat_id, limit, false)
    }
}

fn answer_value(lua: &Lua, answer: Answer) -> mlua::Result<Value> {
    let list = lua.create_table()?;
    match answer {
        Answer::Usage(rows) => {
            for r in rows {
                let t = lua.create_table()?;
                t.set("Day", r.day)?;
                t.set("Model", r.model)?;
                t.set("Backend", r.backend)?;
                t.set("InputTokens", r.input_tokens)?;
                t.set("OutputTokens", r.output_tokens)?;
                t.set("CacheCreationTokens", r.cache_creation_tokens)?;
                t.set("CacheReadTokens", r.cache_read_tokens)?;
                list.raw_push(t)?;
            }
        }
        Answer::PluginUsage(rows) => {
            for r in rows {
                let t = lua.create_table()?;
                t.set("Day", r.day)?;
                t.set("Plugin", r.plugin)?;
                t.set("Model", r.model)?;
                t.set("Calls", r.calls)?;
                t.set("InputTokens", r.input_tokens)?;
                t.set("OutputTokens", r.output_tokens)?;
                t.set("CostUsd", r.cost_usd)?;
                list.raw_push(t)?;
            }
        }
        Answer::Batch(chats, cursor) => {
            for c in chats {
                let t = lua.create_table()?;
                t.set("ChatId", c.chat_id)?;
                t.set("Backend", c.backend)?;
                t.set("Cwd", c.cwd)?;
                t.set("Title", c.title)?;
                t.set("UpdatedAtMs", c.updated_at_ms)?;
                list.raw_push(t)?;
            }
            let batch = lua.create_table()?;
            batch.set("Chats", list)?;
            batch.set("Cursor", cursor)?;
            return Ok(Value::Table(batch));
        }
        Answer::Entries(entries) => {
            for e in entries {
                list.raw_push(entry_value(lua, e)?)?;
            }
        }
    }
    Ok(Value::Table(list))
}

/// An `Entry` as Chat.d.luau has it.
fn entry_value(lua: &Lua, entry: Entry) -> mlua::Result<Table> {
    let t = lua.create_table()?;
    match entry {
        Entry::User { id, text, at_ms } => {
            t.set("Type", "user")?;
            t.set("Id", id)?;
            t.set("Text", text)?;
            t.set("AtMs", at_ms)?;
        }
        Entry::Text { id, text, at_ms } => {
            t.set("Type", "text")?;
            t.set("Id", id)?;
            t.set("Text", text)?;
            t.set("AtMs", at_ms)?;
        }
        Entry::Tool {
            id,
            call_id,
            name,
            input,
            at_ms,
            result,
        } => {
            t.set("Type", "tool")?;
            t.set("Id", id)?;
            let (kind, verb, target) = tool_view(&name, &input);
            let call = lua.create_table()?;
            call.set("Id", call_id)?;
            call.set("Name", name.as_str())?;
            call.set("Kind", kind)?;
            call.set("Verb", verb)?;
            call.set("Target", target)?;
            // What approval patterns match, as Approvals' ToolCall has it.
            let subjects = lua.create_table()?;
            for s in super::approvals::subjects(&name, &input) {
                subjects.raw_push(s)?;
            }
            call.set("Subjects", subjects)?;
            call.set("Input", lua.to_value(&input)?)?;
            call.set("AtMs", at_ms.unwrap_or(0))?;
            t.set("Call", call)?;
            if let Some(r) = result {
                let out = lua.create_table()?;
                out.set("Summary", summary(&r.output, r.is_error))?;
                out.set("Output", cut(&r.output, OUTPUT_CAP))?;
                out.set("IsError", r.is_error)?;
                t.set("Result", out)?;
            }
        }
        Entry::Compacted {
            pre_tokens,
            post_tokens,
            at_ms,
        } => {
            t.set("Type", "compacted")?;
            t.set("PreTokens", pre_tokens)?;
            t.set("PostTokens", post_tokens)?;
            t.set("AtMs", at_ms)?;
        }
    }
    Ok(t)
}

/// A tool result's summary, as Sessions' `ToolFinished` gives it.
fn summary(output: &str, is_error: bool) -> String {
    match (output.lines().count(), is_error) {
        (_, true) => "error".to_string(),
        (0, _) => "no output".to_string(),
        (1, _) => "1 line".to_string(),
        (n, _) => format!("{n} lines"),
    }
}

/// The first `max` bytes of `text`, cut at a character boundary.
fn cut(text: &str, max: usize) -> String {
    if text.len() <= max {
        return text.to_string();
    }
    let mut end = max;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].to_string()
}

#[cfg(test)]
pub(crate) mod tests;
