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
use std::sync::{Arc, Mutex, MutexGuard, Weak};
use std::thread;
use std::time::{Duration, Instant};

use h7_core::swap::Fence;
use h7_core::{Change, Core, Fate, NewThread, Phase, Sent, Session, Snapshot, Update};
use h7_lua::{ClientView, StoreBook, Ui, UiPiece};
use h7_protocol::{
    BackendEntry, Background, Chat, ErrorCode, Event, SendResult, SendState, ServerMessage,
    SessionInfo, Slot, caps,
};

use crate::conn::{self, Attach, ClientInfo, Conn};
use crate::events::{self, Blocks, Status};
use crate::health;
use crate::kept::{self, Kept, KeptFork, Receipt, Settle};
use crate::lock_timing::{Timed, TimedMutex};
use crate::log;
use crate::plugins::{Plugins, Shown, TurnFacts, client_view};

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

/// How long a step of `chats.json` that failed waits before it is tried
/// again (see [`Hub::settle_pending`]).
const SETTLE_RETRY: Duration = Duration::from_secs(5);

/// How long [`Hub::send`] waits for a message to be written to the agent's
/// input before it replies `sending` rather than `accepted`.
const WRITE_WAIT: Duration = Duration::from_secs(2);

/// How long a turn's message is waited for, off the events' way, to be
/// written to the agent's input (see [`Hub::when_written`]).
const TURN_WRITE_WAIT: Duration = Duration::from_secs(60);

/// How long a save waits for the transcripts to have what their threads
/// said: past it they are saved as they are.
const CATCH_UP: Duration = Duration::from_secs(1);

pub struct Hub {
    /// The hub itself, for work it hands to threads of their own.
    me: Weak<Hub>,
    pub core: Arc<Core>,
    pub plugins: Plugins,
    /// Schema 3 plugins, each in its own VM (the plugin API v2).
    pub plugins_v2: crate::plugins_v2::Runtime,
    /// H7's MCP server for each launch, and its tokens (design spec 10).
    pub mcp: Arc<crate::mcp::Launcher>,
    /// Where plugins with the `presence` permission show what you do (Discord).
    pub presence: Arc<dyn crate::presence::PresenceProvider>,
    /// Plugin views in each window: segments in the bars, decorations
    /// and custom rows in the transcript.
    pub surfaces: crate::surfaces::Surfaces,
    state: TimedMutex<State>,
    /// Held while opening a stored chat, so two clients get one session,
    /// and while a session ends, so its chat never has two `claude`s: a
    /// new session for it starts once the old `claude` has stopped.
    opening: TimedMutex<()>,
    /// Wakes the thread that tells every client what changed.
    news: News,
    /// The threads as last kept. Taken before `state`, never while
    /// holding it.
    memory: TimedMutex<Memory>,
    /// This server's epoch (see [`kept`]): its new threads' ids are
    /// `s{epoch}-{n}`.
    epoch: u64,
    /// A client asked the server to stop: no other request is served.
    stopping: AtomicBool,
    /// Every queue is held (see [`Hub::hold_queues`]): a session added
    /// since (a plugin's, in the background) is held as it comes. Set
    /// under `state`'s lock.
    queues_held: AtomicBool,
    /// Whether `claude` can fork at a message (see [`ForkProbes`]).
    forks_at: Mutex<ForkProbes>,
    /// What the windows were last told of H7's health (a full disk, low
    /// memory): taken after the hub's lock, never before it.
    health: Mutex<health::Told>,
    /// Why chats.json, kept in memory for lack of room, could not be
    /// written last time, if it could not: said once.
    chats_failed: Mutex<Option<String>>,
    /// The same for a settings edit (config.toml).
    config_failed: Mutex<Option<String>>,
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

/// The surface manager, with the test plugin's segments and decorations
/// in a test build ([`crate::surfaces::test_segments`],
/// [`crate::surfaces::test_decorations`]).
fn test_surfaces() -> crate::surfaces::Surfaces {
    let surfaces = crate::surfaces::Surfaces::new();
    for segment in crate::surfaces::test_segments() {
        if let Err(why) = surfaces.set(segment) {
            log::write(format!("H7_TEST_SEGMENTS: {why}"));
        }
    }
    for decoration in crate::surfaces::test_decorations() {
        if let Err(why) = surfaces.decorate(decoration) {
            log::write(format!("H7_TEST_DECORATIONS: {why}"));
        }
    }
    surfaces
}

/// The rows of a thread's log at `seq`, for the surface manager.
fn thread_rows(session_id: &str, seq: u64, log: &[Arc<Event>]) -> crate::surfaces::Thread {
    crate::surfaces::Thread {
        session_id: session_id.to_string(),
        seq,
        rows: crate::surfaces::chat_rows(session_id, log),
    }
}

/// Whether a `claude` can fork at a message.
#[derive(Default)]
struct ForkProbes {
    /// By its file (links resolved), the environment and the folder
    /// `--help` ran in (the thread's when trusted): a shim (asdf, mise,
    /// Volta) is one file that picks a `claude` by its variables and its
    /// folder.
    by_file: BTreeMap<ProbeKey, Probed>,
    /// The last answer for what a thread keeps of its shell and its
    /// folder: what a fork reads, with no disk access on the plugin's
    /// thread. An error: the thread's launch finds no `claude`. Only
    /// threads still held (and the server's own) are kept. With the
    /// `claude` config.toml named then (see `Core::session_program`): an
    /// answer for another one is not used, as `[backends.claude].program`
    /// can change while H7 runs.
    by_thread: Vec<(ThreadKey, PathBuf, Result<bool, String>)>,
    /// Threads waiting to be asked about, in order, each once.
    queue: VecDeque<(ThreadKey, Option<Session>)>,
    /// A thread asks the queue's (see [`Hub::probe_forks_later`]).
    asking: bool,
}

/// What a thread keeps of its shell, and its folder.
type ThreadKey = (Option<h7_core::ThreadEnv>, PathBuf);

/// A `claude` file, the environment, and the folder `--help` runs in.
type ProbeKey = (PathBuf, h7_core::env::Changes, PathBuf);

/// What `claude --help` said, and when.
struct Probed {
    has: bool,
    at: Instant,
    /// When the file and the folder were last changed then: a new
    /// install, or a project file a shim reads, means asking again.
    changed: (Option<std::time::SystemTime>, Option<std::time::SystemTime>),
}

/// How long an answer of `claude --help` holds, with its file and its
/// folder unchanged: a shim may read a project file the folder's time
/// does not show changed.
const PROBE_FRESH: Duration = Duration::from_secs(60);

/// When `file` and folder `dir` were last changed.
fn changed_at(
    file: &Path,
    dir: &Path,
) -> (Option<std::time::SystemTime>, Option<std::time::SystemTime>) {
    let modified = |p: &Path| std::fs::metadata(p).and_then(|m| m.modified()).ok();
    (modified(file), modified(dir))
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
    /// Threads the last server held that this one could not reopen: kept
    /// as they were.
    unopened: Vec<Kept>,
    /// Closed threads of backends whose chats only H7 keeps (see
    /// [`kept::CLOSED`]), newest last.
    closed_threads: Vec<Kept>,
    /// `closed_threads` changed since it was last written.
    closed_threads_changed: bool,
    /// Why the last save could not write `closed_threads`, if it could not.
    closed_threads_failed: Option<String>,
    /// What the last save read the list from (see [`Hub::tell`]).
    saved: Option<Saved>,
    /// Threads are written: the last server's are all held again, and
    /// this one does not stop.
    serving: bool,
    /// The server stops: the threads were written for the last time.
    stopped: bool,
    /// Why the last write failed, if it did: it is tried again, and the
    /// same error is logged once.
    failed: Option<String>,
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

impl Memory {
    /// Adds `thread` to the closed ones, in place of an earlier record of
    /// it: the next save writes them.
    fn keep_closed(&mut self, mut thread: Kept) {
        thread.interrupted = false;
        thread.background = None;
        thread.plugin_bypass = false;
        self.closed_threads.retain(|t| !t.same_thread(&thread));
        self.closed_threads.push(thread);
        let over = (self.closed_threads.len()).saturating_sub(kept::MAX_CLOSED);
        self.closed_threads.drain(..over);
        self.closed_threads_changed = true;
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
    /// The clients that sent `ui.load`: the windows that draw a theme.
    ui_loaded: std::collections::BTreeSet<u64>,
    /// Sessions removed since every client last heard.
    removed: Vec<String>,
    /// Kept threads that could not be held again: the first window to
    /// say hello is told.
    unopened: Vec<String>,
    /// The notices of the 0.4 home's upgrade: the first window on a
    /// thread hears them (before, its first thread's transcript would
    /// replace them), and the home stops keeping them.
    upgrade: Vec<String>,
    /// Warnings a window not yet on a thread has not heard (its first
    /// thread's transcript would replace them): sent once it is on one.
    unheard: BTreeMap<u64, Vec<String>>,
    /// Windows that heard the notice of the disk filling, until it has
    /// room again: each hears it once an outage.
    disk_heard: BTreeSet<u64>,
    /// Clients the scripts heard join (`client_joined`): only they are
    /// heard to leave.
    joined: BTreeSet<u64>,
    /// Each client instance's last connection (protocol 7), oldest
    /// first: a reconnect names the connection it had.
    instances: VecDeque<(String, u64)>,
    /// The version `h7 update` has ready, and its connection: it waits
    /// for every thread to be idle (`server.update_ready`).
    update: Option<(u64, String)>,
}

/// Tells every client that reads `update_ready` which version waits to
/// be switched to (none: no update waits any more).
fn update_ready(state: &State, version: Option<&str>) {
    let message = ServerMessage::UpdateReady {
        version: version.map(str::to_string),
    };
    let line = conn::line(&message);
    for conn in state.conns.values().filter(|c| c.has(caps::UPDATE)) {
        conn.send_line(Arc::clone(&line));
    }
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
    /// Its context chips as windows last got them: set with the send,
    /// under the lock, so a window that comes meanwhile gets them too.
    chips: Vec<h7_core::Chip>,
    /// Ids the chat had before, if Claude gave it a new one on resume, and
    /// every other chat of a thread that changed agent.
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
    /// What it keeps of the shell that opened it, as its session has it
    /// (set before it is added; kept for the next server).
    env: Option<h7_core::ThreadEnv>,
    /// Open approvals whose input was cut to send: they cannot be edited.
    cut: BTreeSet<String>,
    /// Tool output as a client without `output.delta` takes it.
    whole: events::WholeLines,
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
    /// The thread that passes the session's events on (see
    /// [`Hub::forward`]): the server's stop waits for it.
    forward: Option<thread::JoinHandle<()>>,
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
    /// What a thread it makes keeps of the opening shell (see
    /// `h7_core::env`), not pinned yet. A thread held already keeps its
    /// own.
    pub env: Option<h7_core::ThreadEnv>,
}

/// A request that failed: its error code and message.
pub type Failure = (ErrorCode, String);

/// How long opening a thread waits for its environment's Node to be
/// pinned (see `ThreadEnv::pinned`), which reads each PATH folder.
const PIN_WAIT: Duration = Duration::from_secs(2);

/// `env`, for a new thread, pinned: waited for at most [`PIN_WAIT`], so a
/// PATH folder on a drive that does not answer never holds the window
/// opening it. Past that, as it is.
fn pinned(env: h7_core::ThreadEnv) -> h7_core::ThreadEnv {
    env.pinned_within(PIN_WAIT)
}

/// Where a plugin started a background session: the folder its scripts
/// ran for, and the session, if any.
#[derive(Debug, Clone)]
pub struct Origin {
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
            failed: None,
            unopened: Vec::new(),
            closed_threads: held.closed_threads.clone(),
            closed_threads_changed: false,
            closed_threads_failed: None,
            saved: None,
        };
        let hub = Arc::new_cyclic(|hub| {
            let teller = hub.clone();
            thread::spawn(move || tell(teller, woken));
            let presence = crate::presence::start(&core);
            // v2 first: v1 skips the folders it runs.
            let plugins_v2 = crate::plugins_v2::Runtime::start(hub.clone(), core.h7_home());
            let mcp = Arc::new(crate::mcp::Launcher::new(hub.clone(), core.h7_home()));
            Hub {
                me: hub.clone(),
                mcp,
                plugins: Plugins::start(
                    hub.clone(),
                    Arc::clone(&core),
                    Arc::clone(&presence),
                    stores,
                    plugins_v2.folders(),
                ),
                plugins_v2,
                presence,
                surfaces: test_surfaces(),
                core,
                state: TimedMutex::new("hub.state", State::default()),
                opening: TimedMutex::new("hub.opening", ()),
                news: News(wake),
                memory: TimedMutex::new("hub.memory", memory),
                epoch: held.epoch,
                stopping: AtomicBool::new(false),
                queues_held: AtomicBool::new(false),
                forks_at: Mutex::default(),
                health: Mutex::default(),
                chats_failed: Mutex::default(),
                config_failed: Mutex::default(),
                settling: Mutex::default(),
                closed_steps: Mutex::default(),
                fates: Mutex::default(),
            }
        });
        // Once the hub is whole: the sweeper looks at it at once.
        let sweeper = Arc::downgrade(&hub);
        thread::spawn(move || sweep(sweeper, idle_timeout()));
        hub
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
    pub(crate) fn background_ended(&self, session_id: &str, ends: Vec<serde_json::Value>) {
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
            (self.plugins).about(Some(origin.cwd.clone()), from.clone(), event);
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
        let pa = std::time::Instant::now();
        let events = session.listen();
        let log = stored_log(&session);
        eprintln!("H7PROF add stored_log {:?}", pa.elapsed());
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
        let env = session.env();
        // Its PATH (the shell's, or its folder file's) may pick another
        // `claude`: asked now, so a fork at a message need not wait.
        eprintln!("H7PROF add before probe {:?}", pa.elapsed());
        self.probe_forks_later(Some(session.clone()));
        eprintln!("H7PROF add after probe {:?}", pa.elapsed());
        let log: Vec<Arc<Event>> = log.into_iter().map(Arc::new).collect();
        let seq = log.len() as u64;
        let log = match snapshot.asleep() {
            true => Log::Unread { since: log },
            false => Log::Read(log),
        };
        // Its approvals go through the plugins' hooks, v1's then v2's,
        // which can only narrow them (see `h7_core::gate`).
        let thread = Arc::new(std::sync::OnceLock::new());
        let v1 = self.plugins.policy(Arc::clone(&thread));
        session.set_policy(self.plugins_v2.core().policy(v1, Arc::clone(&thread)));
        // Each launch gets H7's MCP server when a plugin serves it tools.
        let tools: Arc<dyn h7_core::McpTools> = self.mcp.clone();
        session.set_mcp(tools, Arc::clone(&thread));
        eprintln!("H7PROF add before state {:?}", pa.elapsed());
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
            chips: session.chips(),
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
            env,
            cut: BTreeSet::new(),
            whole: events::WholeLines::default(),
            announce: false,
            news: self.news.clone(),
            forward: None,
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
        eprintln!("H7PROF add inserted {:?}", pa.elapsed());
        self.refresh(&id);
        eprintln!("H7PROF add refreshed {:?}", pa.elapsed());
        if let Some(session) = self.session(&id) {
            self.plugins.opened(&id, session);
        }
        eprintln!("H7PROF add opened {:?}", pa.elapsed());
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
        let forward = thread::spawn(move || hub.forward(&session_id, events, status, facts));
        if let Some(live) = self.state().sessions.get_mut(&id) {
            live.forward = Some(forward);
        }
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
    /// is done too, as for a thread held. A thread whose transcript only H7
    /// has is a closed thread once its folder is gone.
    pub fn reopen(
        self: &Arc<Self>,
        mut threads: Vec<Kept>,
        closed: Vec<kept::Closed>,
        probe: bool,
    ) {
        // Asked now, off every other thread: a plugin's fork at a message
        // then never waits for `claude --help`, and chats get the flags
        // this `claude` lists. Finding `claude` (a PATH search on Windows)
        // is on that thread too: clients are not served until this returns.
        // Without `probe` (a self-test, which serves nobody) it is never
        // asked.
        if probe {
            let prober = Arc::downgrade(self);
            thread::spawn(move || {
                if let Some(hub) = prober.upgrade() {
                    // Asks `claude --help` what launches may add. Switched
                    // off, it does nothing, not even look for `claude`.
                    if h7_claude::ClaudeBackend::subagent_text_on() {
                        h7_claude::ClaudeBackend::new(hub.core.claude_program()).start_probe();
                    }
                }
            });
            self.probe_forks_later(None);
        }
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
            // Only of threads on Claude: it never writes another agent's
            // chat, and one that changed agent goes on without its chat
            // (see [`Hub::mend`]).
            for thread in (threads.iter_mut())
                .filter(|t| t.swap.is_none() && t.backend == h7_core::backends::DEFAULT)
            {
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
                    // v2 thread stores go back with it.
                    self.plugins_v2.core().storage.chat_moved(to, &step.from);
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
        let mut extras = self.core.chat_extras();
        // Rules the user wrote that allow nothing: the first window hears
        // why, as it does of threads that could not be reopened.
        for why in self.core.config_allow_errors() {
            let notice = format!("[approvals] allow: {why}; it allows nothing");
            log::write(format!("config.toml {notice}"));
            self.state().unopened.push(notice);
        }
        // Install rules of plugins removed from a shell, or of tools an
        // update made no longer read-only, are taken back.
        match crate::pkg::prune_install_rules_now(self.core.h7_home()) {
            Ok(gone) => (gone.iter()).for_each(|rule| {
                log::write(format!(
                    "config.toml [approvals] allow: {rule} taken back (its plugin is gone or the tool is not read-only)"
                ));
            }),
            Err(e) => log::write(format!("install rules not pruned: {e}")),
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
        for kept in threads {
            let mut thread = kept.clone();
            // Its first chat id was kept before Claude wrote the chat, and
            // the server stopped first: held again as a new thread, which
            // says so, with its receipts. Not one with a turn that ended
            // (`accepted`): Claude wrote that chat, and has since removed
            // it (its cleanup of old chats, or the user).
            let gone = (thread.fork.is_none() && !thread.chat_id.is_empty())
                && thread.swap.is_none()
                && thread.backend == h7_core::backends::DEFAULT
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
            let chat = thread.chat().to_string();
            // A new thread a message was sent to, or queued for, before
            // Claude named its chat: held again, with its receipts and its
            // queue.
            let fresh = chat.is_empty() && (!thread.sends.is_empty() || !thread.queued.is_empty());
            if chat.is_empty() && !fresh {
                log::write("a kept thread has no chat and forks none: not held again");
                continue;
            }
            if kept::folder_gone(&thread.cwd) {
                // Its messages are not dropped with it: they wait, to be
                // read and withdrawn (or sent, if the folder comes back).
                if thread.queued.is_empty() {
                    log::write(format!(
                        "chat {chat}: its folder {} is gone, not held again",
                        thread.cwd.display()
                    ));
                    // Claude has its own chats; of any other thread only H7
                    // has what was said. It stays listed, as a closed one.
                    if !thread.chat_id.is_empty()
                        && (thread.swap.is_some() || thread.transcript_file.is_some())
                    {
                        // Its transcript is read again when it is opened.
                        thread.recovery_error = None;
                        self.memory().keep_closed(thread);
                    }
                    continue;
                }
                log::write(format!(
                    "chat {chat}: its folder {} is gone; held again for its queue",
                    thread.cwd.display()
                ));
            }
            // Unknown when its backend is not configured: reopening it then
            // fails and keeps it as it was.
            let (backend, ..) = thread.runs_on();
            let caps = self.core.backend_caps(backend);
            if caps.as_ref().is_some_and(|caps| !caps.resume) {
                log::write(format!(
                    "chat {chat}: {backend} cannot resume a chat, not held again"
                ));
                continue;
            }
            // `stored` lists Claude's own chats: only a Claude thread can be
            // found gone there, whatever another backend's caps say. One that
            // changed agent goes on without it: H7 has the conversation.
            if self.mend(&mut thread, stored.as_ref(), &extras) {
                extras = self.core.chat_extras();
            }
            if !fresh
                && thread.swap.is_none()
                && thread.backend == h7_core::backends::DEFAULT
                && stored.as_ref().is_some_and(|ids| !ids.contains(&chat))
            {
                if thread.queued.is_empty() {
                    log::write(format!(
                        "chat {chat}: Claude no longer has it, not held again"
                    ));
                    continue;
                }
                // Its messages are not lost with it (its first turn said
                // its id, but the server stopped before Claude wrote the
                // chat; or the chat a fork forks is gone): they wait, and
                // go in a new chat.
                log::write(format!(
                    "chat {chat}: Claude does not have it; held again for its queue, \
                     in a new chat"
                ));
                thread.chat_id.clear();
                thread.aliases.clear();
                thread.settle.clear();
                thread.fork = None;
            }
            let naming = match &thread.fork {
                // Not started: no chat of its own to read a name from.
                Some(fork) => Naming {
                    chat_id: None,
                    name: fork.name.clone(),
                    pinned: false,
                    claude_title: None,
                },
                // A new chat: none to read a name from either.
                None if thread.chat_id.is_empty() => Naming {
                    chat_id: None,
                    name: None,
                    pinned: false,
                    claude_title: thread.title.clone(),
                },
                None => {
                    let extra = extras.get(&thread.chat_id).cloned().unwrap_or_default();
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
                    // As it was before it was mended, for the next server.
                    let record = match kept.swap.is_some() {
                        true => kept,
                        false => thread.clone(),
                    };
                    self.memory().unopened.push(record);
                    log::write(format!("cannot reopen chat {chat}: {e}"));
                    let title = (thread.title.as_deref())
                        .or(thread.fork.as_ref().and_then(|f| f.name.as_deref()))
                        .or(thread.background.as_ref().map(|b| b.name.as_str()))
                        .unwrap_or(&chat);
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
        let cwd = thread.cwd.clone();
        let (session, mut transcript) = match &thread.fork {
            // A fork not started yet forks again when its first message
            // goes. Dormant too: its folder may not be reachable now.
            Some(fork) => (
                (self.core).dormant_fork(&fork.of, fork.at.clone(), cwd),
                swapping::kept_transcript(thread),
            ),
            // One kept with no chat (a new thread whose chat its agent never
            // named, messages sent or queued in it) starts a new one.
            None if thread.chat_id.is_empty() => {
                let session = match thread.backend.as_str() {
                    h7_core::backends::DEFAULT => self.core.open(h7_core::Open::New(cwd))?,
                    backend => self.core.start_thread(cwd, Some(backend))?.session,
                };
                (session, swapping::kept_transcript(thread))
            }
            // Dormant: its chat is read, and its driver started, once used.
            None => self.restore(thread)?,
        };
        let (_, model, effort) = thread.runs_on();
        session.set_env(thread.env.clone());
        session.set_rules(thread.rules.clone());
        session.set_cost(thread.cost_usd);
        // Shared with what the hub keeps: no text is copied.
        session.set_queue(thread.queued.clone(), thread.queue_next);
        if let Some(model) = model {
            session.set_model(model)?;
        }
        // Approvals stay off only for a thread a plugin started so, while
        // that plugin may still turn them off; any other comes back in the
        // config's mode.
        let by = thread.background.as_ref().map(|b| b.by.as_str());
        let bypass = thread.plugin_bypass && self.may_bypass(by);
        if let Some(mode) = &thread.mode
            && (mode != BYPASS || bypass)
        {
            session.set_mode(mode)?;
        }
        if let Some(effort) = effort {
            session.restore_effort(effort);
        }
        // A file from before it was kept: when the chat last changed.
        let since_ms = (thread.since_ms).or_else(|| {
            let (chat, _) = self
                .core
                .chat(Some(thread.chat()).filter(|c| !c.is_empty())?)?;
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
        // A new thread, or a fork not started yet, has no chat of its own:
        // a turn the server cut short left nothing to go on with, and its
        // first message must be sent again. Its receipts stay, `unknown`:
        // the agent may have had it, so the same id is not sent again. A
        // message still in its queue (kept with it) stays `queued`.
        let chatless = thread.fork.is_some() || thread.chat_id.is_empty();
        let sends = match chatless {
            true => kept::chatless(&thread.sends, &thread.queued),
            false => kept::after_restart(&thread.sends, &thread.queued),
        };
        // What this restart found: a turn cut short with nothing kept of
        // it, or messages on their way (or queued, and not kept in the
        // queue) when the server stopped. A warning an earlier restart
        // left, that no window has seen and no message answered, is shown
        // again.
        let lost = chatless && (thread.interrupted || sends != thread.sends);
        let unsure = (thread.sends.iter().zip(&sends))
            .filter(|(was, now)| {
                matches!(was.state, SendState::Sending | SendState::Queued)
                    && now.state == SendState::Unknown
            })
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
            // Its first message went, though no chat says so: it is not
            // an empty thread to drop (while "send now" has its only
            // queued message out, say).
            if thread.chat_id.is_empty() && thread.fork.is_none() {
                live.first_user = Some(thread.title.clone().unwrap_or_default());
            }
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
        // Listed with what was just set.
        self.refresh(&id);
        // Something of it could not be kept.
        if let Some(text) = &thread.notice {
            self.publish(&id, vec![warning_notice(text)]);
        }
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

    /// Whether plugin `by` (if any) may still turn approvals off.
    fn may_bypass(&self, by: Option<&str>) -> bool {
        by.is_some_and(|by| crate::plugins::may_bypass(&self.core, by))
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
        if plugin_bypass && self.may_bypass(by.as_deref()) {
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
    /// [`Hub::shutdown`] once more; [`Hub::send`], [`Hub::read_status`]
    /// and [`Hub::follow_chat`] call it before a step a crash must not
    /// undo, and so need to know it failed. An error if the write failed
    /// (logged): the threads stay in memory, to be written again soon.
    pub fn save(&self) -> std::io::Result<()> {
        self.save_in(&mut self.memory(), &BTreeMap::new())
    }

    /// [`Hub::save`], once the transcripts H7 keeps have what their threads
    /// said (see [`Hub::caught_up`]): what the news thread and the server's
    /// stop call, so what stays on disk is whole. Never with a lock of the
    /// hub held, nor on the thread of [`Hub::forward`].
    fn save_caught_up(&self) -> std::io::Result<()> {
        let caught_up = self.caught_up();
        self.save_in(&mut self.memory(), &caught_up)
    }

    /// [`Hub::save`], with the memory held by the caller. `caught_up`: the
    /// snapshots whose threads' logs have all they tell of (see
    /// [`to_record`]).
    fn save_in(
        &self,
        memory: &mut Memory,
        caught_up: &BTreeMap<String, Snapshot>,
    ) -> std::io::Result<()> {
        let t0 = std::time::Instant::now();
        let out = self.save_in_x(memory, caught_up);
        if t0.elapsed() > std::time::Duration::from_millis(20) {
            eprintln!("H7PROF save_in held memory {:?}", t0.elapsed());
        }
        out
    }

    fn save_in_x(
        &self,
        memory: &mut Memory,
        caught_up: &BTreeMap<String, Snapshot>,
    ) -> std::io::Result<()> {
        if !memory.writes()? {
            return Ok(());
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
        let configured = self.core.default_effort().is_some();
        let mut queues: Vec<(String, KeptQueue)> = Vec::new();
        let (mut threads, saved) = {
            let mut state = self.state();
            // What the list was taken from: the news sent next tells only
            // that much (see [`Hub::tell`]).
            let saved = Saved {
                sessions: state.sessions.keys().cloned().collect(),
                removed: state.removed.len(),
            };
            let threads: Vec<Kept> = (state.sessions.iter_mut())
                .filter_map(|(id, live)| {
                    let latest = (now.get(id))
                        .filter(|now| now.version >= live.snapshot.version)
                        .unwrap_or(&live.snapshot);
                    if live.kept_queue.is(latest) {
                        live.keeping = false;
                    }
                    // Its queue is that of `latest`.
                    let snapshot = to_record(live, latest, caught_up.get(id));
                    queues.push((id.clone(), KeptQueue::of(snapshot)));
                    kept_of(id, live, snapshot, configured)
                })
                .collect();
            (threads, saved)
        };
        // Threads the last server held that this one could not reopen
        // (their backend not configured now, say) stay kept as they were.
        threads.extend(memory.unopened.iter().cloned());
        let closed: Vec<kept::Closed> = (self.closed_steps().iter())
            .map(|c| kept::Closed {
                chat_id: c.chat.clone(),
                settle: c.settle.clone(),
            })
            .collect();
        if threads != memory.written || closed != memory.closed || memory.closed_threads_changed {
            #[cfg(test)]
            tests::before_write();
            let home = self.core.h7_home();
            let written = kept::write_with_closed(
                home,
                self.epoch,
                &threads,
                &closed,
                &memory.closed_threads,
            );
            let closed_threads = match written {
                Ok(closed_threads) => closed_threads,
                Err(e) => {
                    let why = e.to_string();
                    // Tried again soon: the same error is said once.
                    if memory.failed.as_ref() != Some(&why) {
                        log::write(format!("cannot keep the threads: {why}"));
                    }
                    memory.failed = Some(why);
                    // The file still has each queue kept before, and each
                    // thread closed since: the news tells no window it is
                    // gone (a crash would bring it back) until a save that
                    // drops it gets through.
                    for live in self.state().sessions.values_mut() {
                        live.keeping = false;
                    }
                    let removed = (memory.saved.as_ref()).map_or(0, |s| s.removed);
                    memory.saved = Some(Saved {
                        removed: removed.min(saved.removed),
                        ..saved
                    });
                    return Err(e);
                }
            };
            // The closed list alone may fail: it is written again with the
            // next save. Said once, as each save comes here then.
            // Each error is said once while it lasts: a save cut at its
            // rename and the reads after it fail differently.
            memory.closed_threads_changed = closed_threads.is_err();
            match closed_threads {
                Ok(closed_threads) => {
                    memory.closed_threads = closed_threads;
                    memory.closed_threads_failed = None;
                }
                Err(e) => {
                    let why = e.to_string();
                    if memory.closed_threads_failed.as_ref() != Some(&why) {
                        log::write(format!("cannot keep the closed threads: {why}"));
                    }
                    memory.closed_threads_failed = Some(why);
                }
            }
            memory.written = threads;
            memory.closed = closed;
        } else if memory.failed.is_some() {
            // Nothing left to write (a change undone, a thread closed):
            // threads.json no longer waits for room.
            h7_core::atomic::note(&kept::path(self.core.h7_home()), &Ok(()));
        }
        memory.failed = None;
        // Kept: the news may tell it.
        memory.saved = Some(saved);
        let mut state = self.state();
        for (id, queue) in queues {
            if let Some(live) = state.sessions.get_mut(&id) {
                live.kept_queue = queue;
                live.keeping = false;
            }
        }
        Ok(())
    }

    /// H7's writes started failing for lack of room, or got through
    /// again (see [`h7_core::atomic::take_changes`]): the news thread
    /// tells the windows. Called on whichever thread wrote, so it takes
    /// no lock.
    pub fn disk_changed(&self) {
        self.news.wake();
    }

    /// Tells every window of the disk's changes it has not heard, in
    /// order, each once: a notice, and the status line. A window that
    /// comes later hears what holds: the status line when it says hello
    /// (see [`Hub::greet`]), the notice on its first thread.
    fn tell_disk(&self) {
        let news = {
            // The hub's lock first, as [`Hub::greet`] takes them.
            let mut state = self.state();
            let mut told = self.health();
            let news = health::news(told.disk_full, &h7_core::atomic::take_changes());
            let Some(&now) = news.last() else {
                return;
            };
            let State {
                conns,
                attached,
                disk_heard,
                ..
            } = &mut *state;
            let windows: Vec<&Conn> = conns.values().filter(|c| c.is_window()).collect();
            // Not yet on a thread, a window would lose the notice with
            // what it shows: it hears what holds then (see [`Hub::attach`]).
            let on_thread = |conn: &&&Conn| attached.contains_key(&conn.id);
            for &full in &news {
                for conn in windows.iter().filter(on_thread) {
                    conn.send(health::disk_notice(full));
                }
            }
            // Room again: the next outage is news to every window.
            if news.contains(&false) {
                disk_heard.clear();
            }
            if now {
                disk_heard.extend(windows.iter().filter(on_thread).map(|c| c.id));
            }
            told.disk_full = now;
            for conn in &windows {
                conn.send(told.status());
            }
            news
        };
        // Logged once the locks are let go: no file I/O under them.
        for full in news {
            log::write(health::disk_text(full).to_string());
        }
    }

    /// Notes whether memory is low now; every window's status line says
    /// so while it is.
    fn check_memory(&self) {
        let was = self.health().memory_low;
        let Some(low) = health::memory_low(was) else {
            return;
        };
        if was == low {
            return;
        }
        {
            let state = self.state();
            let mut told = self.health();
            if told.memory_low == low {
                return;
            }
            told.memory_low = low;
            for conn in state.conns.values().filter(|c| c.is_window()) {
                conn.send(told.status());
            }
        }
        // Not under the locks: no file I/O there.
        log::write(health::memory_text(low).to_string());
    }

    /// Writes config.toml if a settings edit waits in memory for room.
    /// False while one still waits. One the file changed under (by hand)
    /// is dropped: the later change wins.
    fn write_config(&self) -> bool {
        let written = self.core.write_unwritten_config();
        let mut failed = self.config_failed.lock().unwrap_or_else(|p| p.into_inner());
        match written {
            Ok(()) => {
                *failed = None;
                true
            }
            // The windows hear of it (see [`Hub::tell_dropped`]).
            Err(h7_core::config::ConfigError::Stale { .. }) => {
                *failed = None;
                true
            }
            Err(e) => {
                let why = e.to_string();
                if failed.as_ref() != Some(&why) {
                    log::write(format!("cannot keep a settings change: {why}"));
                }
                *failed = Some(why);
                false
            }
        }
    }

    /// Tells every window, and the log, of a change kept in memory for
    /// lack of room that was dropped because its file changed on disk
    /// meanwhile (by hand, or `h7-server config`): that later change
    /// holds, and the user may want to make theirs again.
    fn tell_dropped(&self) {
        let home = self.core.h7_home();
        let mut lost = Vec::new();
        if h7_core::config::take_dropped(home) {
            lost.push(health::dropped_text("config.toml", "a settings change"));
        }
        if let Some(shown) = self.core.take_dropped_chats() {
            lost.push(health::dropped_text(
                "chats.json",
                "chat names, pins or plugin data",
            ));
            self.read_naming_again(&shown);
        }
        if lost.is_empty() {
            return;
        }
        {
            let mut state = self.state();
            let State {
                conns,
                attached,
                unheard,
                ..
            } = &mut *state;
            for conn in conns.values().filter(|c| c.is_window()) {
                // Not yet on a thread, a window would lose the warning
                // with what it shows: it hears it on its first thread.
                if !attached.contains_key(&conn.id) {
                    unheard.entry(conn.id).or_default().extend(lost.clone());
                    continue;
                }
                for text in &lost {
                    conn.send(warning(text));
                }
            }
        }
        // Not under the lock: no file I/O there.
        for text in lost {
            log::write(text);
        }
    }

    /// chats.json is read again (the change kept in memory, `shown`, was
    /// dropped): the chats whose name or pin is no longer what a session
    /// holds or what was shown are told, as for a rename, open or not.
    fn read_naming_again(&self, shown: &h7_core::AllExtras) {
        let extras = self.core.chat_extras();
        let differs = |id: &String, name: &Option<String>, pinned: bool| {
            let extra = extras.get(id).cloned().unwrap_or_default();
            extra.name != *name || extra.pinned != pinned
        };
        let mut stale: BTreeSet<String> = (shown.iter())
            .chain(extras.iter())
            .filter(|(id, _)| {
                let was = shown.get(*id).cloned().unwrap_or_default();
                differs(id, &was.name, was.pinned)
            })
            .map(|(id, _)| id.clone())
            .collect();
        {
            let state = self.state();
            stale.extend((state.sessions.values()).filter_map(|live| {
                let id = live.naming.chat_id.as_ref()?;
                differs(id, &live.naming.name, live.naming.pinned).then(|| id.clone())
            }));
        }
        for id in stale {
            self.chat_changed(&id);
        }
    }

    /// Writes chats.json if a change to it waits in memory for room.
    /// False while one still waits. The `last` try, at stop, first waits
    /// for a write still at work (a chat moved on a forward thread), which
    /// may yet keep a change.
    fn write_chats(&self, last: bool) -> bool {
        let written = if last {
            self.core.write_unwritten_chats_last()
        } else {
            self.core.write_unwritten_chats()
        };
        let mut failed = self.chats_failed.lock().unwrap_or_else(|p| p.into_inner());
        match written {
            Ok(()) => {
                *failed = None;
                true
            }
            Err(e) => {
                let why = e.to_string();
                if failed.as_ref() != Some(&why) {
                    log::write(format!("cannot keep chats.json: {why}"));
                }
                *failed = Some(why);
                false
            }
        }
    }

    /// Sends window `conn` the health status line segment, if there is
    /// something to say. Called under the hub's lock.
    fn send_health(&self, conn: &Conn) {
        let told = *self.health();
        if conn.is_window() && !told.well() {
            conn.send(told.status());
        }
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

    fn health(&self) -> MutexGuard<'_, health::Told> {
        self.health.lock().unwrap_or_else(|p| p.into_inner())
    }

    #[track_caller]
    fn memory(&self) -> Timed<'_, Memory> {
        self.memory.lock()
    }

    /// A new thread in folder `cwd` (a plugin's `Window:NewChat`): its id.
    pub fn new_thread(self: &Arc<Self>, cwd: PathBuf) -> std::io::Result<String> {
        if !cwd.is_dir() {
            return Err(std::io::Error::other(format!(
                "{} is not a folder",
                cwd.display()
            )));
        }
        let _opening = self.opening.lock();
        // On the configured `default_backend`, as a window's new thread.
        (self.new_thread_on(cwd, None, None, None)).map_err(|(_, why)| std::io::Error::other(why))
    }

    /// Opens the stored chat `chat_id`, or finds the session that has it.
    /// A new one keeps `env`, pinned (see [`pinned`]).
    pub fn open_chat(
        self: &Arc<Self>,
        chat_id: &str,
        env: Option<h7_core::ThreadEnv>,
    ) -> std::io::Result<String> {
        // Pinned before the lock, which it would hold while it reads the
        // disk; not for a chat a thread holds, which keeps its own.
        let held = self.chat_thread(chat_id).is_some();
        let env = if held { env } else { env.map(pinned) };
        let _opening = self.opening.lock();
        if let Some(id) = self.find_chat(chat_id) {
            return Ok(id);
        }
        // Its thread ended in between.
        let env = if held { env.map(pinned) } else { env };
        // A closed thread of a backend whose chats only H7 keeps reopens on
        // that backend; any other id is Claude's.
        if let Some(thread) = self.closed_thread(chat_id) {
            return self.reopen_closed(thread);
        }
        let t0 = std::time::Instant::now();
        let session = self.core.open(h7_core::Open::Chat(chat_id.into()))?;
        eprintln!("H7PROF open_chat core.open {:?}", t0.elapsed());
        session.set_env(env);
        if let Some(warning) = self.core.backend_config_warning() {
            log::write(warning);
        }
        let t0 = std::time::Instant::now();
        let added = self.add(session);
        eprintln!("H7PROF open_chat add {:?}", t0.elapsed());
        Ok(added)
    }

    /// The closed thread kept for chat `chat_id` (or a chat that had that
    /// id), if any.
    fn closed_thread(&self, chat_id: &str) -> Option<Kept> {
        let memory = self.memory();
        (memory.closed_threads.iter().rev())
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
            memory.closed_threads.retain(|t| !t.same_thread(&thread));
            memory.closed_threads_changed = true;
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
        let t0 = std::time::Instant::now();
        let closed = self.memory().closed_threads.clone();
        eprintln!("H7PROF closed_chats memory {:?}", t0.elapsed());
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
        // Its launch finds this `claude` as the thread's own would: the one
        // the probe checked for the parent's environment and folder.
        let program = self.core.session_program();
        if spec.at_entry.is_some() {
            // Asked when the thread was taken in; never waited for here,
            // and nothing read from the disk on this thread. Asked again
            // after, off it: the folder's file or the claude may change.
            let key = (parent.env(), status.cwd.clone());
            let known = (self.forks_at.lock().unwrap_or_else(|p| p.into_inner()))
                .by_thread
                .iter()
                .find(|(k, named, _)| *k == key && *named == program)
                .map(|(_, _, answer)| answer.clone());
            self.probe_forks_later(Some(parent.clone()));
            match known {
                Some(Err(why)) => return Err(ForkError::Failed(why)),
                Some(Ok(true)) => {}
                Some(Ok(false)) => return Err(ForkError::AtUnsupported),
                None => {
                    return Err(ForkError::Failed(
                        "still finding out what this claude can do: try again in a moment".into(),
                    ));
                }
            }
        }
        let fork = (self.core)
            .fork(&chat, spec.at_entry, program)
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
        // And the environment of the shell that opened the parent.
        fork.set_env(parent.env());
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

    /// Finds out whether the `claude` a launch in `cwd` with `env` runs
    /// can fork at a message, for a thread that keeps `kept` (see
    /// [`ForkProbes`]). Asked again for each `claude` file, environment
    /// and folder once its answer is old or either changed. `--help` runs
    /// in `cwd` only when it is trusted (a shim there may pick another
    /// `claude`), else in the temp folder, with a `claude` from the PATH's
    /// absolute folders only: an untrusted folder's files never run. It reads the disk and may wait for `claude --help`:
    /// never on a thread that serves anyone. `hub` is held only while it
    /// is read or written.
    fn probe_forks_at(
        hub: &Weak<Hub>,
        kept: Option<h7_core::ThreadEnv>,
        env: h7_core::env::Changes,
        cwd: PathBuf,
    ) {
        let Some(core) = hub.upgrade().map(|hub| Arc::clone(&hub.core)) else {
            return;
        };
        // What the answer is for: a fork checks it still names this one.
        let named = core.session_program();
        // An untrusted folder's files never run: neither a `claude` on a
        // relative PATH folder (`node_modules/.bin`) nor a shim it reads.
        let (program, dir) = match core.folder_trusted(&cwd) {
            true => (core.claude_program_in(&env, &cwd), cwd.clone()),
            false => (core.claude_program_off_folder(&env), std::env::temp_dir()),
        };
        drop(core);
        let answer = program.map_err(|e| e.to_string()).map(|program| {
            let file = std::fs::canonicalize(&program).unwrap_or_else(|_| program.clone());
            let changed = changed_at(&file, &dir);
            let key = (file, env.clone(), dir.clone());
            let fresh = (hub.upgrade()).and_then(|hub| {
                let probes = hub.forks_at.lock().unwrap_or_else(|p| p.into_inner());
                (probes.by_file.get(&key))
                    .filter(|p| p.changed == changed && p.at.elapsed() < PROBE_FRESH)
                    .map(|p| p.has)
            });
            if let Some(has) = fresh {
                return has;
            }
            let has = h7_claude::help_has_in(&program, "--resume-session-at", &env, &dir);
            if let Some(hub) = hub.upgrade() {
                let at = Instant::now();
                let mut probes = hub.forks_at.lock().unwrap_or_else(|p| p.into_inner());
                probes.by_file.retain(|_, p| p.at.elapsed() < PROBE_FRESH);
                probes.by_file.insert(key, Probed { has, at, changed });
            }
            has
        });
        let Some(hub) = hub.upgrade() else {
            return;
        };
        // Only the threads still held, and the server's own.
        let here = std::env::current_dir().unwrap_or_default();
        // A session's lock is never taken under the hub's.
        let sessions: Vec<Session> = (hub.state().sessions.values())
            .map(|live| live.session.clone())
            .collect();
        let mut held: Vec<ThreadKey> = (sessions.iter())
            .map(|session| (session.env(), session.status().cwd))
            .collect();
        held.push((None, here));
        let key = (kept, cwd);
        let mut probes = hub.forks_at.lock().unwrap_or_else(|p| p.into_inner());
        probes.by_thread.retain(|(k, _, _)| held.contains(k));
        match probes.by_thread.iter_mut().find(|(k, _, _)| *k == key) {
            Some((_, was, known)) => (*was, *known) = (named, answer),
            None => probes.by_thread.push((key, named, answer)),
        }
    }

    /// [`Hub::probe_forks_at`] for `session`'s next launch (the server's
    /// own environment and folder if none), off the caller's thread:
    /// finding `claude` stats each PATH folder, and the server serves no
    /// window until its kept threads are held again. One thread asks, in
    /// turn: threads from many shells, held again at once, never start as
    /// many `claude`s; a thread already waiting is not queued again.
    fn probe_forks_later(self: &Arc<Self>, session: Option<Session>) {
        let key = match &session {
            Some(s) => (s.env(), s.status().cwd),
            None => (None, std::env::current_dir().unwrap_or_default()),
        };
        let mut probes = self.forks_at.lock().unwrap_or_else(|p| p.into_inner());
        if probes.queue.iter().any(|(k, _)| *k == key) {
            return;
        }
        probes.queue.push_back((key, session));
        if probes.asking {
            return;
        }
        probes.asking = true;
        drop(probes);
        let hub = Arc::downgrade(self);
        thread::spawn(move || {
            loop {
                let next = {
                    let Some(hub) = hub.upgrade() else { return };
                    let mut probes = hub.forks_at.lock().unwrap_or_else(|p| p.into_inner());
                    let next = probes.queue.pop_front();
                    probes.asking = next.is_some();
                    next
                };
                let Some(((kept, cwd), session)) = next else {
                    return;
                };
                let env = session.map(|s| s.launch_env()).unwrap_or_default();
                Hub::probe_forks_at(&hub, kept, env, cwd);
            }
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
    /// if there is no such session. Kept before it returns, so before the
    /// reply: a crash right after it does not bring the thread back. A
    /// write is tried twice; then the close stands (logged) and the news
    /// thread tries again.
    pub fn close(&self, session_id: &str) -> bool {
        if !self.end(session_id, false) {
            return false;
        }
        let kept = (0..2).any(|_| self.save().is_ok());
        if !kept {
            self.news.wake();
        }
        true
    }

    /// Ends session `session_id` the way [`Hub::close`] does; with
    /// `if_empty`, only if it is empty (see [`empty`]) and no window is
    /// on it: what is left when the last window leaves. True if it ended.
    fn end(&self, session_id: &str, if_empty: bool) -> bool {
        let _opening = self.opening.lock();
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
        let caught_up = passed(fence.as_ref(), Instant::now() + CATCH_UP).then(|| now.clone());
        self.keep_queue(session_id, &now, 1);
        let configured = self.core.default_effort().is_some();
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
        // Its chat stays in Claude's files and the chat list: what
        // chats.json must still do for it is done all the same, and kept
        // in threads.json in its place (taken with the thread, so no write
        // has neither). Steps done go too: Claude may not have written
        // the chat they went to yet, and a crash takes them back.
        // Not one that changed agent: its closed record has them, and the
        // chats its name may still be on (see [`Hub::mend`]).
        let left = match live.snapshot.swap {
            Some(_) => Vec::new(),
            None => live.settle.clone(),
        };
        if let (Some(chat), false) = (live.naming.chat_id.clone(), left.is_empty()) {
            self.closed_steps().push(ClosedSteps {
                session_id: session_id.into(),
                chat,
                settle: left,
                failed: None,
            });
        }
        if let Some(memory) = memory.as_mut()
            && let snapshot = to_record(&live, &live.snapshot, caught_up.as_ref())
            && let Some(mut thread) = kept_of(session_id, &live, snapshot, configured)
            // One with no chat cannot be listed, or found again.
            && !thread.chat_id.is_empty()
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
        // Only a window still on it: one that moved on keeps its new views.
        for conn in live.clients.keys() {
            self.surfaces.leave(*conn, session_id);
        }
        self.news.wake();
        live.seq += 1;
        for conn in live.clients.values() {
            conn.send(ServerMessage::Event {
                session_id: session_id.into(),
                seq: seq_for(&live, conn),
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
            return self
                .open_chat(&chat_id, target.env)
                .map_err(|e| match e.kind() {
                    std::io::ErrorKind::NotFound => (ErrorCode::NotFound, e.to_string()),
                    _ => (ErrorCode::Internal, e.to_string()),
                });
        }
        self.new_thread_on(target.cwd, None, None, target.env.map(pinned))
    }

    /// A new, empty thread in folder `cwd` on `backend`, or on the
    /// configured `default_backend` if `None`, named `name` if given, with
    /// `env` (see `h7_core::env`). Its id. A `BadRequest` for a folder that
    /// is not one, or a backend that is unknown, disabled or misconfigured.
    fn new_thread_on(
        self: &Arc<Self>,
        cwd: PathBuf,
        backend: Option<&str>,
        name: Option<String>,
        env: Option<h7_core::ThreadEnv>,
    ) -> Result<String, Failure> {
        let new = self.thread_on(cwd, backend)?;
        new.session.set_env(env);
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
        let resolved = self.core.resolved_backends();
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
    ///
    /// `full`: the window has nothing of the thread, even if it is on it.
    pub fn attach(
        self: &Arc<Self>,
        conn: &Conn,
        target: Target,
        id: u64,
        full: bool,
    ) -> Result<(), Failure> {
        let t0 = std::time::Instant::now();
        let session_id = self.resolve(target)?;
        eprintln!("H7PROF attach resolve {:?}", t0.elapsed());
        let not_found = || (ErrorCode::NotFound, format!("no session {session_id}"));
        let session = self.session(&session_id).ok_or_else(not_found)?;
        let t0 = std::time::Instant::now();
        let transition = session.transition();
        eprintln!("H7PROF attach transition {:?}", t0.elapsed());
        let t0 = std::time::Instant::now();
        if let Err(e) = transition.wake() {
            log::write(format!("session {session_id}: cannot read its chat: {e}"));
        }
        eprintln!("H7PROF attach wake {:?}", t0.elapsed());
        let t0 = std::time::Instant::now();
        self.reload(&session_id);
        eprintln!("H7PROF attach reload {:?}", t0.elapsed());
        let t0 = std::time::Instant::now();
        let now = session.snapshot();
        eprintln!("H7PROF attach snapshot {:?}", t0.elapsed());
        let t0 = std::time::Instant::now();
        self.keep_queue(&session_id, &now, 1);
        eprintln!("H7PROF attach keep_queue {:?}", t0.elapsed());
        let t0 = std::time::Instant::now();
        let mut state = self.state();
        eprintln!("H7PROF attach state_lock {:?}", t0.elapsed());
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
        if again && !full {
            // Already on it (the window opened its own thread again): its
            // record and seq, nothing it has already, and scripts hear of
            // no new window.
            conn.attach(Attach {
                id,
                session_id: session_id.clone(),
                session: update(&session_id, live, Some(conn.id)),
                transcript: Vec::new(),
                seq: seq_for(live, conn),
            });
            if conn.has(caps::CHIPS) {
                conn.send(chips_message(&session_id, &live.chips));
            }
            self.send_health(conn);
            return Ok(());
        }
        if !again {
            live.clients.insert(conn.id, conn.clone());
        }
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
            seq: seq_for(live, conn),
        });
        // Its rows' decorations come after the transcript they are on.
        // Only the log's Arcs are copied here: the rows are read once the
        // lock is let go.
        let rows = (!again && crate::surfaces::draws_rows(conn))
            .then(|| (live.seq, live.log.events().clone()));
        for ui in live.ui.values() {
            conn.send(ui_message(&session_id, ui));
        }
        // Its chips, even none: what the window had of them may be old.
        if conn.has(caps::CHIPS) {
            conn.send(chips_message(&session_id, &live.chips));
        }
        // A window on a thread, once the disk filled: it hears what the
        // others heard, after the transcript that replaces what it shows
        // (a notice sent before would be lost, so none was: see
        // [`Hub::tell_disk`]). Once an outage: not again when it leaves
        // a thread and comes back. A change they have not heard yet, it
        // hears with them.
        if conn.is_window() && self.health().disk_full && state.disk_heard.insert(conn.id) {
            conn.send(health::disk_notice(true));
        }
        // So with a dropped change it was told of before (see
        // [`Hub::tell_dropped`]).
        for text in state.unheard.remove(&conn.id).unwrap_or_default() {
            conn.send(warning(&text));
        }
        // So with the 0.4 home's upgrade notices.
        let upgrade_heard = conn.is_window() && !state.upgrade.is_empty();
        if upgrade_heard {
            for text in std::mem::take(&mut state.upgrade) {
                conn.send(warning(&text));
            }
        }
        // The window cleared its status line for the thread.
        self.send_health(conn);
        if again {
            // `full` on the thread it is on: all of it again, but scripts
            // hear of no new window.
            drop(state);
            self.upgrade_heard(upgrade_heard);
            return Ok(());
        }
        drop(state);
        drop(transition);
        self.upgrade_heard(upgrade_heard);
        if let Some((seq, log)) = rows {
            self.read_decoration_order();
            (self.surfaces).thread(conn.id, Some(thread_rows(&session_id, seq, &log)));
        }
        self.left(left);
        // v2 plugins' Windows read the thread the window now shows.
        self.news.wake();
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

    /// The clients that sent `ui.load`: each draws a theme.
    pub fn theme_windows(&self) -> Vec<u64> {
        self.state().ui_loaded.iter().copied().collect()
    }

    /// Client `conn_id` sent `ui.load`: it draws a theme (see
    /// [`Hub::theme_windows`]).
    pub fn ui_loaded(&self, conn_id: u64) {
        self.state().ui_loaded.insert(conn_id);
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

    /// Each window that loaded its theme and keys (`ui.load`), and the
    /// folder it loaded them for.
    pub fn loaded_windows(&self) -> Vec<(u64, PathBuf)> {
        let state = self.state();
        (state.loaded.iter())
            .map(|(id, folder)| (*id, folder.clone()))
            .collect()
    }

    /// Client `conn_id` (once it said hello) and the thread it shows.
    pub fn client(&self, conn_id: u64) -> Option<ClientView> {
        let state = self.state();
        let conn = state.conns.get(&conn_id)?;
        client_view(conn, state.attached.get(&conn_id).cloned())
    }

    /// Window `conn_id`'s size, columns and rows, as it last said (a
    /// `ui.key` or `view.size`): 0 by 0 until it has, or with no such
    /// window.
    pub fn window_size(&self, conn_id: u64) -> (u32, u32) {
        (self.state().conns.get(&conn_id)).map_or((0, 0), Conn::size)
    }

    /// Window `conn_id`'s focus and last key or click (Unix ms), as its
    /// `window.state` said: focused and 0 until it has, or with no such
    /// window.
    pub fn window_presence(&self, conn_id: u64) -> (bool, u64) {
        (self.state().conns.get(&conn_id))
            .map_or((true, 0), |conn| (conn.focused(), conn.last_input_ms()))
    }

    /// Window `conn` said what it knows of its user (`window.state`).
    /// Windows reads it live; a new focus also wakes the news, so what
    /// v2 plugins watch of it fires. Input does not: it comes every few
    /// seconds while the user types, and IdleMs moves anyway.
    pub fn window_state(&self, conn: &Conn, focused: Option<bool>, idle_ms: Option<u64>) {
        if conn.set_presence(focused, idle_ms, now_ms()) {
            self.news.wake();
        }
    }

    /// Sends `message` to client `conn_id` if it holds capability `cap`:
    /// whether it was sent.
    pub fn send_with_cap(&self, conn_id: u64, cap: &str, message: ServerMessage) -> bool {
        let conn = self.state().conns.get(&conn_id).cloned();
        match conn {
            Some(conn) if conn.has(cap) => {
                conn.send(message);
                true
            }
            _ => false,
        }
    }

    /// Every client that said hello and the thread it shows, if any.
    pub fn clients(&self) -> Vec<ClientView> {
        let state = self.state();
        (state.conns.iter())
            .filter_map(|(id, conn)| client_view(conn, state.attached.get(id).cloned()))
            .collect()
    }

    /// Whether a window has loaded its theme and keys (`ui.load`), so a
    /// notice sent now is seen.
    pub fn has_loaded_window(&self) -> bool {
        !self.state().loaded.is_empty()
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
        let (off, left) = {
            let mut state = self.state();
            if !state.sessions.contains_key(session_id) {
                return None;
            }
            match state.attached.get(&conn_id) {
                Some(on) if on == session_id => {
                    state.attached.remove(&conn_id);
                    (true, leave(&mut state, session_id, conn_id))
                }
                _ => (false, None),
            }
        };
        // Surfaces only once the hub state is dropped: a render under the
        // surfaces lock may read it.
        if off {
            self.surfaces.leave(conn_id, session_id);
            // v2 plugins' Windows read the window on the home screen.
            self.news.wake();
        }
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

    /// Warnings for the first window on a thread: what upgrading a 0.4
    /// home kept aside. The home keeps them
    /// ([`crate::home_upgrade::NOTICES`]) until then.
    pub fn warn_first_window(&self, texts: Vec<String>) {
        self.state().upgrade.extend(texts);
    }

    /// After a window heard the upgrade notices (`heard`): the home stops
    /// keeping them. Not under the lock: no file I/O there.
    fn upgrade_heard(&self, heard: bool) {
        if heard && let Err(e) = crate::home_upgrade::heard(self.core.h7_home()) {
            log::write(format!("cannot clear the upgrade notices: {e}"));
        }
    }

    /// A client said hello: it gets every session there is, and hears of
    /// each change, and of chats, from now on (not before: a client that
    /// has not said hello, or speaks another protocol, hears nothing).
    pub fn greet(&self, conn: &Conn) {
        let mut state = self.state();
        // The greeting can outlive the connection (it runs detached):
        // one that ended before it is not added, as `disconnect` ran.
        if conn.gone() {
            return;
        }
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
        if let Some((_, version)) = &state.update
            && conn.has(caps::UPDATE)
        {
            conn.send(ServerMessage::UpdateReady {
                version: Some(version.clone()),
            });
        }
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
        // The disk notice waits for the window's first thread (see
        // [`Hub::attach`]): the thread's transcript replaces what it shows.
        self.send_health(conn);
        drop(state);
        self.surfaces.attach(conn);
        // It ended meanwhile: `disconnect` may have detached it before
        // the window was there. Joined is decided under the lock that
        // `disconnect` takes, so `client_left` follows only a
        // `client_joined`, and comes after it.
        let mut state = self.state();
        if conn.gone() || !state.conns.contains_key(&conn.id) {
            drop(state);
            self.surfaces.detach(conn.id);
            return;
        }
        state.joined.insert(conn.id);
        self.plugins.client_event("client_joined", conn, None);
        // v2 plugins' Windows read the new window (Windows.Opened).
        self.news.wake();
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
        let mut sessions: Vec<SessionInfo> = (state.sessions.iter_mut())
            .filter(|(id, _)| saved.is_none_or(|s| s.sessions.contains(*id)))
            .filter_map(|(_, live)| std::mem::take(&mut live.announce).then(|| live.sent.clone()))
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

    /// `h7 update` on connection `conn_id` has `version` ready and waits
    /// for every thread to be idle: every window that reads `update_ready`
    /// hears it, now and when it says hello, until that connection closes.
    pub fn update_ready(&self, conn_id: u64, version: String) {
        let mut state = self.state();
        update_ready(&state, Some(&version));
        state.update = Some((conn_id, version));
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
        // The update that waited went away (stopped, or it was cancelled).
        if state.update.as_ref().is_some_and(|(by, _)| *by == conn_id) {
            state.update = None;
            update_ready(&state, None);
        }
        state.loaded.remove(&conn_id);
        state.ui_loaded.remove(&conn_id);
        state.unheard.remove(&conn_id);
        state.disk_heard.remove(&conn_id);
        let joined = state.joined.remove(&conn_id);
        let session = state.attached.remove(&conn_id);
        let left = session
            .as_deref()
            .and_then(|on| leave(&mut state, on, conn_id));
        drop(state);
        self.surfaces.detach(conn_id);
        if joined {
            self.plugins.client_event("client_left", &conn, session);
        }
        self.left(left);
        // v2 plugins' Windows see it go (Windows.Closed, Open false).
        self.news.wake();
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
        let order = self.fates();
        let snapshot = session.snapshot();
        let fates = session.take_fates();
        {
            let mut state = self.state();
            drop(order);
            if let Some(live) = state.sessions.get_mut(session_id) {
                kept::told(&mut live.sends, fates);
                kept::written(&mut live.sends, snapshot.send.as_deref(), snapshot.written);
            }
        }
        // Its queue is kept, with the receipts just told, before any window
        // hears of it.
        self.keep_queue(session_id, &snapshot, 1);
        let (old, new, settles, swapped, owned) = {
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
                && let Some(new) = &new
            {
                // Claude resumed the chat under a new id, or another agent
                // has the thread: the old one still finds this session. A
                // thread that is back on an agent had this one before.
                live.aliases.retain(|a| a != new && Some(a) != old.as_ref());
                live.aliases.extend(old.clone());
            }
            let swapped = live.snapshot.swap.is_some();
            let settle = match (&old, &new, forked) {
                // One that changed agent has more chats to look at: see
                // [`Hub::follow_chat`].
                _ if swapped => None,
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
            (old, new, settles, swapped, live.session.owns_transcript())
        };
        let mut moved = true;
        if new.is_some() && settles {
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
        } else if swapped && let (Some(old), Some(new)) = (&old, &new) {
            moved = self.follow_chat(session_id, old, new);
        } else if new.is_some() {
            // A new thread's first chat id is kept before any window hears
            // of it.
            let _ = self.save();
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
            // Only that one file is looked for, nothing listed. Nor does one
            // take back the chat of a thread H7 has the transcript of.
            let owned = (self.session(&id)).is_some_and(|session| session.owns_transcript());
            let sure = all && (owned || self.core.has_chat(&chat));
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
        // v2 thread stores follow the chat too, after chats.json: moved
        // with it, or copied to a fork where the store says
        // `inherit = true`. Done again (a retry, or after a crash), a move
        // finds nothing left at `from`.
        let storage = &self.plugins_v2.core().storage;
        if !settle.fork {
            let from = &settle.from;
            let moved = self.core.move_chat(from, chat_id);
            storage.chat_moved(from, chat_id);
            return match moved {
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
        storage.forked(parent, chat_id);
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
        self.plugins_v2.core().chat_changed(chat_id);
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

    /// The folder of thread `session_id`, without its session's lock: an
    /// MCP connection asks while that thread's CLI may still be starting.
    pub fn thread_cwd(&self, session_id: &str) -> Option<PathBuf> {
        let state = self.state();
        (state.sessions.get(session_id)).map(|l| l.snapshot.status.cwd.clone())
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
        let tries = match memory.failed.is_some() && tries < 2 {
            true => 0,
            false => tries,
        };
        for _ in 0..tries {
            if self.save_in(&mut memory, &BTreeMap::new()).is_ok() {
                return;
            }
        }
        drop(memory);
        self.news.wake();
    }

    /// Takes in what became of thread `session_id`'s messages sent with a
    /// `send_id` since its session last told (a queued one withdrawn, say:
    /// see [`kept::told`]). Kept with the next write (a queue change keeps
    /// it before its reply).
    pub fn keep_receipts(&self, session_id: &str) {
        let Some(session) = self.session(session_id) else {
            return;
        };
        let order = self.fates();
        let fates = session.take_fates();
        let mut state = self.state();
        drop(order);
        if let Some(live) = state.sessions.get_mut(session_id) {
            kept::told(&mut live.sends, fates);
        }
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

    /// Sends a thread's context chips to each window on it that shows
    /// them (`chips`).
    fn send_chips(&self, session_id: &str, chips: Vec<h7_core::Chip>) {
        let mut state = self.state();
        let Some(live) = state.sessions.get_mut(session_id) else {
            return;
        };
        live.chips = chips;
        let takers: Vec<&Conn> = (live.clients.values())
            .filter(|conn| conn.has(caps::CHIPS))
            .collect();
        if takers.is_empty() {
            return;
        }
        let line = conn::line(&chips_message(session_id, &live.chips));
        for conn in takers {
            conn.send_line(Arc::clone(&line));
        }
    }

    /// Numbers, logs and sends events to the session's clients. A
    /// subagent's own events are sent but not logged (`session.agent`
    /// returns them); an `agent` or `todos` event replaces the one before it.
    pub fn publish(&self, session_id: &str, events: Vec<Event>) {
        // Every event the log keeps fits a line, cut outside the lock. An
        // ask cut to send keeps its whole input for the tool call it revises.
        let events: Vec<(Event, Option<Event>)> = (events.into_iter())
            .map(|event| match event {
                Event::ApprovalNeeded {
                    tool_use_id: Some(_),
                    agent_id: None,
                    ..
                } => {
                    let fitted = events::fit(event.clone());
                    let cut = matches!(fitted, Event::ApprovalNeeded { cut: true, .. });
                    (fitted, cut.then_some(event))
                }
                event => (events::fit(event), None),
            })
            .collect();
        let mut state = self.state();
        let Some(live) = state.sessions.get_mut(session_id) else {
            return;
        };
        live.active = Instant::now();
        live.turns += (events.iter())
            .filter(|(e, _)| matches!(e, Event::TurnEnded { .. }))
            .count() as u64;
        for (event, _) in &events {
            match event {
                Event::ToolCall { id, name, view, .. } => {
                    live.action = Some(summary(name, view.as_ref()));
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
                    view,
                    ..
                } => {
                    let what = h7_core::one_line(&summary(tool, view.as_ref()));
                    put_ask(&mut live.asks, request_id, what);
                }
                Event::Question {
                    request_id,
                    questions,
                    ..
                } => {
                    let first = questions.first().map(|q| q.question.as_str());
                    let what = h7_core::one_line(first.unwrap_or("a question"));
                    put_ask(&mut live.asks, request_id, what);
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
            for (event, _) in &events {
                match event {
                    Event::ToolCall { name, view, .. } => {
                        background.action = Some(summary(name, view.as_ref()));
                        background.tools += 1;
                    }
                    Event::User { .. } => background.ended = false,
                    Event::Ended { .. } => background.ended = true,
                    _ => {}
                }
            }
        }
        let rows_change = events.iter().any(|(e, _)| crate::surfaces::changes_rows(e));
        for (event, uncut) in events {
            live.seq += 1;
            let log = live.log.events_mut();
            settle_before(log, &mut live.deltas, &event);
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
                // An ask sent again with its id replaces the one before:
                // it is cut, or not, as it is now.
                Event::ApprovalNeeded {
                    request_id, cut, ..
                }
                | Event::Question {
                    request_id, cut, ..
                } => {
                    if *cut {
                        live.cut.insert(request_id.clone());
                    } else {
                        live.cut.remove(request_id);
                    }
                    revise_tool_call(log, uncut.as_ref().unwrap_or(&event));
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
            // Followed with no client on it too: one may attach mid-line.
            let whole = live.whole.event(&event);
            if live.clients.is_empty() {
                continue;
            }
            // Encoded once, under the lock, for every client on it; tool
            // output once more, as whole lines, for a client without
            // `output.delta`, numbered as it has events (see
            // [`events::WholeLines::seq`]).
            let whole_seq = live.whole.seq(live.seq);
            let shared = whole == events::Whole::Same && whole_seq == live.seq;
            let legacy = live.clients.values().any(|c| !c.has(caps::OUTPUT_DELTA));
            let other = match whole {
                _ if !legacy => None,
                events::Whole::As(event) => Some(*event),
                events::Whole::Same if !shared => Some(event.clone()),
                _ => None,
            };
            let line = conn::line(&ServerMessage::Event {
                session_id: session_id.into(),
                seq: live.seq,
                event,
            });
            let whole = match shared {
                true => Some(Arc::clone(&line)),
                false => other.map(|event| {
                    conn::line(&ServerMessage::Event {
                        session_id: session_id.into(),
                        seq: whole_seq,
                        event,
                    })
                }),
            };
            for conn in live.clients.values() {
                let line = if conn.has(caps::OUTPUT_DELTA) {
                    Some(&line)
                } else {
                    whole.as_ref()
                };
                if let Some(line) = line {
                    conn.send_line(Arc::clone(line));
                }
            }
        }
        // The windows on it that draw decorations get its rows, outside
        // the lock: each drops rows older than it has, or of a thread it
        // left meanwhile.
        let windows: Vec<u64> = (live.clients.values())
            .filter(|c| crate::surfaces::draws_rows(c))
            .map(|c| c.id)
            .collect();
        if !rows_change || windows.is_empty() {
            return;
        }
        // The rows are read after the lock goes: only the log's Arcs are
        // copied under it.
        let (seq, events) = (live.seq, live.log.events().clone());
        drop(state);
        let rows = crate::surfaces::Thread {
            session_id: session_id.to_string(),
            seq,
            rows: crate::surfaces::chat_rows(session_id, &events),
        };
        for conn_id in windows {
            self.surfaces.rows(conn_id, rows.clone());
        }
    }

    /// Gives the surface manager the user's order of decorations:
    /// `config.toml [ui] decorations`, plugin names or `<plugin>/<id>`.
    /// Open windows are ranked again if it changed: on attach, and as the
    /// plugin host sees config.toml change.
    pub fn read_decoration_order(&self) {
        let list = self.core.setting("ui.decorations");
        let order = (list
            .as_ref()
            .and_then(|v| v.as_array())
            .into_iter()
            .flatten())
        .filter_map(|v| v.as_str().map(str::to_string))
        .collect();
        self.surfaces.set_order(order);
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
    /// False if the threads, or a change to chats.json, could not be
    /// kept.
    pub fn shutdown(&self) -> bool {
        // A change a session has made but its events have not passed on
        // yet (a chat moved to a new id) is read now, while the session
        // is still listed: once taken out below, its queued events
        // change nothing.
        self.settle();
        let open = self.hold_queues();
        first_chats(&open);
        // The list as it is now: a change the news thread has not kept
        // yet, or a write that failed (a file held open by another
        // program), is kept now. The last write: under the same hold, so
        // no message's receipt is reserved after it and lost (see
        // [`Hub::send`]); one now is refused.
        let mut kept = true;
        let caught_up = self.caught_up();
        {
            let mut memory = self.memory();
            if self.save_in(&mut memory, &caught_up).is_err() {
                log::write("the threads could not be kept at shutdown");
                kept = false;
            }
            memory.stopped = true;
        }
        let sessions = std::mem::take(&mut self.state().sessions);
        // Side by side: each may take a moment to exit.
        let closing: Vec<_> = (sessions.into_values())
            .map(|mut live| {
                thread::spawn(move || {
                    live.session.close();
                    live.forward.take()
                })
            })
            .collect();
        let forwards: Vec<_> = (closing.into_iter())
            .filter_map(|closed| closed.join().ok().flatten())
            .collect();
        // An event already being passed on may yet change chats.json (a
        // chat moved): it ends before the last write below.
        if !forwards_end(forwards, FORWARDS_WAIT) {
            log::write("a session's last events were still passed on at shutdown");
            kept = false;
        }
        // Finish queued plugin jobs before the server drains their stores.
        // One still at work (a write held up) may be lost.
        if !self.plugins.stop() {
            kept = false;
        }
        // v2 plugins' stores: what changed since the last pump, or waits
        // in memory after a failed write (a full disk), is written now.
        for (plugin, e) in self.plugins_v2.core().storage.write_due() {
            log::write(format!(
                "plugin {plugin}: its storage could not be kept at shutdown: {e}"
            ));
            kept = false;
        }
        // After them: a plugin's last rename or meta waits in memory if
        // the disk is full.
        if !self.write_chats(true) {
            log::write("a change to chats.json could not be kept at shutdown");
            kept = false;
        }
        if !self.write_config() {
            log::write("a settings change could not be kept at shutdown");
            kept = false;
        }
        // A change dropped by that last try (its file changed on disk) is
        // logged, as while serving.
        self.tell_dropped();
        // What shows on Discord goes with H7.
        self.presence.stop(Duration::from_secs(2));
        kept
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
        let opening = self.opening.lock();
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
            let mut started = None;
            if let Update::Event(h7_core::Event::Started { session_id, .. }) = &update {
                started = Some(session_id.clone());
            }
            let mut out: Vec<Event> = match update {
                // A hook call Claude made (H7 answered it already): only
                // for scripts that listen for its `claude.*` kind, and
                // v2 plugins that connected `Backends.Hook`.
                Update::Event(h7_core::Event::Hook {
                    event,
                    input,
                    tool_use_id,
                }) => {
                    self.plugins_v2.core().hooked(session_id, &event, &input);
                    if let Some(session) = session {
                        self.plugins
                            .hook(session_id, session, &event, input, tool_use_id);
                    }
                    continue;
                }
                // An approval whole: publish cuts it, and keeps its whole
                // input for the tool call it revises.
                Update::Event(event) => {
                    self.plugins_v2.core().event(session_id, &event);
                    [
                        events::convert_keep_ask(&event, &folder(session.as_ref())),
                        blocks.follow(&event),
                        events::after(&event),
                        status.follow(&event),
                    ]
                    .into_iter()
                    .flatten()
                    .collect()
                }
                Update::Agent(Change::Agent(agent)) => {
                    let change = Change::Agent(agent.clone());
                    self.plugins_v2.core().agent_changed(session_id, &change);
                    vec![Event::Agent {
                        agent: events::agent(&agent),
                    }]
                }
                Update::Agent(Change::Todos(todos)) => vec![Event::Todos {
                    todos: events::todos(&todos),
                }],
                // The session sends it on as `ApprovalCancelled`.
                Update::Agent(Change::Withdrawn(_)) => continue,
                // A subagent's own event: its clients get it, and scripts
                // that listen for `agent_event` (not `*`).
                Update::Agent(Change::Event {
                    agent_id,
                    index,
                    event,
                }) => {
                    let cwd = folder(session.as_ref());
                    let Some(nested) = events::nested(&agent_id, index, &event, &cwd) else {
                        continue;
                    };
                    self.publish(session_id, vec![nested.clone()]);
                    if let Some(session) = session {
                        self.plugins.event(session_id, session, nested);
                    }
                    continue;
                }
                // Its context chips changed: every window on it shows
                // them, and v2 plugins hear it (`Sent`, `Dismissed`,
                // `Chips(...)`: services/prompt.rs).
                Update::Chips { chips, change } => {
                    (self.plugins_v2.core()).chips_changed(session_id, &chips, &change);
                    self.send_chips(session_id, chips);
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
                for mut event in out {
                    // The window's own: scripts never see a `send_id`.
                    if let Event::User { send_id, .. } = &mut event {
                        *send_id = None;
                    }
                    // Scripts get an approval cut as clients do.
                    let event = match event {
                        Event::ApprovalNeeded { .. } => events::fit(event),
                        event => event,
                    };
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

    #[track_caller]
    fn state(&self) -> Timed<'_, State> {
        self.state.lock()
    }
}

/// A warning notice saying `text`, for a window.
fn warning(text: &str) -> ServerMessage {
    ServerMessage::Ui {
        ui_id: h7_lua::next_ui_id(),
        session_id: None,
        piece: UiPiece::Notice {
            text: text.to_string(),
            level: h7_protocol::Level::Warn,
        },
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
/// hub is gone: what every other save leaves behind (a transcript that
/// lacks its last words) is made whole here. Woken by nothing for
/// [`SETTLE_RETRY`], it tries again a step of `chats.json` that failed.
fn tell(hub: Weak<Hub>, woken: Receiver<()>) {
    let mut retry = false;
    loop {
        // The hub holds the sender: once it is gone, this ends. After a
        // failed write it waits [`RETRY`] at most.
        let Some(woke) = news(&woken, if retry { RETRY } else { SETTLE_RETRY }) else {
            return;
        };
        if woke {
            thread::sleep(COALESCE);
        }
        let Some(hub) = hub.upgrade() else {
            return;
        };
        if !woke && !retry {
            // A step of chats.json that failed (a file another program
            // held, say) is tried again though nothing else happens.
            if hub.settle_waits() && hub.save().is_ok() {
                hub.settle_pending(true);
            }
            continue;
        }
        // Kept first: what a window has heard of survives a crash. Then
        // chats.json follows the new chat ids it names.
        let saved = hub.save_caught_up().is_ok();
        if saved {
            hub.settle_pending(true);
        }
        retry = !saved;
        retry |= !hub.write_chats(false);
        retry |= !hub.write_config();
        // A start that found the disk full: a later unclean exit still
        // shows.
        crate::crash::retry_running();
        hub.tell_dropped();
        // A one-shot write (a crash record, trusted.json) is not tried
        // again: once given up on, it no longer keeps the disk full, even
        // if no write follows. Looked at again soon while it does.
        h7_core::atomic::expire();
        retry |= h7_core::atomic::disk_full();
        // What the last save saw: a change made since waits for the next
        // round (it woke this thread again).
        let saved = hub.memory().saved.take();
        hub.tell(saved.as_ref());
        hub.tell_disk();
        // v2 plugins' Sessions and Windows read the threads and windows.
        hub.plugins_v2.core().refresh();
    }
}

/// Waits for news, `wait` at most: whether it came (false if the time ran
/// out), or None once the hub is gone.
fn news(woken: &Receiver<()>, wait: Duration) -> Option<bool> {
    match woken.recv_timeout(wait) {
        Ok(()) => Some(true),
        Err(RecvTimeoutError::Timeout) => Some(false),
        Err(RecvTimeoutError::Disconnected) => None,
    }
}

/// How long the server's stop waits for the sessions' events to be
/// passed on.
const FORWARDS_WAIT: Duration = Duration::from_secs(2);

/// Waits for `forwards` to end, `wait` at most in all: false if one is
/// still at work then.
fn forwards_end(forwards: Vec<thread::JoinHandle<()>>, wait: Duration) -> bool {
    let deadline = Instant::now() + wait;
    let mut ended = true;
    for forward in forwards {
        while !forward.is_finished() && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(10));
        }
        match forward.is_finished() {
            true => _ = forward.join(),
            false => ended = false,
        }
    }
    ended
}

/// How often threads that could not be kept are tried again.
const RETRY: Duration = if cfg!(test) {
    Duration::from_millis(50)
} else {
    Duration::from_secs(5)
};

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
        && live.snapshot.queued.is_empty()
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

/// A tool call in a few words, for the thread list: its view's summary,
/// or its name from a view-less event. An MCP or other tool's target is
/// its raw input, so those show only their verb.
fn summary(name: &str, view: Option<&h7_protocol::ToolView>) -> String {
    use h7_protocol::ToolKind::{Mcp, Other};
    match view {
        None => name.to_string(),
        Some(view) if matches!(view.kind, Mcp | Other) => view.verb.clone(),
        Some(view) => view.summary.clone(),
    }
}

/// A thread's folder: tool views show paths relative to it.
fn folder(session: Option<&Session>) -> PathBuf {
    session.map(|s| s.status().cwd).unwrap_or_default()
}

/// The log a session starts from: its stored chat, and the subagents and
/// todos it had, as live ones are kept. Empty for a dormant session.
fn stored_log(session: &Session) -> Vec<Event> {
    let cwd = session.status().cwd;
    let t0 = std::time::Instant::now();
    let history = session.history();
    eprintln!(
        "H7PROF stored_log history {:?} ({} events)",
        t0.elapsed(),
        history.len()
    );
    let t0 = std::time::Instant::now();
    let mut log: Vec<Event> = (history.iter())
        .filter_map(|event| {
            let t1 = std::time::Instant::now();
            let out = events::convert(event, &cwd);
            if t1.elapsed() > std::time::Duration::from_millis(20) {
                eprintln!("H7PROF stored_log convert one {:?}", t1.elapsed());
            }
            out
        })
        .collect();
    eprintln!("H7PROF stored_log convert all {:?}", t0.elapsed());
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
/// started yet, or messages were sent (with receipts) or queued in it (kept
/// with no chat id; the next server starts a new chat). `configured`: the
/// config sets an effort.
fn kept_of(id: &str, live: &Live, snapshot: &Snapshot, configured: bool) -> Option<Kept> {
    let status = &snapshot.status;
    let fork = (live.fork_of.as_ref()).map(|of| KeptFork {
        of: of.clone(),
        at: live.fork_at.clone(),
        name: live.naming.name.clone(),
    });
    let messages = !live.sends.is_empty() || !snapshot.queued.is_empty();
    // One that changed agent is kept on the chat its session is on: its
    // record has the chats its name may still be on (see [`Hub::mend`]).
    let settled = match &snapshot.swap {
        Some(_) => status.session_id.as_ref(),
        None => live.naming.chat_id.as_ref(),
    };
    let (chat_id, fork) = kept_chat(settled, fork, messages)?;
    let running = matches!(snapshot.phase, Phase::Busy | Phase::Waiting);
    // Approvals come back off only for a thread a plugin started so.
    let mode = Some(status.mode.clone()).filter(|m| m != BYPASS || live.plugin_bypass);
    let caps = live.session.caps();
    // A chat no new process can continue is not worth holding again.
    if !caps.resume {
        return None;
    }
    // A chat H7 cannot read back keeps H7's own transcript of it, and so
    // does a thread that changed agent: no agent has all of it.
    let mut on = swapping::on_agent(live, snapshot, chat_id);
    let owned = on.swap.is_some() || !caps.history;
    if let Some(pending) = on.swap.as_mut().and_then(|swap| swap.pending.as_mut()) {
        pending.effort = kept_effort(pending.effort.as_ref(), configured);
    }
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
        effort: kept_effort(on.effort.as_ref(), configured),
        background: live.background.as_ref().map(kept::background),
        title: (live.naming.claude_title.clone()).or_else(|| live.first_user.clone()),
        plugin_bypass: live.plugin_bypass,
        // A message the agent never had cut nothing short.
        interrupted: (running && snapshot.written) || live.interrupted,
        rules: snapshot.rules.clone(),
        aliases: on.aliases,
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
        // Shared: no text or image is copied (under the hub's lock).
        queued: snapshot.queued.clone(),
        queue_next: snapshot.queue_next,
        env: live.env.clone(),
    })
}

/// What the record of thread `live` is made from: `latest`, its session's
/// snapshot now. But a thread whose transcript H7 keeps is not said to be
/// done with a turn whose last words its log lacks: then the one in
/// `caught_up`, from before, or, where the turn also settled a change of
/// agent, the one the hub last read. Its queue is always as it is now: a
/// queued message that went is never kept as one that waits.
fn to_record<'a>(
    live: &'a Live,
    latest: &'a Snapshot,
    caught_up: Option<&'a Snapshot>,
) -> &'a Snapshot {
    if latest.turns <= live.turns || !live.session.owns_transcript() {
        return latest;
    }
    let early = swapping::settles_early(live, latest).then_some(&live.snapshot);
    (caught_up.into_iter().chain(early))
        .find(|earlier| earlier.turns <= live.turns && earlier.queued == latest.queued)
        .unwrap_or(latest)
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
/// with no chat yet only if messages were sent (with receipts) or queued
/// in it, with none.
fn kept_chat(
    settled: Option<&String>,
    fork: Option<KeptFork>,
    messages: bool,
) -> Option<(String, Option<KeptFork>)> {
    match (settled, fork) {
        (Some(chat), _) => Some((chat.clone(), None)),
        (None, Some(fork)) => Some((String::new(), Some(fork))),
        (None, None) => messages.then_some((String::new(), None)),
    }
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
    let mut slept = Duration::ZERO;
    // Memory first, at once: low from the start, it says so then.
    let mut memory_at: Option<Instant> = None;
    loop {
        let Some(hub) = hub.upgrade() else {
            return;
        };
        if slept >= every {
            hub.sleep_idle(timeout);
            slept = Duration::ZERO;
        }
        if memory_at.is_none_or(|at| at.elapsed() >= MEMORY_EVERY) {
            hub.check_memory();
            memory_at = Some(Instant::now());
        }
        drop(hub);
        let nap = every.min(MEMORY_EVERY);
        thread::sleep(nap);
        slept += nap;
    }
}

/// How often the sweeper looks at how much memory is free.
const MEMORY_EVERY: Duration = Duration::from_secs(30);

/// The session's record now, from what the hub knows (it reads nothing):
/// its `rev` raised and sent to its clients (all but `except`) as
/// `session_updated` if anything changed.
fn update(session_id: &str, live: &mut Live, except: Option<u64>) -> SessionInfo {
    live.shown = live.snapshot.version;
    let status = live.snapshot.status.clone();
    let (waiting, asks) = shown_ask(live.snapshot.waiting(), &live.asks);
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
        asks,
        // Windows only: a qa or debug client watching is nobody looking.
        attached_clients: live.clients.values().filter(|c| c.is_window()).count() as u32,
        background: live.background.clone(),
        dormant: live.snapshot.asleep(),
        interrupted: live.interrupted,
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
    // Numbered as each client has events (see [`seq_for`]); a protocol-6
    // window gets the record with no queue (see [`legacy_line`]).
    // Each line, and its protocol-6 form if that differs.
    type Lines = (Arc<str>, Option<Arc<str>>);
    let mut lines: [Option<Lines>; 2] = [None, None];
    let to = (live.clients.iter()).filter(|(id, _)| Some(**id) != except);
    for (_, conn) in to {
        let seq = seq_for(live, conn);
        let (line, legacy) = lines[usize::from(seq != live.seq)].get_or_insert_with(|| {
            let message = ServerMessage::Event {
                session_id: session_id.into(),
                seq,
                event: Event::SessionUpdated {
                    session: live.sent.clone(),
                },
            };
            (conn::line(&message), legacy_line(&message))
        });
        let line = match legacy {
            Some(old) if conn.legacy() => old,
            _ => line,
        };
        conn.send_line(Arc::clone(line));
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

/// A thread's context chips, as windows get them.
fn chips_message(session_id: &str, chips: &[h7_core::Chip]) -> ServerMessage {
    ServerMessage::Chips {
        session_id: session_id.into(),
        chips: (chips.iter())
            .map(|chip| h7_protocol::Chip {
                id: chip.id,
                plugin: chip.plugin.clone(),
                title: chip.title.clone(),
                body: chip.body.clone(),
                kind: chip.kind.as_str().into(),
                sticky: chip.sticky,
            })
            .collect(),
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

/// The first user message's text, for a title: what the user typed,
/// without the context chips that went with it.
fn first_user(event: &Event) -> Option<String> {
    match event {
        Event::User { text, .. } => Some(h7_core::one_line(h7_core::chips::split_context(text).1)),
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

/// The `seq` of the session's newest event as `conn` has it: a client
/// without `output.delta` is not sent every event (see
/// [`events::WholeLines::seq`]).
fn seq_for(live: &Live, conn: &Conn) -> u64 {
    match conn.has(caps::OUTPUT_DELTA) {
        true => live.seq,
        false => live.whole.seq(live.seq),
    }
}

/// Whether a thread's record says it waits, and what it asks: both from
/// what the windows were sent. The session's status (`asking`) runs ahead
/// of its events: a record read between an approval and its event would
/// say the thread waits without saying for what, and one read between the
/// answer and its event would still show the ask. So a thread waits only
/// once its ask was published, and shows an ask only while it waits.
fn shown_ask(asking: bool, asks: &[(String, String)]) -> (bool, Option<String>) {
    match asks.first() {
        Some((_, what)) if asking => (true, Some(what.clone())),
        _ => (false, None),
    }
}

/// Adds an ask to the session's list. Sent again with its id, it replaces
/// the one before where that one was: the first still describes the card
/// a window shows on top.
fn put_ask(asks: &mut Vec<(String, String)>, request_id: &str, what: String) {
    match asks.iter_mut().find(|(id, _)| id == request_id) {
        Some(ask) => ask.1 = what,
        None => asks.push((request_id.to_owned(), what)),
    }
}

/// Codex revises a patch before it asks, with no event of its own: the
/// logged tool call takes what was asked, as a window shows it live, so a
/// window that attaches later, after the ask is gone, shows the same. Only
/// the call's own keys, and not once the tool has its result. `ask` is the
/// whole ask: one cut to send is not what the tool was given, so the
/// caller passes the ask before it was cut, and the call is cut as any is.
fn revise_tool_call(log: &mut [Arc<Event>], ask: &Event) {
    let Event::ApprovalNeeded {
        tool,
        input: serde_json::Value::Object(asked),
        view: asked_view,
        agent_id: None,
        tool_use_id: Some(use_id),
        cut: false,
        ..
    } = ask
    else {
        return;
    };
    // The latest call with that id: a result of an earlier call that used it does not count.
    let Some(at) = log
        .iter()
        .rposition(|e| matches!(&**e, Event::ToolCall { id, .. } if id == use_id))
    else {
        return;
    };
    if log[at + 1..]
        .iter()
        .any(|e| matches!(&**e, Event::ToolResult { id, .. } if id == use_id))
    {
        return;
    }
    let call = &mut log[at];
    let Event::ToolCall {
        id,
        name,
        input: serde_json::Value::Object(first),
        view,
    } = &**call
    else {
        return;
    };
    if name != tool {
        return;
    }
    let input = (first.iter())
        .map(|(k, v)| (k.clone(), asked.get(k).unwrap_or(v).clone()))
        .collect();
    // The view of what was asked: the call now does that.
    let revised = events::fit(Event::ToolCall {
        id: id.clone(),
        name: name.clone(),
        input: serde_json::Value::Object(input),
        view: asked_view.clone().or_else(|| view.clone()),
    });
    // One too large to show even cut stays as it was, not a notice.
    if matches!(revised, Event::ToolCall { .. }) {
        *call = Arc::new(revised);
    }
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

/// Settles the streamed deltas in `log` when `event`, about to be logged,
/// finishes their block. `deltas`: the log has deltas not yet settled.
fn settle_before(log: &mut Vec<Arc<Event>>, deltas: &mut bool, event: &Event) {
    if *deltas && finishes_block(event) {
        settle_deltas(log, event);
        *deltas = false;
    }
    *deltas |= is_delta(event);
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

    #[test]
    fn an_mcp_or_other_tool_shows_only_its_verb() {
        use h7_protocol::{ToolKind, ToolView};
        let view = |kind, verb: &str, target: &str| ToolView {
            kind,
            verb: verb.into(),
            target: target.into(),
            summary: format!("{verb} {target}"),
        };
        let mcp = view(ToolKind::Mcp, "git:status", r#"{"short":true}"#);
        assert_eq!(summary("mcp__git__status", Some(&mcp)), "git:status");
        let plan = view(ToolKind::Other, "ExitPlanMode", r#"{"plan":"a\nb"}"#);
        assert_eq!(summary("ExitPlanMode", Some(&plan)), "ExitPlanMode");
        let run = view(ToolKind::Run, "Run", "cargo test");
        assert_eq!(summary("Bash", Some(&run)), "Run cargo test");
        assert_eq!(summary("Bash", None), "Bash");
    }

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
    fn the_rows_of_a_settled_log_have_the_ids_the_tui_counts() {
        // qa/fixtures/row-ids.json: the TUI's view_rows test reads it too.
        let cases: serde_json::Value =
            serde_json::from_str(include_str!("../../../qa/fixtures/row-ids.json")).unwrap();
        let (mut log, mut deltas) = (Vec::new(), false);
        for value in cases["events"].as_array().unwrap() {
            let event: Event = serde_json::from_value(value.clone()).unwrap();
            settle_before(&mut log, &mut deltas, &event);
            log.push(Arc::new(event));
        }
        let ids: Vec<String> = (crate::surfaces::chat_rows("s", &log).into_iter())
            .map(|row| row.id)
            .collect();
        let want: Vec<String> = serde_json::from_value(cases["ids"].clone()).unwrap();
        assert_eq!(ids, want);
    }

    #[test]
    fn the_logged_tool_call_takes_the_patch_codex_asked_about() {
        let call = |diff: &str| Event::ToolCall {
            id: "p".into(),
            name: "Patch".into(),
            input: serde_json::json!({"changes": [{"path": "notes", "diff": diff}]}),
            view: None,
        };
        let ask = |input: serde_json::Value, cut: bool| Event::ApprovalNeeded {
            request_id: "codex-n2".into(),
            tool: "Patch".into(),
            input,
            view: None,
            always: None,
            always_scopes: None,
            agent_id: None,
            tool_use_id: Some("p".into()),
            cut,
        };
        let mut log = vec![Arc::new(call("first\n"))];
        let revised = serde_json::json!({"changes": [{"path": "notes", "diff": "revised\n"}], "reason": "Add notes"});
        revise_tool_call(&mut log, &ask(revised, false));
        assert_eq!(texts(&log), [call("revised\n")]);
        // A cut input is not what the tool was given.
        revise_tool_call(
            &mut log,
            &ask(serde_json::json!({"changes": "[cut]"}), true),
        );
        assert_eq!(texts(&log), [call("revised\n")]);
        // An id used before, by a call that has its result: the latest call is still revised.
        let result = Event::ToolResult {
            id: "p".into(),
            output: "done".into(),
            is_error: false,
        };
        let mut log = vec![
            Arc::new(call("old\n")),
            Arc::new(result.clone()),
            Arc::new(call("first\n")),
        ];
        let revised = serde_json::json!({"changes": [{"path": "notes", "diff": "revised\n"}]});
        revise_tool_call(&mut log, &ask(revised, false));
        assert_eq!(texts(&log), [call("old\n"), result, call("revised\n")]);
        // The whole ask of one cut to send: the call takes it, cut as any call is.
        let mut log = vec![Arc::new(call("first\n"))];
        let big = format!("revised\n{}", "x".repeat(2 * events::MAX_EVENT));
        revise_tool_call(
            &mut log,
            &ask(
                serde_json::json!({"changes": [{"path": "notes", "diff": big}]}),
                false,
            ),
        );
        let Event::ToolCall { input, .. } = &*log[0] else {
            panic!("not a tool call: {:?}", log[0]);
        };
        let diff = input["changes"][0]["diff"].as_str().unwrap();
        assert!(
            diff.starts_with("revised\n") && diff.ends_with("more bytes cut]"),
            "{}",
            &diff[..20]
        );
        assert!(events::size(&*log[0]) <= events::MAX_EVENT);
    }

    // The status said waiting before the ask's event was published, so the
    // threads list showed a waiting thread with no ask (and, once answered,
    // a thread no longer waiting that still showed its ask).
    #[test]
    fn a_thread_waits_only_with_an_ask_to_show() {
        let asks = vec![("a".to_owned(), "run ls".to_owned())];
        assert_eq!(shown_ask(true, &[]), (false, None), "ask not published yet");
        assert_eq!(
            shown_ask(false, &asks),
            (false, None),
            "answered, event to come"
        );
        assert_eq!(shown_ask(false, &[]), (false, None));
        assert_eq!(shown_ask(true, &asks), (true, Some("run ls".to_owned())));
    }

    #[test]
    fn an_ask_sent_again_keeps_its_place() {
        let mut asks = Vec::new();
        put_ask(&mut asks, "a", "run ls".into());
        put_ask(&mut asks, "b", "run pwd".into());
        put_ask(&mut asks, "a", "run ls -la".into());
        assert_eq!(
            asks,
            [
                ("a".to_owned(), "run ls -la".to_owned()),
                ("b".to_owned(), "run pwd".to_owned())
            ]
        );
    }

    #[test]
    fn the_stop_waits_for_forwards_a_bounded_time() {
        let quick = || thread::spawn(|| thread::sleep(Duration::from_millis(50)));
        assert!(forwards_end(
            vec![quick(), quick()],
            Duration::from_secs(10)
        ));
        let (done, stuck) = sync_channel::<()>(0);
        let slow = thread::spawn(move || _ = stuck.recv());
        let started = Instant::now();
        assert!(!forwards_end(
            vec![quick(), slow],
            Duration::from_millis(200)
        ));
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "the wait is bounded"
        );
        drop(done);
    }

    #[test]
    fn after_a_failed_write_the_news_thread_wakes_to_try_again() {
        let (wake, woken) = sync_channel(1);
        assert_eq!(news(&woken, RETRY), Some(false), "a retry is due");
        wake.send(()).unwrap();
        assert_eq!(news(&woken, SETTLE_RETRY), Some(true));
        drop(wake);
        assert_eq!(news(&woken, RETRY), None, "the hub is gone");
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
        let core = Core::new(
            h7.clone(),
            home.path().join("claude"),
            Arc::new(crate::backends::Drivers),
        )
        .unwrap();
        let held = kept::Held {
            epoch: 0,
            threads: Vec::new(),
            closed: Vec::new(),
            closed_threads: Vec::new(),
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
        let core = Core::new(
            h7.clone(),
            home.path().join("claude"),
            Arc::new(crate::backends::Drivers),
        )
        .unwrap();
        let held = kept::Held {
            epoch: 0,
            threads: Vec::new(),
            closed: Vec::new(),
            closed_threads: Vec::new(),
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
            send_id: None,
        };
        session.set_queue(vec![item("q1"), item("q2")], 3);
        let id = hub.add(session.clone());
        assert!(hub.save().is_ok());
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
        let core = Core::new(
            h7.clone(),
            home.path().join("claude"),
            Arc::new(crate::backends::Drivers),
        )
        .unwrap();
        let held = kept::Held {
            epoch: 0,
            threads: Vec::new(),
            closed: Vec::new(),
            closed_threads: Vec::new(),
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
        assert!(hub.save().is_ok());
        let item = h7_core::QueuedItem {
            id: "q1".into(),
            rev: 1,
            text: "q1".into(),
            images: Vec::new(),
            send_id: None,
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
            assert!(write.join().unwrap().is_ok());
        });
        quiet.close();
        busy.close();
    }

    /// A hub in a temporary home, with one segment in the top bar.
    fn segment_hub(home: &Path) -> Arc<Hub> {
        let h7 = home.join("h7");
        std::fs::create_dir_all(&h7).unwrap();
        let core = Core::new(
            h7.clone(),
            home.join("claude"),
            Arc::new(crate::backends::Drivers),
        )
        .unwrap();
        let hub = Hub::new(core, &kept::Held::default(), StoreBook::new(&h7));
        let tree = h7_protocol::view::Node::new("Text").prop("text", serde_json::json!("x"));
        let segment = crate::surfaces::Segment {
            plugin: "p".into(),
            id: "s".into(),
            bar: "top".into(),
            order: 0,
            render: Arc::new(move |_| Some(tree.clone())),
        };
        hub.surfaces.set(segment).unwrap();
        hub
    }

    #[test]
    fn a_greeting_after_the_connection_ended_leaves_nothing_behind() {
        let home = tempfile::tempdir().unwrap();
        let hub = segment_hub(home.path());
        let view = serde_json::json!({"components":["Text"],"surfaces":["segment"]});
        let (stays, _) = crate::conn::testing::window(1, &["view"], view.clone());
        hub.greet(&stays);
        assert_eq!(hub.surfaces.views(1).len(), 1, "a window gets the segment");
        // The connection ended before its greeting ran.
        let (gone, _) = crate::conn::testing::window(2, &["view"], view);
        gone.leave();
        hub.disconnect(gone.id);
        hub.greet(&gone);
        assert!(hub.surfaces.views(2).is_empty());
        assert!(!hub.state().conns.contains_key(&2));
        assert!(!hub.state().joined.contains(&2));
        hub.disconnect(gone.id);
        stays.leave();
        hub.disconnect(stays.id);
        assert!(hub.surfaces.views(1).is_empty());
        let events = hub.plugins.client_events.lock().unwrap().clone();
        assert_eq!(events, ["client_joined 1", "client_left 1"]);
    }

    #[test]
    fn a_settings_edit_changes_the_decorations_order() {
        let home = tempfile::tempdir().unwrap();
        let hub = segment_hub(home.path());
        let config = home.path().join("h7").join("config.toml");
        std::fs::write(&config, "[ui]\ndecorations = [\"agents\"]\n").unwrap();
        hub.read_decoration_order();
        assert_eq!(hub.surfaces.order(), ["agents"]);
        std::fs::write(&config, "[ui]\ndecorations = [\"pins/pin\", \"agents\"]\n").unwrap();
        hub.read_decoration_order();
        assert_eq!(hub.surfaces.order(), ["pins/pin", "agents"]);
    }

    /// A thread closed after the list was saved and before the news went
    /// out is told only once a later save has dropped it: a window never
    /// hears it is gone while threads.json still holds it.
    #[test]
    fn news_tells_only_what_the_last_save_saw() {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path().join("h7");
        std::fs::create_dir_all(&home).unwrap();
        let core = Core::new(
            home.clone(),
            temp.path().join("claude"),
            Arc::new(crate::backends::Drivers),
        )
        .unwrap();
        let held = kept::Held {
            epoch: 1,
            ..Default::default()
        };
        let hub = Hub::new(core, &held, StoreBook::new(&home));
        hub.reopen(Vec::new(), Vec::new(), false);
        // The news thread's round for the reopen, out of the way.
        thread::sleep(COALESCE * 4);

        hub.save().unwrap();
        let saved = hub.memory().saved.take().expect("serving");
        assert_eq!(saved.removed, 0);
        // Closed between the save and the news.
        hub.state().removed.push("s1-1".into());
        hub.tell(Some(&saved));
        assert_eq!(hub.state().removed, vec!["s1-1".to_string()]);

        // The next round's save saw it, so its news tells it.
        hub.save().unwrap();
        let saved = hub.memory().saved.take().expect("serving");
        assert_eq!(saved.removed, 1);
        hub.tell(Some(&saved));
        assert!(hub.state().removed.is_empty());
    }

    /// A save that could not write still let the news tell every window a
    /// thread was gone, while threads.json held it: a crash then brought
    /// it back. Now it is told once a save that drops it gets through.
    #[test]
    fn news_never_tells_a_close_the_save_could_not_keep() {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path().join("h7");
        std::fs::create_dir_all(&home).unwrap();
        let core = Core::new(
            home.clone(),
            temp.path().join("claude"),
            Arc::new(crate::backends::Drivers),
        )
        .unwrap();
        let held = kept::Held {
            epoch: 1,
            ..Default::default()
        };
        let hub = Hub::new(core, &held, StoreBook::new(&home));
        hub.reopen(Vec::new(), Vec::new(), false);
        // The news thread's round for the reopen, out of the way.
        thread::sleep(COALESCE * 4);

        // Closed, and threads.json cannot be written: a folder is in its way.
        hub.state().removed.push("s1-1".into());
        hub.memory().closed_threads_changed = true;
        let file = kept::path(&home);
        let _ = std::fs::remove_file(&file);
        std::fs::create_dir_all(file.join("in-the-way")).unwrap();
        assert!(hub.save().is_err());
        let saved = hub.memory().saved.take().expect("serving");
        assert_eq!(saved.removed, 0);
        hub.tell(Some(&saved));
        assert_eq!(hub.state().removed, vec!["s1-1".to_string()]);

        // Room again: the next save keeps it, and its news tells it.
        std::fs::remove_dir_all(&file).unwrap();
        hub.save().unwrap();
        let saved = hub.memory().saved.take().expect("serving");
        assert_eq!(saved.removed, 1);
        hub.tell(Some(&saved));
        assert!(hub.state().removed.is_empty());
    }
}
