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
//! The sessions that have a chat, and forks not started yet, are kept in
//! the H7 home (see [`kept`]): the next server holds them again.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, SyncSender, TrySendError, sync_channel};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, Weak};
use std::thread;
use std::time::{Duration, Instant};

use h7_core::{Change, Core, Fate, Phase, Sent, Session, Snapshot, Update};
use h7_lua::{ClientView, StoreBook, Ui, UiPiece};
use h7_protocol::{
    Background, Chat, ErrorCode, Event, SendResult, SendState, ServerMessage, SessionInfo, Slot,
};

use crate::conn::{self, Attach, ClientInfo, Conn};
use crate::events::{self, Blocks, Status};
use crate::kept::{self, Kept, KeptFork, Receipt, Settle};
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

/// How long a step of `chats.json` that failed waits before it is tried
/// again (see [`Hub::settle_pending`]).
const SETTLE_RETRY: Duration = Duration::from_secs(5);

/// How long [`Hub::send`] waits for a message to be written to the agent's
/// input before it replies `sending` rather than `accepted`.
const WRITE_WAIT: Duration = Duration::from_secs(2);

/// How long a turn's message is waited for, off the events' way, to be
/// written to the agent's input (see [`Hub::when_written`]).
const TURN_WRITE_WAIT: Duration = Duration::from_secs(60);

pub struct Hub {
    /// The hub itself, for work it hands to threads of their own.
    me: Weak<Hub>,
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
    /// Held while `chats.json` follows new chat ids (see
    /// [`Hub::settle_pending`]), so a chat's move and its fork's
    /// inheritance never run side by side.
    settling: Mutex<()>,
    /// The steps of `chats.json` threads closed before they were done
    /// (see [`Hub::end`]), kept in `threads.json` too.
    closed_steps: Mutex<Vec<ClosedSteps>>,
    /// Held while what became of tagged messages is taken from a session
    /// and applied to its receipts, so two batches are applied in the
    /// order they were taken (see [`Hub::fates`]).
    fates: Mutex<()>,
}

/// What `chats.json` must still do for a thread that was closed (see
/// [`Hub::end`]): done by [`Hub::settle_pending`], or by the next server
/// (it is kept in `threads.json`, see [`kept::Closed`]). Steps done stay,
/// marked done, until Claude has written the chat they went to, as a held
/// thread's do: a crash before that takes them back.
#[derive(Clone)]
struct ClosedSteps {
    session_id: String,
    chat: String,
    settle: Vec<Settle>,
    /// When a step last failed.
    failed: Option<Instant>,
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
    /// And what it holds of threads closed (see [`kept::Closed`]).
    closed: Vec<kept::Closed>,
    /// Threads are written: the last server's are all held again, and
    /// this one does not stop.
    serving: bool,
    /// The server stops: the threads were written for the last time.
    stopped: bool,
    /// The last write failed: the news thread tries again a while later,
    /// though nothing else changes (see [`tell`]).
    failed: bool,
}

impl Memory {
    /// Whether threads are written now: not until the last server's are
    /// all held again (nothing to write over them yet), and an error once
    /// the server stops, so what needs them written (a receipt before
    /// its message goes) does not go.
    fn writes(&self) -> std::io::Result<bool> {
        if self.stopped {
            return Err(std::io::Error::other("the server is stopping"));
        }
        Ok(self.serving)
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
    /// Claude gives it its own, so it finds no chat; it is kept with the
    /// chat it forks.
    fork_of: Option<String>,
    /// The message a fork not started yet ends at, if not the last.
    fork_at: Option<String>,
    /// What became of its last messages sent with a `send_id`, oldest
    /// first (see [`Hub::send`]).
    sends: Vec<Receipt>,
    /// What `chats.json` must still do to follow the chat's new ids,
    /// oldest first (see [`Hub::read_status`], [`kept::steps`]): not done
    /// yet, or a step failed.
    settle: Vec<Settle>,
    /// When a step of `settle` last failed: tried again a while after.
    settle_failed: Option<Instant>,
    /// Held again after a crash cut its last turn short, and no turn ran
    /// since: still kept (and listed) as interrupted.
    interrupted: bool,
    /// What a restart says of its messages (some may not have reached the
    /// agent), shown after its transcript until a window has seen it or a
    /// message goes: kept until then.
    warning: Option<String>,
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
            closed: held.closed.clone(),
            serving: false,
            stopped: false,
            failed: false,
        };
        Arc::new_cyclic(|hub| {
            let sweeper = hub.clone();
            thread::spawn(move || sweep(sweeper, idle_timeout()));
            let teller = hub.clone();
            thread::spawn(move || tell(teller, woken));
            let presence = crate::presence::start(&core);
            Hub {
                me: hub.clone(),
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
                settling: Mutex::default(),
                closed_steps: Mutex::default(),
                fates: Mutex::default(),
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
        let fork_at = session.forking_at();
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
            fork_at,
            sends: Vec::new(),
            settle: Vec::new(),
            settle_failed: None,
            interrupted: false,
            warning: None,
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
    /// gone is not held again (one that cannot be reached now is). What
    /// `chats.json` must still do for chats of threads closed (`closed`)
    /// is done too, as for a thread held.
    pub fn reopen(self: &Arc<Self>, mut threads: Vec<Kept>, closed: Vec<kept::Closed>) {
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
        // The closed threads' chats are settled with the threads held,
        // after them (`held`), and are not held again.
        let held = threads.len();
        // A closed chat that moved is found by the ids it had, as a held
        // thread's: a fork of it inherits from where it is now.
        threads.extend(closed.into_iter().map(|c| {
            Kept {
                aliases: (c.settle.iter())
                    .filter(|s| !s.fork)
                    .map(|s| s.from.clone())
                    .collect(),
                chat_id: c.chat_id,
                settle: c.settle,
                ..Kept::default()
            }
        }));
        // A new chat id kept before Claude saved its chat is taken back
        // first: what would follow it in chats.json is not done.
        let mut undo = Vec::new();
        if let Some(ids) = &stored {
            for thread in &mut threads {
                let chat = thread.chat_id.clone();
                let back = kept::unsettle_unwritten(thread, |c| ids.contains(c));
                if back.is_empty() {
                    continue;
                }
                log::write(format!(
                    "chat {chat}: Claude never wrote it, back to {}",
                    thread.chat()
                ));
                // A move goes back too, done or not (a crash may have come
                // after chats.json did it, before threads.json said so):
                // the name and pin are where the chat is. Moving what is
                // not there does nothing. (A fork's name is kept with it.)
                for (step, to) in back.iter().filter(|(s, _)| !s.fork) {
                    if let Err(e) = self.core.move_chat(to, &step.from) {
                        log::write(format!("chat {to}: cannot move back to {}: {e}", step.from));
                        // Kept as a step of its own, tried again below,
                        // later, and by the next server.
                        undo.push(Kept {
                            chat_id: step.from.clone(),
                            settle: vec![Settle {
                                from: to.clone(),
                                fork: false,
                                name: None,
                                at: None,
                                done: false,
                            }],
                            ..Kept::default()
                        });
                    }
                }
            }
        }
        threads.extend(undo);
        // Changes across files a crash cut short are finished next, so
        // each thread is listed as its chat is named now. No session holds
        // a chat yet: the chat forked is found by the ids kept threads had.
        let now: Vec<(Vec<String>, String)> = (threads.iter())
            .map(|t| (t.aliases.clone(), t.chat_id.clone()))
            .collect();
        let current = |chat: &str| {
            (now.iter())
                .find(|(aliases, _)| aliases.iter().any(|a| a == chat))
                .map_or_else(|| chat.to_string(), |(_, id)| id.clone())
        };
        // Claude's chats could not be listed: no step is dropped, as one
        // may have to be taken back by the next server. Each done is
        // marked so, and dropped once Claude has written its chat (see
        // `settle_pending`).
        let listed = stored.is_some();
        let finish = |thread: &mut Kept| {
            let id = thread.id.as_deref().unwrap_or("kept");
            let mut done = 0;
            for (step, to) in kept::steps(&thread.settle, &thread.chat_id) {
                // Done before the crash, and Claude wrote its chat since.
                if step.done {
                    done += 1;
                    continue;
                }
                log::write(format!(
                    "session {id}: finishing {} -> {to} after a restart",
                    step.from
                ));
                // One that fails again is kept with those after it, and
                // tried again later.
                if !self.settle_chat(id, to, step, &current(&step.from)) {
                    break;
                }
                done += 1;
            }
            if listed {
                thread.settle.drain(..done);
            } else {
                (thread.settle.iter_mut().take(done)).for_each(|s| s.done = true);
            }
        };
        // A chat's moves first: a fork of it then inherits from its new id.
        let next = |t: &Kept| t.settle.iter().find(|s| !s.done).cloned();
        let forks = |t: &Kept| next(t).is_some_and(|s| s.fork);
        (threads.iter_mut())
            .filter(|t| !t.settle.is_empty() && !forks(t))
            .for_each(finish);
        // A fork of a chat with a step left waits (see `settle_pending`):
        // that chat's extras are not where its id says yet.
        let unsettled: Vec<String> = (threads.iter())
            .filter(|t| next(t).is_some())
            .flat_map(|t| std::iter::once(t.chat_id.clone()).chain(t.aliases.clone()))
            .collect();
        let ready = |t: &Kept| next(t).is_some_and(|s| !unsettled.contains(&s.from));
        (threads.iter_mut())
            .filter(|t| forks(t) && ready(t))
            .for_each(finish);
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
        // Closed threads' chats with a step left, or one done whose chat
        // Claude has not written (if its chats could not be listed): done
        // later, and kept.
        let closed: Vec<ClosedSteps> = (threads.split_off(held).into_iter())
            .filter(|t| !t.settle.is_empty())
            .map(|t| ClosedSteps {
                session_id: "closed".into(),
                chat: t.chat_id,
                settle: t.settle,
                failed: Some(Instant::now()),
            })
            .collect();
        self.closed_steps().extend(closed);
        for mut thread in threads {
            // Its first chat id was kept before Claude wrote the chat, and
            // the server stopped first: held again as a new thread, which
            // says so, with its receipts. Not one with a turn that ended
            // (`accepted`): Claude wrote that chat, and has since removed
            // it (its cleanup of old chats, or the user).
            let gone = (thread.fork.is_none() && !thread.chat_id.is_empty())
                && stored
                    .as_ref()
                    .is_some_and(|ids| !ids.contains(&thread.chat_id));
            let ended = (thread.sends.iter()).any(|r| r.state == SendState::Accepted);
            if gone && !thread.sends.is_empty() && !ended {
                log::write(format!(
                    "chat {}: Claude never wrote it, held again as a new thread",
                    thread.chat_id
                ));
                thread.chat_id.clear();
                thread.aliases.clear();
                thread.settle.clear();
            }
            let chat = thread.chat();
            // A new thread a message was sent to before Claude named its
            // chat: held again, so its receipts are too.
            let fresh = chat.is_empty() && !thread.sends.is_empty();
            if chat.is_empty() && !fresh {
                log::write("a kept thread has no chat and forks none: not held again");
                continue;
            }
            if kept::folder_gone(&thread.cwd) {
                log::write(format!(
                    "chat {chat}: its folder {} is gone, not held again",
                    thread.cwd.display()
                ));
                continue;
            }
            if !fresh && stored.as_ref().is_some_and(|ids| !ids.contains(chat)) {
                log::write(format!(
                    "chat {chat}: Claude no longer has it, not held again"
                ));
                continue;
            }
            let naming = match &thread.fork {
                // Not started: no chat of its own to read a name from.
                Some(fork) => Naming {
                    chat_id: None,
                    name: fork.name.clone(),
                    pinned: false,
                    claude_title: None,
                },
                None if fresh => Naming {
                    chat_id: None,
                    name: None,
                    pinned: false,
                    claude_title: None,
                },
                None => {
                    let extra = extras.get(chat).cloned().unwrap_or_default();
                    Naming {
                        chat_id: Some(thread.chat_id.clone()),
                        name: extra.name,
                        pinned: extra.pinned,
                        claude_title: thread.title.clone(),
                    }
                }
            };
            match self.reopen_one(&thread, naming) {
                Ok(id) => log::write(format!("session {id}: chat {chat} held again")),
                Err(e) => {
                    log::write(format!("cannot reopen chat {chat}: {e}"));
                    let title = (thread.title.as_deref())
                        .or(thread.fork.as_ref().and_then(|f| f.name.as_deref()))
                        .or(thread.background.as_ref().map(|b| b.name.as_str()))
                        .unwrap_or(chat);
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
        let cwd = thread.cwd.clone();
        let session = match &thread.fork {
            // A fork not started yet forks again when its first message
            // goes. Dormant too: its folder may not be reachable now.
            Some(fork) => (self.core).dormant_fork(&fork.of, fork.at.clone(), cwd),
            // A new thread whose chat Claude never named: a new chat.
            None if thread.chat_id.is_empty() => self.core.open(h7_core::Open::New(cwd))?,
            // Dormant: its chat is read, and its `claude` started, once used.
            None => self.core.dormant(&thread.chat_id, cwd),
        };
        session.set_rules(thread.rules.clone());
        session.set_cost(thread.cost_usd);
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
            let (chat, _) = self
                .core
                .chat(Some(thread.chat()).filter(|c| !c.is_empty())?)?;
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
        // A new thread, or a fork not started yet, has no chat of its own:
        // a turn the server cut short left nothing to go on with, and its
        // first message must be sent again. Its receipts stay, `unknown`:
        // the agent may have had it, so the same id is not sent again.
        let chatless = thread.fork.is_some() || thread.chat_id.is_empty();
        let sends = match chatless {
            true => kept::chatless(&thread.sends),
            false => kept::after_restart(&thread.sends),
        };
        // What this restart found: a turn cut short with nothing kept of
        // it, or messages on their way or queued when the server stopped.
        // A warning an earlier restart left, that no window has seen and
        // no message answered, is shown again.
        let lost = chatless && (thread.interrupted || sends != thread.sends);
        let unsure = (thread.sends.iter())
            .filter(|r| matches!(r.state, SendState::Sending | SendState::Queued))
            .count();
        let warning = if lost {
            Some(
                "H7's server stopped before Claude saved this thread's first message: \
                 nothing of it was kept. Send that message again."
                    .to_string(),
            )
        } else if unsure > 0 {
            Some(format!(
                "H7's server stopped while {unsure} message(s) were being sent or \
                 waited in the queue: they may not have reached Claude. Check the \
                 transcript, and send again what is missing."
            ))
        } else {
            thread.warning.clone()
        };
        if let Some(live) = self.state().sessions.get_mut(&id) {
            live.plugin_bypass = bypass;
            live.aliases = thread.aliases.clone();
            live.sends = sends;
            live.interrupted = !chatless && thread.interrupted;
            live.settle = thread.settle.clone();
            live.warning = warning.clone();
        }
        // Listed with what was just set.
        self.refresh(&id);
        if let Some(text) = &warning {
            self.publish(&id, vec![warning_notice(text)]);
        }
        if !chatless && thread.interrupted {
            // Its transcript, read once it is opened, ends with a turn that
            // never finished: the window says why.
            self.publish(&id, vec![interrupted_notice()]);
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
    /// [`tell`]), and [`Hub::shutdown`] once more; [`Hub::send`] and
    /// [`Hub::read_status`] call it before a step a crash must not undo,
    /// and so need to know it failed.
    fn save(&self) -> std::io::Result<()> {
        let mut memory = self.memory();
        self.save_in(&mut memory)
    }

    /// [`Hub::save`], with the memory held.
    fn save_in(&self, memory: &mut Memory) -> std::io::Result<()> {
        if !memory.writes()? {
            return Ok(());
        }
        let sessions: Vec<(String, Session)> = (self.state().sessions.iter())
            .map(|(id, live)| (id.clone(), live.session.clone()))
            .collect();
        let now: BTreeMap<String, Snapshot> = (sessions.into_iter())
            .map(|(id, session)| (id, session.snapshot()))
            .collect();
        let configured = self.core.default_effort().is_some();
        let threads: Vec<Kept> = (self.state().sessions.iter())
            .filter_map(|(id, live)| {
                let snapshot = (now.get(id))
                    .filter(|now| now.version >= live.snapshot.version)
                    .unwrap_or(&live.snapshot);
                kept_of(id, live, snapshot, configured)
            })
            .collect();
        let closed: Vec<kept::Closed> = (self.closed_steps().iter())
            .map(|c| kept::Closed {
                chat_id: c.chat.clone(),
                settle: c.settle.clone(),
            })
            .collect();
        if threads == memory.written && closed == memory.closed {
            memory.failed = false;
            return Ok(());
        }
        match kept::write_all(self.core.h7_home(), self.epoch, &threads, &closed) {
            Ok(()) => {
                memory.written = threads;
                memory.closed = closed;
                memory.failed = false;
                Ok(())
            }
            Err(e) => {
                log::write(format!("cannot keep the threads: {e}"));
                memory.failed = true;
                Err(e)
            }
        }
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
        let id = self.add_with(fork, None, Some(naming), None, None);
        // Kept before the reply, though it has no chat yet: a crash right
        // after it would lose it.
        if let Err(e) = self.save() {
            self.close(&id);
            return Err(ForkError::Failed(format!("cannot keep the fork: {e}")));
        }
        Ok(id)
    }

    /// Whether this `claude` can fork at a message (`--resume-session-at`),
    /// asked once.
    fn probe_forks_at(&self) {
        self.forks_at.get_or_init(|| {
            h7_core::claude_help_has(&self.core.claude_program(), "--resume-session-at")
        });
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
        let mut state = self.state();
        let Some(live) = state.sessions.get_mut(session_id) else {
            return false;
        };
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
        // Its chat stays in Claude's files and the chat list: what
        // chats.json must still do for it is done all the same, and kept
        // in threads.json in its place (taken with the thread, so no write
        // has neither). Steps done go too: Claude may not have written
        // the chat they went to yet, and a crash takes them back.
        let left = live.settle.clone();
        if let (Some(chat), false) = (live.naming.chat_id.clone(), left.is_empty()) {
            self.closed_steps().push(ClosedSteps {
                session_id: session_id.into(),
                chat,
                settle: left,
                failed: None,
            });
        }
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
        // A restart's warning is in the transcript the window gets: seen,
        // it is not shown again by the next server.
        // A qa or debug client watching is nobody looking.
        if conn.is_window() && live.warning.take().is_some() {
            self.news.wake();
        }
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
    /// last did.
    fn tell(&self) {
        let mut state = self.state();
        let removed = std::mem::take(&mut state.removed);
        let sessions: Vec<SessionInfo> = (state.sessions.values_mut())
            .filter_map(|live| std::mem::take(&mut live.announce).then(|| live.sent.clone()))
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
        let order = self.fates();
        let snapshot = session.snapshot();
        let fates = session.take_fates();
        let new_id = {
            let mut state = self.state();
            drop(order);
            let Some(live) = state.sessions.get_mut(session_id) else {
                return;
            };
            kept::told(&mut live.sends, fates);
            kept::written(&mut live.sends, snapshot.send.as_deref(), snapshot.written);
            if snapshot.version >= live.snapshot.version {
                live.snapshot = snapshot;
            }
            // A turn runs, its message written: the one a crash cut short
            // is behind it. (Until then a crash cuts that turn short too.)
            if live.snapshot.status.busy && live.snapshot.written {
                live.interrupted = false;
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
                let at = live.fork_at.clone();
                live.fork_of.take().map(|parent| (parent, name, at))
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
            let settle = match (&old, &new, forked) {
                (_, Some(_), Some((parent, name, at))) => Some(Settle {
                    from: parent,
                    fork: true,
                    name,
                    at,
                    done: false,
                }),
                (Some(old), Some(_), None) => Some(Settle {
                    from: old.clone(),
                    fork: false,
                    name: None,
                    at: None,
                    done: false,
                }),
                _ => None,
            };
            let settles = settle.is_some();
            if let Some(settle) = settle {
                // After any step not done yet: that one goes to the id
                // this one comes from (see `kept::steps`).
                live.settle.push(settle);
                live.settle_failed = None;
            }
            (new, settles)
        };
        if let (Some(_), true) = &new_id {
            // Crash ordering: threads.json names the new id (and what is
            // left to do) first, then chats.json follows it. A server that
            // stops in between finishes it at its next start. Not kept,
            // chats.json waits: the news thread keeps it and tries again.
            match self.save() {
                Ok(()) => self.settle_pending(false),
                Err(e) => log::write(format!(
                    "session {session_id}: its new chat id is not kept yet ({e}): \
                     chats.json follows it once it is"
                )),
            }
            // Kept as done.
            self.news.wake();
        } else if new_id.0.is_some() {
            // A new thread's first chat id is kept before any window hears
            // of it.
            let _ = self.save();
        }
        let naming = self.naming(new_id.0);
        let mut state = self.state();
        if let Some(live) = state.sessions.get_mut(session_id) {
            if live.naming.chat_id == naming.chat_id {
                live.naming = naming;
            }
            update(session_id, live, None);
        }
    }

    /// Sends a message in thread `session_id` with `send`, at most once
    /// for each `send_id`: an id the thread has a receipt for is not sent
    /// again, and the reply says what became of it. The receipt is kept
    /// (written to `threads.json`) before the message goes, so the next
    /// server knows the id too; one it finds still `sending` is `unknown`.
    /// None if there is no such thread.
    pub fn send(
        &self,
        session_id: &str,
        send_id: &str,
        send: impl FnOnce(&Session, &str) -> std::io::Result<Sent>,
    ) -> Option<std::io::Result<SendResult>> {
        let result = |state, duplicate| SendResult {
            send_id: send_id.into(),
            state,
            duplicate,
        };
        let session = {
            let mut state = self.state();
            let live = state.sessions.get_mut(session_id)?;
            if let Some(receipt) = live.sends.iter().find(|r| r.id == send_id) {
                return Some(Ok(result(receipt.state, true)));
            }
            live.sends.push(Receipt {
                id: send_id.into(),
                state: SendState::Sending,
            });
            live.session.clone()
        };
        let forget = || {
            if let Some(live) = self.state().sessions.get_mut(session_id) {
                live.sends.retain(|r| r.id != send_id);
            }
        };
        // Kept before it goes: a crash now never makes it go twice. Not
        // kept, it does not go.
        if let Err(e) = self.save() {
            forget();
            return Some(Err(e));
        }
        let sent = send(&session, send_id);
        let went = match &sent {
            // `accepted` once it is written to the agent's input: until
            // then the agent never had it, and a crash would lose it.
            Ok(Sent::Now) => match session.wait_written(send_id, WRITE_WAIT) {
                true => SendState::Accepted,
                false => SendState::Sending,
            },
            Ok(Sent::Queued) => SendState::Queued,
            Err(_) => {
                // Not sent: the same id may be sent again.
                forget();
                self.news.wake();
                return Some(sent.map(|_| result(SendState::Unknown, false)));
            }
        };
        // The running turn's message, read outside the hub's lock: its
        // receipt is not evicted.
        let order = self.fates();
        let turn = session.snapshot();
        let fates = session.take_fates();
        let now = {
            let mut state = self.state();
            drop(order);
            let running = turn.send.as_deref();
            settle_send(
                &mut state.sessions,
                session_id,
                send_id,
                went,
                running,
                turn.written,
                fates,
            )
        };
        // Kept before the reply, with its turn: a crash once the window
        // has heard `accepted` finds it interrupted, not unknown.
        let _ = self.save();
        self.news.wake();
        Some(match now {
            Some(state) => Ok(result(state, false)),
            None => Err(std::io::Error::new(
                std::io::ErrorKind::NotConnected,
                "Claude stopped before it had the message: it was not sent",
            )),
        })
    }

    /// Writes thread `session_id`'s receipts as its session is now, with
    /// what became of its queued messages (see [`kept::told`]), before
    /// its clients hear a turn started or ended. Its record follows the
    /// events, as ever (see [`Hub::refresh`]). Not written, the event goes
    /// all the same (it happened): the news thread tries again.
    fn keep_turn(&self, session_id: &str) {
        let Some(session) = self.session(session_id) else {
            return;
        };
        let order = self.fates();
        let snapshot = session.snapshot();
        let fates = session.take_fates();
        let mut state = self.state();
        drop(order);
        if let Some(live) = state.sessions.get_mut(session_id) {
            kept::told(&mut live.sends, fates);
            kept::written(&mut live.sends, snapshot.send.as_deref(), snapshot.written);
        }
        drop(state);
        if let Err(e) = self.save() {
            log::write(format!(
                "session {session_id}: its turn is told before it is kept ({e})"
            ));
            self.news.wake();
        }
    }

    /// Whether thread `session_id` has receipts of messages sent with a
    /// `send_id` (see [`Hub::send`]).
    fn has_receipts(&self, session_id: &str) -> bool {
        (self.state().sessions.get(session_id)).is_some_and(|live| !live.sends.is_empty())
    }

    /// Once the message whose turn runs in `session` is written to the
    /// agent's input (at most [`TURN_WRITE_WAIT`] from now), its record
    /// and receipts are read again and kept: the turn is then cut short by
    /// a crash. Waited for on a thread of its own.
    fn when_written(&self, session_id: &str, session: &Session) {
        if session.snapshot().written {
            return;
        }
        let (hub, session_id, session) = (self.me.clone(), session_id.to_string(), session.clone());
        thread::spawn(move || {
            if session.wait_turn_written(TURN_WRITE_WAIT)
                && let Some(hub) = hub.upgrade()
            {
                hub.refresh(&session_id);
            }
        });
    }

    /// Makes `chats.json` follow the new chat ids `threads.json` already
    /// names (see [`Settle`]): a chat's moves first, and a fork only once
    /// the chat it forks has nothing left to do, as it inherits from where
    /// that chat's extras are then. Only steps `threads.json` holds now
    /// (`Memory::written`) are done, each thread's in order. A step done
    /// stays, marked done, until Claude has written the chat it went to:
    /// a crash before that takes it back (see [`kept::unsettle_unwritten`]).
    /// One that fails is tried again a while later (the news thread calls
    /// this after each write, and every [`SETTLE_RETRY`] while one waits);
    /// `later` says the news thread calls, so a thread done now tells its
    /// clients its name. The steps of threads closed before they were done
    /// are done here too ([`Hub::end`]).
    fn settle_pending(&self, later: bool) {
        let _one = self.settling.lock().unwrap_or_else(|p| p.into_inner());
        // Only steps threads.json holds: one a new id just added may not
        // be written yet, and a crash must find it there if it was done.
        let written: BTreeMap<String, Vec<Settle>> = (self.memory().written.iter())
            .filter(|t| !t.settle.is_empty())
            .filter_map(|t| Some((t.id.clone()?, t.settle.clone())))
            .collect();
        let retry = |failed: Option<Instant>| failed.is_none_or(|at| at.elapsed() >= SETTLE_RETRY);
        let mut pending: Vec<(String, String, Vec<Settle>, bool)> = (self.state().sessions.iter())
            .filter(|(_, live)| !live.settle.is_empty() && retry(live.settle_failed))
            .filter_map(|(id, live)| {
                let chat = live.naming.chat_id.clone()?;
                Some((id.clone(), chat, live.settle.clone(), false))
            })
            .collect();
        // Left in place while they run: a save meanwhile still keeps them.
        let closed: Vec<ClosedSteps> = (self.closed_steps().iter())
            .filter(|c| retry(c.failed))
            .cloned()
            .collect();
        let closed = (closed.into_iter()).map(|c| (c.session_id, c.chat, c.settle, true));
        pending.extend(closed);
        let next_fork = |settle: &[Settle]| settle.iter().find(|s| !s.done).is_some_and(|s| s.fork);
        pending.sort_by_key(|(_, _, settle, _)| next_fork(settle));
        let mut changed = false;
        for (id, chat, settle, closed) in pending {
            let mut done = Vec::new();
            let mut failed = false;
            for (step, to) in kept::steps(&settle, &chat) {
                if step.done {
                    continue;
                }
                // A closed thread is no longer kept: nothing to wait for.
                if !closed && !(written.get(&id)).is_some_and(|kept| kept.contains(step)) {
                    break;
                }
                let parent = match step.fork {
                    true => match self.settled_chat(&step.from) {
                        Some(parent) => parent,
                        None => break,
                    },
                    false => step.from.clone(),
                };
                if !self.settle_chat(&id, to, step, &parent) {
                    failed = true;
                    break;
                }
                done.push(step.clone());
            }
            let all = settle.iter().all(|s| s.done || done.contains(s));
            changed |= !done.is_empty();
            if !done.is_empty() && later {
                self.chat_changed(&chat);
            }
            if closed {
                // Gone once Claude wrote the chat they went to, as a held
                // thread's; looked for again a while later until then.
                let sure = all && self.core.has_chat(&chat);
                let mut steps = self.closed_steps();
                let at = (steps.iter()).position(|c| c.session_id == id && c.chat == chat);
                if let Some(at) = at {
                    if sure {
                        steps.remove(at);
                        changed = true;
                    } else {
                        let c = &mut steps[at];
                        for step in (c.settle.iter_mut()).filter(|s| done.contains(s)) {
                            step.done = true;
                        }
                        c.failed = (failed || all).then(Instant::now);
                    }
                }
                continue;
            }
            // Claude wrote the chat they went to: no crash takes them back.
            // Only that one file is looked for, nothing listed.
            let sure = all && self.core.has_chat(&chat);
            if let Some(live) = self.state().sessions.get_mut(&id) {
                for step in (live.settle.iter_mut()).filter(|s| done.contains(s)) {
                    step.done = true;
                }
                let same = live.naming.chat_id.as_deref() == Some(chat.as_str());
                if sure && same && live.settle.iter().all(|s| s.done) {
                    live.settle.clear();
                    changed = true;
                }
                live.settle_failed = failed.then(Instant::now);
            }
        }
        if changed && later {
            // Kept as done.
            self.news.wake();
        }
    }

    /// Held from taking a session's fates (see [`h7_core::Fate`]) until
    /// the hub's lock is taken to apply them: batches are applied in the
    /// order they were taken. Never taken while holding the hub's lock.
    fn fates(&self) -> MutexGuard<'_, ()> {
        self.fates.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn closed_steps(&self) -> MutexGuard<'_, Vec<ClosedSteps>> {
        self.closed_steps.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Whether a thread has a step of `chats.json` left (see
    /// [`Hub::settle_pending`]), or Claude has not written the chat a step
    /// went to yet: then only that one file is looked for, now and then.
    fn settle_waits(&self) -> bool {
        (self.state().sessions.values()).any(|live| !live.settle.is_empty())
            || !self.closed_steps().is_empty()
    }

    /// Whether the last write of the threads failed (see [`Memory::failed`]).
    fn unsaved(&self) -> bool {
        self.memory().failed
    }

    /// The id chat `chat_id` has now (a thread that resumed it under a new
    /// one has it as an alias), if the thread that holds it has no step of
    /// `chats.json` left to do: none while it has, as its extras are not
    /// where its id says yet. Both read at one moment: a new id the thread
    /// gets meanwhile comes with its step (whose move waits for
    /// [`Hub::settle_pending`]), never one without the other.
    fn settled_chat(&self, chat_id: &str) -> Option<String> {
        let state = self.state();
        let mut now = chat_id.to_string();
        for live in state.sessions.values() {
            let alias = live.aliases.iter().any(|a| a == chat_id);
            if !alias && live.naming.chat_id.as_deref() != Some(chat_id) {
                continue;
            }
            if live.settle.iter().any(|s| !s.done) {
                return None;
            }
            if alias && let Some(id) = &live.naming.chat_id {
                now = id.clone();
            }
        }
        // A closed thread's chat, as its steps left say.
        for closed in self.closed_steps().iter() {
            let alias = (closed.settle.iter()).any(|s| !s.fork && s.from == chat_id);
            if !alias && closed.chat != chat_id {
                continue;
            }
            if closed.settle.iter().any(|s| !s.done) {
                return None;
            }
            if alias {
                now = closed.chat.clone();
            }
        }
        Some(now)
    }

    /// Makes `chats.json` follow chat `chat_id`'s new id (see [`Settle`]):
    /// a fork inherits its plugin meta from `parent` (the chat forked, by
    /// the id it has now) and gets its name; a chat resumed under a new id
    /// takes its extras along. Each step may have been done already (a
    /// restart finishes what a crash cut short): done again, it changes
    /// nothing, and a fork renamed since keeps its new name. Whether every
    /// step was done.
    fn settle_chat(&self, session_id: &str, chat_id: &str, settle: &Settle, parent: &str) -> bool {
        if !settle.fork {
            let from = &settle.from;
            return match self.core.move_chat(from, chat_id) {
                Ok(_) => true,
                Err(e) => {
                    log::write(format!("session {session_id}: {from} -> {chat_id}: {e}"));
                    false
                }
            };
        }
        let mut done = true;
        if let Err(e) = self.core.copy_inheritable(parent, chat_id) {
            log::write(format!("session {session_id}: fork of {parent}: {e}"));
            done = false;
        }
        let named = (self.core.chat_extras().get(chat_id)).is_some_and(|e| e.name.is_some());
        if let Some(name) = &settle.name
            && !named
            && let Err(e) = self.core.rename_chat(chat_id, name)
        {
            log::write(format!(
                "session {session_id}: cannot name fork {chat_id}: {e}"
            ));
            done = false;
        }
        done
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
                    // A turn started: a restart's warning was answered. The
                    // turn a crash cut short is behind it once its message
                    // is written (see `Hub::read_status`).
                    if matches!(event, Event::User { .. }) {
                        live.warning = None;
                    }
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
        // program), is kept now. The last write: under the same hold, so
        // no message's receipt is reserved after it and lost (see
        // [`Hub::send`]); one now is refused.
        {
            let mut memory = self.memory();
            let _ = self.save_in(&mut memory);
            memory.stopped = true;
        }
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
            // Still interrupted: the notice that says so is not in the
            // chat, so it stays after it.
            let mut since = Vec::new();
            if let Some(text) = &live.warning {
                since.push(Arc::new(warning_notice(text)));
            }
            if live.interrupted {
                since.push(Arc::new(interrupted_notice()));
            }
            live.log = Log::Unread { since };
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
            // One with a message on its way stays: its receipt keeps a
            // retry from going twice. One whose receipts are all settled
            // (a thread a restart left with no chat) holds nothing.
            if state
                .sessions
                .get(&id)
                .is_some_and(|l| idle(l, &snapshot) && !working(l) && !on_its_way(l))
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
            // A new chat id is kept (with what chats.json must do to follow
            // it) before any window hears of it.
            if out.iter().any(|e| matches!(e, Event::Started { .. })) {
                self.read_status(session_id);
            }
            // A turn ended: the one a crash cut short is behind it, even if
            // no read of the status saw it run (see `Hub::read_status`).
            if out.iter().any(|e| matches!(e, Event::TurnEnded { .. }))
                && let Some(live) = self.state().sessions.get_mut(session_id)
            {
                live.interrupted = false;
            }
            // Active from now, not once it is published after a write: the
            // idle sweep never puts a thread to sleep while its turn's
            // events wait here (its log would lose them).
            if out.iter().any(|e| matches!(e, Event::User { .. }))
                && let Some(live) = self.state().sessions.get_mut(session_id)
            {
                live.active = Instant::now();
            }
            // A turn starts or ends, or the agent stops. A thread with
            // receipts keeps it before any window hears of it, so a crash
            // right after never finds a turn the window saw end still
            // running (interrupted), nor one it saw start not running, nor
            // a queued message that went (or was cut or dropped) still
            // queued. Any other thread keeps it too (a message without a
            // `send_id`, a plugin's say, is cut short by a crash all the
            // same), but on the news thread a moment later, so its events
            // never wait for a write: a crash in that moment may find a
            // turn its window saw end still running.
            let turn = |e: &Event| {
                matches!(
                    e,
                    Event::User { .. } | Event::TurnEnded { .. } | Event::Ended { .. }
                )
            };
            if out.iter().any(turn) {
                match self.has_receipts(session_id) {
                    true => self.keep_turn(session_id),
                    false => self.news.wake(),
                }
                // A turn that starts is kept again once its message is
                // written (a crash then cuts it short), off this thread.
                if let Some(session) = &session
                    && out.iter().any(|e| matches!(e, Event::User { .. }))
                {
                    self.when_written(session_id, session);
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
                for mut event in out {
                    // The window's own: scripts never see a `send_id`.
                    if let Event::User { send_id, .. } = &mut event {
                        *send_id = None;
                    }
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
/// hub is gone: the one place threads.json is written while serving. Woken
/// by nothing for [`SETTLE_RETRY`], it tries again a step of `chats.json`
/// that failed.
fn tell(hub: Weak<Hub>, woken: Receiver<()>) {
    loop {
        // The hub holds the sender: once it is gone, this ends.
        let woke = match woken.recv_timeout(SETTLE_RETRY) {
            Ok(()) => true,
            Err(RecvTimeoutError::Timeout) => false,
            Err(RecvTimeoutError::Disconnected) => return,
        };
        if woke {
            thread::sleep(COALESCE);
        }
        let Some(hub) = hub.upgrade() else {
            return;
        };
        if !woke {
            // A write of the threads or a step of chats.json that failed
            // (a file another program held, say) is tried again though
            // nothing else happens.
            let waits = hub.settle_waits();
            if (waits || hub.unsaved()) && hub.save().is_ok() && waits {
                hub.settle_pending(true);
            }
            continue;
        }
        // Kept first: what a window has heard of survives a crash. Then
        // chats.json follows the new chat ids it names.
        if hub.save().is_ok() {
            hub.settle_pending(true);
        }
        hub.tell();
    }
}

/// True for a thread nobody used: no chat yet, no message (none on its
/// way either, see [`on_its_way`]), idle (no turn, no question), and not started in the
/// background. A new model, mode or effort alone is no use. It ends when
/// its last window leaves.
fn empty(live: &Live) -> bool {
    !on_its_way(live)
        && live.naming.chat_id.is_none()
        && live.snapshot.status.session_id.is_none()
        && live.fork_of.is_none()
        && live.first_user.is_none()
        && live.snapshot.phase == Phase::Idle
        && live.background.is_none()
}

/// Whether a message of the thread is on its way (`sending`, `queued`):
/// its receipt keeps a retry from going twice.
fn on_its_way(live: &Live) -> bool {
    (live.sends.iter()).any(|r| matches!(r.state, SendState::Sending | SendState::Queued))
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

/// What a thread whose last turn a server crash cut short says, after its
/// transcript, until a turn runs.
fn interrupted_notice() -> Event {
    Event::Notice {
        text: "H7's server stopped while this thread was working or waiting \
               for an answer: that turn was cut short (interrupted). Send a \
               message, such as \"continue\", to go on (in the TUI, Enter on \
               an empty input sends it)."
            .into(),
        level: h7_protocol::Level::Warn,
    }
}

/// A warning a restart left (see [`Live::warning`]), as its notice.
fn warning_notice(text: &str) -> Event {
    Event::Notice {
        text: text.into(),
        level: h7_protocol::Level::Warn,
    }
}

/// What is kept of a session for the next server, with its status as
/// `snapshot` says: nothing before it has a chat, unless it is a fork not
/// started yet. `configured`: the config sets an effort.
fn kept_of(id: &str, live: &Live, snapshot: &Snapshot, configured: bool) -> Option<Kept> {
    let status = &snapshot.status;
    let fork = (live.fork_of.as_ref()).map(|of| KeptFork {
        of: of.clone(),
        at: live.fork_at.clone(),
        name: live.naming.name.clone(),
    });
    let (chat_id, fork) = kept_chat(live.naming.chat_id.as_ref(), fork, !live.sends.is_empty())?;
    let running = matches!(snapshot.phase, Phase::Busy | Phase::Waiting);
    // Approvals come back off only for a thread a plugin started so.
    let mode = Some(status.mode.clone()).filter(|m| m != BYPASS || live.plugin_bypass);
    Some(Kept {
        id: Some(id.into()),
        chat_id,
        cwd: status.cwd.clone(),
        model: status.model.clone(),
        mode,
        effort: kept_effort(status.effort.as_ref(), configured),
        background: live.background.as_ref().map(kept::background),
        title: (live.naming.claude_title.clone()).or_else(|| live.first_user.clone()),
        plugin_bypass: live.plugin_bypass,
        // A message the agent never had cut nothing short.
        interrupted: (running && snapshot.written) || live.interrupted,
        rules: snapshot.rules.clone(),
        aliases: live.aliases.clone(),
        cost_usd: status.cost_usd,
        since_ms: live.sent.since_ms,
        fork,
        sends: kept::to_keep(
            &live.sends,
            snapshot.send.as_deref(),
            running,
            snapshot.written,
        ),
        settle: live.settle.clone(),
        warning: live.warning.clone(),
    })
}

/// The effort a thread is kept with. None is Claude's default; when the
/// config sets an effort, that is kept as `default`, or the next server
/// would give the thread the config's (as it does a new one).
fn kept_effort(effort: Option<&String>, configured: bool) -> Option<String> {
    (effort.cloned()).or_else(|| configured.then(|| "default".into()))
}

/// The chat a thread is kept with: the id the hub settled (see
/// [`Hub::read_status`]), never a newer one its session already reports,
/// which is kept only with what `chats.json` must do to follow it. A fork
/// not started yet is kept with the chat it forks (`fork`); a new thread
/// with no chat yet only if it has receipts, with none.
fn kept_chat(
    settled: Option<&String>,
    fork: Option<KeptFork>,
    receipts: bool,
) -> Option<(String, Option<KeptFork>)> {
    match (settled, fork) {
        (Some(chat), _) => Some((chat.clone(), None)),
        (None, Some(fork)) => Some((String::new(), Some(fork))),
        (None, None) => receipts.then_some((String::new(), None)),
    }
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
        interrupted: live.interrupted,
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
        Event::User { text, .. } => Some(h7_core::one_line(text)),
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

/// What became of send `send_id` of thread `session_id` once its send
/// returned `went`, with what the session told of its queued messages
/// (`fates`) and the message whose turn runs (`running`, `written` to
/// the agent's input or not). None: the agent stopped before it had it,
/// so it was not sent. Its thread closed meanwhile (from another window):
/// `unknown`, as it may have reached Claude.
fn settle_send(
    sessions: &mut BTreeMap<String, Live>,
    session_id: &str,
    send_id: &str,
    went: SendState,
    running: Option<&str>,
    written: bool,
    fates: Vec<Fate>,
) -> Option<SendState> {
    let Some(live) = sessions.get_mut(session_id) else {
        return Some(SendState::Unknown);
    };
    kept::told(&mut live.sends, fates);
    let receipt = (live.sends.iter_mut()).find(|r| r.id == send_id);
    let now = match receipt {
        // Still as it was reserved: what the send says. One queued whose
        // turn the queue started already is on its way.
        Some(receipt) if receipt.state == SendState::Sending => {
            let started = running == Some(send_id);
            receipt.state = match went {
                SendState::Queued if started => SendState::Sending,
                went => went,
            };
            kept::written(&mut live.sends, running, written);
            (live.sends.iter())
                .find(|r| r.id == send_id)
                .map(|r| r.state)
        }
        // What became of it since (see `kept::told`).
        Some(receipt) => Some(receipt.state),
        // The agent stopped before it had it: not sent.
        None => None,
    };
    kept::evict(&mut live.sends, running);
    now
}

#[cfg(test)]
mod tests {
    use super::*;

    fn texts(log: &[Arc<Event>]) -> Vec<Event> {
        log.iter().map(|e| (**e).clone()).collect()
    }

    // Another window could close the thread while a message went to
    // Claude: its send was then answered not_found, and the window sent
    // the draft again to a new thread with no warning.
    #[test]
    fn a_send_whose_thread_closed_meanwhile_is_unknown() {
        let mut sessions = BTreeMap::new();
        for went in [SendState::Accepted, SendState::Queued, SendState::Sending] {
            let now = settle_send(
                &mut sessions,
                "gone",
                "s1",
                went,
                Some("s1"),
                true,
                Vec::new(),
            );
            assert_eq!(now, Some(SendState::Unknown));
        }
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

    // The news thread could keep a chat's new id, read from its session,
    // before the hub wrote what chats.json must do to follow it: a crash
    // then lost a fork's name and meta, or a renamed chat's name and pin.
    #[test]
    fn a_chat_is_kept_by_the_id_the_hub_settled() {
        let fork = || KeptFork {
            of: "parent".into(),
            at: None,
            name: Some("fork: x".into()),
        };
        let old = "old".to_string();
        assert_eq!(
            kept_chat(Some(&old), None, false),
            Some((old.clone(), None))
        );
        // Not settled yet: still the fork it was, though Claude named it.
        assert_eq!(
            kept_chat(None, Some(fork()), false),
            Some((String::new(), Some(fork())))
        );
        // A new thread is kept before it has a chat only for its receipts.
        assert_eq!(kept_chat(None, None, false), None);
        assert_eq!(kept_chat(None, None, true), Some((String::new(), None)));
    }

    // A fork of a chat with no effort is set to Claude's default: with an
    // effort in the config, the next server gave it the config's.
    // shutdown wrote the threads, then stopped writing: a send in between
    // found nothing to write, took that for kept, and its message went
    // with no receipt on disk.
    #[test]
    fn once_the_server_stops_a_write_is_refused_not_skipped() {
        let mut memory = Memory::default();
        assert!(!memory.writes().unwrap(), "not serving yet: skipped");
        memory.serving = true;
        assert!(memory.writes().unwrap());
        memory.stopped = true;
        assert!(memory.writes().is_err());
    }

    #[test]
    fn an_effort_reset_to_default_is_kept_as_default() {
        let high = "high".to_string();
        assert_eq!(kept_effort(Some(&high), true), Some(high.clone()));
        assert_eq!(kept_effort(None, true).as_deref(), Some("default"));
        // Nothing to tell apart: Claude's default is what it starts with.
        assert_eq!(kept_effort(None, false), None);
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
}
