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

use h7_core::swap::Fence;
use h7_core::{Change, Core, NewThread, Phase, Session, Snapshot, Update};
use h7_lua::{ClientView, StoreBook, Ui, UiPiece};
use h7_protocol::{
    BackendEntry, Background, Chat, ErrorCode, Event, ServerMessage, SessionInfo, Slot,
};

use crate::conn::{self, Attach, ClientInfo, Conn};
use crate::events::{self, Blocks, Status};
use crate::kept::{self, Kept};
use crate::limits::{Heard, Limits};
use crate::log;
use crate::plugins::{Plugins, RuntimeKey, Shown, TurnFacts, client_view};

mod swapping;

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

/// The backends whose threads name permission modes as Claude Code does:
/// Claude Code itself, and Codex, whose driver maps those names onto its
/// approval policy and sandbox.
const CLAUDE_MODES: [&str; 2] = ["claude", "codex"];

/// The permission modes a thread switched to another backend may keep:
/// ones both Claude Code and Codex know. Approvals off is never carried.
const PORTABLE_MODES: [&str; 3] = ["default", "acceptEdits", "plan"];

/// The permission mode a thread on backend `to` switched from a thread on
/// backend `from` in `mode` starts in, if any: `mode` itself when both
/// backends name modes as Claude Code does and it is a portable one.
/// Otherwise none, and the new thread starts in its backend's default: an
/// ACP agent names its own modes (opencode's `build`, say), so a Claude
/// mode would be refused by it, and its mode by Claude Code.
fn carried_mode<'a>(from: &str, to: &str, mode: &'a str) -> Option<&'a str> {
    let claude_like = |id: &str| CLAUDE_MODES.contains(&id);
    (claude_like(from) && claude_like(to) && PORTABLE_MODES.contains(&mode)).then_some(mode)
}

/// How long changes to sessions gather before every client hears of them
/// in one `sessions_changed`.
pub const COALESCE: Duration = Duration::from_millis(50);

/// How long a save waits for the transcripts to have what their threads
/// said: past it they are saved as they are.
const CATCH_UP: Duration = Duration::from_secs(1);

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
    /// Whether `claude` can fork at a message, once asked.
    forks_at: OnceLock<bool>,
    /// What the agents said of their plans' usage limits.
    pub limits: Arc<Limits>,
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
    unopened: Vec<Kept>,
    /// Closed threads of backends whose chats only H7 keeps (see
    /// [`kept::CLOSED`]), newest last.
    closed: Vec<Kept>,
    /// `closed` changed since it was last written.
    closed_changed: bool,
    /// The last save could not write `closed`.
    closed_failed: bool,
    /// Threads are written: the last server's are all held again, and
    /// this one does not stop.
    serving: bool,
}

impl Memory {
    /// Adds `thread` to the closed ones, in place of an earlier record of
    /// it: the next save writes them.
    fn keep_closed(&mut self, mut thread: Kept) {
        thread.interrupted = false;
        thread.background = None;
        thread.plugin_bypass = false;
        self.closed.retain(|t| !t.same_thread(&thread));
        self.closed.push(thread);
        let over = self.closed.len().saturating_sub(kept::MAX_CLOSED);
        self.closed.drain(..over);
        self.closed_changed = true;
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
    /// How many ends of a turn are in the log: behind the session's own
    /// count ([`Snapshot::turns`]) while the log lacks one.
    turns: u64,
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
    /// Ids the chat had before, if Claude gave it a new one on resume, and
    /// every other chat of a thread that changed agent.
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
            unopened: Vec::new(),
            closed: held.closed.clone(),
            closed_changed: false,
            closed_failed: false,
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
                forks_at: OnceLock::new(),
                limits: Arc::default(),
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
            session,
            turns: snapshot.turns,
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
        state.sessions.insert(id.clone(), live);
        drop(state);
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
    /// gone is not held again (one that cannot be reached now is). One
    /// whose transcript only H7 has is a closed thread then.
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
        let mut extras = self.core.chat_extras();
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
        for kept in threads {
            let mut thread = kept.clone();
            if kept::folder_gone(&thread.cwd) {
                log::write(format!(
                    "chat {}: its folder {} is gone, not held again",
                    thread.chat_id,
                    thread.cwd.display()
                ));
                // Claude has its own chats; of any other thread only H7 has
                // what was said. It stays listed, as a closed one.
                if thread.swap.is_some() || thread.transcript_file.is_some() {
                    // Its transcript is read again when it is opened.
                    thread.recovery_error = None;
                    self.memory().keep_closed(thread);
                }
                continue;
            }
            // Unknown when its backend is not configured: reopening it then
            // fails and keeps it as it was.
            let (backend, ..) = thread.runs_on();
            let caps = self.core.backend_caps(backend);
            if caps.as_ref().is_some_and(|caps| !caps.resume) {
                log::write(format!(
                    "chat {}: {} cannot resume a chat, not held again",
                    thread.chat_id, backend
                ));
                continue;
            }
            // `stored` lists Claude's own chats: only a Claude thread can be
            // found gone there, whatever another backend's caps say. One that
            // changed agent goes on without it: H7 has the conversation.
            if self.mend(&mut thread, stored.as_ref(), &extras) {
                extras = self.core.chat_extras();
            }
            if thread.swap.is_none()
                && thread.backend == h7_core::backends::DEFAULT
                && stored
                    .as_ref()
                    .is_some_and(|ids| !ids.contains(&thread.chat_id))
            {
                log::write(format!(
                    "chat {}: Claude no longer has it, not held again",
                    thread.chat_id
                ));
                continue;
            }
            let extra = extras.get(&thread.chat_id).cloned().unwrap_or_default();
            let naming = Naming {
                chat_id: Some(thread.chat_id.clone()),
                name: extra.name,
                pinned: extra.pinned,
                claude_title: thread.title.clone(),
            };
            match self.reopen_one(&thread, naming) {
                Ok(id) => log::write(format!("session {id}: chat {} held again", thread.chat_id)),
                Err(e) => {
                    self.memory().unopened.push(kept);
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
        if let Some(error) = &thread.recovery_error {
            return Err(std::io::Error::other(error.clone()));
        }
        // Dormant: its chat is read, and its driver started, once used.
        let (session, mut transcript) = self.restore(thread)?;
        let (_, model, effort) = thread.runs_on();
        session.set_rules(thread.rules.clone());
        session.set_cost(thread.cost_usd);
        if let Some(model) = model {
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
        if let Some(effort) = effort {
            session.set_effort(effort)?;
        }
        // A file from before it was kept: when the chat last changed.
        let since_ms = (thread.since_ms).or_else(|| {
            let (chat, _) = self.core.chat(&thread.chat_id)?;
            let at = chat.modified.duration_since(std::time::UNIX_EPOCH).ok()?;
            Some(at.as_millis() as u64)
        });
        let restored_status = session.status();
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
            if live.session.owns_transcript() {
                // Replaying history must not restore an old busy flag or a
                // permission mode that was reset during restart.
                transcript.push(Arc::new(Event::Status {
                    model: restored_status.model,
                    mode: restored_status.mode,
                    effort: restored_status.effort,
                    busy: false,
                }));
                live.first_user = transcript.iter().find_map(|e| first_user(e));
                live.seq = transcript.len() as u64;
                live.log = Log::Read(transcript);
            }
        }
        // Something of it could not be kept.
        if let Some(text) = thread.notice.clone() {
            let level = h7_protocol::Level::Warn;
            self.publish(&id, vec![Event::Notice { text, level }]);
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
    /// kept too. The news thread calls it after each change (see [`tell`]),
    /// [`Hub::shutdown`] once more, and [`Hub::follow_chat`] when a thread
    /// that changed agent has a new chat, before its name moves there.
    ///
    /// `caught_up` has the snapshots to take instead for the threads whose
    /// transcript H7 keeps (see [`Hub::caught_up`]).
    ///
    /// What the list was taken from: the news sent next tells only that
    /// much (see [`Hub::tell`]). A session added or removed after the
    /// list was read waits for the next round, so a window never hears
    /// of a change a crash right after would undo. None while not serving.
    fn save(&self, caught_up: &BTreeMap<String, Snapshot>) -> Option<Saved> {
        let mut memory = self.memory();
        if !memory.serving {
            return None;
        }
        let sessions: Vec<(String, Session)> = (self.state().sessions.iter())
            .map(|(id, live)| (id.clone(), live.session.clone()))
            .collect();
        let now: BTreeMap<String, Snapshot> = (sessions.into_iter())
            .map(|(id, session)| (id, session.snapshot()))
            .collect();
        let (mut threads, saved) = {
            let state = self.state();
            let threads: Vec<Kept> = (state.sessions.iter())
                .filter_map(|(id, live)| {
                    let snapshot = (caught_up.get(id))
                        .or_else(|| {
                            (now.get(id)).filter(|now| now.version >= live.snapshot.version)
                        })
                        .unwrap_or(&live.snapshot);
                    kept_of(id, live, snapshot)
                })
                .collect();
            let saved = Saved {
                sessions: state.sessions.keys().cloned().collect(),
                removed: state.removed.len(),
            };
            (threads, saved)
        };
        threads.extend(memory.unopened.iter().cloned());
        if threads == memory.written && !memory.closed_changed {
            return Some(saved);
        }
        match kept::write_with_closed(self.core.h7_home(), self.epoch, &threads, &memory.closed) {
            Ok(closed) => {
                memory.written = threads;
                // The closed list alone may fail: it is written again with
                // the next save. Said once, as each save comes here then.
                memory.closed_changed = closed.is_err();
                let failed = std::mem::replace(&mut memory.closed_failed, closed.is_err());
                match closed {
                    Ok(closed) => memory.closed = closed,
                    Err(e) if !failed => {
                        log::write(format!("cannot keep the closed threads: {e}"));
                    }
                    Err(_) => {}
                }
            }
            Err(e) => log::write(format!("cannot keep the threads: {e}")),
        }
        Some(saved)
    }

    /// A snapshot of each thread whose transcript H7 keeps, once its log has
    /// all that the snapshot tells of: kept together, a record never says
    /// that a turn ended without the turn's last words. A log that is ahead
    /// of its snapshot does no harm. Missing are the threads whose events
    /// were not all taken in within [`CATCH_UP`].
    ///
    /// Never call it with a lock of the hub held, nor on the thread of
    /// [`Hub::forward`].
    fn caught_up(&self) -> BTreeMap<String, Snapshot> {
        let owned: Vec<(String, Session)> = (self.state().sessions.iter())
            .filter(|(_, live)| live.session.owns_transcript())
            .map(|(id, live)| (id.clone(), live.session.clone()))
            .collect();
        let fenced: Vec<_> = (owned.into_iter())
            .map(|(id, session)| (id, session.fenced_snapshot()))
            .collect();
        let deadline = Instant::now() + CATCH_UP;
        (fenced.into_iter())
            .filter(|(_, (_, fence))| passed(fence.as_ref(), deadline))
            .map(|(id, (snapshot, _))| (id, snapshot))
            .collect()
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
        // A closed thread of a backend whose chats only H7 keeps reopens on
        // that backend; any other id is Claude's.
        if let Some(thread) = self.closed_thread(chat_id) {
            return self.reopen_closed(thread);
        }
        let session = self.core.open(h7_core::Open::Chat(chat_id.into()))?;
        if let Some(warning) = self.core.backend_config_warning() {
            log::write(warning);
        }
        Ok(self.add(session))
    }

    /// The closed thread kept for chat `chat_id` (or a chat that had that
    /// id), if any.
    fn closed_thread(&self, chat_id: &str) -> Option<Kept> {
        let memory = self.memory();
        (memory.closed.iter().rev())
            .find(|t| t.chat_id == chat_id || t.aliases.iter().any(|a| a == chat_id))
            .cloned()
    }

    /// Reopens closed thread `thread` as a new thread on its backend, with
    /// its transcript: it leaves the closed list once it is held.
    fn reopen_closed(self: &Arc<Self>, mut thread: Kept) -> std::io::Result<String> {
        if thread.transcript.is_empty()
            && let Some(name) = &thread.transcript_file
        {
            // The backend keeps the chat itself: one whose snapshot is gone
            // (an older server's save removes snapshots it does not know)
            // still reopens, without H7's copy of what was said. One that
            // is there and cannot be read now stays closed: held without
            // it, the next save would remove it.
            match kept::load_transcript(self.core.h7_home(), name) {
                Ok(events) => thread.transcript = events,
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                    let why = format!("cannot read the thread's transcript {name}: {e}");
                    log::write(format!("closed chat {}: {why}", thread.chat_id));
                    return Err(std::io::Error::new(e.kind(), why));
                }
                Err(e) => {
                    log::write(format!(
                        "closed {} chat {}: cannot read its transcript {name}: {e}: reopened without it",
                        thread.backend, thread.chat_id
                    ));
                    if thread.swap.is_some() {
                        thread.transcript_lost();
                        thread.notice = Some(kept::LOST.into());
                    }
                }
            }
        }
        let mut extras = self.core.chat_extras();
        if thread.swap.is_some() {
            // Claude removes old chats, and this one may be weeks old.
            let stored = self.core.chat_ids().ok();
            if self.mend(&mut thread, stored.as_ref(), &extras) {
                extras = self.core.chat_extras();
            }
        }
        let extra = extras.get(&thread.chat_id).cloned().unwrap_or_default();
        let naming = Naming {
            chat_id: Some(thread.chat_id.clone()),
            name: extra.name,
            pinned: extra.pinned,
            claude_title: thread.title.clone(),
        };
        // A new id: windows that had the old one were told it ended.
        thread.id = None;
        let (backend, chat_id) = (thread.backend.clone(), thread.chat_id.clone());
        let id = self.reopen_one(&thread, naming)?;
        {
            let mut memory = self.memory();
            memory.closed.retain(|t| !t.same_thread(&thread));
            memory.closed_changed = true;
        }
        self.news.wake();
        log::write(format!(
            "session {id}: closed {backend} chat {chat_id} reopened"
        ));
        Ok(id)
    }

    /// The closed threads kept for the next `chats.list` (see
    /// [`kept::CLOSED`]), as chats with H7's extras: those of `scope`'s
    /// folder only for [`Scope::Here`]. None that a thread holds again, under
    /// the same chat or one it had before.
    pub fn closed_chats(
        &self,
        scope: &h7_core::Scope,
    ) -> Vec<(h7_core::ChatSummary, h7_core::ChatExtras)> {
        let closed = self.memory().closed.clone();
        if closed.is_empty() {
            return Vec::new();
        }
        let held: BTreeSet<String> = (self.state().sessions.values())
            .flat_map(|live| live.naming.chat_id.iter().chain(&live.aliases).cloned())
            .collect();
        let (dir, only_here) = match scope {
            h7_core::Scope::Here(dir) => (dir, true),
            h7_core::Scope::All(dir) => (dir, false),
        };
        let extras = self.core.chat_extras();
        let home = self.core.h7_home();
        (closed.into_iter().rev())
            .filter(|t| !held.contains(&t.chat_id))
            .filter_map(|t| {
                let here = t.cwd == *dir;
                if only_here && !here {
                    return None;
                }
                let extra = swapping::extras_of(&t, &extras);
                let modified =
                    std::time::UNIX_EPOCH + Duration::from_millis(t.since_ms.unwrap_or_default());
                let title = (extra.name.clone())
                    .or(t.title.clone())
                    .unwrap_or_else(|| t.chat_id.clone());
                let summary = h7_core::ChatSummary {
                    path: t
                        .transcript_file
                        .as_ref()
                        .map(|f| home.join(f))
                        .unwrap_or_default(),
                    id: t.chat_id,
                    title: h7_core::one_line(&title),
                    cwd: Some(t.cwd),
                    modified,
                    here,
                };
                Some((summary, extra))
            })
            .collect()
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
        if !parent.caps().fork {
            return Err(ForkError::Failed(format!(
                "{} threads cannot be forked yet",
                parent.backend_id()
            )));
        }
        let snapshot = parent.snapshot();
        // Its agent's chat has only a part of the conversation.
        if snapshot.swap.is_some() {
            return Err(ForkError::Failed(
                "a thread that changed agent cannot be forked".into(),
            ));
        }
        let status = snapshot.status;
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
                if *had {
                    return true;
                }
                // Also the first chat of a new agent, which is not the
                // thread's own until a turn in it succeeds.
                let now = session.snapshot();
                let started = (now.swap.and_then(|s| s.pending)).and_then(|p| p.started);
                [now.status.session_id, started]
                    .iter()
                    .any(|id| id.as_deref() == Some(chat_id))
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
        let Some(session) = self.session(session_id) else {
            return false;
        };
        let owned = session.owns_transcript();
        let (now, fence) = match owned {
            true => session.fenced_snapshot(),
            false => (session.snapshot(), None),
        };
        // Its transcript is written as it is now: with all that was said.
        let caught_up = passed(fence.as_ref(), Instant::now() + CATCH_UP);
        // A chat only H7 keeps stays listed, and can be reopened, once
        // closed: its record and transcript move to the closed list in the
        // same step that drops it from the held threads, so no save can
        // write the one without the other (and remove its snapshot). The
        // memory lock comes first, as in `save`.
        let mut memory = owned.then(|| self.memory());
        drop(session);
        let mut state = self.state();
        let Some(live) = state.sessions.get_mut(session_id) else {
            return false;
        };
        let kept = caught_up.then(|| now.clone());
        if now.version >= live.snapshot.version {
            live.snapshot = now;
        }
        if if_empty && !(live.clients.is_empty() && empty(live)) {
            return false;
        }
        let Some(mut live) = state.sessions.remove(session_id) else {
            return false;
        };
        state.removed.push(session_id.into());
        state.attached.retain(|_, on| on != session_id);
        if let Some(memory) = memory.as_mut()
            && let Some(mut thread) =
                kept_of(session_id, &live, kept.as_ref().unwrap_or(&live.snapshot))
        {
            thread.since_ms = Some(now_ms());
            if thread.transcript_file.is_some() {
                // Written as a snapshot of its content on the next save.
                thread.transcript_file = None;
            }
            memory.keep_closed(thread);
        }
        drop(state);
        drop(memory);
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
        self.new_thread(target.cwd, None, None)
    }

    /// A new, empty thread in folder `cwd` on `backend`, or on the
    /// configured `default_backend` if `None`, named `name` if given. Its
    /// id. A `BadRequest` for a folder that is not one, or a backend that
    /// is unknown, disabled or misconfigured.
    pub fn new_thread(
        self: &Arc<Self>,
        cwd: PathBuf,
        backend: Option<&str>,
        name: Option<String>,
    ) -> Result<String, Failure> {
        let new = self.thread_on(cwd, backend)?;
        let id = self.add_named(new.session, name);
        // A default_backend that cannot start leaves the thread on Claude
        // Code: the log and the thread say why.
        if let Some(text) = new.notice {
            let level = h7_protocol::Level::Warn;
            self.publish(&id, vec![Event::Notice { text, level }]);
        }
        Ok(id)
    }

    /// A new, empty thread on `backend` in the folder of thread
    /// `session_id`, named `name` if given: what switching a window to
    /// another coding agent opens. The thread switched from is left as it
    /// was. Its permission mode (plan mode included) is copied when the
    /// new backend understands it (see [`carried_mode`]), never when
    /// approvals are off; the model and effort are not, as they belong to
    /// a backend. No transcript is carried over. Its id. A mode that should
    /// carry but does not fails the switch, and no thread is added.
    pub fn switch_backend(
        self: &Arc<Self>,
        session_id: &str,
        backend: &str,
        name: Option<String>,
    ) -> Result<String, Failure> {
        let source = (self.session(session_id))
            .ok_or_else(|| (ErrorCode::NotFound, format!("no session {session_id}")))?;
        let status = source.status();
        let session = self.thread_on(status.cwd, Some(backend))?.session;
        if let Some(mode) = carried_mode(&source.backend_id(), &session.backend_id(), &status.mode)
        {
            // Never a thread in its backend's default (which may write)
            // while the user thinks it is in plan mode, say: a mode that
            // does not carry fails the switch, before the thread is held.
            let carried = (h7_core::testkit::fault("hub.carry_mode"))
                .and_then(|()| session.set_mode(mode))
                .and_then(|()| match session.status().mode {
                    now if now == mode => Ok(()),
                    now => Err(std::io::Error::other(format!("it is in {now}"))),
                });
            if let Err(e) = carried {
                session.close();
                let why = format!(
                    "cannot start the {backend} thread in {mode} mode ({e}); still on this thread, in {mode} mode"
                );
                return Err((ErrorCode::Internal, why));
            }
        }
        Ok(self.add_named(session, name))
    }

    /// A new session in folder `cwd` on `backend` (see
    /// [`h7_core::Core::start_thread`]), its backend warnings logged.
    fn thread_on(&self, cwd: PathBuf, backend: Option<&str>) -> Result<NewThread, Failure> {
        if !cwd.is_dir() {
            let why = format!("{} is not a folder", cwd.display());
            return Err((ErrorCode::BadRequest, why));
        }
        let new = (self.core.start_thread(cwd, backend)).map_err(|e| {
            let code = if e.kind() == std::io::ErrorKind::InvalidInput {
                ErrorCode::BadRequest
            } else {
                ErrorCode::Internal
            };
            (code, e.to_string())
        })?;
        for warning in &new.log {
            log::write(warning.clone());
        }
        Ok(new)
    }

    /// Takes in a new session, named `name` (cleaned) if given. Its id.
    fn add_named(self: &Arc<Self>, session: Session, name: Option<String>) -> String {
        let name = name.as_deref().and_then(h7_core::clean_name);
        if name.is_none() {
            return self.add(session);
        }
        let naming = Naming {
            name,
            ..Naming::default()
        };
        self.add_with(session, None, Some(naming), None, None)
    }

    /// The backends `config.toml` names, read each time: a change needs no
    /// restart. While the file cannot be read, those of the last valid one,
    /// as new threads use. What `backends.list` answers and plugins read.
    pub fn backends(&self) -> Vec<BackendEntry> {
        let resolved = self.core.backends();
        for warning in self.core.backend_warnings_to_log(&resolved.warnings) {
            log::write(warning);
        }
        (resolved.registry.list().into_iter())
            .map(|b| BackendEntry {
                id: b.id,
                name: b.name,
                enabled: b.enabled,
                experimental: b.experimental,
                why: b.why,
            })
            .collect()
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
        let sessions = (state.sessions.iter_mut())
            .map(|(id, live)| update(id, live, None))
            .collect();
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
    /// last did; with `saved`, only of those [`Hub::save`] saw, the rest
    /// next time.
    fn tell(&self, saved: Option<&Saved>) {
        let mut state = self.state();
        let upto = saved.map_or(state.removed.len(), |s| s.removed.min(state.removed.len()));
        let removed: Vec<String> = state.removed.drain(..upto).collect();
        let sessions: Vec<SessionInfo> = (state.sessions.iter_mut())
            .filter(|(id, _)| saved.is_none_or(|s| s.sessions.contains(*id)))
            .filter_map(|(_, live)| std::mem::take(&mut live.announce).then(|| live.sent.clone()))
            .collect();
        if sessions.is_empty() && removed.is_empty() {
            return;
        }
        let message = ServerMessage::SessionsChanged {
            sessions,
            removed,
            full: false,
        };
        // Encoded once for every client.
        let line = conn::line(&message);
        for conn in state.conns.values() {
            conn.send_line(Arc::clone(&line));
        }
    }

    /// The server stops because a client asked: every client hears it,
    /// and no other request is served (see [`Hub::is_stopping`]).
    pub fn stopping(&self) {
        self.stopping.store(true, Ordering::SeqCst);
        let state = self.state();
        for conn in state.conns.values() {
            conn.send(ServerMessage::ServerStopping {});
        }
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
    /// name and pin move to the new one, outside the lock too. So they do
    /// when the thread settled on another agent, and so on that one's chat.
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
                .map(|(id, live)| (id.clone(), live.session.clone(), live.snapshot.version))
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
        let (old, new, forked, swapped, owned) = {
            let mut state = self.state();
            let Some(live) = state.sessions.get_mut(session_id) else {
                return;
            };
            // The turn that settled it is not all in the log yet, and the
            // record of a settled thread is written at once: the forwarder
            // comes here again when it is.
            if swapping::settles_early(live, &snapshot) {
                return;
            }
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
                && let Some(new) = &new
            {
                // Claude resumed the chat under a new id, or another agent
                // has the thread: the old one still finds this session. A
                // thread that is back on an agent had this one before.
                live.aliases.retain(|a| a != new && Some(a) != old.as_ref());
                live.aliases.extend(old.clone());
            }
            let swapped = live.snapshot.swap.is_some();
            (old, new, forked, swapped, live.session.owns_transcript())
        };
        let mut moved = true;
        match (&old, &new, &forked) {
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
            (Some(old), Some(new), None) if swapped => {
                moved = self.follow_chat(session_id, old, new);
            }
            (Some(old), Some(new), None) => {
                if let Err(e) = self.core.move_chat(old, new) {
                    log::write(format!("session {session_id}: {old} -> {new}: {e}"));
                }
            }
            _ => {}
        }
        let mut naming = match owned {
            true => named(&self.core, new),
            false => self.naming(new),
        };
        let mut state = self.state();
        if let Some(live) = state.sessions.get_mut(session_id) {
            if live.naming.chat_id == naming.chat_id {
                if owned {
                    // H7 has the conversation: the thread keeps its title,
                    // whatever an agent calls its chat.
                    naming.claude_title = live.naming.claude_title.take();
                }
                if !moved {
                    naming.name = live.naming.name.take();
                    naming.pinned = live.naming.pinned;
                }
                live.naming = naming;
            }
            update(session_id, live, None);
        }
    }

    /// A chat was renamed, pinned or unpinned: the sessions that hold it
    /// send their new record, and every client hears `chats_changed`.
    pub fn chat_changed(&self, chat_id: &str) {
        let extra = self.core.chat_extras().remove(chat_id).unwrap_or_default();
        // A closed thread that only H7 keeps comes before Claude's chat of
        // the same id: as in `chats`.
        let all = h7_core::Scope::All(PathBuf::new());
        let mut chat = (self.closed_chats(&all).into_iter())
            .find(|(c, _)| c.id == chat_id)
            .or_else(|| self.core.chat(chat_id))
            .map(|(c, e)| crate::requests::chat(c, e));
        // Not listed: a part of a thread that changed agent.
        let hidden = self.earlier_chats().contains(chat_id);
        let mut state = self.state();
        for (id, live) in state.sessions.iter_mut() {
            if live.naming.chat_id.as_deref() == Some(chat_id) {
                live.naming.name = extra.name.clone();
                live.naming.pinned = extra.pinned;
                let info = update(id, live, None);
                // A chat Claude has not written yet is listed as the session has it.
                let title = info.title.clone();
                let chat = chat.get_or_insert_with(|| Chat {
                    id: chat_id.into(),
                    title: info.title,
                    cwd: info.cwd,
                    updated_at: now_ms(),
                    pinned: info.pinned,
                    name: info.name,
                });
                if live.snapshot.swap.is_some() {
                    chat.title = title;
                }
            }
        }
        let Some(chat) = chat.filter(|_| !hidden) else {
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
        live.turns += (events.iter())
            .filter(|e| matches!(e, Event::TurnEnded { .. }))
            .count() as u64;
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
        // The list as it is now: a change the news thread has not kept
        // yet, or a write that failed (a file held open by another
        // program), is kept now.
        self.save(&self.caught_up());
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
        let (empty, resting): (Vec<_>, Vec<_>) =
            (now.into_iter()).partition(|(_, _, snapshot)| snapshot.status.session_id.is_none());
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
    /// and lets its log go. Never one whose backend cannot resume: it
    /// would lose its context. Its phase is held throughout, so no window
    /// attaches and no message wakes it in between. True if it slept.
    fn sleep_one(&self, session_id: &str, session: &Session, timeout: Duration) -> bool {
        // Its next process could not continue the chat: it stays awake.
        if !session.caps().resume {
            return false;
        }
        let transition = session.transition();
        let still = (self.state().sessions.get(session_id))
            .is_some_and(|live| live.clients.is_empty() && live.active.elapsed() >= timeout);
        if !still || !transition.sleep() {
            return false;
        }
        // Its chat is read back when it wakes: the log can go. Not one that
        // only H7 has.
        if !session.owns_transcript()
            && let Some(live) = self.state().sessions.get_mut(session_id)
        {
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
        let mut heard = Heard::default();
        for update in updates {
            let session = self.session(session_id);
            // Its agent is the one that said this: a swap waits until all
            // before it went through here.
            if let Update::Event(event) = &update
                && Heard::needs(event)
                && let Some(session) = &session
            {
                let agent = session.backend_id();
                if let Some(limit) = heard.follow(&agent, event, &self.limits, now_ms()) {
                    self.plugins
                        .limit(session_id, session.clone(), &agent, &limit);
                }
            }
            let mut started = None;
            if let Update::Event(h7_core::Event::Started { session_id, .. }) = &update {
                started = Some(session_id.clone());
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
                // Everything before it is in the log: a swap waits for that.
                Update::Fence(fence) => {
                    fence.reach();
                    continue;
                }
                // Another agent has the thread: its windows and scripts get
                // the new model and mode, and why, in order with the rest.
                Update::Swapped(swapped) => {
                    status = Status {
                        model: swapped.model.clone(),
                        mode: swapped.mode.clone(),
                        effort: swapped.effort.clone(),
                        busy: false,
                    };
                    vec![
                        Event::Status {
                            model: swapped.model,
                            mode: swapped.mode,
                            effort: swapped.effort,
                            busy: false,
                        },
                        Event::Notice {
                            text: swapped.notice,
                            level: h7_protocol::Level::Info,
                        },
                    ]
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
            if (out.iter()).any(|e| matches!(e, Event::User { .. })) {
                let _ = h7_core::testkit::fault("hub.user");
            }
            self.publish(session_id, out.clone());
            if let Some(session) = &session
                && (out.iter()).any(|e| matches!(e, Event::TurnEnded { .. } | Event::Ended { .. }))
            {
                self.renew_handoff(session_id, session);
            }
            if let Some(chat) = started {
                self.note_chat(session_id, &chat);
            }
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
/// hub is gone: the one place threads.json is written while serving, but
/// for a thread that settles on another agent ([`Hub::follow_chat`]).
fn tell(hub: Weak<Hub>, woken: Receiver<()>) {
    // The hub holds the sender: once it is gone, this ends.
    while woken.recv().is_ok() {
        thread::sleep(COALESCE);
        let Some(hub) = hub.upgrade() else {
            return;
        };
        // Kept first: what a window has heard of survives a crash.
        let saved = hub.save(&hub.caught_up());
        // A change made between the two woke this thread again after
        // `recv`, so it is told in the next round.
        hub.tell(saved.as_ref());
    }
}

/// Whether `fence` is reached by `deadline`; true if there is none.
fn passed(fence: Option<&Fence>, deadline: Instant) -> bool {
    fence.is_none_or(|fence| fence.wait(deadline.saturating_duration_since(Instant::now())))
}

/// What one [`Hub::save`] read the list from: the sessions there, and how
/// many removed sessions were waiting to be told.
struct Saved {
    sessions: BTreeSet<String>,
    removed: usize,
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
/// `snapshot` says: nothing before it has a chat.
fn kept_of(id: &str, live: &Live, snapshot: &Snapshot) -> Option<Kept> {
    let status = &snapshot.status;
    // Approvals come back off only for a thread a plugin started so.
    let mode = Some(status.mode.clone()).filter(|m| m != BYPASS || live.plugin_bypass);
    let caps = live.session.caps();
    // A chat no new process can continue is not worth holding again.
    if !caps.resume {
        return None;
    }
    // A chat H7 cannot read back keeps H7's own transcript of it, and so
    // does a thread that changed agent: no agent has all of it.
    let owned = snapshot.swap.is_some() || !caps.history;
    let on = swapping::on_agent(live, snapshot)?;
    Some(Kept {
        backend: on.backend,
        swap: on.swap,
        legacy_transcript: Vec::new(),
        recovery_error: None,
        notice: None,
        extra: Default::default(),
        transcript: if owned {
            live.log.events().iter().map(Arc::clone).collect()
        } else {
            Vec::new()
        },
        id: Some(id.into()),
        transcript_file: owned.then(|| {
            use sha2::{Digest, Sha256};
            format!("transcript-{:x}.json", Sha256::digest(id.as_bytes()))
        }),
        chat_id: on.chat_id,
        cwd: status.cwd.clone(),
        model: on.model,
        mode,
        effort: on.effort,
        background: live.background.as_ref().map(kept::background),
        title: (live.naming.claude_title.clone()).or_else(|| live.first_user.clone()),
        plugin_bypass: live.plugin_bypass,
        interrupted: matches!(snapshot.phase, Phase::Busy | Phase::Waiting),
        rules: snapshot.rules.clone(),
        aliases: on.aliases,
        cost_usd: status.cost_usd,
        since_ms: live.sent.since_ms,
    })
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
        let line = conn::line(&ServerMessage::Event {
            session_id: session_id.into(),
            seq: live.seq,
            event: Event::SessionUpdated {
                session: live.sent.clone(),
            },
        });
        for conn in to {
            conn.send_line(Arc::clone(&line));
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
    let claude_title = chat_id.as_deref().and_then(|id| core.claude_title(id));
    Naming {
        claude_title,
        ..named(core, chat_id)
    }
}

/// [`naming`] without a title, for a chat that is not Claude's alone.
fn named(core: &Core, chat_id: Option<String>) -> Naming {
    let Some(id) = chat_id else {
        return Naming::default();
    };
    let extra = core.chat_extras().remove(&id).unwrap_or_default();
    Naming {
        claude_title: None,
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
pub(crate) fn settle_deltas(log: &mut Vec<Arc<Event>>, by: &Event) {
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

    #[test]
    fn a_switch_keeps_only_a_mode_the_new_backend_understands() {
        // Claude Code and Codex share mode names.
        assert_eq!(carried_mode("claude", "codex", "plan"), Some("plan"));
        assert_eq!(
            carried_mode("codex", "claude", "acceptEdits"),
            Some("acceptEdits")
        );
        assert_eq!(carried_mode("claude", "claude", "default"), Some("default"));
        // Approvals off, or a mode not known to both, is never carried.
        assert_eq!(carried_mode("claude", "codex", BYPASS), None);
        assert_eq!(carried_mode("claude", "codex", "dontAsk"), None);
        // An ACP agent names its own modes: none crosses to or from one.
        assert_eq!(carried_mode("claude", "opencode", "plan"), None);
        assert_eq!(carried_mode("claude", "gemini", "default"), None);
        assert_eq!(carried_mode("opencode", "claude", "build"), None);
        assert_eq!(carried_mode("opencode", "claude", "plan"), None);
        assert_eq!(carried_mode("my-acp", "codex", "plan"), None);
        assert_eq!(carried_mode("gemini", "opencode", "plan"), None);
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

    /// A thread closed after the list was saved and before the news went
    /// out is told only once a later save has dropped it: a window never
    /// hears it is gone while threads.json still holds it.
    #[test]
    fn news_tells_only_what_the_last_save_saw() {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path().join("h7");
        std::fs::create_dir_all(&home).unwrap();
        let core = Core::new(home.clone(), temp.path().join("claude")).unwrap();
        let held = kept::Held {
            epoch: 1,
            ..Default::default()
        };
        let hub = Hub::new(core, &held, StoreBook::new(&home));
        hub.reopen(Vec::new());
        // The news thread's round for the reopen, out of the way.
        thread::sleep(COALESCE * 4);

        let saved = hub.save(&BTreeMap::new()).expect("serving");
        assert_eq!(saved.removed, 0);
        // Closed between the save and the news.
        hub.state().removed.push("s1-1".into());
        hub.tell(Some(&saved));
        assert_eq!(hub.state().removed, vec!["s1-1".to_string()]);

        // The next round's save saw it, so its news tells it.
        let saved = hub.save(&BTreeMap::new()).expect("serving");
        assert_eq!(saved.removed, 1);
        hub.tell(Some(&saved));
        assert!(hub.state().removed.is_empty());
    }
}
