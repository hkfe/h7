//! The sessions the server holds, the clients attached to each, and the
//! per-session event log that new clients get as a transcript. Sessions
//! nobody uses go dormant after [`IDLE_TIMEOUT`].
//!
//! The hub's lock is held only for quick work: never across file I/O, and
//! never while taking a session's lock. What the hub knows of a session's
//! status is a [`Snapshot`] read outside the lock after each of its events.
//!
//! Every client hears of every session: when one is added, changes or is
//! removed, `sessions_changed` goes to all of them, changes close together
//! in one message (see [`COALESCE`]).
//!
//! The sessions that have a chat are kept in the H7 home (see [`kept`]):
//! the next server holds them again.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, SyncSender, TrySendError, sync_channel};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, Weak};
use std::thread;
use std::time::{Duration, Instant};

use h7_core::{Change, Core, Phase, Session, Snapshot, Update};
use h7_lua::{ClientView, StoreBook, Ui, UiPiece};
use h7_protocol::{Background, Chat, ErrorCode, Event, ServerMessage, SessionInfo, Slot};

use crate::conn::{self, Attach, ClientInfo, Conn};
use crate::events::{self, Blocks, Status};
use crate::kept::{self, Kept};
use crate::log;
use crate::plugins::{Plugins, RuntimeKey, Shown, TurnFacts, client_view};

/// How long a session stays with no client attached, no turn running and
/// no approval or question open. Then it goes dormant: its `claude` stops,
/// and the chat, kept in Claude's files, reopens with `--resume`.
pub const IDLE_TIMEOUT: Duration = Duration::from_secs(30 * 60);

/// Overrides [`IDLE_TIMEOUT`], in milliseconds; for tests.
pub const IDLE_TIMEOUT_ENV: &str = "H7_IDLE_TIMEOUT_MS";

/// The least a test override of a timeout ([`IDLE_TIMEOUT_ENV`],
/// [`crate::conn::STALL_ENV`]) sets.
pub const MIN_OVERRIDE: Duration = Duration::from_millis(100);

/// The permission mode that turns every approval off.
const BYPASS: &str = "bypassPermissions";

/// How long changes to sessions gather before every client hears of them
/// in one `sessions_changed`.
pub const COALESCE: Duration = Duration::from_millis(50);

pub struct Hub {
    pub core: Arc<Core>,
    pub plugins: Plugins,
    /// The Discord activity plugins with the `presence` permission show.
    pub presence: Arc<crate::presence::Presence>,
    state: Mutex<State>,
    /// Held while opening a stored chat, so two clients get one session,
    /// and while a session ends, so its chat never has two `claude`s: a
    /// new session for it starts once the old `claude` has stopped.
    opening: Mutex<()>,
    /// Wakes the thread that tells every client what changed.
    news: News,
    /// The threads as last kept. Taken before `state`, never while
    /// holding it.
    memory: Mutex<Memory>,
    /// This server's epoch (see [`kept`]): its new threads' ids are
    /// `s{epoch}-{n}`.
    epoch: u64,
    /// A client asked the server to stop: no other request is served.
    stopping: AtomicBool,
    /// Every queue is held (see [`Hub::hold_queues`]): a session added
    /// since (a plugin's, in the background) is held as it comes. Set
    /// under `state`'s lock.
    queues_held: AtomicBool,
    /// Whether `claude` can fork at a message, once asked.
    forks_at: OnceLock<bool>,
}

/// What a fork is (see [`Hub::fork`]).
#[derive(Debug, Default, Clone)]
pub struct ForkSpec {
    /// The message the fork ends at (Claude's message `uuid`); the whole
    /// chat if none.
    pub at_entry: Option<String>,
    /// The new thread's name; `fork: <the thread's name>` if none.
    pub name: Option<String>,
}

/// Why there is no fork.
#[derive(Debug, Clone, PartialEq)]
pub enum ForkError {
    /// No such thread.
    NotFound,
    /// The thread has no chat yet (nothing was sent), or is a fork that
    /// has not started.
    NoChat,
    /// This `claude` cannot fork at a message.
    AtUnsupported,
    /// The chat could not be opened.
    Failed(String),
}

impl std::fmt::Display for ForkError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ForkError::NotFound => write!(f, "no such thread"),
            ForkError::NoChat => write!(f, "the thread has no chat to fork yet"),
            ForkError::AtUnsupported => {
                write!(
                    f,
                    "this claude cannot fork at a message (no --resume-session-at)"
                )
            }
            ForkError::Failed(why) => write!(f, "{why}"),
        }
    }
}

/// What the hub keeps of its threads (see [`kept`]).
#[derive(Default)]
struct Memory {
    /// What the file holds.
    written: Vec<Kept>,
    /// Threads are written: the last server's are all held again, and
    /// this one does not stop.
    serving: bool,
    /// The last write failed: a thread's events do not try again (each
    /// try can take a while, see [`kept::write`]); the news thread does.
    failed: bool,
}

/// A thread's queue as threads.json last had it (see
/// [`Hub::keep_queue`]): its items (shared with the session's, so
/// comparing an unchanged one reads no text) and its next id.
struct KeptQueue {
    items: Vec<Arc<h7_core::QueuedItem>>,
    next: u64,
}

impl KeptQueue {
    fn of(snapshot: &Snapshot) -> KeptQueue {
        KeptQueue {
            items: snapshot.queued.clone(),
            next: snapshot.queue_next,
        }
    }

    /// The queue `snapshot` has is this one.
    fn is(&self, snapshot: &Snapshot) -> bool {
        // An item kept unchanged is the same `Arc`: compared by address.
        self.next == snapshot.queue_next && self.items == snapshot.queued
    }
}

/// Wakes the news thread; wakes that come while it waits are one.
#[derive(Clone)]
struct News(SyncSender<()>);

impl News {
    fn wake(&self) {
        match self.0.try_send(()) {
            Ok(()) | Err(TrySendError::Full(())) | Err(TrySendError::Disconnected(())) => {}
        }
    }
}

#[derive(Default)]
struct State {
    sessions: BTreeMap<String, Live>,
    next: u64,
    /// Every connected client, attached or not, for news about chats and
    /// sessions.
    conns: BTreeMap<u64, Conn>,
    /// The one thread each client is on, by client.
    attached: BTreeMap<u64, String>,
    /// The folder (`folder_key`) whose theme and keys each client has.
    loaded: BTreeMap<u64, PathBuf>,
    /// Sessions removed since every client last heard.
    removed: Vec<String>,
    /// Kept threads that could not be held again: the first window to
    /// say hello is told.
    unopened: Vec<String>,
    /// Each client instance's last connection (protocol 7), oldest
    /// first: a reconnect names the connection it had.
    instances: VecDeque<(String, u64)>,
}

/// The most client instances [`Hub::note_instance`] remembers.
const INSTANCES: usize = 256;

struct Live {
    session: Session,
    /// The session's status, as last read (outside the hub's lock).
    snapshot: Snapshot,
    /// The text of the transcript's first user message, for the title.
    first_user: Option<String>,
    /// The log holds deltas of a block that has not finished.
    deltas: bool,
    /// The seq of the newest event.
    seq: u64,
    /// The transcript: the stored chat, then every live event except the
    /// deltas of blocks that have finished. Each fits a line (see
    /// [`events::fit`]); shared, so an attach copies pointers, not events.
    log: Log,
    clients: BTreeMap<u64, Conn>,
    /// When a client last came or went, or the session last had an event.
    active: Instant,
    /// The footer segments and panels scripts show for this session, by
    /// kind and key, so clients that attach later see them too.
    ui: BTreeMap<(&'static str, String), Ui>,
    /// The session's record as last sent; its `rev` goes up with each change.
    sent: SessionInfo,
    /// The chat's name, pin and Claude's title, read for this chat id.
    naming: Naming,
    /// Ids the chat had before, if Claude gave it a new one on resume.
    aliases: Vec<String>,
    /// A fork not started yet: the chat it forks. It has no chat id until
    /// Claude gives it its own, so it is not kept and finds no chat.
    fork_of: Option<String>,
    /// A plugin started it in the background, and what it does now.
    background: Option<Background>,
    /// For a background session: where it was started from, told when its
    /// turn ends (see [`Hub::background_ended`]).
    origin: Option<Origin>,
    /// A plugin started it in `bypassPermissions`: it may wake in that
    /// mode, while the plugin may still use it (see [`Hub::keeps_bypass`]).
    plugin_bypass: bool,
    /// What the turn does now, from its latest tool call; gone once that
    /// call has its result.
    action: Option<String>,
    /// The id of the tool call `action` is from.
    action_id: Option<String>,
    /// The approvals and questions open, oldest first: their request id,
    /// and what each asks, one line.
    asks: Vec<(String, String)>,
    /// Open approvals whose input was cut to send: they cannot be edited.
    cut: BTreeSet<String>,
    /// Its record changed since every client last heard.
    announce: bool,
    news: News,
    /// Its queue (and next queued id) as threads.json last had it: one
    /// that differs is kept before its record is made (see
    /// [`Hub::keep_queue`]).
    kept_queue: KeptQueue,
    /// A write of threads.json is under way that may keep another queue
    /// than `kept_queue`: until it ends, no queue counts as kept.
    keeping: bool,
    /// The snapshot version its record was last made from: one installed
    /// but not listed yet (its naming read meanwhile) is still news to
    /// [`Hub::settle`].
    shown: u64,
}

/// A session's transcript, as the hub holds it.
enum Log {
    /// The stored chat is not read: the session sleeps, or did until its
    /// chat was read again (see [`Hub::reload`]). What came since.
    Unread {
        since: Vec<Arc<Event>>,
    },
    Read(Vec<Arc<Event>>),
}

impl Log {
    fn events(&self) -> &Vec<Arc<Event>> {
        match self {
            Log::Unread { since } => since,
            Log::Read(events) => events,
        }
    }

    fn events_mut(&mut self) -> &mut Vec<Arc<Event>> {
        match self {
            Log::Unread { since } => since,
            Log::Read(events) => events,
        }
    }
}

/// What a window attaches to (see [`Hub::attach`]): the first of these
/// that there is.
pub struct Target {
    /// A thread the server holds, by id.
    pub session_id: Option<String>,
    /// The thread that has a chat, or the chat reopened from Claude's files.
    pub chat_id: Option<String>,
    /// A new thread in a folder.
    pub cwd: PathBuf,
}

/// A request that failed: its error code and message.
pub type Failure = (ErrorCode, String);

/// Where a plugin started a background session: the runtime whose
/// scripts started it, the folder they ran for, and the session, if any.
#[derive(Debug, Clone)]
pub struct Origin {
    pub runtime: RuntimeKey,
    pub cwd: PathBuf,
    pub session_id: Option<String>,
}

/// What the record's title comes from, besides the transcript.
#[derive(Default)]
struct Naming {
    chat_id: Option<String>,
    name: Option<String>,
    pinned: bool,
    claude_title: Option<String>,
}

impl Hub {
    /// This server's epoch: higher than any earlier server's of the home.
    pub fn epoch(&self) -> u64 {
        self.epoch
    }

    /// A hub for epoch `held.epoch`, whose file holds `held.threads`
    /// (see [`kept::start`]); they are held again by [`Hub::reopen`].
    pub fn new(core: Core, held: &kept::Held, stores: StoreBook) -> Arc<Hub> {
        let core = Arc::new(core);
        let (wake, woken) = sync_channel(1);
        let memory = Memory {
            written: held.threads.clone(),
            serving: false,
            failed: false,
        };
        Arc::new_cyclic(|hub| {
            let sweeper = hub.clone();
            thread::spawn(move || sweep(sweeper, idle_timeout()));
            let teller = hub.clone();
            thread::spawn(move || tell(teller, woken));
            let presence = crate::presence::start(&core);
            Hub {
                plugins: Plugins::start(
                    hub.clone(),
                    Arc::clone(&core),
                    Arc::clone(&presence),
                    stores,
                ),
                presence,
                core,
                state: Mutex::default(),
                opening: Mutex::default(),
                news: News(wake),
                memory: Mutex::new(memory),
                epoch: held.epoch,
                stopping: AtomicBool::new(false),
                queues_held: AtomicBool::new(false),
                forks_at: OnceLock::new(),
            }
        })
    }

    /// Takes in a session and starts passing its events on. Its id.
    pub fn add(self: &Arc<Self>, session: Session) -> String {
        self.add_with(session, None, None, None, None)
    }

    /// Takes in a session a plugin started in the background: the agents
    /// dashboard lists it, and the scripts of `origin` hear when its turn
    /// ends. Its id.
    pub fn add_background(
        self: &Arc<Self>,
        session: Session,
        background: Background,
        origin: Origin,
    ) -> String {
        let bypass = session.status().mode == BYPASS;
        let id = self.add_with(session, Some(background), None, None, None);
        if let Some(live) = self.state().sessions.get_mut(&id) {
            live.origin = Some(origin);
            live.plugin_bypass = bypass;
        }
        // Kept with it, now that it is known.
        self.news.wake();
        id
    }

    /// A background session's turn ended, or its `claude` did: the
    /// scripts of the folder that started it hear `background_ended`
    /// (`{session_id, name, by, started_at, tools, reason, ...}`, `reason`
    /// `turn_ended` with `cost_usd`, `duration_ms` and `usage`, or `ended`
    /// with `text`), as about the session they started it from if it is
    /// still held.
    fn background_ended(&self, session_id: &str, ends: Vec<serde_json::Value>) {
        let found = {
            let state = self.state();
            (state.sessions.get(session_id))
                .and_then(|live| Some((live.origin.clone()?, live.background.clone()?)))
        };
        if let Some((origin, background)) = found {
            self.tell_origin(session_id, origin, background, ends);
        }
    }

    /// [`Hub::background_ended`] for a session no longer held.
    fn background_ended_of(&self, session_id: &str, live: &Live, ends: Vec<serde_json::Value>) {
        if let (Some(origin), Some(background)) = (&live.origin, &live.background) {
            self.tell_origin(session_id, origin.clone(), background.clone(), ends);
        }
    }

    fn tell_origin(
        &self,
        session_id: &str,
        origin: Origin,
        background: Background,
        ends: Vec<serde_json::Value>,
    ) {
        let from =
            (origin.session_id).and_then(|id| self.session(&id).map(|session| (id, session)));
        for end in ends {
            let mut event = serde_json::json!({
                "kind": "background_ended",
                "cwd": origin.cwd.to_string_lossy(),
                "session_id": session_id,
                "name": background.name,
                "by": background.by,
                "started_at": background.started_at,
                "tools": background.tools,
            });
            if let (Some(event), serde_json::Value::Object(end)) = (event.as_object_mut(), end) {
                event.extend(end);
            }
            let (runtime, cwd) = (origin.runtime.clone(), origin.cwd.clone());
            (self.plugins).about(runtime, Some(cwd), from.clone(), event);
        }
    }

    /// Takes in a session; `naming`, for one whose chat is not read (a
    /// thread held again), is what it is listed as, else it is read. It
    /// keeps id `kept` (a thread held again) unless that is taken; else it
    /// gets a new one. `since_ms` is when a thread held again last did
    /// something, so it is not listed as idle since now.
    fn add_with(
        self: &Arc<Self>,
        session: Session,
        background: Option<Background>,
        naming: Option<Naming>,
        kept: Option<String>,
        since_ms: Option<u64>,
    ) -> String {
        let events = session.listen();
        let log = stored_log(&session);
        let reopened = !log.is_empty();
        let snapshot = session.snapshot();
        let snapshot_cost = snapshot.status.cost_usd;
        let snapshot_model = snapshot.status.model.clone();
        let snapshot_chat = snapshot.status.session_id.clone();
        let naming = naming.unwrap_or_else(|| self.naming(snapshot.status.session_id.clone()));
        let status = Status {
            model: snapshot.status.model.clone(),
            mode: snapshot.status.mode.clone(),
            effort: snapshot.status.effort.clone(),
            busy: snapshot.status.busy,
        };
        let first_user = log.iter().find_map(first_user);
        let fork_of = session.forking();
        let log: Vec<Arc<Event>> = log.into_iter().map(Arc::new).collect();
        let seq = log.len() as u64;
        let log = match snapshot.asleep() {
            true => Log::Unread { since: log },
            false => Log::Read(log),
        };
        // Its approvals go through the plugins' hooks, which can only
        // narrow them (see `h7_core::gate`).
        let thread = Arc::new(std::sync::OnceLock::new());
        session.set_policy(self.plugins.policy(Arc::clone(&thread)));
        let mut state = self.state();
        let id = match kept.filter(|id| !state.sessions.contains_key(id)) {
            Some(id) => id,
            None => {
                state.next += 1;
                format!("s{}-{}", self.epoch, state.next)
            }
        };
        let _ = thread.set(id.clone());
        let live = Live {
            // New, or held again from the file: as kept.
            kept_queue: KeptQueue::of(&snapshot),
            keeping: false,
            shown: 0,
            session,
            snapshot,
            first_user,
            deltas: false,
            seq,
            log,
            clients: BTreeMap::new(),
            active: Instant::now(),
            ui: BTreeMap::new(),
            sent: SessionInfo {
                since_ms,
                ..SessionInfo::default()
            },
            naming,
            aliases: Vec::new(),
            fork_of,
            background,
            origin: None,
            plugin_bypass: false,
            action: None,
            action_id: None,
            asks: Vec::new(),
            cut: BTreeSet::new(),
            announce: false,
            news: self.news.clone(),
        };
        let session = live.session.clone();
        state.sessions.insert(id.clone(), live);
        // Read under the lock `hold_queues` sets it under: either it
        // found this session, or this sees that it ran.
        let held = self.queues_held.load(Ordering::SeqCst);
        drop(state);
        if held {
            session.hold_queue();
        }
        self.refresh(&id);
        if let Some(session) = self.session(&id) {
            self.plugins.opened(&id, session);
        }
        if reopened {
            // Scripts draw what a reopened chat has (its context, todos and
            // agents) without waiting for its next turn.
            let session = self.session(&id);
            if let Some(session) = session {
                let status = session.status();
                let event = Event::Status {
                    model: status.model,
                    mode: status.mode,
                    effort: status.effort,
                    busy: status.busy,
                };
                self.plugins.event(&id, session, event);
            }
        }
        let (hub, session_id) = (Arc::clone(self), id.clone());
        let facts = TurnFacts::new(snapshot_cost, snapshot_model, snapshot_chat, self.epoch);
        thread::spawn(move || hub.forward(&session_id, events, status, facts));
        id
    }

    /// Holds again the threads the last server kept, each with its id:
    /// each reopens its chat, and its `claude` starts (with `--resume`)
    /// only once a message needs it. Until all are back, nothing is
    /// written over them. Called before clients are served, so a window
    /// that reopens its chat, or its thread by id, finds it with its
    /// settings. Nothing of a chat is read here, so it takes a moment
    /// however many there are; a thread whose chat or folder is surely
    /// gone is not held again (one that cannot be reached now is).
    pub fn reopen(self: &Arc<Self>, threads: Vec<Kept>) {
        // Asked now, off every other thread: a plugin's fork at a message
        // then never waits for `claude --help`.
        let prober = Arc::downgrade(self);
        thread::spawn(move || {
            if let Some(hub) = prober.upgrade() {
                hub.probe_forks_at();
            }
        });
        // Claude's chats cannot be listed (its folder is missing or not
        // readable, or this server looks in another one): every thread is
        // held again, unchecked, rather than all dropped from threads.json.
        let stored = match self.core.chat_ids() {
            Ok(ids) => Some(ids),
            Err(e) => {
                log::write(format!(
                    "cannot list Claude's chats ({e}): every kept thread is held again"
                ));
                None
            }
        };
        let extras = self.core.chat_extras();
        // Rules the user wrote that allow nothing: the first window hears
        // why, as it does of threads that could not be reopened.
        for why in self.core.config_allow_errors() {
            let notice = format!("[approvals] allow: {why}; it allows nothing");
            log::write(format!("config.toml {notice}"));
            self.state().unopened.push(notice);
        }
        if let Err(e) = self.core.kept_rules() {
            self.state().unopened.push(e.to_string());
        }
        for mut thread in threads {
            if kept::folder_gone(&thread.cwd) {
                // Its messages are not dropped with it: they wait, to be
                // read and withdrawn (or sent, if the folder comes back).
                if !thread.queued.is_empty() {
                    log::write(format!(
                        "chat {}: its folder {} is gone; held again for its queue",
                        thread.chat_id,
                        thread.cwd.display()
                    ));
                } else {
                    log::write(format!(
                        "chat {}: its folder {} is gone, not held again",
                        thread.chat_id,
                        thread.cwd.display()
                    ));
                    continue;
                }
            }
            // One with no chat yet (kept for its queue) has none to miss.
            if !thread.chat_id.is_empty()
                && stored
                    .as_ref()
                    .is_some_and(|ids| !ids.contains(&thread.chat_id))
            {
                if thread.queued.is_empty() {
                    log::write(format!(
                        "chat {}: Claude no longer has it, not held again",
                        thread.chat_id
                    ));
                    continue;
                }
                // Its messages are not lost with it (its first turn said
                // its id, but the server stopped before Claude wrote the
                // chat): they wait, and go in a new chat.
                log::write(format!(
                    "chat {}: Claude does not have it; held again for its queue, \
                     in a new chat",
                    thread.chat_id
                ));
                thread.chat_id.clear();
                thread.aliases.clear();
            }
            let extra = extras.get(&thread.chat_id).cloned().unwrap_or_default();
            let naming = Naming {
                chat_id: Some(thread.chat_id.clone()).filter(|id| !id.is_empty()),
                name: extra.name,
                pinned: extra.pinned,
                claude_title: thread.title.clone(),
            };
            match self.reopen_one(&thread, naming) {
                Ok(id) => log::write(format!("session {id}: chat {} held again", thread.chat_id)),
                Err(e) => {
                    log::write(format!("cannot reopen chat {}: {e}", thread.chat_id));
                    let title = (thread.title.as_deref())
                        .or(thread.background.as_ref().map(|b| b.name.as_str()))
                        .unwrap_or(&thread.chat_id);
                    let notice = format!("could not reopen {}: {e}", h7_core::one_line(title));
                    self.state().unopened.push(notice);
                }
            }
        }
        self.memory().serving = true;
        self.news.wake();
    }

    /// Reopens one kept thread as it was.
    fn reopen_one(self: &Arc<Self>, thread: &Kept, naming: Naming) -> std::io::Result<String> {
        // Dormant: its chat is read, and its `claude` started, once used.
        // One kept with no chat (its first turn never said its id, and
        // messages waited behind it) starts a new one when used.
        let session = match thread.chat_id.as_str() {
            "" => self.core.open(h7_core::Open::New(thread.cwd.clone()))?,
            chat_id => self.core.dormant(chat_id, thread.cwd.clone()),
        };
        session.set_rules(thread.rules.clone());
        session.set_cost(thread.cost_usd);
        // Shared with what the hub keeps: no text is copied.
        session.set_queue(thread.queued.clone(), thread.queue_next);
        if let Some(model) = &thread.model {
            session.set_model(model)?;
        }
        // Approvals stay off only for a thread a plugin started so, while
        // that plugin may still turn them off; any other comes back in the
        // config's mode.
        let by = thread.background.as_ref().map(|b| b.by.as_str());
        let bypass = thread.plugin_bypass && self.may_bypass(&thread.cwd, by);
        if let Some(mode) = &thread.mode
            && (mode != BYPASS || bypass)
        {
            session.set_mode(mode)?;
        }
        if let Some(effort) = &thread.effort {
            session.set_effort(effort)?;
        }
        // A file from before it was kept: when the chat last changed.
        let since_ms = (thread.since_ms).or_else(|| {
            let (chat, _) = (!thread.chat_id.is_empty())
                .then(|| self.core.chat(&thread.chat_id))
                .flatten()?;
            let at = chat.modified.duration_since(std::time::UNIX_EPOCH).ok()?;
            Some(at.as_millis() as u64)
        });
        let id = self.add_with(
            session,
            thread.background.clone(),
            Some(naming),
            thread.id.clone(),
            since_ms,
        );
        if let Some(live) = self.state().sessions.get_mut(&id) {
            live.plugin_bypass = bypass;
            live.aliases = thread.aliases.clone();
            // Its first message went, though no chat says so: it is not
            // an empty thread to drop (while "send now" has its only
            // queued message out, say).
            if thread.chat_id.is_empty() {
                live.first_user = Some(thread.title.clone().unwrap_or_default());
            }
        }
        if thread.interrupted {
            // Its transcript, read once it is opened, ends with a turn that
            // never finished: the window says why.
            let text = "H7's server stopped while this thread was working or waiting \
                        for an answer: that turn was cut short. Send a message to go on.";
            self.publish(
                &id,
                vec![Event::Notice {
                    text: text.into(),
                    level: h7_protocol::Level::Warn,
                }],
            );
        }
        Ok(id)
    }

    /// Whether plugin `by` (if any) may still turn approvals off in `cwd`.
    fn may_bypass(&self, cwd: &Path, by: Option<&str>) -> bool {
        by.is_some_and(|by| crate::plugins::may_bypass(&self.core, cwd, by))
    }

    /// A session that went dormant wakes in `bypassPermissions` only if a
    /// plugin started it so and may still: any other goes back to the
    /// config's mode.
    fn keeps_bypass(&self, session_id: &str, session: &Session) {
        let status = session.status();
        if status.mode != BYPASS {
            return;
        }
        let found = (self.state().sessions.get(session_id)).map(|live| {
            (
                live.plugin_bypass,
                live.background.as_ref().map(|b| b.by.clone()),
            )
        });
        let Some((plugin_bypass, by)) = found else {
            return;
        };
        if plugin_bypass && self.may_bypass(&status.cwd, by.as_deref()) {
            return;
        }
        let mode = self.core.default_mode();
        log::write(format!(
            "session {session_id}: dormant, back to {mode} from {BYPASS}"
        ));
        if let Err(e) = session.set_mode(&mode) {
            log::write(format!("session {session_id}: cannot set mode {mode}: {e}"));
        }
    }

    /// Writes the threads to keep, if they changed since last written:
    /// each as its session is now (its status read outside the hub's
    /// lock), so a change its events have not brought to the hub yet is
    /// kept too. The news thread calls it after each change (see
    /// [`tell`]), a queue change before it is answered, and
    /// [`Hub::shutdown`] once more. False if they could not be written
    /// (logged).
    pub fn save(&self) -> bool {
        self.save_in(&mut self.memory())
    }

    /// [`Hub::save`], with the memory held by the caller.
    fn save_in(&self, memory: &mut Memory) -> bool {
        if !memory.serving {
            return true;
        }
        // Each queue counts as not kept until its snapshot is read: one
        // that then differs from the one kept stays so until the write
        // ends (see [`Hub::keep_queue`]).
        let sessions: Vec<(String, Session)> = (self.state().sessions.iter_mut())
            .map(|(id, live)| {
                live.keeping = true;
                (id.clone(), live.session.clone())
            })
            .collect();
        let now: BTreeMap<String, Snapshot> = (sessions.into_iter())
            .map(|(id, session)| (id, session.snapshot()))
            .collect();
        let mut queues: Vec<(String, KeptQueue)> = Vec::new();
        let threads: Vec<Kept> = (self.state().sessions.iter_mut())
            .filter_map(|(id, live)| {
                let snapshot = (now.get(id))
                    .filter(|now| now.version >= live.snapshot.version)
                    .unwrap_or(&live.snapshot);
                if live.kept_queue.is(snapshot) {
                    live.keeping = false;
                }
                queues.push((id.clone(), KeptQueue::of(snapshot)));
                kept_of(id, live, snapshot)
            })
            .collect();
        if threads != memory.written {
            #[cfg(test)]
            tests::before_write();
            if let Err(e) = kept::write(self.core.h7_home(), self.epoch, &threads) {
                log::write(format!("cannot keep the threads: {e}"));
                memory.failed = true;
                // The file still has each queue kept before.
                for live in self.state().sessions.values_mut() {
                    live.keeping = false;
                }
                return false;
            }
            memory.written = threads;
        }
        memory.failed = false;
        let mut state = self.state();
        for (id, queue) in queues {
            if let Some(live) = state.sessions.get_mut(&id) {
                live.kept_queue = queue;
                live.keeping = false;
            }
        }
        true
    }

    fn memory(&self) -> MutexGuard<'_, Memory> {
        self.memory.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Opens the stored chat `chat_id`, or finds the session that has it.
    pub fn open_chat(self: &Arc<Self>, chat_id: &str) -> std::io::Result<String> {
        let _opening = self.opening.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(id) = self.find_chat(chat_id) {
            return Ok(id);
        }
        let session = self.core.open(h7_core::Open::Chat(chat_id.into()))?;
        Ok(self.add(session))
    }

    /// A new thread that forks thread `session_id`'s chat (see
    /// [`ForkSpec`]): the same transcript, a new chat once its first
    /// message goes, named `fork: <the thread's name>` or `spec.name`. The
    /// thread forked is left as it was. Its rules and approvals turned off
    /// are not copied; plan mode, the model and effort are. Its id.
    pub fn fork(self: &Arc<Self>, session_id: &str, spec: ForkSpec) -> Result<String, ForkError> {
        let (parent, title) = {
            let state = self.state();
            let live = state.sessions.get(session_id).ok_or(ForkError::NotFound)?;
            // A fork not started yet has no chat of its own to fork.
            if live.fork_of.is_some() {
                return Err(ForkError::NoChat);
            }
            let title = (live.naming.name.clone())
                .or_else(|| live.naming.claude_title.clone())
                .or_else(|| live.first_user.clone());
            (live.session.clone(), title)
        };
        let status = parent.status();
        let chat = status.session_id.clone().ok_or(ForkError::NoChat)?;
        if spec.at_entry.is_some() {
            // Asked when the server started; never waited for here.
            match self.forks_at.get() {
                Some(true) => {}
                Some(false) => return Err(ForkError::AtUnsupported),
                None => {
                    return Err(ForkError::Failed(
                        "still finding out what this claude can do: try again in a moment".into(),
                    ));
                }
            }
        }
        let fork = (self.core)
            .fork(&chat, spec.at_entry)
            .map_err(|e| ForkError::Failed(e.to_string()))?;
        // Approvals turned off are not copied.
        let mode = if status.mode == BYPASS {
            "default"
        } else {
            &status.mode
        };
        let _ = fork.set_mode(mode);
        if let Some(model) = &status.model {
            let _ = fork.set_model(model);
        }
        // The parent's effort, or none (Claude's default) if it has none.
        let _ = fork.set_effort(status.effort.as_deref().unwrap_or("default"));
        let name = (spec.name.as_deref())
            .and_then(h7_core::clean_name)
            .or_else(|| {
                let title = title.as_deref().map(h7_core::one_line).unwrap_or_default();
                h7_core::clean_name(&format!("fork: {title}"))
            });
        let naming = Naming {
            chat_id: None,
            name,
            pinned: false,
            claude_title: None,
        };
        Ok(self.add_with(fork, None, Some(naming), None, None))
    }

    /// Whether this `claude` can fork at a message (`--resume-session-at`),
    /// asked once.
    fn probe_forks_at(&self) {
        self.forks_at.get_or_init(|| {
            h7_core::claude_help_has(&self.core.claude_program(), "--resume-session-at")
        });
    }

    /// The id chat `chat_id` has now: a thread that resumed it under a
    /// new one has it as an alias.
    fn current_chat(&self, chat_id: &str) -> String {
        let state = self.state();
        (state.sessions.values())
            .find(|live| live.aliases.iter().any(|a| a == chat_id))
            .and_then(|live| live.naming.chat_id.clone())
            .unwrap_or_else(|| chat_id.to_string())
    }

    /// The session that has chat `chat_id`. Found, it counts as used: the
    /// idle sweep leaves it for the client about to attach.
    fn find_chat(&self, chat_id: &str) -> Option<String> {
        let id = self.chat_thread(chat_id)?;
        let mut state = self.state();
        let live = state.sessions.get_mut(&id)?;
        live.active = Instant::now();
        Some(id)
    }

    /// The thread that holds chat `chat_id` (or a chat that had that id).
    fn chat_thread(&self, chat_id: &str) -> Option<String> {
        let known: Vec<(String, Session, bool)> = (self.state().sessions.iter())
            .map(|(id, live)| {
                // The id the hub knows it by, which Claude may have changed
                // already, and the ones it had before.
                let had = live.naming.chat_id.as_deref() == Some(chat_id)
                    || live.aliases.iter().any(|a| a == chat_id);
                (id.clone(), live.session.clone(), had)
            })
            .collect();
        // The session's own id, read outside the hub's lock.
        (known.into_iter())
            .find(|(_, session, had)| {
                *had || session.status().session_id.as_deref() == Some(chat_id)
            })
            .map(|(id, _, _)| id)
    }

    /// Ends session `session_id` for good (see `session.close`): false
    /// if there is no such session.
    pub fn close(&self, session_id: &str) -> bool {
        self.end(session_id, false)
    }

    /// Ends session `session_id` the way [`Hub::close`] does; with
    /// `if_empty`, only if it is empty (see [`empty`]) and no window is
    /// on it: what is left when the last window leaves. True if it ended.
    fn end(&self, session_id: &str, if_empty: bool) -> bool {
        let _opening = self.opening.lock().unwrap_or_else(|p| p.into_inner());
        // Its status now, read outside the hub's lock: a message may have
        // just been sent.
        let Some(now) = self.session(session_id).map(|s| s.snapshot()) else {
            return false;
        };
        self.keep_queue(session_id, &now, 1);
        let mut state = self.state();
        let Some(live) = state.sessions.get_mut(session_id) else {
            return false;
        };
        let newer = now.version > live.snapshot.version;
        if now.version >= live.snapshot.version {
            live.snapshot = now;
        }
        if if_empty && !(live.clients.is_empty() && empty(live)) {
            // What it took is sent too: [`Hub::settle`] sees no newer
            // version now (a queue edit has no event to send it).
            if newer {
                update(session_id, live, None);
            }
            return false;
        }
        // Nothing more is sent from it, before it leaves the list a
        // server that stops holds: a relaunch under way, which `close`
        // waits for, would otherwise send its queued message after the
        // stop is answered.
        live.session.closing();
        let Some(mut live) = state.sessions.remove(session_id) else {
            return false;
        };
        state.removed.push(session_id.into());
        state.attached.retain(|_, on| on != session_id);
        drop(state);
        self.news.wake();
        live.seq += 1;
        for conn in live.clients.values() {
            conn.send(ServerMessage::Event {
                session_id: session_id.into(),
                seq: live.seq,
                event: Event::Ended {
                    reason: "the thread was closed".into(),
                },
            });
        }
        match if_empty {
            true => log::write(format!("session {session_id}: empty, closed")),
            false => log::write(format!("session {session_id}: closed")),
        }
        let session = live.session.clone();
        drop(live);
        // Stopped even if scripts keep a handle to it; they cannot start
        // it again.
        session.close();
        self.plugins.told(session_id, session, "closed");
        true
    }

    /// The thread `target` names: held, reopened or new. An error only
    /// for a chat id that names no chat, or a folder that is not one.
    fn resolve(self: &Arc<Self>, target: Target) -> Result<String, Failure> {
        if let Some(id) = target.session_id
            && self.state().sessions.contains_key(&id)
        {
            return Ok(id);
        }
        if let Some(chat_id) = target.chat_id {
            return self.open_chat(&chat_id).map_err(|e| match e.kind() {
                std::io::ErrorKind::NotFound => (ErrorCode::NotFound, e.to_string()),
                _ => (ErrorCode::Internal, e.to_string()),
            });
        }
        if !target.cwd.is_dir() {
            let why = format!("{} is not a folder", target.cwd.display());
            return Err((ErrorCode::BadRequest, why));
        }
        let session = (self.core.open(h7_core::Open::New(target.cwd)))
            .map_err(|e| (ErrorCode::Internal, e.to_string()))?;
        Ok(self.add(session))
    }

    /// Puts window `conn` on the thread `target` names, and replies to
    /// request `id` with the thread's record and transcript; its live
    /// events follow the reply, in order. A window is on one thread at a
    /// time: it leaves the one it was on (which ends if it is empty, see
    /// [`empty`]), and nothing of that one reaches it after the reply.
    ///
    /// The thread's phase is held throughout (see
    /// [`Session::transition`]): a sleeping one wakes and its chat is read
    /// into the log before the window is on it, and the idle sweep cannot
    /// put it to sleep in between.
    pub fn attach(self: &Arc<Self>, conn: &Conn, target: Target, id: u64) -> Result<(), Failure> {
        let session_id = self.resolve(target)?;
        let not_found = || (ErrorCode::NotFound, format!("no session {session_id}"));
        let session = self.session(&session_id).ok_or_else(not_found)?;
        let transition = session.transition();
        if let Err(e) = transition.wake() {
            log::write(format!("session {session_id}: cannot read its chat: {e}"));
        }
        self.reload(&session_id);
        let now = session.snapshot();
        self.keep_queue(&session_id, &now, 1);
        let mut state = self.state();
        if !state.sessions.contains_key(&session_id) {
            return Err(not_found());
        }
        if !state.conns.contains_key(&conn.id) {
            // The window was disconnected while this request ran (it was
            // dropped for not reading): nothing would ever take it off.
            return Err((ErrorCode::NotFound, "the window is gone".into()));
        }
        let before = state.attached.insert(conn.id, session_id.clone());
        let again = before.as_deref() == Some(session_id.as_str());
        let left = match before {
            Some(before) if !again => leave(&mut state, &before, conn.id),
            _ => None,
        };
        let Some(live) = state.sessions.get_mut(&session_id) else {
            return Err(not_found());
        };
        if now.version >= live.snapshot.version {
            live.snapshot = now;
        }
        live.active = Instant::now();
        if again {
            // Already on it (the window opened its own thread again): its
            // record and seq, nothing it has already, and scripts hear of
            // no new window.
            conn.attach(Attach {
                id,
                session_id: session_id.clone(),
                session: update(&session_id, live, Some(conn.id)),
                transcript: Vec::new(),
                seq: live.seq,
            });
            return Ok(());
        }
        live.clients.insert(conn.id, conn.clone());
        // Queued under the lock, so live events come after it; the
        // connection turns it into lines.
        conn.attach(Attach {
            id,
            session_id: session_id.clone(),
            session: update(&session_id, live, Some(conn.id)),
            transcript: live.log.events().clone(),
            seq: live.seq,
        });
        for ui in live.ui.values() {
            conn.send(ui_message(&session_id, ui));
        }
        drop(state);
        drop(transition);
        self.left(left);
        let cwd = session.status().cwd;
        self.plugins.told(&session_id, session, "attached");
        // A window that moves to a thread in another folder gets that
        // folder's theme and keys (its own plugins' over the global ones).
        let folder = PathBuf::from(h7_core::folder_key(&cwd));
        if self.loaded(conn.id, folder) {
            for ui in self.plugins.load(cwd) {
                conn.send(ServerMessage::Ui {
                    ui_id: ui.ui_id,
                    session_id: None,
                    piece: ui.piece,
                });
            }
        }
        Ok(())
    }

    /// Notes that client `conn_id` has `folder`'s theme and keys. True if
    /// it had another folder's: it should get these.
    pub fn loaded(&self, conn_id: u64, folder: PathBuf) -> bool {
        let mut state = self.state();
        match state.loaded.insert(conn_id, folder.clone()) {
            Some(before) => before != folder,
            None => false,
        }
    }

    /// Client `conn_id` (once it said hello) and the thread it shows.
    pub fn client(&self, conn_id: u64) -> Option<ClientView> {
        let state = self.state();
        let conn = state.conns.get(&conn_id)?;
        client_view(conn, state.attached.get(&conn_id).cloned())
    }

    /// Every client that said hello and the thread it shows, if any.
    pub fn clients(&self) -> Vec<ClientView> {
        let state = self.state();
        (state.conns.iter())
            .filter_map(|(id, conn)| client_view(conn, state.attached.get(id).cloned()))
            .collect()
    }

    /// The thread window `conn_id` shows (`Some(None)`: none), `None` if
    /// there is no such window.
    pub fn window_thread(&self, conn_id: u64) -> Option<Option<Session>> {
        let state = self.state();
        state.conns.get(&conn_id)?;
        let on = state.attached.get(&conn_id);
        Some(
            on.and_then(|id| state.sessions.get(id))
                .map(|live| live.session.clone()),
        )
    }

    /// Takes window `conn_id` off thread `session_id`, if it is on it.
    /// `None` if there is no such thread; else whether the thread ended
    /// (it was empty, see [`empty`]).
    pub fn detach(&self, session_id: &str, conn_id: u64) -> Option<bool> {
        let left = {
            let mut state = self.state();
            if !state.sessions.contains_key(session_id) {
                return None;
            }
            match state.attached.get(&conn_id) {
                Some(on) if on == session_id => {
                    state.attached.remove(&conn_id);
                    leave(&mut state, session_id, conn_id)
                }
                _ => None,
            }
        };
        Some(self.left(left))
    }

    /// After a window left a thread: scripts hear it, and the thread ends
    /// if it was its last window and it is empty. True if it ended.
    fn left(&self, left: Option<Left>) -> bool {
        let Some(left) = left else {
            return false;
        };
        self.plugins
            .told(&left.session_id, left.session, "detached");
        left.last && self.end(&left.session_id, true)
    }

    /// A client said hello: it gets every session there is, and hears of
    /// each change, and of chats, from now on (not before: a client that
    /// has not said hello, or speaks another protocol, hears nothing).
    pub fn greet(&self, conn: &Conn) {
        let mut state = self.state();
        let warnings = if conn.is_window() {
            std::mem::take(&mut state.unopened)
        } else {
            // A QA, debug or command-line client is no window: the
            // warnings wait for one.
            Vec::new()
        };
        state.conns.insert(conn.id, conn.clone());
        let mut sessions: Vec<SessionInfo> = (state.sessions.iter_mut())
            .map(|(id, live)| conn.record(update(id, live, None)))
            .collect();
        fit_queues(&mut sessions);
        // Under the lock, so news sent later comes after it.
        conn.send(ServerMessage::SessionsChanged {
            sessions,
            removed: Vec::new(),
            full: true,
        });
        for text in warnings {
            conn.send(ServerMessage::Ui {
                ui_id: h7_lua::next_ui_id(),
                session_id: None,
                piece: UiPiece::Notice {
                    text,
                    level: h7_protocol::Level::Warn,
                },
            });
        }
        drop(state);
        self.plugins.client_event("client_joined", conn, None);
    }

    /// Notes client `info`'s instance on its connection; the connection
    /// the instance had before, if it had one. Protocol-6 clients have no
    /// instance.
    pub fn note_instance(&self, info: &ClientInfo) -> Option<u64> {
        if info.legacy() {
            return None;
        }
        let instance = &info.declaration.instance;
        let mut state = self.state();
        let instances = &mut state.instances;
        let before = (instances.iter())
            .position(|(known, _)| known == instance)
            .and_then(|at| instances.remove(at))
            .map(|(_, conn)| conn);
        instances.push_back((instance.clone(), info.conn));
        while instances.len() > INSTANCES {
            instances.pop_front();
        }
        before
    }

    /// Tells every client of the sessions changed or removed since it
    /// last did.
    fn tell(&self) {
        let mut state = self.state();
        let removed = std::mem::take(&mut state.removed);
        let mut sessions: Vec<SessionInfo> = (state.sessions.values_mut())
            .filter_map(|live| std::mem::take(&mut live.announce).then(|| live.sent.clone()))
            .collect();
        if sessions.is_empty() && removed.is_empty() {
            return;
        }
        fit_queues(&mut sessions);
        let message = ServerMessage::SessionsChanged {
            sessions,
            removed,
            full: false,
        };
        // Encoded once for every client, and once more without the
        // queues for protocol-6 clients, if there are any.
        let line = conn::line(&message);
        let legacy = legacy_line(&message);
        for conn in state.conns.values() {
            let line = match &legacy {
                Some(old) if conn.legacy() => old,
                _ => &line,
            };
            conn.send_line(Arc::clone(line));
        }
    }

    /// The server stops because a client asked: every client hears it,
    /// and no other request is served (see [`Hub::is_stopping`]). Then
    /// every queue is held (see [`Hub::hold_queues`]): nothing queued
    /// starts once the stop is answered.
    pub fn stopping(&self) {
        // Heard before the queues are held, which can wait (a relaunch
        // holds a thread for seconds): a window whose request is dropped
        // meanwhile (see [`Hub::is_stopping`]) knows why, and waits for
        // a server rather than start one.
        {
            let state = self.state();
            self.stopping.store(true, Ordering::SeqCst);
            for conn in state.conns.values() {
                conn.send(ServerMessage::ServerStopping {});
            }
        }
        self.hold_queues();
    }

    /// The server is stopping: a request now would meet threads being
    /// closed and look as if its thread was gone, so its connection ends
    /// instead (the window waits for a server, as after `h7 stop`).
    pub fn is_stopping(&self) -> bool {
        self.stopping.load(Ordering::SeqCst)
    }

    /// A client went away: it is on no thread any more.
    pub fn disconnect(&self, conn_id: u64) {
        let mut state = self.state();
        let Some(conn) = state.conns.remove(&conn_id) else {
            // It never said hello.
            return;
        };
        state.loaded.remove(&conn_id);
        let session = state.attached.remove(&conn_id);
        let left = session
            .as_deref()
            .and_then(|on| leave(&mut state, on, conn_id));
        drop(state);
        self.plugins.client_event("client_left", &conn, session);
        self.left(left);
    }

    /// Gives a session whose log lacks its stored chat (it slept) the
    /// chat again, once the session has read it: before what came since.
    /// Built outside the hub's lock; nothing to do for a log that has it.
    fn reload(&self, session_id: &str) {
        let Some(session) = self.session(session_id) else {
            return;
        };
        let unread = |state: &State| {
            (state.sessions.get(session_id))
                .is_some_and(|live| matches!(live.log, Log::Unread { .. }))
        };
        if session.snapshot().asleep() || !unread(&self.state()) {
            return;
        }
        let stored: Vec<Arc<Event>> = stored_log(&session).into_iter().map(Arc::new).collect();
        let mut state = self.state();
        let Some(live) = state.sessions.get_mut(session_id) else {
            return;
        };
        let Log::Unread { since } = &mut live.log else {
            return;
        };
        let since = std::mem::take(since);
        live.seq += stored.len() as u64;
        if live.first_user.is_none() {
            live.first_user = stored.iter().find_map(|e| first_user(e));
        }
        let mut log = stored;
        log.extend(since);
        live.log = Log::Read(log);
    }

    /// Reads the session's status (outside the lock) and sends its record
    /// to its clients if it changed. When Claude gave the chat an id, or a
    /// new one on resume, its name and title are read, and the old id's
    /// name and pin move to the new one, outside the lock too.
    pub fn refresh(&self, session_id: &str) {
        self.read_status(session_id);
        // A new chat id, model, mode, effort or rule is kept for the next
        // server, by the news thread.
        self.news.wake();
    }

    /// Publishes now what a request or plugin code just changed in any
    /// session (a mode, a model), so a reply is never ahead of the thread
    /// list: a client that asks `sessions.list` after the reply, or a
    /// plugin calling `h7.sessions()`, sees the change. The session's own
    /// events would publish it a moment later.
    pub fn settle(&self) {
        let known: Vec<(String, Session, u64)> = {
            let state = self.state();
            (state.sessions.iter())
                .map(|(id, live)| (id.clone(), live.session.clone(), live.shown))
                .collect()
        };
        for (id, session, version) in known {
            if session.snapshot().version > version {
                self.refresh(&id);
            }
        }
    }

    fn read_status(&self, session_id: &str) {
        let Some(session) = self.session(session_id) else {
            return;
        };
        let snapshot = session.snapshot();
        self.keep_queue(session_id, &snapshot, 1);
        let new_id = {
            let mut state = self.state();
            let Some(live) = state.sessions.get_mut(session_id) else {
                return;
            };
            if snapshot.version >= live.snapshot.version {
                live.snapshot = snapshot;
            }
            let new = live.snapshot.status.session_id.clone();
            if new == live.naming.chat_id {
                update(session_id, live, None);
                return;
            }
            let old = std::mem::replace(&mut live.naming.chat_id, new.clone());
            // A fork's first id is its own: the chat it forks keeps its
            // id, aliases, name and extras.
            let forked = if new.is_some() && old.is_none() {
                let name = live.naming.name.clone();
                live.fork_of.take().map(|parent| (parent, name))
            } else {
                None
            };
            if forked.is_none()
                && let (Some(old), Some(_)) = (&old, &new)
            {
                // Claude resumed the chat under a new id: the old one still
                // finds this session.
                live.aliases.push(old.clone());
            }
            (old, new, forked)
        };
        match &new_id {
            (_, Some(new), Some((parent, name))) => {
                // The chat forked may have a new id by now.
                let parent = self.current_chat(parent);
                let parent = &parent;
                if let Err(e) = self.core.copy_inheritable(parent, new) {
                    log::write(format!("session {session_id}: fork of {parent}: {e}"));
                }
                if let Some(name) = name
                    && let Err(e) = self.core.rename_chat(new, name)
                {
                    log::write(format!("session {session_id}: cannot name fork {new}: {e}"));
                }
                // Kept from now on.
                self.news.wake();
            }
            (Some(old), Some(new), None) => {
                if let Err(e) = self.core.move_chat(old, new) {
                    log::write(format!("session {session_id}: {old} -> {new}: {e}"));
                }
            }
            _ => {}
        }
        let new_id = (new_id.0, new_id.1);
        let naming = self.naming(new_id.1.clone());
        let mut state = self.state();
        if let Some(live) = state.sessions.get_mut(session_id) {
            if live.naming.chat_id == naming.chat_id {
                live.naming = naming;
            }
            update(session_id, live, None);
        }
    }

    /// A chat was renamed, pinned or unpinned: the sessions that hold it
    /// send their new record, and every client hears `chats_changed`.
    pub fn chat_changed(&self, chat_id: &str) {
        let extra = self.core.chat_extras().remove(chat_id).unwrap_or_default();
        let mut chat = (self.core.chat(chat_id)).map(|(c, e)| crate::requests::chat(c, e));
        let mut state = self.state();
        for (id, live) in state.sessions.iter_mut() {
            if live.naming.chat_id.as_deref() == Some(chat_id) {
                live.naming.name = extra.name.clone();
                live.naming.pinned = extra.pinned;
                let info = update(id, live, None);
                // A chat Claude has not written yet is listed as the session has it.
                chat.get_or_insert_with(|| Chat {
                    id: chat_id.into(),
                    title: info.title,
                    cwd: info.cwd,
                    updated_at: now_ms(),
                    pinned: info.pinned,
                    name: info.name,
                });
            }
        }
        let Some(chat) = chat else {
            return;
        };
        for conn in state.conns.values() {
            conn.send(ServerMessage::ChatsChanged { chat: chat.clone() });
        }
    }

    /// The name, pin and Claude's title of chat `chat_id`.
    fn naming(&self, chat_id: Option<String>) -> Naming {
        naming(&self.core, chat_id)
    }

    pub fn session(&self, session_id: &str) -> Option<Session> {
        let state = self.state();
        state.sessions.get(session_id).map(|l| l.session.clone())
    }

    /// Keeps the threads (see [`Hub::save`]) if thread `session_id`'s
    /// queue in `snapshot` is not the one last kept: called with each
    /// status read into its record (and before a message goes out), so
    /// no window hears of a queued id or rev, or of a queued message
    /// sent, that the next server might not have. Whoever changed the
    /// queue (a request, a plugin's send, a timer, a turn's end), nothing
    /// is published first. An unchanged queue costs no write, and does
    /// not wait for a write under way that keeps it unchanged. Any other
    /// is compared again with the memory held, so in turn with the writes
    /// under way: a change back to the queue kept before a write that is
    /// keeping another is written after it.
    ///
    /// `tries`: how often a write is tried (a request tries twice; a
    /// thread's events once, and not at all after a write failed: the news
    /// thread tries again). Then the change stands (logged).
    pub fn keep_queue(&self, session_id: &str, snapshot: &Snapshot, tries: u32) {
        let kept = || {
            (self.state().sessions.get(session_id))
                .is_none_or(|live| !live.keeping && live.kept_queue.is(snapshot))
        };
        if kept() {
            return;
        }
        let mut memory = self.memory();
        if kept() {
            return;
        }
        let tries = match memory.failed && tries < 2 {
            true => 0,
            false => tries,
        };
        for _ in 0..tries {
            if self.save_in(&mut memory) {
                return;
            }
        }
        drop(memory);
        self.news.wake();
    }

    /// A thread by its id, or by its chat's id (or one the chat had).
    pub fn lookup(&self, id: &str) -> Option<Session> {
        if let Some(session) = self.session(id) {
            return Some(session);
        }
        self.chat_thread(id).and_then(|id| self.session(&id))
    }

    /// The id of a live session, from its handle.
    pub fn id_of(&self, session: &Session) -> Option<String> {
        let state = self.state();
        (state.sessions.iter())
            .find(|(_, live)| live.session.same(session))
            .map(|(id, _)| id.clone())
    }

    /// Every session's record, as its clients last heard it: reading them
    /// sends nothing (each change is sent when it happens, see
    /// [`update`]), so a plugin may call `h7.sessions()` as often as it
    /// likes.
    pub fn infos(&self) -> Vec<SessionInfo> {
        let mut state = self.state();
        (state.sessions.iter_mut())
            .map(|(id, live)| match live.sent.rev {
                // Not sent yet: it is just being added.
                0 => update(id, live, None),
                _ => live.sent.clone(),
            })
            .collect()
    }

    /// Numbers, logs and sends events to the session's clients. A
    /// subagent's own events are sent but not logged (`session.agent`
    /// returns them); an `agent` or `todos` event replaces the one before it.
    pub fn publish(&self, session_id: &str, events: Vec<Event>) {
        // Every event the log keeps fits a line, cut outside the lock.
        let events: Vec<Event> = events.into_iter().map(events::fit).collect();
        let mut state = self.state();
        let Some(live) = state.sessions.get_mut(session_id) else {
            return;
        };
        live.active = Instant::now();
        for event in &events {
            match event {
                Event::ToolCall { id, name, input } => {
                    let cwd = &live.snapshot.status.cwd;
                    live.action = Some(h7_core::agents::action(name, input, cwd));
                    live.action_id = Some(id.clone());
                }
                // Its tool finished: the turn no longer does that.
                Event::ToolResult { id, .. } if live.action_id.as_ref() == Some(id) => {
                    live.action = None;
                    live.action_id = None;
                }
                Event::User { .. } | Event::TurnEnded { .. } | Event::Ended { .. } => {
                    live.action = None;
                    live.action_id = None;
                }
                _ => {}
            }
            match event {
                Event::ApprovalNeeded {
                    request_id,
                    tool,
                    input,
                    ..
                } => {
                    let cwd = &live.snapshot.status.cwd;
                    let what = h7_core::one_line(&h7_core::agents::action(tool, input, cwd));
                    live.asks.push((request_id.clone(), what));
                }
                Event::Question {
                    request_id,
                    questions,
                    ..
                } => {
                    let first = questions.first().map(|q| q.question.as_str());
                    let what = h7_core::one_line(first.unwrap_or("a question"));
                    live.asks.push((request_id.clone(), what));
                }
                Event::ApprovalResolved { request_id }
                | Event::ApprovalCancelled { request_id } => {
                    live.asks.retain(|(id, _)| id != request_id);
                }
                Event::Ended { .. } => live.asks.clear(),
                _ => {}
            }
        }
        if let Some(background) = &mut live.background {
            let cwd = live.snapshot.status.cwd.clone();
            for event in &events {
                match event {
                    Event::ToolCall { name, input, .. } => {
                        background.action = Some(h7_core::agents::action(name, input, &cwd));
                        background.tools += 1;
                    }
                    Event::User { .. } => background.ended = false,
                    Event::Ended { .. } => background.ended = true,
                    _ => {}
                }
            }
        }
        for event in events {
            live.seq += 1;
            let log = live.log.events_mut();
            if live.deltas && finishes_block(&event) {
                settle_deltas(log, &event);
                live.deltas = false;
            }
            live.deltas |= is_delta(&event);
            if live.first_user.is_none() {
                live.first_user = first_user(&event);
            }
            match &event {
                Event::AgentEvent { .. } => {}
                // An answered or withdrawn ask leaves the transcript, so a
                // window that attaches later never shows it as open.
                Event::ApprovalResolved { request_id }
                | Event::ApprovalCancelled { request_id } => {
                    log.retain(|e| !asks(e, request_id));
                    live.cut.remove(request_id);
                }
                Event::ApprovalNeeded {
                    request_id,
                    cut: true,
                    ..
                }
                | Event::Question {
                    request_id,
                    cut: true,
                    ..
                } => {
                    live.cut.insert(request_id.clone());
                    log.push(Arc::new(event.clone()));
                }
                Event::Agent { agent } => {
                    log.retain(|e| !matches!(&**e, Event::Agent { agent: a } if a.id == agent.id));
                    log.push(Arc::new(event.clone()));
                }
                Event::Todos { .. } => {
                    log.retain(|e| !matches!(&**e, Event::Todos { .. }));
                    log.push(Arc::new(event.clone()));
                }
                _ => log.push(Arc::new(event.clone())),
            }
            if live.clients.is_empty() {
                continue;
            }
            // Encoded once, under the lock, for every client on it.
            let line = conn::line(&ServerMessage::Event {
                session_id: session_id.into(),
                seq: live.seq,
                event,
            });
            for conn in live.clients.values() {
                conn.send_line(Arc::clone(&line));
            }
        }
    }

    /// True if approval `request_id` of session `session_id` is open and
    /// its input was cut to send: it cannot be edited.
    pub fn is_cut(&self, session_id: &str, request_id: &str) -> bool {
        let state = self.state();
        state
            .sessions
            .get(session_id)
            .is_some_and(|live| live.cut.contains(request_id))
    }

    /// Every session's id.
    pub fn all_session_ids(&self) -> Vec<String> {
        self.state().sessions.keys().cloned().collect()
    }

    /// The sessions in `folder` (as `h7_core::folder_key` writes it).
    pub fn sessions_in_folder(&self, folder: &Path) -> Vec<String> {
        let cwds: Vec<(String, PathBuf)> = (self.state().sessions.iter())
            .map(|(id, live)| (id.clone(), live.snapshot.status.cwd.clone()))
            .collect();
        // Worked out outside the lock: it reads the file system.
        (cwds.into_iter())
            .filter(|(_, cwd)| Path::new(&h7_core::folder_key(cwd)) == folder)
            .map(|(id, _)| id)
            .collect()
    }

    /// Sends what a script showed. Footer segments and panels of a session
    /// go to all its clients and are kept for later ones; the rest goes to
    /// `conn`, the client that ran the command, or without one to all of
    /// the session's clients. A `close` goes to every window as well: the
    /// scripts share their views, so a view one window closed is gone for
    /// all of them, and none may keep a box that no longer takes keys.
    pub fn deliver(&self, conn: Option<&Conn>, shown: Shown) {
        let mut state = self.state();
        let conns: Vec<Conn> = state.conns.values().cloned().collect();
        // What goes to one window alone, as about the thread it shows now;
        // nowhere once the window is gone.
        let windows: BTreeMap<String, Option<(Conn, Option<String>)>> = (shown.windows.iter())
            .map(|(ui_id, window)| {
                let to = (state.conns.get(window))
                    .map(|conn| (conn.clone(), state.attached.get(window).cloned()));
                (ui_id.clone(), to)
            })
            .collect();
        let to_window = |ui: &Ui| -> bool {
            let Some(to) = windows.get(&ui.ui_id) else {
                return false;
            };
            if let Some((conn, session_id)) = to {
                conn.send(ServerMessage::Ui {
                    ui_id: ui.ui_id.clone(),
                    session_id: session_id.clone(),
                    piece: ui.piece.clone(),
                });
            }
            true
        };
        let closes = (shown.ui.iter()).any(|ui| {
            matches!(ui.piece, UiPiece::Close { .. }) && !shown.windows.contains_key(&ui.ui_id)
        });
        // Every window, as the scripts share their views: the global
        // runtime's for every thread (until views are per window).
        let folder: BTreeMap<u64, Conn> = match shown.session_id.as_deref() {
            Some(_) if closes => (state.conns.iter())
                .map(|(id, c)| (*id, c.clone()))
                .chain(conn.map(|c| (c.id, c.clone())))
                .collect(),
            _ => BTreeMap::new(),
        };
        let live = shown
            .session_id
            .as_deref()
            .and_then(|id| state.sessions.get_mut(id).map(|live| (id, live)));
        let Some((session_id, live)) = live else {
            // About no session: to the client that asked, or, for what
            // comes later (a model call's answer), to every client. A
            // status or panel about a session no longer held (closed, or
            // ended while the plugin ran) goes nowhere: every window would
            // take it as about the thread it shows. A question still goes.
            let gone = conn.is_none() && shown.session_id.is_some();
            let all: Vec<Conn> = match conn {
                Some(conn) => vec![conn.clone()],
                None => conns,
            };
            for ui in shown.ui {
                if to_window(&ui) {
                    continue;
                }
                if gone && matches!(ui.piece, UiPiece::Status { .. } | UiPiece::Panel { .. }) {
                    continue;
                }
                for conn in &all {
                    conn.send(ServerMessage::Ui {
                        ui_id: ui.ui_id.clone(),
                        session_id: None,
                        piece: ui.piece.clone(),
                    });
                }
            }
            return;
        };
        for ui in shown.ui {
            if to_window(&ui) {
                continue;
            }
            if matches!(ui.piece, UiPiece::Close { .. }) {
                // About no session: a window on another chat of the folder
                // takes it as about the chat it shows.
                for client in folder.values() {
                    client.send(ServerMessage::Ui {
                        ui_id: ui.ui_id.clone(),
                        session_id: None,
                        piece: ui.piece.clone(),
                    });
                }
                continue;
            }
            let lasting = remember(&mut live.ui, &ui);
            match conn {
                Some(conn) if !lasting => conn.send(ui_message(session_id, &ui)),
                // A question from a session no window shows (a background
                // one, or one left open): every window gets it, as about no
                // session, or nobody could answer.
                None if !live.clients.values().any(Conn::is_window)
                    && matches!(ui.piece, UiPiece::Pick { .. }) =>
                {
                    for client in &conns {
                        client.send(ServerMessage::Ui {
                            ui_id: ui.ui_id.clone(),
                            session_id: None,
                            piece: ui.piece.clone(),
                        });
                    }
                }
                _ => {
                    for client in live.clients.values() {
                        client.send(ui_message(session_id, &ui));
                    }
                }
            }
        }
    }

    /// Takes away the status segments, panels and labels of scripts that
    /// are no longer loaded: every window drops them, and later ones never
    /// get them.
    pub fn forget_scripts(&self, session_id: &str, loaded: &std::collections::BTreeSet<String>) {
        let mut state = self.state();
        let Some(live) = state.sessions.get_mut(session_id) else {
            return;
        };
        let gone: Vec<_> = (live.ui.iter())
            .filter(|(_, ui)| !ui.script.is_empty() && !loaded.contains(&ui.script))
            .map(|(slot, _)| slot.clone())
            .collect();
        for slot in gone {
            let Some(ui) = live.ui.remove(&slot) else {
                continue;
            };
            let Some(piece) = emptied(ui.piece) else {
                continue;
            };
            let message = ui_message(
                session_id,
                &Ui {
                    ui_id: h7_lua::next_ui_id(),
                    piece,
                    script: ui.script,
                },
            );
            for client in live.clients.values() {
                client.send(message.clone());
            }
        }
    }

    /// Ends every session (their `claude` processes stop). They stay kept:
    /// the next server holds them again.
    pub fn shutdown(&self) {
        let open = self.hold_queues();
        first_chats(&open);
        // The list as it is now: a change the news thread has not kept
        // yet, or a write that failed (a file held open by another
        // program), is kept now.
        self.save();
        self.memory().serving = false;
        let sessions = std::mem::take(&mut self.state().sessions);
        // Side by side: each may take a moment to exit.
        let closing: Vec<_> = (sessions.into_values())
            .map(|live| thread::spawn(move || live.session.close()))
            .collect();
        for closed in closing {
            let _ = closed.join();
        }
        // Finish queued plugin jobs before the server drains their stores.
        self.plugins.stop();
        // What shows on Discord goes with H7.
        self.presence.stop(Duration::from_secs(2));
    }

    /// Holds every session's queue: a turn that ends from now on sends no
    /// queued message, and nothing changes a queue (a request already
    /// under way, a plugin job), so it is kept as it is; a message kept
    /// and sent too would go twice. The sessions.
    /// Sessions added later are held as they come (see
    /// `queues_held`).
    fn hold_queues(&self) -> Vec<Session> {
        let open: Vec<Session> = {
            let state = self.state();
            self.queues_held.store(true, Ordering::SeqCst);
            (state.sessions.values())
                .map(|live| live.session.clone())
                .collect()
        };
        for session in &open {
            session.hold_queue();
        }
        open
    }

    /// Puts the sessions idle for `timeout` to sleep: their `claude`
    /// processes stop and their transcripts are let go, but they stay,
    /// listed, and the next message or window wakes them. One with no chat
    /// yet holds nothing worth keeping: it is closed.
    fn sleep_idle(&self, timeout: Duration) {
        let idle = |live: &Live, snapshot: &Snapshot| {
            live.clients.is_empty()
                && live.active.elapsed() >= timeout
                && snapshot.phase == Phase::Idle
        };
        // A fork not started yet has no chat to sleep with, and is not
        // empty: it stays as it is (no `claude` runs for it).
        let candidates: Vec<(String, Session)> = (self.state().sessions.iter())
            .filter(|(_, live)| live.fork_of.is_none() && idle(live, &live.snapshot))
            .map(|(id, live)| (id.clone(), live.session.clone()))
            .collect();
        // Their status now, read outside the hub's lock: a turn may have
        // just started.
        let now: Vec<(String, Session, Snapshot)> = (candidates.into_iter())
            .map(|(id, session)| {
                let snapshot = session.snapshot();
                (id, session, snapshot)
            })
            .collect();
        // One with no chat but a queue is kept for it: it neither closes
        // nor sleeps (there is no chat to sleep with).
        let (empty, resting): (Vec<_>, Vec<_>) = (now.into_iter())
            .filter(|(_, _, s)| s.status.session_id.is_some() || s.queued.is_empty())
            .partition(|(_, _, snapshot)| snapshot.status.session_id.is_none());
        self.close_empty(empty.into_iter().map(|(id, _, s)| (id, s)).collect(), idle);
        // Side by side, as each may take a moment to exit.
        let slept: Vec<(String, Session)> = thread::scope(|scope| {
            let sleeping: Vec<_> = (resting.into_iter())
                .map(|(id, session, _)| {
                    scope.spawn(move || {
                        self.sleep_one(&id, &session, timeout)
                            .then_some((id, session))
                    })
                })
                .collect();
            (sleeping.into_iter())
                .filter_map(|sleeping| sleeping.join().ok().flatten())
                .collect()
        });
        for (id, session) in slept {
            log::write(format!("session {id}: idle, dormant"));
            self.keeps_bypass(&id, &session);
            self.refresh(&id);
            // Scripts hear it went dormant (it stays listed).
            self.plugins.told(&id, session, "dormant");
        }
    }

    /// Puts one session to sleep if it is still idle with nobody on it,
    /// and lets its log go. Its phase is held throughout, so no window
    /// attaches and no message wakes it in between. True if it slept.
    fn sleep_one(&self, session_id: &str, session: &Session, timeout: Duration) -> bool {
        let transition = session.transition();
        let still = (self.state().sessions.get(session_id))
            .is_some_and(|live| live.clients.is_empty() && live.active.elapsed() >= timeout);
        if !still || !transition.sleep() {
            return false;
        }
        if let Some(live) = self.state().sessions.get_mut(session_id) {
            live.log = Log::Unread { since: Vec::new() };
            live.deltas = false;
        }
        true
    }

    /// Closes idle sessions that have no chat yet; their `claude`s (if
    /// any) stop outside the lock. Scripts hear `closed`, as for any end.
    fn close_empty(&self, now: Vec<(String, Snapshot)>, idle: impl Fn(&Live, &Snapshot) -> bool) {
        if now.is_empty() {
            return;
        }
        let opening = self.opening.lock().unwrap_or_else(|p| p.into_inner());
        let mut state = self.state();
        let mut ended: Vec<(String, Live)> = Vec::new();
        for (id, snapshot) in now {
            // A background one goes only once its `claude` ended: until
            // then it may still give its chat.
            let working = |live: &Live| (live.background.as_ref()).is_some_and(|b| !b.ended);
            if state
                .sessions
                .get(&id)
                .is_some_and(|l| idle(l, &snapshot) && !working(l))
                && let Some(live) = state.sessions.remove(&id)
            {
                state.removed.push(id.clone());
                ended.push((id, live));
            }
        }
        drop(state);
        if !ended.is_empty() {
            self.news.wake();
        }
        // The chat that started a background one hears it is gone.
        for (id, live) in &ended {
            let end = serde_json::json!({
                "reason": "dropped",
                "text": "it ended with no chat, and was dropped",
            });
            self.background_ended_of(id, live, vec![end]);
        }
        let closed: Vec<(String, Session)> = thread::scope(|scope| {
            let closing: Vec<_> = (ended.into_iter())
                .map(|(id, live)| {
                    scope.spawn(move || {
                        log::write(format!("session {id}: idle and empty, closed"));
                        let session = live.session.clone();
                        drop(live);
                        // Stopped even if scripts keep a handle to it.
                        session.close();
                        (id, session)
                    })
                })
                .collect();
            (closing.into_iter())
                .filter_map(|closing| closing.join().ok())
                .collect()
        });
        drop(opening);
        for (id, session) in closed {
            self.plugins.told(&id, session, "closed");
        }
    }

    /// Passes one session's core events on until the session is gone.
    fn forward(
        &self,
        session_id: &str,
        updates: Receiver<Update>,
        mut status: Status,
        mut facts: TurnFacts,
    ) {
        let mut blocks = Blocks::default();
        for update in updates {
            let session = self.session(session_id);
            // A message went to Claude: if it was a queued one not kept
            // as sent yet (a turn's end usually kept it already), kept
            // now, before any window hears of it, so a crash meanwhile
            // does not bring it back to send again. So is a queue a
            // notice tells of ("Queued: ...", "It goes next ...").
            if let (
                Update::Event(h7_core::Event::UserMessage { .. } | h7_core::Event::Notice { .. }),
                Some(session),
            ) = (&update, &session)
            {
                self.keep_queue(session_id, &session.snapshot(), 1);
            }
            let mut out: Vec<Event> = match update {
                // A hook call Claude made (H7 answered it already): only
                // for scripts that listen for its `claude.*` kind.
                Update::Event(h7_core::Event::Hook {
                    event,
                    input,
                    tool_use_id,
                }) => {
                    if let Some(session) = session {
                        self.plugins
                            .hook(session_id, session, &event, input, tool_use_id);
                    }
                    continue;
                }
                Update::Event(event) => [
                    events::convert(&event),
                    blocks.follow(&event),
                    events::after(&event),
                    status.follow(&event),
                ]
                .into_iter()
                .flatten()
                .collect(),
                Update::Agent(Change::Agent(agent)) => vec![Event::Agent {
                    agent: events::agent(&agent),
                }],
                Update::Agent(Change::Todos(todos)) => vec![Event::Todos {
                    todos: events::todos(&todos),
                }],
                // A subagent's own event: its clients get it, and scripts
                // that listen for `agent_event` (not `*`).
                Update::Agent(Change::Event {
                    agent_id,
                    index,
                    event,
                }) => {
                    let Some(nested) = events::nested(&agent_id, index, &event) else {
                        continue;
                    };
                    self.publish(session_id, vec![nested.clone()]);
                    if let Some(session) = session {
                        self.plugins.event(session_id, session, nested);
                    }
                    continue;
                }
                // Its chat was read again: the log gets it, before what
                // follows, and scripts hear it is awake.
                Update::Woke => {
                    self.reload(session_id);
                    self.refresh(session_id);
                    if let Some(session) = session {
                        self.plugins.told(session_id, session, "woke");
                    }
                    continue;
                }
            };
            if let Some(session) = &session {
                for event in &mut out {
                    if let Event::ApprovalNeeded {
                        request_id,
                        agent_id,
                        ..
                    }
                    | Event::Question {
                        request_id,
                        agent_id,
                        ..
                    } = event
                    {
                        *agent_id = session.agent_for_request(request_id);
                    }
                    // The "don't ask again" offer as the approvals hooks
                    // left it.
                    if let Event::ApprovalNeeded {
                        request_id,
                        always,
                        always_scopes,
                        ..
                    } = event
                    {
                        if let Some(offer) = session.offer(request_id) {
                            *always = offer;
                        }
                        // None: the session only, as before scopes.
                        *always_scopes = always.as_ref().and_then(|_| {
                            let scopes: Vec<_> = (session.offer_scopes(request_id).into_iter())
                                .filter_map(approve_scope)
                                .collect();
                            (!scopes.is_empty()).then_some(scopes)
                        });
                    }
                }
            }
            self.publish(session_id, out.clone());
            // Text as it streams changes nothing in the session's record.
            if out.iter().any(|e| !streams(e)) {
                self.refresh(session_id);
            }
            let ends: Vec<serde_json::Value> = (out.iter())
                .filter_map(|event| match event {
                    Event::TurnEnded {
                        usage,
                        cost_usd,
                        duration_ms,
                        ..
                    } => Some(serde_json::json!({
                        "reason": "turn_ended",
                        "cost_usd": cost_usd,
                        "duration_ms": duration_ms,
                        "usage": usage,
                    })),
                    Event::Ended { reason } => Some(serde_json::json!({
                        "reason": "ended",
                        "text": reason,
                    })),
                    _ => None,
                })
                .collect();
            if let Some(session) = session {
                for event in out {
                    let more = facts.follow(session_id, &event);
                    self.plugins
                        .event_with(session_id, session.clone(), event, more);
                }
            }
            if !ends.is_empty() {
                self.background_ended(session_id, ends);
            }
        }
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|p| p.into_inner())
    }
}

/// [`IDLE_TIMEOUT`], or the test override.
fn idle_timeout() -> Duration {
    idle_timeout_from(std::env::var(IDLE_TIMEOUT_ENV).ok())
}

/// [`IDLE_TIMEOUT`], or `ms` (a test's), never under [`MIN_OVERRIDE`]: a
/// value left in a shell must not put every thread to sleep at once.
fn idle_timeout_from(ms: Option<String>) -> Duration {
    (ms.and_then(|ms| ms.trim().parse().ok()))
        .map(|ms: u64| Duration::from_millis(ms).max(MIN_OVERRIDE))
        .unwrap_or(IDLE_TIMEOUT)
}

/// Tells every client what changed in the sessions, and keeps the
/// threads for the next server, at most once each [`COALESCE`], until the
/// hub is gone: the one place threads.json is written while serving.
fn tell(hub: Weak<Hub>, woken: Receiver<()>) {
    // The hub holds the sender: once it is gone, this ends.
    while woken.recv().is_ok() {
        thread::sleep(COALESCE);
        let Some(hub) = hub.upgrade() else {
            return;
        };
        // Kept first: what a window has heard of survives a crash.
        hub.save();
        hub.tell();
    }
}

/// True for a thread nobody used: no chat yet, no message, idle (no
/// turn, no question), and not started in the background. A new model,
/// mode or effort alone is no use. It ends when its last window leaves.
fn empty(live: &Live) -> bool {
    live.naming.chat_id.is_none()
        && live.snapshot.status.session_id.is_none()
        && live.fork_of.is_none()
        && live.first_user.is_none()
        && live.snapshot.phase == Phase::Idle
        && live.background.is_none()
        && live.snapshot.queued.is_empty()
}

/// A window that left a thread (see [`leave`]).
struct Left {
    session_id: String,
    session: Session,
    /// It was the thread's last window.
    last: bool,
}

/// Takes window `conn_id` off thread `session_id` (the caller took it out
/// of `attached`): its record says one window less.
fn leave(state: &mut State, session_id: &str, conn_id: u64) -> Option<Left> {
    let live = state.sessions.get_mut(session_id)?;
    live.clients.remove(&conn_id)?;
    live.active = Instant::now();
    update(session_id, live, None);
    Some(Left {
        session_id: session_id.into(),
        session: live.session.clone(),
        last: live.clients.is_empty(),
    })
}

/// The log a session starts from: its stored chat, and the subagents and
/// todos it had, as live ones are kept. Empty for a dormant session.
fn stored_log(session: &Session) -> Vec<Event> {
    let mut log: Vec<Event> = (session.history().iter())
        .filter_map(events::convert)
        .collect();
    log.extend(session.agents().iter().map(|agent| {
        events::fit(Event::Agent {
            agent: events::agent(agent),
        })
    }));
    let todos = session.todos();
    if !todos.is_empty() {
        log.push(events::fit(Event::Todos {
            todos: events::todos(&todos),
        }));
    }
    log
}

/// A "don't ask again" scope as the protocol names it; none for those a
/// click never makes.
fn approve_scope(scope: h7_core::gate::RuleScope) -> Option<h7_protocol::ApproveScope> {
    use h7_core::gate::RuleScope;
    match scope {
        RuleScope::Session => Some(h7_protocol::ApproveScope::Session),
        RuleScope::Folder => Some(h7_protocol::ApproveScope::Folder),
        RuleScope::Global => Some(h7_protocol::ApproveScope::Global),
        RuleScope::Config => None,
    }
}

/// What is kept of a session for the next server, with its status as
/// `snapshot` says: nothing before it has a chat, unless messages are
/// queued (kept with no chat id; the next server starts a new chat).
fn kept_of(id: &str, live: &Live, snapshot: &Snapshot) -> Option<Kept> {
    let status = &snapshot.status;
    let chat_id = match &status.session_id {
        Some(chat_id) => chat_id.clone(),
        None if !snapshot.queued.is_empty() => String::new(),
        None => return None,
    };
    // Approvals come back off only for a thread a plugin started so.
    let mode = Some(status.mode.clone()).filter(|m| m != BYPASS || live.plugin_bypass);
    Some(Kept {
        id: Some(id.into()),
        chat_id,
        cwd: status.cwd.clone(),
        model: status.model.clone(),
        mode,
        effort: status.effort.clone(),
        background: live.background.as_ref().map(kept::background),
        title: (live.naming.claude_title.clone()).or_else(|| live.first_user.clone()),
        plugin_bypass: live.plugin_bypass,
        interrupted: matches!(snapshot.phase, Phase::Busy | Phase::Waiting),
        rules: snapshot.rules.clone(),
        aliases: live.aliases.clone(),
        cost_usd: status.cost_usd,
        since_ms: live.sent.since_ms,
        // Shared: no text or image is copied (under the hub's lock).
        queued: snapshot.queued.clone(),
        queue_next: snapshot.queue_next,
    })
}

/// How long a stopping server waits for a first turn's chat id when
/// messages are queued behind it: past it, the queue is kept with no
/// chat (the first turn's chat is not resumed).
const FIRST_CHAT: Duration = Duration::from_secs(3);

/// Waits, up to [`FIRST_CHAT`], until no session has messages queued
/// behind a first turn that has not said its chat id yet. `claude` says
/// it as it starts the turn, so this is a moment at most.
fn first_chats(sessions: &[Session]) {
    let deadline = Instant::now() + FIRST_CHAT;
    let waiting = |session: &Session| {
        let snapshot = session.snapshot();
        snapshot.status.session_id.is_none()
            && snapshot.status.running
            && !snapshot.queued.is_empty()
    };
    while sessions.iter().any(waiting) && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(20));
    }
}

/// The most of a queued message's text a session's record carries, in
/// bytes: the record goes to every client, in one line with every other
/// thread's.
const QUEUED_PREVIEW: usize = 4096;

/// The most text of all its queued messages a session's record carries,
/// in bytes: past it, the rest are listed by a shorter start, or none.
/// With at most [`h7_core::queue::MAX_QUEUED`] items, a thread's queue
/// adds about 20 KiB to a line at most: 16 MiB holds some 800 such.
const QUEUED_BUDGET: usize = 16 * 1024;

/// The most the queues of one line's records take, as JSON (texts, ids,
/// revs and keys), in bytes: past it (some 500 threads with full
/// queues), every queued message is listed with no text, `cut` (a window
/// reads it with `get`), so the line stays within
/// [`h7_protocol::framing::MAX_LINE`].
const QUEUED_LINE_BUDGET: usize = 8 * 1024 * 1024;

/// Lists every queued message of `sessions` with no text, if all their
/// queues take more than [`QUEUED_LINE_BUDGET`] as JSON: records that go
/// to a client in one line. If they still take more (thousands of
/// threads with full queues: each item keeps its id and rev), the queues
/// past the budget are left out of these records, logged: a window on
/// one of those threads still gets its own record whole.
pub fn fit_queues(sessions: &mut [SessionInfo]) {
    let json = |info: &SessionInfo| {
        serde_json::to_string(&info.queued).map_or(usize::MAX, |line| line.len())
    };
    let total: usize = (sessions.iter())
        .filter(|info| !info.queued.is_empty())
        .map(json)
        .fold(0, usize::saturating_add);
    if total <= QUEUED_LINE_BUDGET {
        return;
    }
    for queued in sessions.iter_mut().flat_map(|info| &mut info.queued) {
        if !queued.text.is_empty() {
            queued.text.clear();
            queued.cut = true;
        }
    }
    let mut used = 0usize;
    let mut left_out = 0;
    for info in sessions.iter_mut().filter(|info| !info.queued.is_empty()) {
        used = used.saturating_add(json(info));
        if used > QUEUED_LINE_BUDGET {
            info.queued.clear();
            left_out += 1;
        }
    }
    if left_out > 0 {
        log::write(format!(
            "the queues of {left_out} threads were left out of a thread list: too many to send"
        ));
    }
}

/// A thread's queue as its record lists it (see [`QUEUED_BUDGET`]):
/// those of `waiting` wait for a "send now".
fn queued_records(
    items: &[Arc<h7_core::QueuedItem>],
    waiting: &[String],
) -> Vec<h7_protocol::Queued> {
    let mut left = QUEUED_BUDGET;
    (items.iter())
        .map(|item| {
            let (mut record, size) = queued_record(item, left.min(QUEUED_PREVIEW));
            left -= size;
            record.waits = waiting.contains(&item.id);
            record
        })
        .collect()
}

/// A queued message as a session's record lists it: a text whose JSON
/// takes more than `most` bytes by its start only. With that size.
fn queued_record(item: &h7_core::QueuedItem, most: usize) -> (h7_protocol::Queued, usize) {
    let (mut end, mut size) = (0, 0);
    for (at, c) in item.text.char_indices() {
        let more = json_size(c);
        if size + more > most {
            break;
        }
        size += more;
        end = at + c.len_utf8();
    }
    let record = h7_protocol::Queued {
        id: item.id.clone(),
        rev: item.rev,
        text: item.text[..end].into(),
        images: item.images.len() as u32,
        cut: end < item.text.len(),
        waits: false,
    };
    (record, size)
}

/// The bytes `c` takes in a JSON string: escaped (`\n`, `\u0001`) or as
/// UTF-8.
fn json_size(c: char) -> usize {
    match c {
        '"' | '\\' | '\n' | '\r' | '\t' | '\u{8}' | '\u{c}' => 2,
        c if (c as u32) < 0x20 => 6,
        c => c.len_utf8(),
    }
}

/// `message` (session records) as a protocol-6 client reads it, as a
/// line: none if it is the same as for the others (no record has a
/// queue).
fn legacy_line(message: &ServerMessage) -> Option<Arc<str>> {
    let differs = |info: &SessionInfo| !info.queued.is_empty();
    let old = match message {
        ServerMessage::SessionsChanged {
            sessions,
            removed,
            full,
        } if sessions.iter().any(differs) => ServerMessage::SessionsChanged {
            sessions: sessions.iter().cloned().map(conn::legacy_record).collect(),
            removed: removed.clone(),
            full: *full,
        },
        ServerMessage::Event {
            session_id,
            seq,
            event: Event::SessionUpdated { session },
        } if differs(session) => ServerMessage::Event {
            session_id: session_id.clone(),
            seq: *seq,
            event: Event::SessionUpdated {
                session: conn::legacy_record(session.clone()),
            },
        },
        _ => return None,
    };
    Some(conn::line(&old))
}

/// Drops idle sessions now and then, until the hub is gone.
fn sweep(hub: Weak<Hub>, timeout: Duration) {
    let every = (timeout / 4).clamp(Duration::from_millis(10), Duration::from_secs(60));
    loop {
        thread::sleep(every);
        match hub.upgrade() {
            Some(hub) => hub.sleep_idle(timeout),
            None => return,
        }
    }
}

/// The session's record now, from what the hub knows (it reads nothing):
/// its `rev` raised and sent to its clients (all but `except`) as
/// `session_updated` if anything changed.
fn update(session_id: &str, live: &mut Live, except: Option<u64>) -> SessionInfo {
    live.shown = live.snapshot.version;
    let status = live.snapshot.status.clone();
    let waiting = live.snapshot.waiting();
    let changed =
        live.sent.rev == 0 || live.sent.busy != status.busy || live.sent.waiting != waiting;
    let since_ms = match (changed, live.sent.since_ms) {
        // A thread held again: idle since it last did something.
        (true, Some(kept)) if live.sent.rev == 0 && !status.busy && !waiting => Some(kept),
        (true, _) => Some(now_ms()),
        (false, kept) => kept,
    };
    let now = SessionInfo {
        session_id: session_id.into(),
        rev: live.sent.rev,
        chat_id: status.session_id,
        aliases: live.aliases.clone(),
        title: (live.naming.name.clone())
            .or_else(|| live.naming.claude_title.clone())
            .or_else(|| live.first_user.clone())
            .unwrap_or_default(),
        name: live.naming.name.clone(),
        pinned: live.naming.pinned,
        cwd: status.cwd.to_string_lossy().into_owned(),
        model: status.model,
        mode: status.mode,
        effort: status.effort,
        busy: status.busy,
        waiting,
        since_ms,
        action: live.action.clone(),
        asks: (live.asks.first()).map(|(_, what)| what.clone()),
        // Windows only: a qa or debug client watching is nobody looking.
        attached_clients: live.clients.values().filter(|c| c.is_window()).count() as u32,
        background: live.background.clone(),
        dormant: live.snapshot.asleep(),
        queued: queued_records(&live.snapshot.queued, &live.snapshot.queue_waiting),
    };
    if now == live.sent {
        return now;
    }
    live.sent = SessionInfo {
        rev: live.sent.rev + 1,
        ..now
    };
    // Every client hears of it, soon and with what else changes meanwhile.
    live.announce = true;
    live.news.wake();
    // It takes no seq of its own: the transcript's events stay numbered
    // one after another, and `rev` orders records.
    let to: Vec<&Conn> = (live.clients.iter())
        .filter(|(id, _)| Some(**id) != except)
        .map(|(_, conn)| conn)
        .collect();
    if !to.is_empty() {
        let message = ServerMessage::Event {
            session_id: session_id.into(),
            seq: live.seq,
            event: Event::SessionUpdated {
                session: live.sent.clone(),
            },
        };
        let line = conn::line(&message);
        let legacy = legacy_line(&message);
        for conn in to {
            let line = match &legacy {
                Some(old) if conn.legacy() => old,
                _ => &line,
            };
            conn.send_line(Arc::clone(line));
        }
    }
    live.sent.clone()
}

/// Unix time in milliseconds.
pub(crate) fn now_ms() -> u64 {
    h7_core::testkit::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// The name, pin and Claude's title of chat `chat_id`, if it has one.
fn naming(core: &Core, chat_id: Option<String>) -> Naming {
    let Some(id) = chat_id else {
        return Naming::default();
    };
    let extra = core.chat_extras().remove(&id).unwrap_or_default();
    Naming {
        claude_title: core.claude_title(&id),
        name: extra.name,
        pinned: extra.pinned,
        chat_id: Some(id),
    }
}

fn ui_message(session_id: &str, ui: &Ui) -> ServerMessage {
    ServerMessage::Ui {
        ui_id: ui.ui_id.clone(),
        session_id: Some(session_id.into()),
        piece: ui.piece.clone(),
    }
}

/// Keeps a status segment, panel or label (an empty one removes it). True
/// for those pieces, which last; false for one-off pieces.
fn remember(kept: &mut BTreeMap<(&'static str, String), Ui>, ui: &Ui) -> bool {
    let (slot, empty) = match &ui.piece {
        UiPiece::Status {
            key,
            text,
            spans,
            slot,
            ..
        } => (
            match slot {
                Some(Slot::Top) => ("top", key.clone()),
                _ => ("status", key.clone()),
            },
            text.is_empty() && spans.as_ref().is_none_or(|s| s.is_empty()),
        ),
        UiPiece::Panel { key, lines, .. } => (("panel", key.clone()), lines.is_empty()),
        UiPiece::Label { target, text, .. } => (("label", target.clone()), text.is_empty()),
        _ => return false,
    };
    if empty {
        kept.remove(&slot);
    } else {
        kept.insert(slot, ui.clone());
    }
    true
}

/// A status segment, panel or label with nothing in it: it removes the one
/// with its key.
fn emptied(piece: UiPiece) -> Option<UiPiece> {
    Some(match piece {
        UiPiece::Status { key, slot, .. } => UiPiece::Status {
            key,
            text: String::new(),
            style: None,
            spans: None,
            slot,
        },
        UiPiece::Panel { key, title, .. } => UiPiece::Panel {
            key,
            title,
            lines: Vec::new(),
        },
        UiPiece::Label { target, .. } => UiPiece::Label {
            target,
            text: String::new(),
            style: None,
        },
        _ => return None,
    })
}

/// An approval or question with this request id.
fn asks(event: &Event, id: &str) -> bool {
    matches!(event, Event::ApprovalNeeded { request_id, .. } | Event::Question { request_id, .. } if request_id == id)
}

/// The first user message's text, for a title.
fn first_user(event: &Event) -> Option<String> {
    match event {
        Event::User { text } => Some(h7_core::one_line(text)),
        _ => None,
    }
}

/// Events that change nothing in a session's record.
fn streams(event: &Event) -> bool {
    matches!(
        event,
        Event::TextDelta { .. }
            | Event::ThinkingDelta { .. }
            | Event::ToolOutput { .. }
            | Event::Text { .. }
            | Event::Thinking { .. }
            | Event::Usage { .. }
            | Event::ToolResult { .. }
    )
}

fn is_delta(event: &Event) -> bool {
    matches!(event, Event::TextDelta { .. } | Event::ThinkingDelta { .. })
}

/// Drops the streamed deltas from the log once `by` finishes their block.
/// A turn that ends, or a `claude` that exits, in the middle of a text
/// block (an interrupt) leaves no `text` event to replace them: that text
/// stays, joined into one, where it began, so a window that attaches later
/// sees it too.
fn settle_deltas(log: &mut Vec<Arc<Event>>, by: &Event) {
    let cut_short = matches!(by, Event::TurnEnded { .. } | Event::Ended { .. });
    let mut partial: Option<(usize, String)> = None;
    if cut_short {
        let mut kept = 0;
        for event in log.iter() {
            match &**event {
                Event::TextDelta { text } => {
                    partial
                        .get_or_insert_with(|| (kept, String::new()))
                        .1
                        .push_str(text);
                }
                Event::ThinkingDelta { .. } => {}
                _ => kept += 1,
            }
        }
    }
    log.retain(|e| !is_delta(e));
    if let Some((at, text)) = partial.filter(|(_, text)| !text.is_empty()) {
        log.insert(at, Arc::new(Event::Text { text }));
    }
}

/// Events after which the streamed deltas before them are no longer needed.
fn finishes_block(event: &Event) -> bool {
    matches!(
        event,
        Event::Text { .. }
            | Event::Thinking { .. }
            | Event::ToolCall { .. }
            | Event::TurnEnded { .. }
            | Event::Ended { .. }
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Run by [`Hub::save`] before each write of threads.json: a test
    /// that sets it holds a write midway.
    static BEFORE_WRITE: Mutex<Option<Box<dyn FnMut() + Send>>> = Mutex::new(None);

    /// Held by each test that sets [`BEFORE_WRITE`], so one test's hook
    /// is not run by another's write.
    static HOOKED: Mutex<()> = Mutex::new(());

    pub(super) fn before_write() {
        let hook = BEFORE_WRITE.lock().unwrap().take();
        if let Some(mut hook) = hook {
            hook();
        }
    }

    fn texts(log: &[Arc<Event>]) -> Vec<Event> {
        log.iter().map(|e| (**e).clone()).collect()
    }

    #[test]
    fn a_reply_cut_short_stays_in_the_log_as_text() {
        let delta = |t: &str| Arc::new(Event::TextDelta { text: t.into() });
        let ended = Event::Ended {
            reason: "claude exited".into(),
        };
        let notice = Arc::new(Event::Notice {
            text: "n".into(),
            level: h7_protocol::Level::Info,
        });
        let mut log = vec![
            Arc::clone(&notice),
            Arc::new(Event::ThinkingDelta { text: "hm".into() }),
            delta("hal"),
            delta("f a reply"),
        ];
        settle_deltas(&mut log, &ended);
        assert_eq!(
            texts(&log),
            [
                (*notice).clone(),
                Event::Text {
                    text: "half a reply".into()
                }
            ]
        );
        // A finished block says it all: its deltas just go.
        let mut log = vec![delta("whole"), Arc::clone(&notice)];
        settle_deltas(
            &mut log,
            &Event::Text {
                text: "whole".into(),
            },
        );
        assert_eq!(texts(&log), [(*notice).clone()]);
    }

    #[test]
    fn an_idle_timeout_override_is_never_under_the_floor() {
        assert_eq!(idle_timeout_from(None), IDLE_TIMEOUT);
        assert_eq!(idle_timeout_from(Some("0".into())), MIN_OVERRIDE);
        assert_eq!(idle_timeout_from(Some("x".into())), IDLE_TIMEOUT);
        assert_eq!(
            idle_timeout_from(Some("300".into())),
            Duration::from_millis(300)
        );
    }

    // Nothing bounded a queue's record: some 4,096 full previews across
    // the threads went over the line limit, and updates were dropped.
    #[test]
    fn a_full_queue_of_long_messages_stays_small_in_the_record() {
        let mut queue = h7_core::queue::Queue::default();
        for _ in 0..h7_core::queue::MAX_QUEUED {
            queue.push(&"é".repeat(10_000), &[]);
        }
        let records = queued_records(&queue.items(), &[]);
        assert_eq!(records.len(), h7_core::queue::MAX_QUEUED);
        assert!(records.iter().all(|r| r.cut));
        assert_eq!(records[0].text.len(), QUEUED_PREVIEW);
        let text: usize = records.iter().map(|r| r.text.len()).sum();
        assert!(text <= QUEUED_BUDGET, "{text}");
        let line = serde_json::to_string(&records).map_or(usize::MAX, |l| l.len());
        assert!(line < 24 * 1024, "{line}");
    }

    // The budget counted a text's bytes, not its JSON: control
    // characters take six bytes each there.
    #[test]
    fn the_budget_counts_the_json_a_text_takes() {
        let mut queue = h7_core::queue::Queue::default();
        for _ in 0..h7_core::queue::MAX_QUEUED {
            queue.push(&"\u{1}\"".repeat(4096), &[]);
        }
        let records = queued_records(&queue.items(), &[]);
        let line = serde_json::to_string(&records).map_or(usize::MAX, |l| l.len());
        assert!(line < 24 * 1024, "{line}");
        let (one, size) = queued_record(&queue.items()[0], 7);
        assert_eq!((one.text.as_str(), size), ("\u{1}", 6));
        assert!(one.cut);
    }

    // The budget held per thread: some 800 threads with full queues made
    // a list over 16 MiB, which no client got.
    #[test]
    fn records_of_many_full_queues_fit_in_a_line() {
        let mut queue = h7_core::queue::Queue::default();
        for _ in 0..h7_core::queue::MAX_QUEUED {
            queue.push(&"x".repeat(10_000), &[]);
        }
        let queued = queued_records(&queue.items(), &[]);
        let mut sessions = vec![
            SessionInfo {
                queued,
                ..SessionInfo::default()
            };
            1000
        ];
        fit_queues(&mut sessions);
        let line = serde_json::to_string(&sessions).map_or(usize::MAX, |l| l.len());
        assert!(line < h7_protocol::framing::MAX_LINE, "{line}");
        assert!((sessions[0].queued.iter()).all(|q| q.cut && q.text.is_empty()));
        // A few full queues are listed as they are.
        let mut few = sessions[..1].to_vec();
        few[0].queued = queued_records(&queue.items(), &[]);
        let before = few.clone();
        fit_queues(&mut few);
        assert_eq!(few, before);
    }

    // The line budget counted queued texts only: many threads of short
    // messages, their texts under it, took more than it with their ids,
    // revs and keys.
    #[test]
    fn the_line_budget_counts_the_whole_json_of_the_queues() {
        let mut queue = h7_core::queue::Queue::default();
        for _ in 0..h7_core::queue::MAX_QUEUED {
            queue.push(&"x".repeat(60), &[]);
        }
        let queued = queued_records(&queue.items(), &[]);
        let json = serde_json::to_string(&queued).map_or(usize::MAX, |l| l.len());
        let text: usize = queued.iter().map(|q| q.text.len()).sum();
        // Just past the budget as JSON, well under it as text.
        let threads = QUEUED_LINE_BUDGET / json + 1;
        assert!(
            threads * text < QUEUED_LINE_BUDGET * 3 / 4,
            "{threads} {text}"
        );
        let mut sessions = vec![
            SessionInfo {
                queued: queued.clone(),
                ..SessionInfo::default()
            };
            threads
        ];
        fit_queues(&mut sessions);
        assert!((sessions.iter().flat_map(|s| &s.queued)).all(|q| q.cut && q.text.is_empty()));
        // One thread fewer is at the budget: listed as it is.
        let mut under = vec![
            SessionInfo {
                queued,
                ..SessionInfo::default()
            };
            threads - 1
        ];
        let before = under.clone();
        fit_queues(&mut under);
        assert_eq!(under, before);
    }

    // Cut to no text, each queued message still took its id and rev:
    // thousands of full queues made a line too long to send.
    #[test]
    fn records_of_thousands_of_full_queues_still_fit_in_a_line() {
        let mut queue = h7_core::queue::Queue::default();
        for _ in 0..h7_core::queue::MAX_QUEUED {
            queue.push("x", &[]);
        }
        let mut cut = queued_records(&queue.items(), &[]);
        for queued in &mut cut {
            queued.text.clear();
            queued.cut = true;
        }
        let json = serde_json::to_string(&cut).map_or(usize::MAX, |l| l.len());
        let threads = QUEUED_LINE_BUDGET / json * 2;
        let mut sessions = vec![
            SessionInfo {
                queued: queued_records(&queue.items(), &[]),
                ..SessionInfo::default()
            };
            threads
        ];
        fit_queues(&mut sessions);
        let total: usize = (sessions.iter())
            .map(|s| serde_json::to_string(&s.queued).map_or(usize::MAX, |l| l.len()))
            .sum();
        assert!(total <= QUEUED_LINE_BUDGET + 2 * threads, "{total}");
        // The first ones are listed, cut; the rest have none.
        assert_eq!(sessions[0].queued.len(), h7_core::queue::MAX_QUEUED);
        assert!(sessions[threads - 1].queued.is_empty());
    }

    // A plugin's session added while the server stopped (after every
    // queue was held) could still send its queue after the stop.
    #[test]
    fn a_session_added_after_the_queues_are_held_is_held() {
        let home = tempfile::tempdir().unwrap();
        let h7 = home.path().join("h7");
        std::fs::create_dir_all(&h7).unwrap();
        let core = Core::new(h7.clone(), home.path().join("claude")).unwrap();
        let held = kept::Held {
            epoch: 0,
            threads: Vec::new(),
        };
        let hub = Hub::new(core, &held, h7_lua::StoreBook::new(&h7));
        hub.hold_queues();
        let session = (hub.core)
            .open(h7_core::Open::New(home.path().to_path_buf()))
            .unwrap();
        hub.add(session.clone());
        let refused = session.withdraw_queued("q1", 1).unwrap_err();
        assert!(
            matches!(refused, h7_core::queue::QueueError::Held),
            "{refused}"
        );
        session.close();
    }

    // Two moves, the second back to the order kept: the second found the
    // queue unchanged from what the hub last kept while the first's write
    // (of the other order) was still under way, and was answered with no
    // write of its own. A crash then brought back the first's order.
    #[test]
    fn a_move_back_during_a_write_is_kept_after_it() {
        let _hooked = HOOKED.lock().unwrap_or_else(|p| p.into_inner());
        let home = tempfile::tempdir().unwrap();
        let h7 = home.path().join("h7");
        std::fs::create_dir_all(&h7).unwrap();
        let core = Core::new(h7.clone(), home.path().join("claude")).unwrap();
        let held = kept::Held {
            epoch: 0,
            threads: Vec::new(),
        };
        let hub = Hub::new(core, &held, h7_lua::StoreBook::new(&h7));
        hub.memory().serving = true;
        let session = (hub.core)
            .open(h7_core::Open::New(home.path().to_path_buf()))
            .unwrap();
        let item = |id: &str| h7_core::QueuedItem {
            id: id.into(),
            rev: 1,
            text: id.into(),
            images: Vec::new(),
        };
        session.set_queue(vec![item("q1"), item("q2")], 3);
        let id = hub.add(session.clone());
        assert!(hub.save());
        let (reached, at_write) = std::sync::mpsc::channel();
        let (go, wait) = std::sync::mpsc::channel::<()>();
        *BEFORE_WRITE.lock().unwrap() = Some(Box::new(move || {
            let _ = reached.send(());
            let _ = wait.recv();
        }));
        std::thread::scope(|scope| {
            scope.spawn(|| {
                session.move_queued("q2", 1, 0).unwrap();
                hub.keep_queue(&id, &session.snapshot(), 2);
            });
            at_write.recv().unwrap();
            let back = scope.spawn(|| {
                session.move_queued("q2", 1, 1).unwrap();
                hub.keep_queue(&id, &session.snapshot(), 2);
            });
            std::thread::sleep(Duration::from_millis(100));
            drop(go);
            back.join().unwrap();
        });
        let kept = kept::read(&h7).unwrap();
        let ids: Vec<&str> = (kept.threads.iter())
            .flat_map(|thread| &thread.queued)
            .map(|item| item.id.as_str())
            .collect();
        assert_eq!(ids, ["q1", "q2"]);
        session.close();
    }

    // Every event a thread reads into its record checks its queue: one
    // unchanged must not wait while another thread's change is written.
    #[test]
    fn an_unchanged_queue_does_not_wait_for_a_write() {
        let _hooked = HOOKED.lock().unwrap_or_else(|p| p.into_inner());
        let home = tempfile::tempdir().unwrap();
        let h7 = home.path().join("h7");
        std::fs::create_dir_all(&h7).unwrap();
        let core = Core::new(h7.clone(), home.path().join("claude")).unwrap();
        let held = kept::Held {
            epoch: 0,
            threads: Vec::new(),
        };
        let hub = Hub::new(core, &held, h7_lua::StoreBook::new(&h7));
        hub.memory().serving = true;
        let open = || {
            (hub.core)
                .open(h7_core::Open::New(home.path().to_path_buf()))
                .unwrap()
        };
        let (quiet, busy) = (open(), open());
        let quiet_id = hub.add(quiet.clone());
        hub.add(busy.clone());
        assert!(hub.save());
        let item = h7_core::QueuedItem {
            id: "q1".into(),
            rev: 1,
            text: "q1".into(),
            images: Vec::new(),
        };
        busy.set_queue(vec![item], 2);
        let (reached, at_write) = std::sync::mpsc::channel();
        let (go, wait) = std::sync::mpsc::channel::<()>();
        *BEFORE_WRITE.lock().unwrap() = Some(Box::new(move || {
            let _ = reached.send(());
            let _ = wait.recv();
        }));
        let (done, checked) = std::sync::mpsc::channel();
        std::thread::scope(|scope| {
            let write = scope.spawn(|| hub.save());
            at_write.recv().unwrap();
            scope.spawn(|| {
                hub.keep_queue(&quiet_id, &quiet.snapshot(), 1);
                let _ = done.send(());
            });
            let waited = checked.recv_timeout(Duration::from_secs(5));
            drop(go);
            assert!(waited.is_ok(), "the check waited for the write");
            assert!(write.join().unwrap());
        });
        quiet.close();
        busy.close();
    }
}
