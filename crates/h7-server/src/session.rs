//! Sessions: one backend instance each, with a sequence-numbered event log that
//! is kept in memory, appended to `<sessions_dir>/<id>.jsonl` and broadcast live.
//!
//! # Turns
//!
//! Each session numbers the messages it is sent (turns, from 1) and keeps a
//! FIFO queue of them. `send` assigns the turn and queues the message; if no
//! turn is in flight the message is dispatched at once. Dispatching passes
//! `UserMessage { text, turn }` through the bus, records what comes out and
//! sends the backend the text of the recorded `UserMessage`; if the
//! interceptors dropped it, the turn is completed in error instead and the next
//! queued message is dispatched. The turn in flight ends at the backend's next
//! `TurnCompleted`, which is stamped with the turn before it enters the bus
//! (one arriving with nothing in flight keeps `turn: None`); the turn ends even
//! if an interceptor drops that event. The session is `Running` while a turn is
//! in flight or queued, `Idle` otherwise. When it exits, every outstanding turn
//! is completed in error, in turn order, before `SessionExited` is recorded.
//!
//! Only one dispatch runs at a time: taking the head of the queue sets the
//! current turn under the lock, and a dispatch only starts while there is none.
//! The current turn counts as in flight from then on, but only a turn the
//! backend has been handed takes the backend's `TurnCompleted`. A dispatch
//! always runs in a task of its own, so dropping a `send` future cannot leave
//! a turn current that nothing will ever finish.
//!
//! # Conformance
//!
//! Every event from the backend first passes the `conform` stage
//! ([`crate::backend::conform`]), before the turn stamp and the bus. An event
//! that breaks the backend contract (a `ToolResult` for a tool call the
//! backend never made, an `ApprovalResolved` for a request it did not open or
//! already resolved) is not recorded: a `BackendError` naming it is recorded
//! in its place, and the session goes on. The stage sees the backend's stream
//! only, so a request answered by a client or cancelled by the session is
//! still open to it: the backend's own later resolution passes, and is then
//! not recorded (see "Approvals"). Nothing after `SessionExited` is let
//! through; the pump stops there anyway. The stage runs before the bus is
//! awaited, so a slow or hanging interceptor never reorders or skips it.
//!
//! # Approvals
//!
//! Approval events pass through the bus like any other. What is pending is
//! what was recorded: a recorded `ApprovalRequested` adds its id to the
//! session's pending set, a recorded `ApprovalResolved` removes it, and a
//! resolution of an id that is not pending (one a backend resolves after a
//! client already did, say) is not recorded at all, so each request is
//! resolved at most once in the log. An answer (`approve`) first claims its
//! approval: from then on other answers get `ApprovalNotPending`, yet the
//! approval stays pending (an interrupt or an exit can still cancel it, and
//! it still counts) until the claim is released (the answer is done or
//! dropped). The answer then passes through the bus, where hooks may turn an
//! allow into a deny and nothing else: a deny stays a deny, and an answer
//! cannot be dropped. `approve`
//! reserves a slot in the command channel, then, under the lock, checks that
//! the approval is still pending, records `ApprovalResolved` and sends
//! `AgentCommand::Approval` on the slot: the check-and-remove is atomic, so
//! the first answer wins. Approvals a hook asked for are applied once the
//! event they came with is recorded. A backend's own `ApprovalResolved`
//! clears the entry too, with nothing sent back; hooks see it but cannot
//! change its verdict. Notices
//! (`SessionManager::notice`) are recorded without the bus.
//!
//! Pending approvals are cancelled (recorded as `ApprovalResolved { approved:
//! false }`, oldest first, bypassing the bus, with nothing sent to the
//! backend) in two cases. An accepted `interrupt`: the cancellations are
//! recorded in the same critical section that hands the backend the
//! interrupt, so they precede the backend's reply. An exit: on every exit
//! path the order is `ApprovalResolved`s, then the outstanding turns'
//! `TurnCompleted`s, then `SessionExited` (after a failure, the
//! `BackendError` comes first). An answer still waiting for a channel slot
//! when the session exits loses to the exit's cancellation.
//!
//! # Plugin tool gate
//!
//! A backend whose agent may run an MCP tool without asking first (Codex:
//! [`crate::backend::BackendInfo::gate_tools`]) does not decide whether a
//! plugin tool runs. The bridge its agent starts presents the session's
//! bridge token (`H7_BRIDGE_TOKEN`: 32 random bytes from the OS, made when
//! the session is created, before its backend is spawned, kept only in
//! memory and revoked when the session ends or fails to start). The server
//! takes the session of a `tool.call` from its token, never from a claimed
//! `session_id`, and every such call first goes through
//! [`SessionManager::authorize_tool`]: the session asks for approval itself,
//! as `ApprovalRequested { id: "h7-tool-<n>", tool: "h7.<tool>", kind: Plugin,
//! input }`, passed through the bus and recorded like a backend's request, so
//! clients answer it and plugin hooks may approve it. The call waits for the
//! resolution, whatever records it: an answer (the first wins, hooks may turn
//! an allow into a deny), an interrupt or an exit (denied), or the timeout
//! ([`TOOL_APPROVAL_TIMEOUT`], denied with a notice). Only an approval lets
//! the tool run. An answer to such an approval is recorded and handed to the
//! waiting call; the backend is not told, since it never asked. A request the
//! bus drops, or one made while the session exits or is interrupted, is
//! denied. If the call's caller goes away, a still pending approval is
//! resolved as denied. The server refuses a `tool.call` without a live
//! token, so no call reaches a plugin tool without passing through here.
//!
//! # Locking
//!
//! Each session has one `std::sync::Mutex<Log>`. It guards the session state,
//! the turn queue, the in-memory event log (and with it the next sequence
//! number), the broadcast sender for live updates and the queue feeding the
//! disk writer. Recording an event is done entirely under it, with no `.await`:
//! assign the next seq, queue the line for disk, broadcast, push to the log. A
//! state change is broadcast under it the same way. `subscribe` takes the same
//! lock to copy the replay and create its broadcast receiver. So every event
//! was either recorded before the subscriber took the lock (it is in the
//! replay, and the receiver, created afterwards, never gets it) or after (it is
//! not in the replay, and the receiver, which already existed, gets it): a
//! subscriber can neither miss nor double-receive an event.
//!
//! The lock is never held across an `.await`: the parts that await (waiting for
//! channel capacity, waiting for exit) run outside the guard's scope, and
//! interceptors run before it is taken. `send` fails at once on an exited
//! session. A dispatch reserves a slot in the backend's command channel (giving
//! up if the session exits meanwhile), then, under the lock, checks that its
//! turn is still current, records the `UserMessage` and sends on the reserved
//! slot (which is synchronous). So the backend receives messages in log order,
//! and a message is never logged for a session that had already exited. The
//! session list has its own mutex; it is released before any session lock is
//! taken, so the two never nest. Choosing an id checks for an existing log file
//! under the list mutex (one `stat` per candidate).
//!
//! A panic while ingesting an event or dispatching a message (in an
//! interceptor, say) is caught: the session records `BackendError`, completes
//! its outstanding turns and records `SessionExited`, bypassing the bus, and
//! becomes `Exited`. A dispatch task that fails in any other way ends the
//! session the same way. Once `Exited`, the session records nothing more (the
//! backend's own `SessionExited` after a panic included) and the pump stops,
//! so the log holds exactly one `SessionExited`, last, and matches the file. A
//! panic while the lock is held poisons it; the lock is always taken with
//! `PoisonError::into_inner`, so it stays usable.
//!
//! Live updates go through a bounded broadcast channel ([`LIVE_CAPACITY`]) so a
//! slow subscriber never blocks the session. A receiver that falls further
//! behind gets `RecvError::Lagged` and has lost those updates; it recovers by
//! subscribing again with `from_seq` set to the last seq it delivered, since the
//! log still holds everything.
//!
//! # Model and mode
//!
//! `set_model` and `set_mode` check the name against the backend's
//! `BackendInfo::{models, modes}` (an empty list: the backend cannot switch),
//! hand the command to the backend and record a `Notice { Info, "model: <name>" }`
//! (or `"permissions: ..."`), all in one critical section like an interrupt. The
//! switch is recorded when it is handed to the backend; a later
//! `SessionStarted` (a backend that reports its model again) overrides
//! `model`, which is the truth. The notice bypasses the bus.
//!
//! # Labels
//!
//! Labels are metadata the server owns for the session's life; they are not
//! events and are not recorded in the log. An exited session keeps its labels
//! and refuses changes. The core gives no label a meaning except `role`, which
//! windows show.
//!
//! # Context and relays
//!
//! `attach(id, from, text)` queues `(from, text)` on the session (one text at
//! most [`ATTACH_BYTES`], all pending at most [`ATTACHED_BYTES`], else
//! `TooLarge`; an exited session refuses). When the next message is delivered,
//! under the lock where its `UserMessage` is recorded, the queue is drained:
//! one `Context { text, from }` is recorded per item, in order, right before
//! the `UserMessage`, and the backend is sent `"<text 1>\n\n<text 2>\n\n<message>"`.
//! The logged `UserMessage` keeps the user's own text. Contexts bypass the bus,
//! so an attach during a `user_message` hook joins the message being
//! dispatched; a message the bus drops leaves the queue for the next one.
//!
//! `relay(from, to, text)` computes `hop = from.hop + 1`, where `from.hop` is
//! the hop of `from`'s turn in flight (or of its last delivered turn when
//! idle); a message from a user has hop 0. Past [`MAX_HOPS`] nothing is
//! delivered, `from` records a warning `Notice` and the call fails with
//! `HopLimit`. Otherwise it goes through AgentTunnel as a `tell`: `from`
//! records `Tunnel { dir: out }`, and `to` queues the message as a turn of
//! its own with that hop and records `Tunnel { dir: in }` right before its
//! `UserMessage`. `from == to` is allowed: the hops end the loop. `Relay`
//! events are only read from old logs now.
//!
//! # AgentTunnel
//!
//! Each session keeps a tunnel queue (turn messages waiting for the end of
//! the turn in flight), an inbox and an accept policy; the router in
//! `tunnel.rs` decides, the session records. At each turn boundary, the
//! user's queued message goes first with the waiting tunnel messages
//! prepended as `Context { from: "tunnel" }`; with no user message queued,
//! the waiting ones run as one batched turn. When a turn that delivered tunnel
//! messages ends, the router is told (in a task of its own) so it can
//! auto-reply to unanswered asks and notify senders.
//!
//! # Messages into sessions that do not ask
//!
//! A session knows who created it and who set its current mode (`creator`,
//! `mode_origin`). When a turn message from a plugin or another session
//! reaches the head of the queue while the session's mode does not ask
//! (not among its backend's `asking_modes`), `plugins::send_gate` decides,
//! with the mode of that moment: delivered (said once per sender and mode in
//! a notice) or held. A session whose accept policy is `ask` holds every such
//! message, whatever its mode, except a reply to an ask it made. A held
//! message keeps its turn current and asks the user
//! with an `h7-msg-*` approval of kind `tunnel` (through `ask_user`, the
//! plugin tool gate's machinery), in a task of its own so the sender is not
//! kept waiting. Allowed, it is dispatched; denied, interrupted or unanswered
//! for 24 hours, its turn ends in error and its tunnel messages are refused.
//! Plugin hooks can deny it but not allow it.
//!
//! # Exited sessions
//!
//! At most [`MAX_EXITED`] exited sessions stay in memory. A watcher task per
//! session notes its exit in the session list (as does `close`); once more
//! than that many have exited, the one that exited first is forgotten. Its
//! log stays on disk, but it is no longer listed and asking for it gives
//! `NotFound`. A session that has not exited is never forgotten. `close_all`
//! marks the list closing: from then on `create` is refused.
//!
//! Disk writes happen in a per-session writer task fed through an unbounded
//! queue filled under the lock, so the file is in seq order but no file I/O
//! runs under the lock. A failed write is logged with `tracing::warn!` and the
//! session carries on; the in-memory log stays complete. When the session exits
//! the queue closes; the writer drains it and finishes, and `close` waits for it.
//!
//! # Snapshots
//!
//! Beside its log the session keeps `<id>.snapshot.json` ([`crate::snapshot`]):
//! what it needs to come back after the server is gone. Whatever changes what a
//! snapshot holds (the backend's resume token, a turn queued, dispatched or
//! completed, the mode or model, labels, attached context, a close) marks the
//! log dirty; when the guard of that critical section is dropped, a snapshot
//! of the final state is built under the lock and queued to the same writer as
//! the log lines, as `WriterItem::Snapshot`. So a snapshot is always written
//! after the lines queued before it, and never describes an event that is not
//! yet on disk. The writer keeps only the latest pending snapshot and writes it
//! at most once per [`SNAPSHOT_INTERVAL`]; a pending one is written before the
//! writer finishes. A failed write is a warning; the session goes on.
//!
//! The session also records who created it and who set its mode
//! ([`Origin`]): `create_by` and `set_mode_by` take the origin; a mode given at
//! create takes the creator's.

use std::collections::hash_map::RandomState;
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::hash::{BuildHasher, Hasher};
use std::ops::{Deref, DerefMut};
use std::panic::AssertUnwindSafe;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use futures_util::FutureExt;
use h7_protocol::event::{AgentEvent, NoticeLevel, SessionState, ToolKind};
use h7_protocol::methods::{
    LABEL_VALUE_CHARS, MAX_LABELS, Origin, SessionCreateParams, SessionCreateResult, SessionInfo,
    is_label_key, is_label_value,
};
use h7_protocol::paths;
use serde::Serialize;
use serde_json::Value;
use tokio::io::AsyncWriteExt;
use tokio::sync::{broadcast, mpsc, oneshot, watch};
use tokio::task::{JoinHandle, JoinSet};
use tracing::instrument::WithSubscriber;

use crate::backend::conform::{Conform, Violation};
use crate::backend::{
    AgentCommand, Backend, BackendHandle, BackendInfo, BackendRegistry, H7_MCP_SERVER, McpLaunch,
    PluginTools, ResumeError, SessionConfig,
};
use crate::bus::{AfterRecord, EventBus, Processed, ServerTopic, SessionCreated, Topics};
use crate::live::{self, LiveTail};
use crate::memory::MemoryStore;
use crate::plugins::{Gate as SendRule, PluginHost, Provenance, SendGate, StatusCx, send_gate};
use crate::snapshot::{self, OpenAskState, QueuedTurn, SessionSnapshot, TunnelSessionState};
use crate::status;
use crate::tunnel::store::{TunnelStore, make_room_in};
use crate::tunnel::{Address, Incoming, Tunnel, TunnelError, TurnEnded};
use h7_protocol::plugin::StatusSegment;
use h7_protocol::tunnel::{AcceptPolicy, Direction, Envelope, StoredEnvelope, Via};

/// The least time between two snapshot writes of one session.
pub const SNAPSHOT_INTERVAL: Duration = Duration::from_millis(50);
/// Live updates a subscriber may fall behind by before it starts losing them.
pub const LIVE_CAPACITY: usize = 1024;
/// How many exited sessions stay in memory (and listed); older ones are
/// forgotten, oldest exit first. Their logs stay on disk.
const MAX_EXITED: usize = 20;
/// What `close` waits, beyond the backend's shutdown grace, for the backend
/// to exit and the log to be written.
const CLOSE_MARGIN: Duration = Duration::from_secs(3);

/// The longest the bus may take for one event; past it the event goes on unchanged.
/// Each plugin is bounded by its own budget; this is the backstop for the whole chain.
/// How long `create`, and the plugin and config requests, wait for the plugin host to finish loading.
pub const READY_TIMEOUT: Duration = Duration::from_secs(10);
/// How long a plugin tool call H7 gates (see "Plugin tool gate") waits for
/// its approval before it is denied: the plugin host's budget for one tool
/// call (`h7_plugin::limits::TOOL_BUDGET`).
pub const TOOL_APPROVAL_TIMEOUT: Duration = Duration::from_secs(60);
/// The prefix of the ids of approvals H7 asks for itself; never a backend's.
const GATE_ID_PREFIX: &str = "h7-tool-";
/// The id prefix of a held message's approval (see "Messages into sessions
/// that do not ask"); plugin hooks can deny these but never allow them.
pub const MESSAGE_GATE_PREFIX: &str = "h7-msg-";
/// How long a held message waits for the user before it is denied.
const HELD_TIMEOUT: Duration = Duration::from_secs(24 * 3600);
/// How much of a held message the approval shows.
const HELD_TEXT_BYTES: usize = 2048;

/// What a [`SessionManager`] takes besides its backends and its bus.
#[derive(Default)]
pub struct SessionOptions {
    /// `create` waits (at most `READY_TIMEOUT`) until this is true. `None`: no wait.
    pub ready: Option<watch::Receiver<bool>>,
    pub plugins: Option<Arc<dyn PluginHost>>,
    /// How agent CLIs start `h7 mcp-bridge`. `None`: no bridge.
    pub bridge: Option<McpLaunch>,
}

pub const BUS_BACKSTOP: Duration = Duration::from_secs(5);
/// The result of a turn whose message an interceptor dropped.
/// The most relays in a chain: a message relayed more often than this is refused.
pub use h7_protocol::tunnel::MAX_HOPS;
/// The longest text one `attach` may add.
pub const ATTACH_BYTES: usize = 16 * 1024;
/// The most attached text that may wait for one message.
pub const ATTACHED_BYTES: usize = 64 * 1024;
const DROPPED: &str = "message was dropped before reaching the backend";
/// The result of a turn that was in flight when the server stopped.
const INTERRUPTED: &str = "interrupted: the H7 server stopped";
/// How many user and assistant texts a recap holds, at most.
const RECAP_TEXTS: usize = 20;
/// The longest recap, in bytes.
const RECAP_BYTES: usize = 16 * 1024;

/// What `[sessions] resume` in `config.toml` says to do with the sessions an
/// earlier server left, once they are loaded.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ResumePolicy {
    /// Respawn only those with work waiting; the rest on first need.
    #[default]
    Lazy,
    /// Respawn every one.
    Eager,
    /// Respawn none; each waits for `session.resume` or a new message.
    Off,
}

impl ResumePolicy {
    /// The policy a `config.toml` value names; `None` for anything else.
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "lazy" => Some(Self::Lazy),
            "eager" => Some(Self::Eager),
            "off" => Some(Self::Off),
            _ => None,
        }
    }
}
/// The result of a turn that was outstanding when the session exited.
const EXITED: &str = "session exited";

#[derive(Debug, Clone)]
pub enum SessionUpdate {
    Event {
        seq: u64,
        event: AgentEvent,
    },
    State(SessionState),
    /// The plugins' status segments changed. Never recorded in the log.
    Status(Vec<StatusSegment>),
    /// A live event (see [`crate::live`]): no seq, never recorded.
    Live(AgentEvent),
}

/// Stored events with seq > `from_seq`, and a receiver for everything after them.
pub struct Subscription {
    /// The session state at the moment of subscribing; later changes arrive on `live`.
    pub state: SessionState,
    /// The session's last seq at the moment of subscribing (0 if it has no events).
    pub last_seq: u64,
    pub replay: Vec<(u64, AgentEvent)>,
    pub live: broadcast::Receiver<SessionUpdate>,
    /// The plugins' status segments at the moment of subscribing.
    pub status: Vec<StatusSegment>,
    /// The live tail at the moment of subscribing (see [`crate::live`]).
    pub live_tail: Vec<AgentEvent>,
}

#[derive(Debug, thiserror::Error)]
pub enum SessionError {
    #[error("session not found: {0}")]
    NotFound(String),
    #[error("unknown backend: {0}")]
    UnknownBackend(String),
    #[error("backend failed: {0}")]
    Backend(String),
    #[error("session {0} has exited")]
    Exited(String),
    #[error("the server is shutting down")]
    ShuttingDown,
    #[error("approval {0} is not pending: it is unknown or was already answered")]
    ApprovalNotPending(String),
    #[error("{0}")]
    Unsupported(String),
    #[error("{0}")]
    TooLarge(String),
    #[error("relay from {from} to {to} refused: hop {hop} is more than {MAX_HOPS}")]
    HopLimit { from: String, to: String, hop: u32 },
    #[error("timed out")]
    Timeout,
    #[error("{0}")]
    InvalidLabel(String),
    #[error("session {0} cannot be resumed: its backend is not available in this server")]
    NotResumable(String),
    #[error("{0}")]
    NothingToRetry(String),
}

/// The most events one `history` call returns.
pub const HISTORY_LIMIT: usize = 500;

/// What `wait` waits for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WaitFor {
    /// The session is idle with nothing queued (or has exited).
    Idle,
    /// The session has exited.
    Exited,
    /// The given turn has ended (or the session has exited).
    Turn(u64),
}

/// How a turn ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TurnEnd {
    pub turn: u64,
    pub is_error: bool,
    pub result: Option<String>,
}

/// What `wait` saw when it returned.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WaitOutcome {
    pub state: SessionState,
    /// The end of the awaited turn; `None` unless waiting for a turn that ended.
    pub turn: Option<TurnEnd>,
}

/// What the session list mutex guards.
#[derive(Default)]
pub(crate) struct Registry {
    /// Oldest first. Sessions stay listed after they exit, until evicted.
    all: Vec<Arc<Session>>,
    /// The ids of the exited sessions in `all`, in the order they exited.
    exited: VecDeque<String>,
    /// Set by `close_all`; no session is added from then on.
    closing: bool,
    /// Ids chosen for sessions whose backend is still starting.
    reserved: Vec<String>,
    /// The live bridge tokens, each with the id of its session (see "Plugin
    /// tool gate"). Only here, in memory: never logged, never on disk.
    tokens: Vec<(String, String)>,
}

impl Registry {
    /// Revokes the bridge token of session `id`, if it has one.
    fn revoke_token(&mut self, id: &str) {
        self.tokens.retain(|(_, session)| session != id);
    }

    /// Notes that session `id` has exited, then forgets the oldest exited
    /// sessions beyond `max_exited`. Only sessions noted here are forgotten,
    /// and only exited ones are noted, so a live session is never evicted.
    /// Noting a session twice, or one already forgotten, does nothing.
    fn note_exit(&mut self, id: &str, max_exited: usize) {
        if !self.all.iter().any(|s| s.id == id) || self.exited.iter().any(|e| e == id) {
            return;
        }
        self.exited.push_back(id.to_string());
        while self.exited.len() > max_exited {
            let Some(oldest) = self.exited.pop_front() else {
                break;
            };
            self.all.retain(|s| s.id != oldest);
            tracing::debug!(session_id = %oldest, "exited session evicted from memory");
        }
    }
}

fn lock_registry(registry: &Mutex<Registry>) -> MutexGuard<'_, Registry> {
    registry.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The session `id` in `registry`, if it is still in memory.
pub(crate) fn find_session(registry: &Mutex<Registry>, id: &str) -> Option<Arc<Session>> {
    lock_registry(registry)
        .all
        .iter()
        .find(|s| s.id == id)
        .cloned()
}

/// Every session in `registry`, oldest first.
pub(crate) fn all_sessions(registry: &Mutex<Registry>) -> Vec<Arc<Session>> {
    lock_registry(registry).all.clone()
}

/// The sessions in `registry` that have not exited, oldest first.
pub(crate) fn live_sessions(registry: &Mutex<Registry>) -> Vec<Arc<Session>> {
    let all = lock_registry(registry).all.clone();
    all.into_iter().filter(|s| !s.is_exited()).collect()
}

pub struct SessionManager {
    registry: BackendRegistry,
    bus: Arc<EventBus>,
    /// Shared (weakly) with each session's exit watcher.
    sessions: Arc<Mutex<Registry>>,
    /// How many exited sessions stay in memory.
    max_exited: usize,
    /// The longest the bus may take for one event.
    backstop: Duration,
    options: SessionOptions,
    topics: Topics,
    memory: Arc<MemoryStore>,
    /// How long `create` waits for `options.ready`.
    ready_timeout: Duration,
    /// How long a gated plugin tool call waits for its approval.
    tool_approval_timeout: Duration,
    /// AgentTunnel's router.
    tunnel: Arc<Tunnel>,
}

impl SessionManager {
    /// Sets and removes labels of a session, all or nothing; returns all its labels after the change.
    pub fn label(
        &self,
        id: &str,
        changes: LabelChanges,
    ) -> Result<BTreeMap<String, String>, SessionError> {
        self.get(id)?.label(&changes)
    }

    pub fn new(registry: BackendRegistry, bus: EventBus) -> Self {
        Self::with_options(registry, bus, SessionOptions::default())
    }

    pub fn with_options(registry: BackendRegistry, bus: EventBus, options: SessionOptions) -> Self {
        Self::build(registry, bus, MAX_EXITED, options)
    }

    /// [`Self::new`], keeping at most `max_exited` exited sessions in memory.
    #[cfg(test)]
    pub(crate) fn with_max_exited(
        registry: BackendRegistry,
        bus: EventBus,
        max_exited: usize,
    ) -> Self {
        Self::build(registry, bus, max_exited, SessionOptions::default())
    }

    fn build(
        registry: BackendRegistry,
        bus: EventBus,
        max_exited: usize,
        options: SessionOptions,
    ) -> Self {
        let topics = Topics::new();
        let memory = Arc::new(MemoryStore::new(
            h7_protocol::paths::memory_dir(),
            topics.clone(),
        ));
        let sessions = Arc::new(Mutex::new(Registry::default()));
        let tunnel = Arc::new(Tunnel::new(
            Arc::downgrade(&sessions),
            TunnelStore::open(Some(paths::home_dir().join("tunnel").join("inboxes.json"))),
        ));
        Self {
            registry,
            topics,
            memory,
            tunnel,
            bus: Arc::new(bus),
            sessions,
            max_exited,
            backstop: BUS_BACKSTOP,
            options,
            ready_timeout: READY_TIMEOUT,
            tool_approval_timeout: TOOL_APPROVAL_TIMEOUT,
        }
    }

    /// [`Self::new`], with gated plugin tool calls waiting at most `timeout`
    /// for their approval.
    #[cfg(test)]
    pub(crate) fn with_tool_approval_timeout(mut self, timeout: Duration) -> Self {
        self.tool_approval_timeout = timeout;
        self
    }

    /// [`Self::new`], with the wait for the plugin host limited to `timeout`.
    #[cfg(test)]
    pub(crate) fn with_ready_timeout(mut self, timeout: Duration) -> Self {
        self.ready_timeout = timeout;
        self
    }

    /// [`Self::new`], with the bus backstop set to `backstop`.
    #[cfg(test)]
    pub(crate) fn with_backstop(mut self, backstop: Duration) -> Self {
        self.backstop = backstop;
        self
    }

    /// The memory store plugins use.
    pub fn memory(&self) -> &Arc<MemoryStore> {
        &self.memory
    }

    /// Server-wide topics.
    pub fn topics(&self) -> &Topics {
        &self.topics
    }

    /// AgentTunnel's router.
    pub fn tunnel(&self) -> &Arc<Tunnel> {
        &self.tunnel
    }

    fn sessions(&self) -> MutexGuard<'_, Registry> {
        lock_registry(&self.sessions)
    }

    /// Notes the session's exit as soon as it happens, so that exited
    /// sessions are evicted promptly, oldest exit first.
    fn watch_exit(&self, session: &Arc<Session>) {
        let mut state = session.state.clone();
        let registry = Arc::downgrade(&self.sessions);
        let id = session.id.clone();
        let max_exited = self.max_exited;
        let memory = Arc::clone(&self.memory);
        let tunnel = Arc::clone(&self.tunnel);
        let session_ref = Arc::downgrade(session);
        tokio::spawn(
            async move {
                // Fails only if the session was dropped, which it is not
                // before it has exited and been evicted. (The value's read
                // guard is dropped at the end of this statement.)
                let exited = state.wait_for(|s| *s == SessionState::Exited).await.is_ok();
                if exited && let Some(registry) = registry.upgrade() {
                    let mut registry = lock_registry(&registry);
                    registry.revoke_token(&id);
                    registry.note_exit(&id, max_exited);
                }
                if exited {
                    memory.drop_session(&id);
                    let (undelivered, in_flight) = session_ref
                        .upgrade()
                        .map(|s| s.tunnel_take_all())
                        .unwrap_or_default();
                    tunnel.session_exited(&id, undelivered, in_flight).await;
                }
            }
            .with_current_subscriber(),
        );
    }

    /// The session whose bridge was given `token`, while that session is
    /// alive. Every live token is compared in full, in constant time.
    /// A session that has exited no longer answers to its token, even before
    /// the token is revoked.
    pub fn session_for_token(&self, token: &str) -> Option<String> {
        let sessions = self.sessions();
        let mut found = None;
        for (live, id) in &sessions.tokens {
            if same_secret(live.as_bytes(), token.as_bytes()) {
                found = Some(id.clone());
            }
        }
        let exited = |id: &String| sessions.all.iter().any(|s| s.id == *id && s.is_exited());
        found.filter(|id| !exited(id))
    }

    #[cfg(test)]
    pub(crate) fn bridge_token_of(&self, id: &str) -> Option<String> {
        self.sessions()
            .tokens
            .iter()
            .find(|(_, session)| session == id)
            .map(|(token, _)| token.clone())
    }

    pub(crate) fn get(&self, id: &str) -> Result<Arc<Session>, SessionError> {
        self.sessions()
            .all
            .iter()
            .find(|s| s.id == id)
            .cloned()
            .ok_or_else(|| SessionError::NotFound(id.to_string()))
    }

    /// Waits until `options.ready` is true (the initial plugin load is over),
    /// at most the ready timeout; past it, goes on with a warning.
    pub async fn wait_ready(&self) {
        let Some(ready) = &self.options.ready else {
            return;
        };
        let mut ready = ready.clone();
        if tokio::time::timeout(self.ready_timeout, ready.wait_for(|r| *r))
            .await
            .is_err()
        {
            tracing::warn!(
                "plugins still loading after {} s; going on anyway",
                self.ready_timeout.as_secs()
            );
        }
    }

    /// Starts a backend session and, if `params.prompt` is set, sends it as the
    /// first message. Returns the new session's id and the prompt's turn.
    /// Fails with [`SessionError::ShuttingDown`] once `close_all` has begun,
    /// even if the backend was already starting: it is then shut down again.
    pub async fn create(
        &self,
        params: SessionCreateParams,
    ) -> Result<SessionCreateResult, SessionError> {
        self.create_by(params, Origin::User).await
    }

    /// [`Self::create`] for `creator`: a window or the CLI (`Origin::User`), or
    /// a plugin. A mode given in `params` is taken to be the creator's choice
    /// (see "Messages into sessions that do not ask").
    pub async fn create_by(
        &self,
        params: SessionCreateParams,
        creator: Origin,
    ) -> Result<SessionCreateResult, SessionError> {
        if self.sessions().closing {
            return Err(SessionError::ShuttingDown);
        }
        self.wait_ready().await;
        let backend = self
            .registry
            .get(&params.backend)
            .ok_or_else(|| SessionError::UnknownBackend(params.backend.clone()))?;
        let close_timeout = backend.shutdown_grace() + CLOSE_MARGIN;
        let info = backend.describe();
        if let Some(model) = &params.model {
            check_model(&info, model)?;
        }
        let dir = paths::sessions_dir();
        // The id is chosen before the spawn, so that the bridge the agent
        // starts can name its session (see "Plugin tool gate").
        let id = {
            let mut sessions = self.sessions();
            if sessions.closing {
                return Err(SessionError::ShuttingDown);
            }
            let id = unique_id(&sessions.all, &sessions.reserved, &dir, random_id);
            sessions.reserved.push(id.clone());
            id
        };
        // Released however `create` ends, even if its future is dropped.
        let mut reservation = Reservation {
            registry: &self.sessions,
            id: Some(id.clone()),
        };
        // Its bridge token is revoked with the reservation if `create` fails.
        let tools = self.plugin_tools(&id, &info)?;
        let config = SessionConfig {
            session_id: id.clone(),
            cwd: params.cwd.clone(),
            permission_mode: params.permission_mode.clone(),
            model: params.model.clone(),
            instructions: tools
                .as_ref()
                .map(|_| crate::tunnel::tools::instructions(&id, None)),
            tools,
        };
        let describer = Arc::clone(&backend);
        let BackendHandle {
            commands,
            mut events,
        } = backend
            .spawn(config)
            .await
            .map_err(|e| SessionError::Backend(format!("{e:#}")))?;
        let created = SessionCreated {
            session: id.clone(),
            backend: params.backend.clone(),
            cwd: params.cwd.clone(),
            model: params.model.clone(),
            permission_mode: params.permission_mode.clone(),
            prompt: params.prompt.clone(),
            creator: creator.clone(),
        };

        let session = {
            let mut sessions = self.sessions();
            sessions.reserved.retain(|r| *r != id);
            reservation.id = None;
            // Checked again under the lock `close_all` sets it under, so a
            // session either is refused or is among those it closes.
            if sessions.closing {
                sessions.revoke_token(&id);
                drop(sessions);
                abandon(commands, events, close_timeout);
                return Err(SessionError::ShuttingDown);
            }
            let session = Arc::new(Session::start(
                id,
                params.backend,
                params.cwd,
                info.gate_tools,
                params.permission_mode,
                creator,
                describer,
                commands,
                self.bus.clone(),
                close_timeout,
                self.backstop,
                Arc::clone(&self.tunnel),
            ));
            sessions.all.push(session.clone());
            session
        };
        self.watch_exit(&session);
        if let Some(plugins) = &self.options.plugins {
            tokio::spawn(status::drive(session.clone(), plugins.clone()).with_current_subscriber());
        }
        tracing::info!(session_id = %session.id, backend = %session.backend, "session created");
        self.topics.publish(ServerTopic::SessionCreated(created));

        // Record what the backend has emitted so far before the prompt. Best
        // effort: `spawn` returns before the backend has said anything, so
        // its `SessionStarted` can come later, through the pump, and
        // may follow the prompt in the log. Waiting for it here is not safe:
        // nothing guarantees that a backend emits it before it has read its
        // first message.
        let mut healthy = true;
        while healthy && let Ok(event) = events.try_recv() {
            healthy = matches!(
                session.ingest_guarded(event, 0).await,
                Ingested::Recorded | Ingested::Dispatch
            );
        }
        if healthy {
            let pump = tokio::spawn(pump(session.clone(), events, 0).with_current_subscriber());
            *lock_std(&session.pump) = Some(pump);
        }

        // The session is registered, so the caller gets its id whatever
        // happens next; a failure to deliver shows up in the session's events.
        let mut turn = None;
        if let Some(prompt) = params.prompt {
            match session.send(prompt).await {
                Ok(t) => turn = Some(t),
                Err(error) => {
                    tracing::warn!(session_id = %session.id, %error, "cannot deliver the prompt");
                }
            }
        }
        Ok(SessionCreateResult {
            session_id: session.id.clone(),
            turn,
        })
    }

    /// The plugin tools a session of a backend like `info` gets, if any; when
    /// they come through the bridge, a new bridge token is registered for `id`.
    fn plugin_tools(
        &self,
        id: &str,
        info: &BackendInfo,
    ) -> Result<Option<PluginTools>, SessionError> {
        // Every session whose agent takes extra tools gets the bridge, for
        // AgentTunnel's built-ins, whether or not a plugin is loaded.
        if !info.tool_injection {
            return Ok(None);
        }
        let launch = match &self.options.bridge {
            Some(bridge) => {
                let token = bridge_token()?;
                let launch = bridge.for_session(id, &token);
                self.sessions().tokens.push((token, id.to_owned()));
                Some(launch)
            }
            None => None,
        };
        Ok(Some(PluginTools {
            launch,
            host: self.options.plugins.clone(),
            builtins: Some(Arc::new(crate::tunnel::BuiltinTools(Arc::downgrade(
                &self.tunnel,
            )))),
        }))
    }

    /// Lists the sessions an earlier server left suspended (or that it lost
    /// in a crash) as suspended sessions of this one, without starting their
    /// backends: every `<id>.snapshot.json` in the sessions folder whose
    /// session was not closed, whose log does not end in `SessionExited` and
    /// whose backend this server has. See "Suspend and resume" in the module
    /// docs. Returns their ids, oldest first.
    pub fn load_suspended(&self) -> Vec<String> {
        let dir = paths::sessions_dir();
        let Ok(entries) = std::fs::read_dir(&dir) else {
            return Vec::new();
        };
        let mut snapshots: Vec<SessionSnapshot> = entries
            .filter_map(Result::ok)
            .filter(|entry| {
                entry
                    .file_name()
                    .to_str()
                    .is_some_and(|name| name.ends_with(".snapshot.json"))
            })
            .filter_map(|entry| match snapshot::read(&entry.path()) {
                Ok(snapshot) => Some(snapshot),
                Err(error) => {
                    tracing::warn!(%error, "session snapshot not resumed");
                    None
                }
            })
            .filter(|snapshot| !snapshot.closed)
            .collect();
        snapshots.sort_by_key(|s| s.created_at_ms);
        let mut loaded = Vec::new();
        for snap in snapshots {
            let Some(backend) = self.registry.get(&snap.backend) else {
                tracing::info!(session_id = %snap.id, backend = %snap.backend, "not resumed: no such backend here");
                continue;
            };
            if self.get(&snap.id).is_ok() {
                continue;
            }
            let events = read_log(&log_path(&dir, &snap.id));
            if matches!(events.last(), Some((_, AgentEvent::SessionExited { .. }))) {
                continue;
            }
            let file_seq = events.last().map_or(0, |(seq, _)| *seq);
            if snap.last_seq > file_seq {
                tracing::warn!(
                    session_id = %snap.id,
                    snapshot = snap.last_seq,
                    log = file_seq,
                    "the session log lost its tail; the log wins"
                );
            }
            let restored = reconcile(&snap, &events);
            let info = backend.describe();
            let session = Arc::new(Session::restore(
                snap,
                events,
                restored,
                info.gate_tools,
                backend.clone(),
                self.bus.clone(),
                backend.shutdown_grace() + CLOSE_MARGIN,
                self.backstop,
                Arc::clone(&self.tunnel),
            ));
            {
                let mut sessions = self.sessions();
                if sessions.closing {
                    break;
                }
                sessions.all.push(session.clone());
            }
            self.watch_exit(&session);
            self.tunnel
                .restore_asks(&session.id, session.tunnel_open_asks());
            if let Some(plugins) = &self.options.plugins {
                tokio::spawn(
                    status::drive(session.clone(), plugins.clone()).with_current_subscriber(),
                );
            }
            tracing::info!(session_id = %session.id, "suspended session loaded");
            loaded.push(session.id.clone());
        }
        loaded
    }

    /// Respawns, after a load, the sessions `policy` says to: `Eager` all of
    /// them, `Lazy` those with messages waiting, `Off` none.
    pub async fn respawn_loaded(&self, ids: &[String], policy: ResumePolicy) {
        for id in ids {
            let Ok(session) = self.get(id) else {
                continue;
            };
            let due = match policy {
                ResumePolicy::Eager => true,
                ResumePolicy::Lazy => {
                    let log = session.lock();
                    !log.queue.is_empty() || !log.tunnel_waiting.is_empty()
                }
                ResumePolicy::Off => false,
            };
            if due && let Err(error) = self.wake(&session).await {
                tracing::warn!(session_id = %id, %error, "cannot respawn the session");
            }
        }
    }

    /// Gives a suspended session a backend again (see "Suspend and resume"):
    /// `Backend::resume` on its token, or a fresh start with a recap when
    /// there is no token or the agent lost the conversation. Does nothing for
    /// a session that is not suspended.
    async fn wake(&self, session: &Arc<Session>) -> Result<(), SessionError> {
        let _one_at_a_time = session.respawn.lock().await;
        let (token, mode, model) = {
            let log = session.lock();
            if !log.suspended || log.state == SessionState::Exited {
                return Ok(());
            }
            (
                log.resume_token.clone(),
                log.mode.clone(),
                log.model.clone(),
            )
        };
        if self.sessions().closing {
            return Err(SessionError::ShuttingDown);
        }
        let backend = self
            .registry
            .get(&session.backend)
            .ok_or_else(|| SessionError::NotResumable(session.id.clone()))?;
        let info = backend.describe();
        // A new token for the new process; the old one (if any) goes.
        self.sessions().revoke_token(&session.id);
        let tools = self.plugin_tools(&session.id, &info)?;
        let config = SessionConfig {
            session_id: session.id.clone(),
            cwd: session.cwd.clone(),
            permission_mode: mode,
            model,
            instructions: tools.as_ref().map(|_| {
                crate::tunnel::tools::instructions(&session.id, session.tunnel_role().as_deref())
            }),
            tools,
        };
        let spawn_error = |e: anyhow::Error| SessionError::Backend(format!("{e:#}"));
        let started = match token.filter(|_| info.resumable) {
            Some(token) => match backend.resume(config.clone(), &token).await {
                Ok(handle) => Ok((handle, Some(token))),
                Err(ResumeError::Lost(_) | ResumeError::Unsupported) => {
                    tracing::info!(session_id = %session.id, "the agent lost the conversation; starting fresh");
                    backend
                        .spawn(config)
                        .await
                        .map(|h| (h, None))
                        .map_err(spawn_error)
                }
                Err(ResumeError::Spawn(e)) => Err(spawn_error(e)),
            },
            None => backend
                .spawn(config)
                .await
                .map(|h| (h, None))
                .map_err(spawn_error),
        };
        match started {
            Ok((handle, resumed)) => {
                session.attach_backend(handle, resumed);
                tracing::info!(session_id = %session.id, "session respawned");
                Ok(())
            }
            Err(error) => {
                self.sessions().revoke_token(&session.id);
                Err(error)
            }
        }
    }

    /// Respawns session `id` now if it is suspended (`session.resume`).
    pub async fn resume(&self, id: &str) -> Result<(), SessionError> {
        let session = self.get(id)?;
        self.wake(&session).await
    }

    /// Sends the text of the session's last turn that ended in error again,
    /// as a new message (`/retry`). Returns its turn.
    pub async fn retry(&self, id: &str) -> Result<u64, SessionError> {
        let session = self.get(id)?;
        let text = session.last_failed_text().ok_or_else(|| {
            SessionError::NothingToRetry(format!("session {id} has no failed turn to retry"))
        })?;
        self.wake(&session).await?;
        session.send(text).await
    }

    /// Every session still in memory (see "Exited sessions" in the module
    /// docs), oldest first.
    pub fn list(&self) -> Vec<SessionInfo> {
        let sessions = self.sessions().all.clone();
        sessions.iter().map(|s| s.info()).collect()
    }

    /// Up to `limit` (at most [`HISTORY_LIMIT`]) stored events with seq > `from_seq`.
    pub fn history(
        &self,
        id: &str,
        from_seq: u64,
        limit: usize,
    ) -> Result<Vec<(u64, AgentEvent)>, SessionError> {
        let session = self.get(id)?;
        let log = session.lock();
        let start = log.events.partition_point(|(seq, _)| *seq <= from_seq);
        Ok(log.events[start..]
            .iter()
            .take(limit.min(HISTORY_LIMIT))
            .cloned()
            .collect())
    }

    /// The project the session's cwd belongs to; see [`crate::project`].
    pub fn project_root(&self, id: &str) -> Result<PathBuf, SessionError> {
        Ok(crate::project::project_root(&self.get(id)?.cwd))
    }

    /// Returns once `until` holds: the session is idle with nothing queued, it
    /// has exited, or turn `n` has ended (an exit also answers a turn wait,
    /// with `turn: None`).
    pub async fn wait(
        &self,
        id: &str,
        until: WaitFor,
        timeout: Duration,
    ) -> Result<WaitOutcome, SessionError> {
        let session = self.get(id)?;
        tokio::time::timeout(timeout, session.wait(until))
            .await
            .map_err(|_| SessionError::Timeout)
    }

    /// Stored events with seq > from_seq, plus a receiver for everything after them.
    pub fn subscribe(&self, id: &str, from_seq: u64) -> Result<Subscription, SessionError> {
        Ok(self.get(id)?.subscribe(from_seq))
    }

    /// Queues `text` as the session's next turn and returns the turn's id. The
    /// message is dispatched before this returns if no turn is in flight;
    /// otherwise it waits for the turns ahead of it.
    pub async fn send(&self, id: &str, text: String) -> Result<u64, SessionError> {
        let session = self.get(id)?;
        self.wake(&session).await?;
        session.send(text).await
    }

    /// [`Self::send`] of `origin`'s message: into a session whose agent does
    /// not ask it may be held for the user at dispatch.
    pub async fn send_as(
        &self,
        id: &str,
        text: String,
        origin: Origin,
    ) -> Result<u64, SessionError> {
        self.get(id)?.send_queued(text, 0, Vec::new(), origin).await
    }

    /// Interrupts the turn in flight; queued messages stay queued.
    ///
    /// Known window: an interrupt that arrives while a turn is current but its
    /// message has not yet been handed to the backend (the dispatch is still
    /// in the bus or waiting for channel capacity) reaches a backend that has
    /// nothing to interrupt, so it has no effect and the turn then runs.
    ///
    /// Once the interrupt is accepted, every pending approval is cancelled
    /// (see "Approvals" in the module docs).
    pub async fn interrupt(&self, id: &str) -> Result<(), SessionError> {
        self.get(id)?.interrupt().await
    }

    /// Answers pending approval `approval_id`: the first answer wins, later
    /// ones (and answers to unknown ids) fail with
    /// [`SessionError::ApprovalNotPending`]. See "Approvals" in the module docs.
    pub async fn approve(
        &self,
        id: &str,
        approval_id: String,
        approved: bool,
    ) -> Result<(), SessionError> {
        self.get(id)?.approve(approval_id, approved).await
    }

    /// Allows pending approval `approval_id`, a question tool's, with the
    /// user's answers by question text; otherwise as [`Self::approve`].
    pub async fn answer(
        &self,
        id: &str,
        approval_id: String,
        answers: BTreeMap<String, String>,
    ) -> Result<(), SessionError> {
        self.get(id)?
            .approve_with(approval_id, true, Some(answers))
            .await
    }

    /// Whether a plugin tool call made by the agent of session `id` may run.
    /// For a backend that gates tools, the session asks for approval and this
    /// waits for the answer (see "Plugin tool gate" in the module docs);
    /// otherwise the agent has asked already, and the answer is yes.
    pub async fn authorize_tool(
        &self,
        id: &str,
        name: &str,
        input: serde_json::Value,
    ) -> Result<bool, SessionError> {
        let session = self.get(id)?;
        if !session.gate_tools {
            return Ok(true);
        }
        let kind = if crate::tunnel::tools::is_builtin(name) {
            ToolKind::Tunnel
        } else {
            ToolKind::Plugin
        };
        Ok(session
            .gate_tool(name, kind, input, self.tool_approval_timeout)
            .await)
    }

    /// What backend `name` can do, if this manager has it.
    pub fn describe_backend(&self, name: &str) -> Option<BackendInfo> {
        self.registry.get(name).map(|backend| backend.describe())
    }

    /// What the session's backend can do.
    pub fn backend_info(&self, id: &str) -> Result<BackendInfo, SessionError> {
        Ok(self.get(id)?.backend_info())
    }

    /// Switches the session's model to `name`, one of its backend's models.
    pub async fn set_model(&self, id: &str, name: String) -> Result<(), SessionError> {
        let session = self.get(id)?;
        self.wake(&session).await?;
        session.switch(Switch::Model, name).await
    }

    /// Switches the session's mode to `name`, one of its backend's modes.
    pub async fn set_mode(&self, id: &str, name: String) -> Result<(), SessionError> {
        self.set_mode_by(id, name, Origin::User).await
    }

    /// [`Self::set_mode`], recording `origin` as who picked the mode.
    pub async fn set_mode_by(
        &self,
        id: &str,
        name: String,
        origin: Origin,
    ) -> Result<(), SessionError> {
        let session = self.get(id)?;
        self.wake(&session).await?;
        session.switch(Switch::Mode(origin), name).await
    }

    /// Records a `Notice` from H7 or a plugin in the session's log. It bypasses
    /// the bus: plugins never see notices, so one cannot loop on another's.
    pub fn notice(&self, id: &str, level: NoticeLevel, text: String) -> Result<(), SessionError> {
        self.get(id)?.notice(level, text)
    }

    /// Records a plugin's custom event, with the view its formatter makes of
    /// `data`. Like `notice`, it bypasses the bus: plugins never see custom events.
    pub async fn emit_custom(
        &self,
        id: &str,
        plugin: &str,
        name: &str,
        data: Value,
    ) -> Result<u64, SessionError> {
        let session = self.get(id)?;
        // Format first, outside every lock: the formatter runs on the plugin's thread.
        let view = match &self.options.plugins {
            Some(host) => host.format(plugin, name, &data).await,
            None => None,
        };
        let event = AgentEvent::Custom {
            plugin: plugin.to_owned(),
            name: name.to_owned(),
            data,
            view,
        };
        session.record_direct(event)
    }

    /// Queues `text` as context for the session's next message. It is
    /// recorded as a `Context` event when that message is delivered.
    pub fn attach(&self, id: &str, from: &str, text: String) -> Result<(), SessionError> {
        self.get(id)?.attach(from, text)
    }

    /// Sends `text` from session `from` to session `to` as a message of `to`,
    /// one hop further along the chain than `from`'s turn, through the
    /// tunnel (a `tell`, recorded as `Tunnel` in both logs). Unlike other
    /// tunnel messages it is queued as a turn of its own, so the caller gets
    /// its turn number. Returns the turn of the message in `to`.
    pub async fn relay(&self, from: &str, to: &str, text: String) -> Result<u64, SessionError> {
        self.relay_as(from, to, text, Origin::Session(from.to_owned()))
            .await
    }

    /// [`Self::relay`] made by `origin` (a plugin relaying between sessions
    /// is the sender the mode policy looks at).
    pub async fn relay_as(
        &self,
        from: &str,
        to: &str,
        text: String,
        origin: Origin,
    ) -> Result<u64, SessionError> {
        let source = self.get(from)?;
        let target = self.get(to)?;
        if source.is_exited() {
            return Err(SessionError::Exited(from.to_string()));
        }
        if target.is_exited() {
            return Err(SessionError::Exited(to.to_string()));
        }
        self.wake(&target).await?;
        let hop = source.hop() + 1;
        if hop > MAX_HOPS {
            let _ = source.notice(
                NoticeLevel::Warn,
                format!("relay to {to} refused: more than {MAX_HOPS} hops"),
            );
            return Err(SessionError::HopLimit {
                from: from.to_string(),
                to: to.to_string(),
                hop,
            });
        }
        let envelope = self
            .tunnel
            .relay_envelope(from, to, &text, hop)
            .map_err(|e| SessionError::Unsupported(e.to_string()))?;
        source.lock().append(AgentEvent::Tunnel {
            dir: Direction::Out,
            via: Via::Turn,
            envelope: Box::new(envelope.clone()),
        });
        let incoming = Incoming {
            text: text.clone(),
            envelope,
            on_done: crate::tunnel::OnDone::None,
        };
        target.send_queued(text, hop, vec![incoming], origin).await
    }

    /// Asks the backend to shut down and waits for it to exit. Closing an
    /// exited session succeeds at once. The exit is noted at once too (rather
    /// than when the exit watcher gets to it), so closes evict in their order.
    pub async fn close(&self, id: &str) -> Result<(), SessionError> {
        self.get(id)?.close().await?;
        self.sessions().note_exit(id, self.max_exited);
        Ok(())
    }

    /// Suspends every session concurrently (see "Suspend and resume"), and
    /// refuses new ones from now on: the next server picks them up.
    pub async fn suspend_all(&self, reason: &str) {
        let sessions = {
            let mut sessions = self.sessions();
            sessions.closing = true;
            sessions.all.clone()
        };
        let mut suspending = JoinSet::new();
        for session in sessions {
            let reason = reason.to_owned();
            suspending.spawn(
                async move {
                    // Waits for a respawn under way to end first.
                    let _one_at_a_time = session.respawn.lock().await;
                    session.suspend(&reason).await;
                }
                .with_current_subscriber(),
            );
        }
        while suspending.join_next().await.is_some() {}
    }

    /// Closes every session concurrently, and refuses new ones from now on.
    /// Failures are logged.
    pub async fn close_all(&self) {
        let sessions = {
            let mut sessions = self.sessions();
            sessions.closing = true;
            sessions.all.clone()
        };
        let mut closing = JoinSet::new();
        for session in sessions {
            closing.spawn(
                async move {
                    if let Err(error) = session.close().await {
                        tracing::warn!(session_id = %session.id, %error, "close failed");
                    }
                }
                .with_current_subscriber(),
            );
        }
        while closing.join_next().await.is_some() {}
    }
}

/// Whether a session of the backend `info` describes can start on `model`.
/// Like a switch, the model must be one of the backend's models; a backend
/// that does not know its models yet (Codex, before its first session lists
/// them) takes the name as given, and the agent itself refuses a bad one.
fn check_model(info: &BackendInfo, model: &str) -> Result<(), SessionError> {
    if info.models.is_empty() || info.models.contains(&model) {
        return Ok(());
    }
    Err(SessionError::Unsupported(format!(
        "{} has no model '{model}' (models: {})",
        info.name,
        info.models.join(", ")
    )))
}

#[derive(Clone)]
enum Switch {
    Model,
    /// With who picked the mode.
    Mode(Origin),
}

pub(crate) struct Session {
    id: String,
    backend: String,
    /// The session's backend, asked what it can do at each use: a backend's
    /// lists can change after the session starts (Codex learns its models
    /// from `model/list`).
    describer: Arc<dyn Backend>,
    cwd: PathBuf,
    /// H7 asks for approval of the agent's plugin tool calls itself.
    gate_tools: bool,
    created_at_ms: u64,
    bus: Arc<EventBus>,
    /// The longest the bus may take for one event.
    backstop: Duration,
    /// Checks the backend's events before anything else sees them; locked
    /// only on its own, never with `log`.
    conform: Mutex<Conform>,
    /// The backend's command channel; replaced when the session respawns.
    commands: Mutex<mpsc::Sender<AgentCommand>>,
    /// The task reading the current backend's events.
    pump: Mutex<Option<JoinHandle<()>>>,
    /// Held while the session respawns or suspends, so only one does at a time.
    respawn: tokio::sync::Mutex<()>,
    /// How long `close` waits: the backend's shutdown grace plus a margin.
    close_timeout: Duration,
    log: Mutex<Log>,
    /// Mirrors `Log::state` so `close` can wait for `Exited` without the lock.
    state: watch::Receiver<SessionState>,
    /// Never sent to; `changed()` fails once the disk writer has finished.
    disk_done: watch::Receiver<()>,
    /// AgentTunnel's router, told when a turn that delivered messages ends.
    tunnel: Arc<Tunnel>,
}

/// The turn being dispatched or worked on by the backend.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Current {
    turn: u64,
    /// The backend has been sent the message, so its next `TurnCompleted`
    /// ends this turn.
    delivered: bool,
}

/// What [`Session::ingest`] did with an event.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Ingested {
    /// Recorded (or dropped by the bus); nothing more to do.
    Recorded,
    /// Recorded, and a queued message is now ready to dispatch.
    Dispatch,
    /// The session has exited: nothing more is recorded and the pump stops.
    Exited,
    /// The event came from a backend process the session no longer has (it
    /// was suspended): dropped. The pump drains that backend's stream.
    Stale,
}

/// A message waiting for its turn.
#[derive(Debug, Clone, PartialEq)]
struct Queued {
    turn: u64,
    text: String,
    /// 0 for a user's (or a plugin's own) message; n for the n-th relay in a chain.
    hop: u32,
    /// The tunnel messages this turn delivers (a batched tunnel turn, a relay).
    incoming: Vec<Incoming>,
    /// Who sent the message itself (`User` for a batch: its senders are
    /// those of `incoming`).
    origin: Origin,
    /// The user allowed it after it was held: it is not checked again.
    cleared: bool,
}

/// Everything the session lock guards. See the module docs.
struct Log {
    state: SessionState,
    events: Vec<(u64, AgentEvent)>,
    live: broadcast::Sender<SessionUpdate>,
    state_watch: watch::Sender<SessionState>,
    /// Queue to the disk writer; dropped when the session exits.
    disk: Option<mpsc::UnboundedSender<WriterItem>>,
    /// The id the next `send` gets.
    next_turn: u64,
    current: Option<Current>,
    /// Messages waiting for `current` to end, oldest first.
    queue: VecDeque<Queued>,
    /// The hop of the turn in flight, or of the last delivered one.
    hop: u32,
    /// Attached context for the next delivered message: (from, text).
    context: Vec<(String, String)>,
    context_bytes: usize,
    /// From the last recorded `SessionStarted`.
    model: Option<String>,
    /// The message at the head of the queue while it waits for the user.
    held: Option<Queued>,
    /// (sender, mode) pairs already told they run without asking.
    unasked_noticed: Vec<(String, String)>,
    /// The permission mode: the one the session started with, then the switches.
    mode: Option<String>,
    /// Ids of the recorded `ApprovalRequested`s not yet resolved, oldest first.
    pending: Vec<String>,
    /// Pending approvals whose answer is in the bus: other answers refuse them.
    claimed: Vec<String>,
    /// Plugin tool calls waiting for their approval (H7's own requests), by
    /// approval id: the recorded resolution is sent to the call.
    gates: HashMap<String, oneshot::Sender<bool>>,
    /// The number of the last approval H7 asked for itself.
    next_gate: u64,
    /// How many interrupts were accepted.
    interrupts: u64,
    /// Summed from the recorded `Usage` events.
    input_tokens: u64,
    output_tokens: u64,
    cost_usd: Option<f64>,
    /// The plugins' status segments, as last set.
    status: Vec<StatusSegment>,
    /// Labels plugins gave the session; metadata, not events.
    labels: BTreeMap<String, String>,
    /// What snapshots say about the session that never changes.
    about: About,
    /// The agent's own id for the conversation, from the last
    /// `SessionStarted` that carried one.
    resume_token: Option<String>,
    /// Who created the session.
    creator: Origin,
    /// Who set the current mode.
    mode_origin: Origin,
    /// The message of the current turn, once it was taken from the queue.
    /// Only meaningful while `current` names its turn.
    in_flight: Option<Queued>,
    /// Set by `close`: the session is never resumed.
    closed: bool,
    /// Something a snapshot holds changed: one is queued when the lock is released.
    dirty: bool,
    /// What a late subscriber needs of the live events.
    tail: LiveTail,
    /// Tunnel turn messages waiting for the next turn boundary, oldest first.
    tunnel_waiting: Vec<Incoming>,
    /// The tunnel messages the turn in flight delivered (as its message or as context).
    turn_incoming: Vec<Incoming>,
    /// The last final assistant text of the turn in flight.
    last_text: Option<String>,
    /// Tunnel inbox messages, with their flags.
    inbox: Vec<StoredEnvelope>,
    /// An inbox message arrived since the last delivered turn.
    inbox_news: bool,
    accept: AcceptPolicy,
    /// Asks this session made that wait for their replies, kept for the
    /// snapshot (the router holds the asks themselves).
    open_asks: Vec<OpenAskState>,
    /// Tunnel sends made in the turn in flight.
    tunnel_sends: u32,
    /// Pending approvals of kind `tunnel`: only the user (or the user's
    /// `[tunnel] auto_approve`) may allow them, never a plugin hook.
    tunnel_pending: Vec<String>,
    /// Tunnel approvals the user's `auto_approve` answers, not yet answered.
    auto_approvals: Vec<String>,
    /// The session has no backend process (see "Suspend and resume").
    suspended: bool,
    /// Counts the backend processes the session had: only the events of the
    /// current one are taken.
    generation: u64,
}

/// What snapshots say about a session that never changes.
struct About {
    id: String,
    backend: String,
    cwd: PathBuf,
    created_at_ms: u64,
}

/// What the disk writer is given, in order.
enum WriterItem {
    Line(u64, AgentEvent),
    Snapshot(Box<SessionSnapshot>),
}

/// The session lock's guard: when it is dropped after a change a snapshot
/// holds, it queues a snapshot of the state it leaves (see "Snapshots").
struct LogGuard<'a>(MutexGuard<'a, Log>);

impl Deref for LogGuard<'_> {
    type Target = Log;

    fn deref(&self) -> &Log {
        &self.0
    }
}

impl DerefMut for LogGuard<'_> {
    fn deref_mut(&mut self) -> &mut Log {
        &mut self.0
    }
}

impl Drop for LogGuard<'_> {
    fn drop(&mut self) {
        if self.0.dirty {
            self.0.dirty = false;
            self.0.save();
        }
    }
}

impl Log {
    fn last_seq(&self) -> u64 {
        self.events.last().map_or(0, |(seq, _)| *seq)
    }

    /// Records `event`, keeping the pending approvals in step with the log:
    /// a recorded `ApprovalRequested` becomes pending, a recorded
    /// `ApprovalResolved` resolves it. A resolution of an approval that is not
    /// pending is not recorded, so each request is resolved at most once.
    /// Returns whether `event` was recorded.
    fn append(&mut self, event: AgentEvent) -> bool {
        match &event {
            AgentEvent::SessionStarted {
                model,
                backend_session_id,
                ..
            } => {
                self.model.clone_from(model);
                if backend_session_id.is_some() {
                    self.resume_token.clone_from(backend_session_id);
                }
                self.dirty = true;
            }
            AgentEvent::AssistantText {
                text,
                partial: false,
            } => self.last_text = Some(text.clone()),
            // The backend refused a switch, or changed mode itself.
            AgentEvent::ModeChanged { mode } => {
                self.mode = Some(mode.clone());
                self.dirty = true;
            }
            AgentEvent::UserMessage { .. }
            | AgentEvent::TurnCompleted { .. }
            | AgentEvent::Context { .. } => self.dirty = true,
            AgentEvent::Usage {
                input_tokens,
                output_tokens,
                cost_usd,
                ..
            } => {
                self.input_tokens = self.input_tokens.saturating_add(*input_tokens);
                self.output_tokens = self.output_tokens.saturating_add(*output_tokens);
                if let Some(cost) = cost_usd {
                    self.cost_usd = Some(self.cost_usd.unwrap_or(0.0) + cost);
                }
            }
            // A repeated request for an id already pending stays one entry.
            AgentEvent::ApprovalRequested { id, kind, .. } if !self.pending.contains(id) => {
                self.pending.push(id.clone());
                if *kind == ToolKind::Tunnel {
                    self.tunnel_pending.push(id.clone());
                }
            }
            AgentEvent::ApprovalResolved { id, .. } => {
                let Some(index) = self.pending.iter().position(|p| p == id) else {
                    tracing::debug!(approval_id = %id, "resolution of an approval that is not pending; not recorded");
                    return false;
                };
                self.pending.remove(index);
                self.claimed.retain(|c| c != id);
                self.tunnel_pending.retain(|t| t != id);
                self.auto_approvals.retain(|t| t != id);
                if let Some(gate) = self.gates.remove(id)
                    && let AgentEvent::ApprovalResolved { approved, .. } = &event
                {
                    // The call may have given up waiting.
                    let _ = gate.send(*approved);
                }
            }
            _ => {}
        }
        let seq = self.last_seq() + 1;
        if let Some(disk) = &self.disk {
            // The writer only stops after `disk` is dropped, so this cannot fail.
            let _ = disk.send(WriterItem::Line(seq, event.clone()));
        }
        self.tail.settle(&event);
        // An error only means nobody is subscribed.
        let _ = self.live.send(SessionUpdate::Event {
            seq,
            event: event.clone(),
        });
        self.events.push((seq, event));
        true
    }

    /// `Exited` is final: later transitions are ignored.
    fn set_state(&mut self, state: SessionState) {
        if self.state == state || self.state == SessionState::Exited {
            return;
        }
        self.state = state;
        self.state_watch.send_replace(state);
        let _ = self.live.send(SessionUpdate::State(state));
        if state == SessionState::Exited {
            self.disk = None;
            // Already cancelled on every exit path; nothing can answer them now.
            self.pending.clear();
            self.claimed.clear();
            self.gates.clear();
        }
    }

    /// True if approval `id` can still be answered.
    fn is_pending(&self, id: &str) -> bool {
        self.state != SessionState::Exited
            && self.pending.iter().any(|p| p == id)
            && !self.claimed.iter().any(|c| c == id)
    }

    /// Records every pending approval as denied, oldest first, bypassing the
    /// bus. The backend is not told: the interrupt or exit that cancels them
    /// is answer enough. On exit the backend is gone (or being shut down).
    /// On interrupt, the Claude Code CLI (2.1.346, recorded in
    /// `tests/fixtures/claude/approval_interrupt.jsonl`) withdraws its open
    /// permission request itself: it emits `control_cancel_request` for it,
    /// rejects the tool use and ends the turn, without waiting for an answer.
    /// An answer sent after that would name a request it no longer has.
    fn cancel_approvals(&mut self) {
        while let Some(id) = self.pending.first().cloned() {
            // `append` removes it from `pending`: it is pending, so it is
            // recorded (and the loop moves on).
            let recorded = self.append(AgentEvent::ApprovalResolved {
                id,
                approved: false,
            });
            debug_assert!(recorded, "a pending approval was not resolved");
            if !recorded {
                break;
            }
        }
    }

    /// `Running` while a turn is in flight or queued, `Idle` otherwise.
    fn settle(&mut self) {
        let busy = self.current.is_some() || !self.queue.is_empty();
        self.set_state(if busy {
            SessionState::Running
        } else {
            SessionState::Idle
        });
    }

    /// Records the end of `turn` in error, bypassing the bus.
    fn fail_turn(&mut self, turn: u64, reason: &str) {
        self.append(AgentEvent::TurnCompleted {
            is_error: true,
            result: Some(reason.to_string()),
            turn: Some(turn),
        });
    }

    /// Ends the current turn and every queued one in error, in turn order.
    /// Queued messages are dropped unrecorded; the tunnel messages among them
    /// join the waiting ones (the tunnel expires them).
    fn fail_all_turns(&mut self, reason: &str) {
        if let Some(current) = self.current.take() {
            self.fail_turn(current.turn, reason);
        }
        if let Some(held) = self.held.take() {
            self.tunnel_waiting.extend(held.incoming);
        }
        while let Some(Queued { turn, incoming, .. }) = self.queue.pop_front() {
            self.fail_turn(turn, reason);
            self.tunnel_waiting.extend(incoming);
        }
    }

    /// With no turn in flight and no user message queued, the waiting
    /// tunnel messages become one batched turn: one message holding them
    /// all, at the highest of their hops.
    fn queue_tunnel_batch(&mut self) {
        if self.state == SessionState::Exited
            || self.current.is_some()
            || !self.queue.is_empty()
            || self.tunnel_waiting.is_empty()
        {
            return;
        }
        let incoming = std::mem::take(&mut self.tunnel_waiting);
        let hop = incoming.iter().map(|i| i.envelope.hop).max().unwrap_or(0);
        let text = incoming
            .iter()
            .map(|i| i.text.as_str())
            .collect::<Vec<_>>()
            .join("\n\n");
        let turn = self.next_turn;
        self.next_turn += 1;
        self.queue.push_back(Queued {
            turn,
            text,
            hop,
            incoming,
            origin: Origin::User,
            cleared: false,
        });
    }

    /// True if no dispatch is running and a message is waiting.
    fn ready_to_dispatch(&self) -> bool {
        // A suspended session keeps its queue until its backend is back.
        self.state != SessionState::Exited
            && !self.suspended
            && self.current.is_none()
            && !self.queue.is_empty()
    }

    /// What the session would need to come back now.
    fn snapshot(&self) -> SessionSnapshot {
        let queued = |q: &Queued| QueuedTurn {
            turn: q.turn,
            text: q.text.clone(),
            hop: q.hop,
            // A message from a plugin or a session the user has not allowed
            // yet: the mode policy checks it again when it is dispatched.
            gate: (!q.origin.is_user() && !q.cleared).then(|| SendGate {
                origin: q.origin.clone(),
                reason: format!("a message from {}", origin_label(&q.origin)),
            }),
            envelopes: q.incoming.iter().map(|i| i.envelope.id.clone()).collect(),
        };
        let in_flight = self
            .in_flight
            .as_ref()
            .filter(|q| self.current.is_some_and(|c| c.turn == q.turn))
            .map(queued);
        SessionSnapshot {
            format: snapshot::FORMAT,
            id: self.about.id.clone(),
            backend: self.about.backend.clone(),
            cwd: self.about.cwd.clone(),
            created_at_ms: self.about.created_at_ms,
            saved_at_ms: now_ms(),
            resume_token: self.resume_token.clone(),
            model: self.model.clone(),
            mode: self.mode.clone(),
            mode_origin: self.mode_origin.clone(),
            creator: self.creator.clone(),
            labels: self.labels.clone(),
            last_seq: self.last_seq(),
            next_turn: self.next_turn,
            hop: self.hop,
            in_flight,
            // A message held for the user is the head of the queue.
            queue: self.held.iter().chain(&self.queue).map(queued).collect(),
            attached: self.context.clone(),
            tunnel: TunnelSessionState {
                inbox: self.inbox.clone(),
                waiting: self
                    .tunnel_waiting
                    .iter()
                    .map(|i| i.envelope.clone())
                    .collect(),
                asks: self
                    .open_asks
                    .iter()
                    .map(|a| a.envelope.id.clone())
                    .collect(),
                accept: self.accept,
                open_asks: self.open_asks.clone(),
                queued: self
                    .held
                    .iter()
                    .chain(&self.queue)
                    .flat_map(|q| q.incoming.iter().map(|i| i.envelope.clone()))
                    .collect(),
                on_done: self
                    .tunnel_waiting
                    .iter()
                    .chain(
                        self.held
                            .iter()
                            .chain(&self.queue)
                            .flat_map(|q| q.incoming.iter()),
                    )
                    .filter(|i| !i.on_done.is_default())
                    .map(|i| (i.envelope.id.clone(), i.on_done))
                    .collect(),
            },
            closed: self.closed,
        }
    }

    /// Queues a snapshot for the disk writer, after the lines queued so far.
    /// Nothing once the session has exited (the writer is gone).
    fn save(&self) {
        if let Some(disk) = &self.disk {
            let _ = disk.send(WriterItem::Snapshot(Box::new(self.snapshot())));
        }
    }
}

/// What `label` changes: `Some` sets a label, `None` removes it.
pub type LabelChanges = BTreeMap<String, Option<String>>;

fn check_labels(changes: &LabelChanges) -> Result<(), SessionError> {
    for (key, value) in changes {
        if !is_label_key(key) {
            return Err(SessionError::InvalidLabel(format!(
                "label key '{key}' must match [a-z][a-z0-9_.-]* (at most 32)"
            )));
        }
        if let Some(value) = value
            && !is_label_value(value)
        {
            return Err(SessionError::InvalidLabel(format!(
                "label {key}: a value is 1 to {LABEL_VALUE_CHARS} characters without control characters"
            )));
        }
    }
    Ok(())
}

impl Session {
    fn label(&self, changes: &LabelChanges) -> Result<BTreeMap<String, String>, SessionError> {
        check_labels(changes)?;
        let mut log = self.lock();
        if log.state == SessionState::Exited {
            return Err(SessionError::Exited(self.id.clone()));
        }
        let mut next = log.labels.clone();
        for (key, value) in changes {
            match value {
                Some(value) => next.insert(key.clone(), value.clone()),
                None => next.remove(key),
            };
        }
        if next.len() > MAX_LABELS {
            return Err(SessionError::InvalidLabel(format!(
                "a session has at most {MAX_LABELS} labels"
            )));
        }
        log.labels = next.clone();
        log.dirty = true;
        Ok(next)
    }

    // Called from `create` and `restore`; a parameter struct would only rename the arguments.
    #[allow(clippy::too_many_arguments)]
    fn start(
        id: String,
        backend: String,
        cwd: PathBuf,
        gate_tools: bool,
        mode: Option<String>,
        creator: Origin,
        describer: Arc<dyn Backend>,
        commands: mpsc::Sender<AgentCommand>,
        bus: Arc<EventBus>,
        close_timeout: Duration,
        backstop: Duration,
        tunnel: Arc<Tunnel>,
    ) -> Self {
        let (live, _) = broadcast::channel(LIVE_CAPACITY);
        let (state_watch, state) = watch::channel(SessionState::Starting);
        let (disk, lines) = mpsc::unbounded_channel();
        let (disk_done_tx, disk_done) = watch::channel(());
        let dir = paths::sessions_dir();
        let path = log_path(&dir, &id);
        let snapshot_path = snapshot::path(&dir, &id);
        tokio::spawn(
            write_log(path, snapshot_path, lines, disk_done_tx, SNAPSHOT_INTERVAL)
                .with_current_subscriber(),
        );
        let created_at_ms = now_ms();
        Self::assemble(
            id,
            backend,
            cwd,
            gate_tools,
            mode,
            creator,
            describer,
            commands,
            bus,
            close_timeout,
            backstop,
            tunnel,
            created_at_ms,
            (live, state_watch, state, disk, disk_done),
        )
    }

    /// A session an earlier server left: listed, `Idle`, suspended, with its
    /// log in memory and the recovery events recorded (see "Suspend and
    /// resume"). It has no backend until it respawns.
    #[allow(clippy::too_many_arguments)]
    fn restore(
        snap: SessionSnapshot,
        events: Vec<(u64, AgentEvent)>,
        restored: Reconciled,
        gate_tools: bool,
        describer: Arc<dyn Backend>,
        bus: Arc<EventBus>,
        close_timeout: Duration,
        backstop: Duration,
        tunnel: Arc<Tunnel>,
    ) -> Self {
        let (live, _) = broadcast::channel(LIVE_CAPACITY);
        let (state_watch, state) = watch::channel(SessionState::Idle);
        let (disk, lines) = mpsc::unbounded_channel();
        let (disk_done_tx, disk_done) = watch::channel(());
        let dir = paths::sessions_dir();
        tokio::spawn(
            write_log(
                log_path(&dir, &snap.id),
                snapshot::path(&dir, &snap.id),
                lines,
                disk_done_tx,
                SNAPSHOT_INTERVAL,
            )
            .with_current_subscriber(),
        );
        // No backend: every command finds the channel closed.
        let (commands, _) = mpsc::channel(1);
        let session = Self::assemble(
            snap.id.clone(),
            snap.backend.clone(),
            snap.cwd.clone(),
            gate_tools,
            restored.mode.clone(),
            snap.creator.clone(),
            describer,
            commands,
            bus,
            close_timeout,
            backstop,
            Arc::clone(&tunnel),
            snap.created_at_ms,
            (live, state_watch, state, disk, disk_done),
        );
        {
            let mut log = session.lock();
            log.state = SessionState::Idle;
            log.events = events;
            log.suspended = true;
            log.mode_origin = snap.mode_origin;
            log.model = restored.model;
            log.resume_token = restored.token;
            log.labels = snap.labels;
            log.next_turn = restored.next_turn;
            log.hop = snap.hop;
            log.context_bytes = restored.attached.iter().map(|(_, t)| t.len()).sum();
            log.context = restored.attached;
            log.queue = restored.queue;
            // Tunnel messages waiting for a turn wait again, and the asks
            // the session made wait on (the router takes them back once the
            // session is listed).
            log.tunnel_waiting = snap
                .tunnel
                .waiting
                .into_iter()
                .map(|envelope| Incoming {
                    text: crate::tunnel::render(&envelope, &tunnel.describe(&envelope.from)),
                    on_done: snap
                        .tunnel
                        .on_done
                        .get(&envelope.id)
                        .copied()
                        .unwrap_or_default(),
                    envelope,
                })
                .collect();
            log.inbox = snap.tunnel.inbox;
            log.accept = snap.tunnel.accept;
            log.open_asks = snap.tunnel.open_asks;
            log.pending = restored.pending;
            if !restored.suspended {
                log.append(AgentEvent::SessionSuspended {
                    reason: "crash".into(),
                });
            }
            // Nothing can answer them now.
            log.cancel_approvals();
            if let Some(turn) = restored.interrupted {
                log.append(AgentEvent::TurnCompleted {
                    is_error: true,
                    result: Some(INTERRUPTED.into()),
                    turn: Some(turn),
                });
                log.append(AgentEvent::Notice {
                    level: NoticeLevel::Warn,
                    text: format!(
                        "turn {turn} was interrupted when the server stopped; /retry runs it again"
                    ),
                });
            }
            log.dirty = true;
        }
        session
    }

    #[allow(clippy::too_many_arguments, clippy::type_complexity)]
    fn assemble(
        id: String,
        backend: String,
        cwd: PathBuf,
        gate_tools: bool,
        mode: Option<String>,
        creator: Origin,
        describer: Arc<dyn Backend>,
        commands: mpsc::Sender<AgentCommand>,
        bus: Arc<EventBus>,
        close_timeout: Duration,
        backstop: Duration,
        tunnel: Arc<Tunnel>,
        created_at_ms: u64,
        (live, state_watch, state, disk, disk_done): (
            broadcast::Sender<SessionUpdate>,
            watch::Sender<SessionState>,
            watch::Receiver<SessionState>,
            mpsc::UnboundedSender<WriterItem>,
            watch::Receiver<()>,
        ),
    ) -> Self {
        // A mode given at create is the creator's choice.
        let mode_origin = if mode.is_some() {
            creator.clone()
        } else {
            Origin::User
        };
        let about = About {
            id: id.clone(),
            backend: backend.clone(),
            cwd: cwd.clone(),
            created_at_ms,
        };
        let session = Self {
            id,
            backend,
            describer,
            cwd,
            gate_tools,
            created_at_ms,
            bus,
            backstop,
            conform: Mutex::new(Conform::default()),
            commands: Mutex::new(commands),
            pump: Mutex::new(None),
            respawn: tokio::sync::Mutex::new(()),
            close_timeout,
            log: Mutex::new(Log {
                state: SessionState::Starting,
                events: Vec::new(),
                live,
                state_watch,
                disk: Some(disk),
                next_turn: 1,
                current: None,
                queue: VecDeque::new(),
                hop: 0,
                context: Vec::new(),
                context_bytes: 0,
                model: None,
                mode,
                held: None,
                unasked_noticed: Vec::new(),
                pending: Vec::new(),
                claimed: Vec::new(),
                gates: HashMap::new(),
                next_gate: 0,
                interrupts: 0,
                input_tokens: 0,
                output_tokens: 0,
                cost_usd: None,
                status: Vec::new(),
                labels: BTreeMap::new(),
                about,
                resume_token: None,
                creator,
                mode_origin,
                in_flight: None,
                closed: false,
                // The first snapshot is written at once (below).
                dirty: true,
                tail: LiveTail::default(),
                tunnel_waiting: Vec::new(),
                turn_incoming: Vec::new(),
                last_text: None,
                inbox: Vec::new(),
                inbox_news: false,
                accept: AcceptPolicy::Open,
                open_asks: Vec::new(),
                tunnel_sends: 0,
                tunnel_pending: Vec::new(),
                auto_approvals: Vec::new(),
                suspended: false,
                generation: 0,
            }),
            state,
            disk_done,
            tunnel,
        };
        // Releasing the guard queues the first snapshot, so a session that
        // never has an event still comes back after a restart.
        drop(session.lock());
        session
    }

    fn lock(&self) -> LogGuard<'_> {
        LogGuard(self.log.lock().unwrap_or_else(PoisonError::into_inner))
    }

    /// The current backend's command channel.
    fn commands(&self) -> mpsc::Sender<AgentCommand> {
        lock_std(&self.commands).clone()
    }

    /// Takes `handle` as the session's backend after it was suspended:
    /// records `SessionResumed` (with, when the agent starts fresh, a warning
    /// and a recap for the next message), then reads its events and
    /// dispatches what is queued. `resumed`: the token the agent picked up.
    fn attach_backend(self: &Arc<Self>, handle: BackendHandle, resumed: Option<String>) {
        let BackendHandle { commands, events } = handle;
        let (generation, dispatch) = {
            let mut log = self.lock();
            log.generation += 1;
            *lock_std(&self.commands) = commands;
            *self.conform.lock().unwrap_or_else(PoisonError::into_inner) = Conform::default();
            let fresh = resumed.is_none();
            let recap = if fresh { recap(&log.events) } else { None };
            log.append(AgentEvent::SessionResumed {
                backend_session_id: resumed,
                fresh,
            });
            if fresh {
                log.append(AgentEvent::Notice {
                    level: NoticeLevel::Warn,
                    text: "the agent's own history was lost; H7's transcript is kept".into(),
                });
                if let Some(recap) = recap {
                    log.context_bytes += recap.len();
                    log.context.insert(0, ("h7".into(), recap));
                }
            }
            log.suspended = false;
            log.dirty = true;
            // Tunnel messages that waited while the session had no backend
            // run now, as they would have at the end of a turn.
            log.queue_tunnel_batch();
            (log.generation, log.ready_to_dispatch())
        };
        let pump = tokio::spawn(pump(self.clone(), events, generation).with_current_subscriber());
        *lock_std(&self.pump) = Some(pump);
        if dispatch {
            tokio::spawn(self.clone().dispatch_in_task().with_current_subscriber());
        }
    }

    /// Suspends the session for `reason`: its pending approvals are
    /// cancelled, `SessionSuspended` and a last snapshot are written, and its
    /// backend is shut down, its events from now on dropped. The log is
    /// flushed before this returns; nothing more is written to disk.
    async fn suspend(&self, reason: &str) {
        let (commands, pump) = {
            let mut log = self.lock();
            if log.state == SessionState::Exited || log.disk.is_none() {
                return;
            }
            let commands = if log.suspended {
                None
            } else {
                log.generation += 1;
                log.cancel_approvals();
                log.append(AgentEvent::SessionSuspended {
                    reason: reason.to_owned(),
                });
                log.suspended = true;
                Some(self.commands())
            };
            log.save();
            log.dirty = false;
            log.disk = None;
            (commands, lock_std(&self.pump).take())
        };
        let mut disk_done = self.disk_done.clone();
        let stop = async {
            if let Some(commands) = commands {
                // A closed channel means the backend is already going away.
                let _ = commands.send(AgentCommand::Shutdown).await;
            }
            if let Some(pump) = pump {
                let _ = pump.await;
            }
            let _ = disk_done.changed().await;
        };
        if tokio::time::timeout(self.close_timeout, stop)
            .await
            .is_err()
        {
            tracing::warn!(session_id = %self.id, "the session did not suspend in time");
        }
        tracing::info!(session_id = %self.id, reason, "session suspended");
    }

    /// The text of the last turn that ended in error, if any.
    fn last_failed_text(&self) -> Option<String> {
        let log = self.lock();
        let failed = log.events.iter().rev().find_map(|(_, e)| match e {
            AgentEvent::TurnCompleted {
                is_error: true,
                turn: Some(turn),
                ..
            } => Some(*turn),
            _ => None,
        })?;
        log.events.iter().rev().find_map(|(_, e)| match e {
            AgentEvent::UserMessage {
                text,
                turn: Some(turn),
            } if *turn == failed => Some(text.clone()),
            _ => None,
        })
    }

    fn is_exited(&self) -> bool {
        self.lock().state == SessionState::Exited
    }

    fn attach(&self, from: &str, text: String) -> Result<(), SessionError> {
        if text.len() > ATTACH_BYTES {
            return Err(SessionError::TooLarge(format!(
                "attached text is {} bytes; at most {ATTACH_BYTES}",
                text.len()
            )));
        }
        let mut log = self.lock();
        if log.state == SessionState::Exited {
            return Err(SessionError::Exited(self.id.clone()));
        }
        if log.context_bytes + text.len() > ATTACHED_BYTES {
            return Err(SessionError::TooLarge(format!(
                "at most {ATTACHED_BYTES} bytes of context may wait for one message"
            )));
        }
        log.context_bytes += text.len();
        log.context.push((from.to_string(), text));
        log.dirty = true;
        Ok(())
    }

    fn hop(&self) -> u32 {
        self.lock().hop
    }

    /// Records `event` unless the session has exited; returns its seq.
    /// Never through the bus.
    fn record_direct(&self, event: AgentEvent) -> Result<u64, SessionError> {
        let mut log = self.lock();
        if log.state == SessionState::Exited {
            return Err(SessionError::Exited(self.id.clone()));
        }
        log.append(event);
        Ok(log.last_seq())
    }

    /// Records a notice unless the session has exited.
    fn notice(&self, level: NoticeLevel, text: String) -> Result<(), SessionError> {
        self.record_direct(AgentEvent::Notice { level, text })
            .map(drop)
    }

    pub(crate) fn info(&self) -> SessionInfo {
        let log = self.lock();
        SessionInfo {
            id: self.id.clone(),
            backend: self.backend.clone(),
            cwd: self.cwd.clone(),
            state: log.state,
            created_at_ms: self.created_at_ms,
            last_seq: log.last_seq(),
            queued: u32::try_from(log.queue.len()).unwrap_or(u32::MAX),
            pending_approvals: u32::try_from(log.pending.len()).unwrap_or(u32::MAX),
            model: log.model.clone(),
            mode: log.mode.clone(),
            labels: log.labels.clone(),
            suspended: log.suspended,
            resumable: log.resume_token.is_some() && self.describer.describe().resumable,
            creator: log.creator.clone(),
            mode_origin: log.mode_origin.clone(),
        }
    }

    pub(crate) async fn wait(&self, until: WaitFor) -> WaitOutcome {
        let mut from_seq = 0;
        loop {
            let Subscription {
                state,
                replay,
                mut live,
                ..
            } = self.subscribe(from_seq);
            // Facts true at the moment of subscribing.
            if let WaitFor::Turn(n) = until
                && let Some(end) = replay.iter().find_map(|(_, e)| turn_end(e, n))
            {
                return WaitOutcome {
                    state,
                    turn: Some(end),
                };
            }
            if let Some(last) = replay.last() {
                from_seq = last.0;
            }
            if self.satisfied(until, state) {
                return WaitOutcome { state, turn: None };
            }
            loop {
                match live.recv().await {
                    Ok(SessionUpdate::Event { seq, event }) => {
                        from_seq = seq;
                        if let WaitFor::Turn(n) = until
                            && let Some(end) = turn_end(&event, n)
                        {
                            return WaitOutcome {
                                state: self.lock().state,
                                turn: Some(end),
                            };
                        }
                    }
                    Ok(SessionUpdate::State(state)) => {
                        if self.satisfied(until, state) {
                            return WaitOutcome { state, turn: None };
                        }
                    }
                    Ok(SessionUpdate::Status(_) | SessionUpdate::Live(_)) => {}
                    // Fell behind: subscribe again from the last seen seq.
                    Err(broadcast::error::RecvError::Lagged(_)) => break,
                    Err(broadcast::error::RecvError::Closed) => {
                        return WaitOutcome {
                            state: SessionState::Exited,
                            turn: None,
                        };
                    }
                }
            }
        }
    }

    fn satisfied(&self, until: WaitFor, state: SessionState) -> bool {
        match until {
            WaitFor::Exited | WaitFor::Turn(_) => state == SessionState::Exited,
            WaitFor::Idle => {
                state == SessionState::Exited
                    || (state == SessionState::Idle && self.lock().queue.is_empty())
            }
        }
    }

    pub(crate) fn subscribe(&self, from_seq: u64) -> Subscription {
        let log = self.lock();
        let start = log.events.partition_point(|(seq, _)| *seq <= from_seq);
        Subscription {
            state: log.state,
            last_seq: log.last_seq(),
            replay: log.events[start..].to_vec(),
            live: log.live.subscribe(),
            status: log.status.clone(),
            live_tail: log.tail.events(),
        }
    }

    /// Stores the segments and broadcasts them if they changed.
    pub(crate) fn set_status(&self, segments: Vec<StatusSegment>) {
        let mut log = self.lock();
        if log.status != segments {
            log.status.clone_from(&segments);
            let _ = log.live.send(SessionUpdate::Status(segments));
        }
    }

    pub(crate) fn status_cx(&self) -> StatusCx {
        let log = self.lock();
        StatusCx {
            session: self.id.clone(),
            state: log.state,
            model: log.model.clone(),
            input_tokens: log.input_tokens,
            output_tokens: log.output_tokens,
            cost_usd: log.cost_usd,
            cwd: self.cwd.clone(),
        }
    }

    /// Passes a backend event through the bus, records the result and applies
    /// what the original event implies for turns and state, even if the bus
    /// dropped it. An exited session records nothing more: its log ends at
    /// its one `SessionExited` (the backend's may follow one recorded after a
    /// panic).
    async fn ingest(&self, event: AgentEvent, generation: u64) -> (Ingested, AfterRecord) {
        if self.lock().generation != generation {
            return (Ingested::Stale, AfterRecord::default());
        }
        if live::is_live(&event, self.describer.live_text()) {
            self.ingest_live(event);
            return (Ingested::Recorded, AfterRecord::default());
        }
        // See "Conformance" in the module docs.
        let Some(event) = self.conformed(event) else {
            return (Ingested::Exited, AfterRecord::default());
        };
        // Stamp a turn end with the turn the backend was working on.
        let (event, ends_turn) = match event {
            AgentEvent::TurnCompleted {
                is_error, result, ..
            } => {
                let turn = {
                    let log = self.lock();
                    if log.state == SessionState::Exited {
                        return (Ingested::Exited, AfterRecord::default());
                    }
                    log.current.filter(|c| c.delivered).map(|c| c.turn)
                };
                let end = (turn, is_error, result.clone());
                let event = AgentEvent::TurnCompleted {
                    is_error,
                    result,
                    turn,
                };
                (event, Some(end))
            }
            other => {
                if self.is_exited() {
                    return (Ingested::Exited, AfterRecord::default());
                }
                (other, None)
            }
        };
        let exits = matches!(event, AgentEvent::SessionExited { .. });
        // A backend's own resolution is what the backend did: hooks see it
        // but cannot change its verdict.
        let backend_verdict = match &event {
            AgentEvent::ApprovalResolved { id, approved } => Some((id.clone(), *approved)),
            _ => None,
        };
        let Processed { mut events, after } = self.through_bus(event).await;
        if let Some((resolved_id, verdict)) = backend_verdict {
            for event in &mut events {
                if let AgentEvent::ApprovalResolved { id, approved } = event
                    && *id == resolved_id
                {
                    *approved = verdict;
                }
            }
        }
        // Tunnel tool approvals the user lets H7 answer (`[tunnel] auto_approve`).
        let auto: Vec<String> = events
            .iter()
            .filter_map(|e| match e {
                AgentEvent::ApprovalRequested {
                    id,
                    tool,
                    kind: ToolKind::Tunnel,
                    ..
                } if self.tunnel.auto_approved(tool) => Some(id.clone()),
                _ => None,
            })
            .collect();
        let mut log = self.lock();
        // It may have exited while the bus ran (a panic in a dispatch, say).
        if log.state == SessionState::Exited {
            return (Ingested::Exited, after);
        }
        // Or been suspended.
        if log.generation != generation {
            return (Ingested::Stale, after);
        }
        if exits {
            log.cancel_approvals();
            log.fail_all_turns(EXITED);
        }
        for event in events {
            log.append(event);
        }
        for id in auto {
            if log.pending.contains(&id) {
                log.auto_approvals.push(id);
            }
        }
        if exits {
            log.set_state(SessionState::Exited);
            return (Ingested::Exited, after);
        }
        let Some((turn, is_error, result)) = ends_turn else {
            return (Ingested::Recorded, after);
        };
        // Only if it is still current: an exit may have ended it meanwhile.
        let mut ended = None;
        if let Some(turn) = turn
            && log.current
                == Some(Current {
                    turn,
                    delivered: true,
                })
        {
            log.current = None;
            let incoming = std::mem::take(&mut log.turn_incoming);
            let text = result.or_else(|| log.last_text.take());
            if !incoming.is_empty() {
                ended = Some(TurnEnded {
                    session: self.id.clone(),
                    turn: Some(turn),
                    is_error,
                    text,
                    incoming,
                });
            }
            log.queue_tunnel_batch();
        }
        log.settle();
        let ingested = if log.ready_to_dispatch() {
            Ingested::Dispatch
        } else {
            Ingested::Recorded
        };
        drop(log);
        if let Some(ended) = ended {
            self.tunnel.spawn_turn_ended(ended);
        }
        (ingested, after)
    }

    /// Runs the bus for one event. With an empty bus this returns at once, with
    /// no clone, timer or await point, so the event path is exactly M3's. A bus
    /// slower than the backstop is skipped: the event goes on unchanged.
    async fn through_bus(&self, event: AgentEvent) -> Processed {
        if self.bus.is_empty() {
            return Processed {
                events: vec![event],
                after: AfterRecord::default(),
            };
        }
        let original = event.clone();
        match tokio::time::timeout(self.backstop, self.bus.process(&self.id, event)).await {
            Ok(processed) => processed,
            Err(_) => {
                tracing::error!(session_id = %self.id, "the event bus did not answer in time; event passed on unchanged");
                Processed {
                    events: vec![original],
                    after: AfterRecord::default(),
                }
            }
        }
    }

    /// Carries out what hooks asked for once their event is recorded: each
    /// approval is answered as a client's would be (first answer wins), in a
    /// task of its own so the pump never waits for it.
    ///
    /// Called with the session lock held (by a dispatch): it takes no lock
    /// itself, only its tasks do.
    fn apply_after(self: &Arc<Self>, after: AfterRecord) {
        for (approval_id, approved) in after.approvals {
            let session = Arc::clone(self);
            tokio::spawn(
                async move {
                    // Only the human provides the allow for a tunnel tool.
                    if approved && session.lock().tunnel_pending.contains(&approval_id) {
                        tracing::warn!(session_id = %session.id, %approval_id, "a plugin hook may not allow a tunnel approval; ignored");
                        return;
                    }
                    if let Err(error) = session.approve(approval_id, approved).await {
                        tracing::debug!(session_id = %session.id, %error, "a plugin's approval was not applied");
                    }
                }
                .with_current_subscriber(),
            );
        }
    }

    /// A live event: kept in the tail and broadcast, never recorded and never
    /// seen by the bus. An event the stream contract does not admit (output
    /// of a tool call that is not open) is dropped silently.
    fn ingest_live(&self, event: AgentEvent) {
        let admitted = self
            .conform
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .admits_live(&event);
        if !admitted {
            tracing::trace!(session_id = %self.id, ?event, "live event for no open tool call; dropped");
            return;
        }
        let mut log = self.lock();
        if log.state == SessionState::Exited {
            return;
        }
        log.tail.push(&event);
        // An error only means nobody is subscribed.
        let _ = log.live.send(SessionUpdate::Live(event));
    }

    /// Answers the tunnel approvals the user's `[tunnel] auto_approve`
    /// covers, each in a task of its own. Takes the session lock.
    fn apply_auto_approvals(self: &Arc<Self>) {
        let auto = std::mem::take(&mut self.lock().auto_approvals);
        for approval_id in auto {
            let session = Arc::clone(self);
            tokio::spawn(
                async move {
                    if let Err(error) = session.approve(approval_id, true).await {
                        tracing::debug!(session_id = %session.id, %error, "an auto-approval was not applied");
                    }
                }
                .with_current_subscriber(),
            );
        }
    }

    /// Runs a backend event through the `conform` stage: a violation is
    /// replaced by a `BackendError` saying what was dropped, and an event
    /// after `SessionExited` is dropped (`None`).
    fn conformed(&self, event: AgentEvent) -> Option<AgentEvent> {
        let checked = self
            .conform
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .check(&event);
        match checked {
            Ok(()) => Some(event),
            Err(Violation::AfterExit) => None,
            Err(violation) => {
                tracing::warn!(session_id = %self.id, %violation, ?event, "backend event breaks the contract; dropped");
                Some(violation.into_event())
            }
        }
    }

    /// [`Self::ingest`], but a panic (in an interceptor, say) exits the session
    /// instead of unwinding, and a queued message that is now due is
    /// dispatched in a task of its own. Returns false once the session has
    /// exited (or the call panicked): there is nothing more to read.
    async fn ingest_guarded(self: &Arc<Self>, event: AgentEvent, generation: u64) -> Ingested {
        match AssertUnwindSafe(self.ingest(event, generation))
            .catch_unwind()
            .await
        {
            Ok((ingested, after)) => {
                if ingested != Ingested::Stale {
                    self.apply_after(after);
                    self.apply_auto_approvals();
                }
                if ingested == Ingested::Dispatch {
                    tokio::spawn(self.clone().dispatch_in_task().with_current_subscriber());
                }
                ingested
            }
            Err(panic) => {
                let reason = panic_reason(panic.as_ref());
                self.exit_after_failure(format!("session pump panicked: {reason}"));
                Ingested::Exited
            }
        }
    }

    /// Records `message` as a `BackendError` and exits the session, bypassing
    /// the bus (which may be what failed), then asks the backend to stop,
    /// since nothing reads its events any more.
    fn exit_after_failure(&self, message: String) {
        tracing::error!(session_id = %self.id, %message, "session failed");
        let mut log = self.lock();
        if log.state != SessionState::Exited {
            log.append(AgentEvent::BackendError { message });
            log.cancel_approvals();
            log.fail_all_turns(EXITED);
            log.append(AgentEvent::SessionExited { code: None });
            log.set_state(SessionState::Exited);
        }
        drop(log);
        if let Err(error) = self.commands().try_send(AgentCommand::Shutdown) {
            tracing::warn!(
                session_id = %self.id,
                %error,
                "cannot ask the backend to shut down after the session failed; it may keep running"
            );
        }
    }

    /// The error for a command channel that is closed: the session has exited,
    /// or (if it has not, yet) its backend no longer takes commands.
    fn closed_error(&self) -> SessionError {
        if self.is_exited() {
            SessionError::Exited(self.id.clone())
        } else {
            self.deaf_error()
        }
    }

    fn deaf_error(&self) -> SessionError {
        SessionError::Backend(format!(
            "the backend of session {} no longer accepts messages",
            self.id
        ))
    }

    /// Queues the message as the next turn, dispatches it if nothing is in
    /// flight, and returns its turn.
    ///
    /// The dispatch runs in a task of its own: if the caller's future is
    /// dropped while the dispatch waits for channel capacity (a client that
    /// disconnects mid-request, say), the dispatch still finishes, instead of
    /// leaving its turn current forever and the queue stalled behind it.
    async fn send(self: &Arc<Self>, text: String) -> Result<u64, SessionError> {
        self.send_queued(text, 0, Vec::new(), Origin::User).await
    }

    /// [`Self::send`] for a message at `hop` that delivers the tunnel
    /// messages `incoming` (recorded as `Tunnel` right before its `UserMessage`).
    async fn send_queued(
        self: &Arc<Self>,
        text: String,
        hop: u32,
        incoming: Vec<Incoming>,
        origin: Origin,
    ) -> Result<u64, SessionError> {
        let turn = {
            let mut log = self.lock();
            if log.state == SessionState::Exited {
                return Err(SessionError::Exited(self.id.clone()));
            }
            let turn = log.next_turn;
            log.next_turn += 1;
            log.queue.push_back(Queued {
                turn,
                text,
                hop,
                incoming,
                origin,
                cleared: false,
            });
            log.settle();
            log.dirty = true;
            turn
        };
        let dispatch = tokio::spawn(self.clone().dispatch_in_task().with_current_subscriber());
        if let Err(error) = dispatch.await {
            // `dispatch_in_task` handles a failed dispatch itself.
            tracing::error!(session_id = %self.id, turn, %error, "dispatch supervisor failed");
        }
        Ok(turn)
    }

    /// Runs [`Self::dispatch`] in a task of its own and waits for it; if that
    /// task fails, the session ends (see [`Self::supervise_dispatch`]).
    async fn dispatch_in_task(self: Arc<Self>) {
        let session = self.clone();
        let task = tokio::spawn(async move { session.dispatch().await }.with_current_subscriber());
        self.supervise_dispatch(task).await;
    }

    /// Waits for a dispatch task. `dispatch` catches interceptor panics
    /// itself, so a failure here is a bug; it may have left a turn current
    /// that nothing will ever end, so the session exits as after a pump panic.
    async fn supervise_dispatch(&self, task: JoinHandle<()>) {
        if let Err(error) = task.await {
            self.exit_after_failure(format!("dispatch task failed: {error}"));
        }
    }

    /// Hands queued messages to the backend, one at a time, until one is
    /// delivered (its turn is then in flight), the queue is empty, another
    /// dispatch or turn is under way, or the session exits.
    async fn dispatch(self: &Arc<Self>) {
        loop {
            let (item, context) = {
                let mut log = self.lock();
                if !log.ready_to_dispatch() {
                    return;
                }
                let Some(item) = log.queue.pop_front() else {
                    return;
                };
                log.in_flight = Some(item.clone());
                // The turn is in flight: a crash from here interrupts it.
                log.dirty = true;
                log.current = Some(Current {
                    turn: item.turn,
                    delivered: false,
                });
                // Tunnel messages still waiting ride along as context.
                let context = std::mem::take(&mut log.tunnel_waiting);
                (item, context)
            };
            // The mode policy is applied with the mode of this moment.
            if !item.cleared
                && let Some(gate) = self.gate_for(&item)
            {
                self.hold(item, context, gate);
                return;
            }
            let Queued {
                turn,
                text,
                hop,
                incoming,
                ..
            } = item;
            let message = AgentEvent::UserMessage {
                text,
                turn: Some(turn),
            };
            let Processed { mut events, after } = match AssertUnwindSafe(self.through_bus(message))
                .catch_unwind()
                .await
            {
                Ok(processed) => processed,
                Err(panic) => {
                    let reason = panic_reason(panic.as_ref());
                    self.exit_after_failure(format!("session pump panicked: {reason}"));
                    return;
                }
            };
            // The recorded message is the turn's whatever the interceptors
            // did to its `turn`: clients follow a turn by it.
            let recorded = events.iter_mut().find_map(|e| match e {
                AgentEvent::UserMessage { text, turn: t } => {
                    *t = Some(turn);
                    Some(text.clone())
                }
                _ => None,
            });
            let mut permit = None;
            let mut undeliverable = None;
            if recorded.is_some() {
                let commands = self.commands();
                let mut state = self.state.clone();
                // Wait for channel capacity before taking the lock; sending on
                // the permit is then synchronous. An exited backend may never
                // free a slot, so stop waiting when the session exits (which
                // also ends this turn).
                tokio::select! {
                    reserved = commands.reserve_owned() => match reserved {
                        Ok(reserved) => permit = Some(reserved),
                        Err(_) => undeliverable = Some(self.deaf_error()),
                    },
                    _ = state.wait_for(|s| *s == SessionState::Exited) => return,
                }
            }
            let mut log = self.lock();
            if log.current
                != Some(Current {
                    turn,
                    delivered: false,
                })
            {
                // The session exited meanwhile and ended the turn; its
                // tunnel messages are expired with the waiting ones.
                log.tunnel_waiting.extend(incoming);
                log.tunnel_waiting.extend(context);
                return;
            }
            let failure = match (recorded, permit) {
                (Some(text), Some(permit)) => {
                    let contexts = std::mem::take(&mut log.context);
                    log.context_bytes = 0;
                    let mut delivered = String::new();
                    for (from, context) in contexts {
                        delivered.push_str(&context);
                        delivered.push_str("\n\n");
                        log.append(AgentEvent::Context {
                            text: context,
                            from,
                        });
                    }
                    let mut handed = Vec::new();
                    for message in &context {
                        log.append(AgentEvent::Tunnel {
                            dir: Direction::In,
                            via: Via::Context,
                            envelope: Box::new(message.envelope.clone()),
                        });
                        log.append(AgentEvent::Context {
                            text: message.text.clone(),
                            from: "tunnel".into(),
                        });
                        delivered.push_str(&message.text);
                        delivered.push_str("\n\n");
                        handed.push((message.clone(), Via::Context));
                    }
                    if std::mem::take(&mut log.inbox_news) {
                        let unread = log.inbox.iter().filter(|m| !m.read).count();
                        if unread > 0 {
                            let note = format!(
                                "You have {unread} unread H7 message{}; read them with h7_inbox.",
                                if unread == 1 { "" } else { "s" }
                            );
                            delivered.push_str(&note);
                            delivered.push_str("\n\n");
                            log.append(AgentEvent::Context {
                                text: note,
                                from: "tunnel".into(),
                            });
                        }
                    }
                    for message in &incoming {
                        log.append(AgentEvent::Tunnel {
                            dir: Direction::In,
                            via: Via::Turn,
                            envelope: Box::new(message.envelope.clone()),
                        });
                        handed.push((message.clone(), Via::Turn));
                    }
                    delivered.push_str(&text);
                    for event in events {
                        log.append(event);
                    }
                    self.apply_after(after);
                    permit.send(AgentCommand::UserMessage(delivered));
                    log.hop = hop;
                    log.tunnel_sends = 0;
                    log.last_text = None;
                    log.turn_incoming = context.into_iter().chain(incoming).collect();
                    log.current = Some(Current {
                        turn,
                        delivered: true,
                    });
                    drop(log);
                    if !handed.is_empty() {
                        self.tunnel.delivered(&handed);
                    }
                    return;
                }
                (Some(_), None) => {
                    let error = undeliverable.unwrap_or_else(|| self.deaf_error());
                    tracing::warn!(session_id = %self.id, turn, %error, "cannot deliver a message");
                    let reason = format!("cannot deliver the message: {error}");
                    log.fail_turn(turn, &reason);
                    reason
                }
                (None, _) => {
                    for event in events {
                        log.append(event);
                    }
                    self.apply_after(after);
                    log.fail_turn(turn, DROPPED);
                    DROPPED.to_owned()
                }
            };
            log.current = None;
            log.queue_tunnel_batch();
            log.settle();
            drop(log);
            let failed: Vec<Incoming> = context.into_iter().chain(incoming).collect();
            if !failed.is_empty() {
                self.tunnel.spawn_turn_ended(TurnEnded {
                    session: self.id.clone(),
                    turn: Some(turn),
                    is_error: true,
                    text: Some(failure),
                    incoming: failed,
                });
            }
        }
    }

    /// Waits for a slot in the backend's command channel, without the lock;
    /// `None` if the session exits first. An exited backend may never free a
    /// slot, so the exit ends the wait.
    async fn reserve(&self) -> Option<Result<mpsc::OwnedPermit<AgentCommand>, SessionError>> {
        let mut state = self.state.clone();
        tokio::select! {
            reserved = self.commands().reserve_owned() => Some(reserved.map_err(|_| self.closed_error())),
            _ = state.wait_for(|s| *s == SessionState::Exited) => None,
        }
    }

    /// What the session's backend can do now.
    fn backend_info(&self) -> BackendInfo {
        self.describer.describe()
    }

    /// Validates a model or mode switch against the backend's lists, hands it
    /// to the backend and records it, in one critical section.
    async fn switch(&self, what: Switch, name: String) -> Result<(), SessionError> {
        let info = self.backend_info();
        let (allowed, noun) = match what {
            Switch::Model => (info.models, "model"),
            Switch::Mode(_) => (info.modes, "mode"),
        };
        // The mode is what users know as the session's permissions.
        let (what_it_is, notice_name) = match what {
            Switch::Model => ("models", "model"),
            Switch::Mode(_) => ("permissions", "permissions"),
        };
        if allowed.is_empty() {
            return Err(SessionError::Unsupported(format!(
                "{} cannot switch {what_it_is}",
                info.name
            )));
        }
        if !allowed.contains(&name.as_str()) {
            return Err(SessionError::Unsupported(format!(
                "{} has no {noun} '{name}' ({noun}s: {})",
                info.name,
                allowed.join(", ")
            )));
        }
        let exited = || SessionError::Exited(self.id.clone());
        let permit = self.reserve().await.ok_or_else(exited)??;
        let mut log = self.lock();
        if log.state == SessionState::Exited {
            return Err(exited());
        }
        permit.send(match what {
            Switch::Model => AgentCommand::SetModel(name.clone()),
            Switch::Mode(_) => AgentCommand::SetMode(name.clone()),
        });
        match what {
            Switch::Model => log.model = Some(name.clone()),
            Switch::Mode(origin) => {
                log.mode = Some(name.clone());
                log.mode_origin = origin;
            }
        }
        log.dirty = true;
        log.append(AgentEvent::Notice {
            level: NoticeLevel::Info,
            text: format!("{notice_name}: {name}"),
        });
        Ok(())
    }

    /// Interrupts the turn in flight. Accepting the interrupt (sending it on a
    /// reserved slot) and cancelling the pending approvals happen in one
    /// critical section, so the backend's reply to the interrupt is recorded
    /// after the cancellations.
    async fn interrupt(&self) -> Result<(), SessionError> {
        let exited = || SessionError::Exited(self.id.clone());
        if self.is_exited() {
            return Err(exited());
        }
        // No backend, so nothing is running.
        if self.lock().suspended {
            return Ok(());
        }
        let permit = self.reserve().await.ok_or_else(exited)??;
        let mut log = self.lock();
        if log.state == SessionState::Exited {
            return Err(exited());
        }
        log.interrupts += 1;
        log.cancel_approvals();
        permit.send(AgentCommand::Interrupt);
        drop(log);
        // An ask the agent is waiting in ends with its turn.
        self.tunnel.asker_interrupted(&self.id);
        Ok(())
    }

    /// Asks for approval of a plugin tool call the agent made and waits for
    /// the resolution; true only if it was approved. See "Plugin tool gate"
    /// in the module docs.
    async fn gate_tool(
        self: &Arc<Self>,
        name: &str,
        kind: ToolKind,
        input: serde_json::Value,
        timeout: Duration,
    ) -> bool {
        let tool = format!("{H7_MCP_SERVER}.{name}");
        let auto = kind == ToolKind::Tunnel && self.tunnel.auto_approved(name);
        self.ask_user(GATE_ID_PREFIX, tool, kind, input, timeout, auto)
            .await
    }

    /// Asks the user for approval of something H7 itself gates (a plugin
    /// tool call, a held message) and waits for the resolution, at most
    /// `timeout`; true only if it was approved. The request passes through
    /// the bus like a backend's; `auto` records the allow at once (the
    /// user's `[tunnel] auto_approve`).
    async fn ask_user(
        self: &Arc<Self>,
        prefix: &str,
        tool: String,
        kind: ToolKind,
        input: serde_json::Value,
        timeout: Duration,
        auto: bool,
    ) -> bool {
        let (id, interrupts, answer) = {
            let mut log = self.lock();
            if log.state == SessionState::Exited {
                return false;
            }
            log.next_gate += 1;
            let id = format!("{prefix}{}", log.next_gate);
            let (tx, rx) = oneshot::channel();
            log.gates.insert(id.clone(), tx);
            (id, log.interrupts, rx)
        };
        let _gate = Gate {
            session: self,
            id: id.clone(),
        };
        let request = AgentEvent::ApprovalRequested {
            id: id.clone(),
            tool: tool.clone(),
            kind,
            input,
        };
        let Processed { events, after } = match AssertUnwindSafe(self.through_bus(request))
            .catch_unwind()
            .await
        {
            Ok(processed) => processed,
            Err(panic) => {
                self.exit_after_failure(format!(
                    "session pump panicked: {}",
                    panic_reason(panic.as_ref())
                ));
                return false;
            }
        };
        {
            let mut log = self.lock();
            if log.state == SessionState::Exited || log.interrupts != interrupts {
                return false;
            }
            for event in events {
                log.append(event);
            }
            if !log.pending.contains(&id) {
                return false; // the bus dropped the request
            }
            if auto {
                // The user's `[tunnel] auto_approve`: both events are recorded.
                log.append(AgentEvent::ApprovalResolved {
                    id: id.clone(),
                    approved: true,
                });
            }
        }
        self.apply_after(after);
        match tokio::time::timeout(timeout, answer).await {
            Ok(answer) => answer.unwrap_or(false),
            Err(_) => {
                let mut log = self.lock();
                if log.state != SessionState::Exited && log.pending.contains(&id) {
                    let what = if prefix == GATE_ID_PREFIX {
                        ", the tool did not run"
                    } else {
                        ""
                    };
                    log.append(AgentEvent::Notice {
                        level: NoticeLevel::Warn,
                        text: format!(
                            "no answer to approval {id} ({tool}) within {} s: denied{what}",
                            timeout.as_secs()
                        ),
                    });
                    log.append(AgentEvent::ApprovalResolved {
                        id,
                        approved: false,
                    });
                }
                false
            }
        }
    }

    /// Who created the session.
    pub(crate) fn creator(&self) -> Origin {
        self.lock().creator.clone()
    }

    /// Applies the accept policy and then the mode policy to `item`, with
    /// the session's policy and mode now: under `accept: ask` any sender but
    /// the user holds it; otherwise the first sender whose message may not
    /// run unasked does. A sender that may is told so once per mode (a
    /// notice in this session).
    fn gate_for(&self, item: &Queued) -> Option<SendGate> {
        let mut senders: Vec<Origin> = Vec::new();
        // Under `accept: ask` the user approves every message from another
        // sender, except a reply to an ask this session made (spec §2.8).
        let mut asking: Vec<Origin> = Vec::new();
        if !item.origin.is_user() {
            senders.push(item.origin.clone());
            asking.push(item.origin.clone());
        }
        for message in &item.incoming {
            let origin = match Address::parse(&message.envelope.from) {
                Ok(Address::Session(id)) => Origin::Session(id),
                Ok(Address::Plugin(name)) => Origin::Plugin(name),
                _ => continue,
            };
            if !self.tunnel.answers_own_ask(&message.envelope, &self.id)
                && !asking.contains(&origin)
            {
                asking.push(origin.clone());
            }
            if !senders.contains(&origin) {
                senders.push(origin);
            }
        }
        if let Some(sender) = asking.into_iter().next()
            && self.lock().accept == AcceptPolicy::Ask
        {
            return Some(SendGate {
                origin: sender,
                reason: "this session takes messages only with your approval (accept: ask)"
                    .to_owned(),
            });
        }
        if senders.is_empty() {
            return None;
        }
        let backend = self.backend_info();
        let (mode, target) = {
            let log = self.lock();
            let target = Provenance {
                creator: log.creator.clone(),
                mode_origin: log.mode_origin.clone(),
            };
            (log.mode.clone(), target)
        };
        let grants = self.tunnel.mode_grants();
        let allowed = |plugin: &str| {
            grants
                .as_ref()
                .map(|g| g.allowed_modes(plugin))
                .unwrap_or_default()
        };
        let trust = grants.as_ref().is_some_and(|g| g.trust_unasked());
        let mut unasked = Vec::new();
        for sender in senders {
            let sender_creator = match &sender {
                Origin::Session(id) => self.tunnel.creator_of(id),
                _ => None,
            };
            match send_gate(
                &backend,
                mode.as_deref(),
                &target,
                &sender,
                sender_creator.as_ref(),
                &allowed,
                trust,
            ) {
                SendRule::Open => {}
                SendRule::Unasked(why) => unasked.push((sender, why)),
                SendRule::Held(gate) => return Some(gate),
            }
        }
        let mode = mode.unwrap_or_else(|| "default".to_owned());
        let mut log = self.lock();
        for (sender, why) in unasked {
            let key = (origin_label(&sender), mode.clone());
            if log.unasked_noticed.contains(&key) {
                continue;
            }
            log.append(AgentEvent::Notice {
                level: NoticeLevel::Info,
                text: format!(
                    "messages from {} run without asking in mode {mode} ({why})",
                    key.0
                ),
            });
            log.unasked_noticed.push(key);
        }
        None
    }

    /// Holds `item`, the current turn's message, for the user's approval: the
    /// turn stays current (nothing behind it runs) while the approval waits,
    /// in a task of its own, so the sender is not kept waiting.
    fn hold(self: &Arc<Self>, item: Queued, context: Vec<Incoming>, gate: SendGate) {
        let turn = item.turn;
        let from = origin_address(&gate.origin);
        let subject = item
            .incoming
            .iter()
            .find_map(|i| i.envelope.subject.clone());
        let input = {
            let mut log = self.lock();
            if log.current
                != Some(Current {
                    turn,
                    delivered: false,
                })
            {
                // The session exited meanwhile.
                log.tunnel_waiting.extend(item.incoming);
                log.tunnel_waiting.extend(context);
                return;
            }
            let mode = log.mode.clone().unwrap_or_else(|| "default".to_owned());
            let input = serde_json::json!({
                "from": from,
                "mode": mode,
                "subject": subject,
                "text": crate::tunnel::cut(&item.text, HELD_TEXT_BYTES),
                "reason": gate.reason,
            });
            // The waiting messages go back, ahead of any that come meanwhile.
            let later = std::mem::replace(&mut log.tunnel_waiting, context);
            log.tunnel_waiting.extend(later);
            log.held = Some(item);
            input
        };
        let session = Arc::clone(self);
        tokio::spawn(
            async move { session.await_held(turn, from, input).await }.with_current_subscriber(),
        );
    }

    /// Waits for the user's answer to held turn `turn`: allowed, its message
    /// is dispatched; denied (or unanswered, or interrupted), the turn ends
    /// in error and its tunnel messages are refused.
    async fn await_held(self: Arc<Self>, turn: u64, from: String, input: Value) {
        let approved = self
            .ask_user(
                MESSAGE_GATE_PREFIX,
                "h7.message".to_owned(),
                ToolKind::Tunnel,
                input,
                HELD_TIMEOUT,
                false,
            )
            .await;
        let refused = {
            let mut log = self.lock();
            if log.current
                != Some(Current {
                    turn,
                    delivered: false,
                })
            {
                return; // the session exited and ended the turn
            }
            let Some(mut item) = log.held.take() else {
                return;
            };
            log.current = None;
            if approved {
                item.cleared = true;
                log.queue.push_front(item);
                None
            } else {
                let reason = format!("message from {from} was denied");
                log.fail_turn(turn, &reason);
                log.queue_tunnel_batch();
                log.settle();
                Some((item.incoming, reason))
            }
        };
        if let Some((incoming, reason)) = refused
            && !incoming.is_empty()
        {
            self.tunnel.held_refused(&incoming, &reason);
        }
        self.dispatch_in_task().await;
    }

    /// Answers approval `approval_id` if it is pending and not claimed.
    /// The answer first claims the approval (other answers then lose, but an
    /// interrupt or an exit can still cancel it, and it still counts as
    /// pending) and passes through the bus, where hooks may turn an allow
    /// into a deny and nothing else: a deny stays a deny, and an answer
    /// cannot be dropped. Then the slot
    /// for the answer is reserved, without the lock; under the lock the
    /// approval is checked again, `ApprovalResolved` recorded and the answer
    /// sent on the slot. So exactly one answer wins, every subscriber sees one
    /// resolution, and the backend gets the answers in log order. Hooks'
    /// approvals asked for by the answer's event are applied once it is
    /// recorded.
    async fn approve(
        self: &Arc<Self>,
        approval_id: String,
        approved: bool,
    ) -> Result<(), SessionError> {
        self.approve_with(approval_id, approved, None).await
    }

    /// [`Self::approve`], an allow carrying `answers` when given.
    async fn approve_with(
        self: &Arc<Self>,
        approval_id: String,
        approved: bool,
        answers: Option<BTreeMap<String, String>>,
    ) -> Result<(), SessionError> {
        let not_pending = || SessionError::ApprovalNotPending(approval_id.clone());
        let gated = {
            let mut log = self.lock();
            if !log.is_pending(&approval_id) {
                return Err(not_pending());
            }
            log.claimed.push(approval_id.clone());
            log.gates.contains_key(&approval_id)
        };
        let _claim = Claim {
            session: self,
            id: approval_id.clone(),
        };
        let answer = AgentEvent::ApprovalResolved {
            id: approval_id.clone(),
            approved,
        };
        let Processed { events, after } = match AssertUnwindSafe(self.through_bus(answer))
            .catch_unwind()
            .await
        {
            Ok(processed) => processed,
            Err(panic) => {
                self.exit_after_failure(format!(
                    "session pump panicked: {}",
                    panic_reason(panic.as_ref())
                ));
                return Err(not_pending());
            }
        };
        // An answer cannot be dropped, and hooks may only tighten it: a deny
        // stays a deny whatever they return.
        let approved = approved
            && events
                .iter()
                .find_map(|e| match e {
                    AgentEvent::ApprovalResolved { id, approved } if *id == approval_id => {
                        Some(*approved)
                    }
                    _ => None,
                })
                .unwrap_or(approved);
        if gated {
            // H7's own request: recording the answer hands it to the waiting
            // tool call; the backend never asked, so it is not told.
            {
                let mut log = self.lock();
                if log.state == SessionState::Exited || !log.pending.contains(&approval_id) {
                    return Err(not_pending());
                }
                log.append(AgentEvent::ApprovalResolved {
                    id: approval_id,
                    approved,
                });
            }
            self.apply_after(after);
            return Ok(());
        }
        let Some(permit) = self.reserve().await else {
            return Err(not_pending());
        };
        let permit = permit?;
        {
            let mut log = self.lock();
            if log.state == SessionState::Exited || !log.pending.contains(&approval_id) {
                return Err(not_pending()); // cancelled while the bus ran
            }
            let recorded = log.append(AgentEvent::ApprovalResolved {
                id: approval_id.clone(),
                approved,
            });
            debug_assert!(recorded, "checked pending under this lock");
            permit.send(match answers {
                Some(answers) if approved => AgentCommand::Answer {
                    id: approval_id,
                    answers,
                },
                _ => AgentCommand::Approval {
                    id: approval_id,
                    approved,
                },
            });
        }
        self.apply_after(after);
        Ok(())
    }

    async fn close(&self) -> Result<(), SessionError> {
        let mut state = self.state.clone();
        let mut disk_done = self.disk_done.clone();
        {
            let mut log = self.lock();
            if log.state != SessionState::Exited && !log.closed {
                log.closed = true;
                log.dirty = true;
            }
            // No backend to tell: the session ends here.
            if log.suspended && log.state != SessionState::Exited {
                log.append(AgentEvent::SessionExited { code: None });
                log.save();
                log.dirty = false;
                log.set_state(SessionState::Exited);
            }
        }
        let shutdown = async {
            if !self.is_exited() {
                // A closed channel means the backend is already going away.
                let _ = self.commands().send(AgentCommand::Shutdown).await;
            }
            // Neither sender is dropped before the state is `Exited`, so these
            // only return once the session has exited and its log is written.
            let _ = state.wait_for(|s| *s == SessionState::Exited).await;
            let _ = disk_done.changed().await;
        };
        tokio::time::timeout(self.close_timeout, shutdown)
            .await
            .map_err(|_| {
                SessionError::Backend(format!(
                    "session {} did not exit within {} s",
                    self.id,
                    self.close_timeout.as_secs()
                ))
            })?;
        tracing::info!(session_id = %self.id, "session closed");
        Ok(())
    }
}

/// AgentTunnel: what the router asks of a session (see `tunnel.rs`).
impl Session {
    pub(crate) fn id(&self) -> &str {
        &self.id
    }

    pub(crate) fn cwd(&self) -> &Path {
        &self.cwd
    }

    /// The session's `role` label.
    pub(crate) fn tunnel_role(&self) -> Option<String> {
        self.lock().labels.get("role").cloned()
    }

    pub(crate) fn tunnel_is_exited(&self) -> bool {
        self.is_exited()
    }

    /// Records a tunnel event (or a notice) unless the session has exited.
    pub(crate) fn tunnel_record(&self, event: AgentEvent) -> Result<u64, SessionError> {
        self.record_direct(event)
    }

    /// Counts one send of the turn in flight against its limit; returns the
    /// hop the message gets: one more than the turn's.
    pub(crate) fn tunnel_send_hop(&self) -> Result<u32, TunnelError> {
        let mut log = self.lock();
        if log.state == SessionState::Exited {
            return Err(TunnelError::Exited(format!(
                "session {} has exited",
                self.id
            )));
        }
        if log.tunnel_sends >= crate::tunnel::SENDS_PER_TURN {
            return Err(TunnelError::Limit(format!(
                "at most {} tunnel messages per turn",
                crate::tunnel::SENDS_PER_TURN
            )));
        }
        log.tunnel_sends += 1;
        Ok(log.hop.saturating_add(1))
    }

    /// Takes a turn message: it starts a turn now if the session is idle,
    /// else it waits for the end of the turn in flight (see `tunnel.rs`).
    pub(crate) async fn tunnel_deliver_turn(
        self: &Arc<Self>,
        incoming: Incoming,
    ) -> Result<(), TunnelError> {
        let start = {
            let mut log = self.lock();
            if log.state == SessionState::Exited {
                return Err(TunnelError::Exited(format!(
                    "session {} has exited",
                    self.id
                )));
            }
            log.tunnel_waiting.push(incoming);
            log.dirty = true;
            let idle = log.current.is_none() && log.queue.is_empty();
            if idle {
                log.queue_tunnel_batch();
                log.settle();
            }
            idle
        };
        if start {
            let dispatch = tokio::spawn(self.clone().dispatch_in_task().with_current_subscriber());
            if let Err(error) = dispatch.await {
                tracing::error!(session_id = %self.id, %error, "dispatch supervisor failed");
            }
        }
        Ok(())
    }

    /// Stores an inbox message, records it and says so in a notice.
    pub(crate) fn tunnel_deliver_inbox(
        &self,
        envelope: &Envelope,
        from: &str,
    ) -> Result<(), TunnelError> {
        let mut log = self.lock();
        if log.state == SessionState::Exited {
            return Err(TunnelError::Exited(format!(
                "session {} has exited",
                self.id
            )));
        }
        make_room_in(&mut log.inbox, &self.id)?;
        log.inbox.push(StoredEnvelope {
            envelope: envelope.clone(),
            read: false,
            answered: false,
        });
        log.inbox_news = true;
        log.dirty = true;
        log.append(AgentEvent::Tunnel {
            dir: Direction::In,
            via: Via::Inbox,
            envelope: Box::new(envelope.clone()),
        });
        let about = envelope.subject.clone().unwrap_or_else(|| {
            envelope
                .body
                .lines()
                .next()
                .unwrap_or("")
                .chars()
                .take(80)
                .collect()
        });
        log.append(AgentEvent::Notice {
            level: NoticeLevel::Info,
            text: format!("\u{2709} message from {from}: {about}"),
        });
        Ok(())
    }

    /// Up to `limit` inbox messages, oldest first, as they were before this
    /// call; marked read unless `mark_read` is false.
    pub(crate) fn tunnel_inbox(
        &self,
        unread_only: bool,
        limit: usize,
        mark_read: bool,
    ) -> Vec<StoredEnvelope> {
        let mut log = self.lock();
        let mut found = Vec::new();
        let mut changed = false;
        for stored in log.inbox.iter_mut().filter(|s| !unread_only || !s.read) {
            if found.len() >= limit {
                break;
            }
            found.push(stored.clone());
            if mark_read && !stored.read {
                stored.read = true;
                changed = true;
            }
        }
        log.dirty |= changed;
        found
    }

    /// The session's first user message, cut to 80 characters.
    pub(crate) fn title(&self) -> Option<String> {
        self.lock().events.iter().find_map(|(_, e)| match e {
            AgentEvent::UserMessage { text, .. } => Some(text.chars().take(80).collect()),
            _ => None,
        })
    }

    /// How the session's last finished turn ended.
    pub(crate) fn last_turn_end(&self) -> Option<TurnEnd> {
        self.lock().events.iter().rev().find_map(|(_, e)| match e {
            AgentEvent::TurnCompleted {
                is_error,
                result,
                turn: Some(turn),
            } => Some(TurnEnd {
                turn: *turn,
                is_error: *is_error,
                result: result.clone(),
            }),
            _ => None,
        })
    }

    pub(crate) fn tunnel_find(&self, id: &str) -> Option<Envelope> {
        self.lock()
            .inbox
            .iter()
            .find(|s| s.envelope.id == id)
            .map(|s| s.envelope.clone())
    }

    pub(crate) fn tunnel_mark_answered(&self, id: &str) {
        let mut log = self.lock();
        if let Some(stored) = log.inbox.iter_mut().find(|s| s.envelope.id == id) {
            stored.answered = true;
            log.dirty = true;
        }
    }

    pub(crate) fn tunnel_accept(&self) -> AcceptPolicy {
        self.lock().accept
    }

    /// Whether the session has no backend process now.
    pub(crate) fn tunnel_is_suspended(&self) -> bool {
        let log = self.lock();
        log.suspended && log.state != SessionState::Exited
    }

    /// An ask this session made now waits for its reply.
    pub(crate) fn tunnel_ask_opened(&self, ask: OpenAskState) {
        let mut log = self.lock();
        if log.state == SessionState::Exited {
            return;
        }
        log.open_asks.retain(|a| a.envelope.id != ask.envelope.id);
        log.open_asks.push(ask);
        log.dirty = true;
    }

    /// Ask `id` of this session no longer waits.
    pub(crate) fn tunnel_ask_closed(&self, id: &str) {
        let mut log = self.lock();
        let before = log.open_asks.len();
        log.open_asks.retain(|a| a.envelope.id != id);
        if log.open_asks.len() != before {
            log.dirty = true;
        }
    }

    /// The asks this session made that wait for their replies.
    pub(crate) fn tunnel_open_asks(&self) -> Vec<OpenAskState> {
        self.lock().open_asks.clone()
    }

    pub(crate) fn tunnel_set_accept(&self, accept: AcceptPolicy) {
        let mut log = self.lock();
        log.accept = accept;
        log.dirty = true;
    }

    /// The tunnel messages an exited session leaves: those still waiting
    /// (or queued), and those of the turn that was in flight.
    pub(crate) fn tunnel_take_all(&self) -> (Vec<Incoming>, Vec<Incoming>) {
        let mut log = self.lock();
        (
            std::mem::take(&mut log.tunnel_waiting),
            std::mem::take(&mut log.turn_incoming),
        )
    }
}

/// Shuts down a backend started for a session that was then refused. Its
/// events are read (and dropped) until it is gone, so it never blocks on a
/// full event channel, for at most `timeout`.
fn abandon(
    commands: mpsc::Sender<AgentCommand>,
    mut events: mpsc::Receiver<AgentEvent>,
    timeout: Duration,
) {
    tokio::spawn(
        async move {
            let stop = async {
                // A closed channel means the backend is already going away.
                let _ = commands.send(AgentCommand::Shutdown).await;
                drop(commands);
                while events.recv().await.is_some() {}
            };
            if tokio::time::timeout(timeout, stop).await.is_err() {
                tracing::warn!("a backend started during shutdown did not stop in time");
            }
        }
        .with_current_subscriber(),
    );
}

/// Releases a session id reserved by `create` if the session is never
/// registered under it.
struct Reservation<'a> {
    registry: &'a Mutex<Registry>,
    id: Option<String>,
}

impl Drop for Reservation<'_> {
    fn drop(&mut self) {
        if let Some(id) = self.id.take() {
            let mut registry = lock_registry(self.registry);
            registry.reserved.retain(|r| *r != id);
            registry.revoke_token(&id);
        }
    }
}

/// How a sender reads in a notice: `plugin dispatch`, `session 3f2a`.
fn origin_label(origin: &Origin) -> String {
    match origin {
        Origin::User => "the user".to_owned(),
        Origin::Plugin(name) => format!("plugin {name}"),
        Origin::Session(id) => format!("session {id}"),
    }
}

/// A sender as a tunnel address: `plugin:dispatch`, `session:3f2a`.
fn origin_address(origin: &Origin) -> String {
    match origin {
        Origin::User => h7_protocol::tunnel::USER.to_owned(),
        Origin::Plugin(name) => format!("plugin:{name}"),
        Origin::Session(id) => format!("session:{id}"),
    }
}

/// Withdraws a gated tool call's approval request when the call stops
/// waiting: a request still pending is resolved as denied.
struct Gate<'a> {
    session: &'a Session,
    id: String,
}

impl Drop for Gate<'_> {
    fn drop(&mut self) {
        let mut log = self.session.lock();
        log.gates.remove(&self.id);
        if log.state != SessionState::Exited && log.pending.contains(&self.id) {
            log.append(AgentEvent::ApprovalResolved {
                id: self.id.clone(),
                approved: false,
            });
        }
    }
}

/// Releases an approval's claim when its answer is done or abandoned.
struct Claim<'a> {
    session: &'a Session,
    id: String,
}

impl Drop for Claim<'_> {
    fn drop(&mut self) {
        self.session.lock().claimed.retain(|c| *c != self.id);
    }
}

/// The message of a caught panic.
fn panic_reason(panic: &(dyn std::any::Any + Send)) -> String {
    panic
        .downcast_ref::<&str>()
        .map(|s| (*s).to_string())
        .or_else(|| panic.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "unknown cause".into())
}

/// Feeds the backend's events into the session until the backend closes the
/// stream. A stream that ends without `SessionExited` still exits the session.
/// A panic while handling an event exits the session (see `ingest_guarded`).
///
/// Once the session has moved on from this backend (it was suspended), the
/// rest of the stream is read and dropped until the backend is gone.
async fn pump(session: Arc<Session>, mut events: mpsc::Receiver<AgentEvent>, generation: u64) {
    while let Some(event) = events.recv().await {
        match session.ingest_guarded(event, generation).await {
            Ingested::Recorded | Ingested::Dispatch => {}
            Ingested::Exited => return,
            Ingested::Stale => {
                while events.recv().await.is_some() {}
                return;
            }
        }
    }
    if !session.is_exited() && session.lock().generation == generation {
        tracing::warn!(session_id = %session.id, "backend ended without SessionExited");
        session
            .ingest_guarded(AgentEvent::SessionExited { code: None }, generation)
            .await;
    }
}

#[derive(Serialize)]
struct LogLine<'a> {
    seq: u64,
    event: &'a AgentEvent,
}

/// Appends each queued event to `path` as one JSON line until the queue
/// closes, and writes the snapshots queued among them to `snapshot_path`:
/// only the latest pending one, at most once per `interval`, always after the
/// lines queued before it, and once more before finishing if one is pending.
/// Errors are logged (once per run of failures) and the line is skipped.
async fn write_log(
    path: PathBuf,
    snapshot_path: PathBuf,
    mut items: mpsc::UnboundedReceiver<WriterItem>,
    _done: watch::Sender<()>,
    interval: Duration,
) {
    let mut file = None;
    let mut failing = false;
    let mut pending: Option<Box<SessionSnapshot>> = None;
    let mut last_snapshot: Option<tokio::time::Instant> = None;
    loop {
        let due = last_snapshot.map(|at| at + interval);
        if let Some(snapshot) =
            pending.take_if(|_| due.is_none_or(|due| due <= tokio::time::Instant::now()))
        {
            write_snapshot(&snapshot_path, &snapshot).await;
            last_snapshot = Some(tokio::time::Instant::now());
            continue;
        }
        let item = match (due, pending.is_some()) {
            (Some(due), true) => tokio::select! {
                item = items.recv() => item,
                () = tokio::time::sleep_until(due) => continue,
            },
            _ => items.recv().await,
        };
        let Some(item) = item else {
            break;
        };
        let (seq, event) = match item {
            WriterItem::Line(seq, event) => (seq, event),
            WriterItem::Snapshot(snapshot) => {
                pending = Some(snapshot);
                continue;
            }
        };
        match append_line(&mut file, &path, seq, &event).await {
            Ok(()) => failing = false,
            Err(error) => {
                // Reopen on the next line, in case the problem was transient.
                file = None;
                if !failing {
                    tracing::warn!(
                        path = %path.display(),
                        seq,
                        %error,
                        "cannot write the session log; the session continues"
                    );
                }
                failing = true;
            }
        }
    }
    if let Some(snapshot) = pending {
        write_snapshot(&snapshot_path, &snapshot).await;
    }
}

async fn write_snapshot(path: &Path, snapshot: &SessionSnapshot) {
    if let Err(error) = snapshot::write(path, snapshot).await {
        tracing::warn!(
            path = %path.display(),
            %error,
            "cannot write the session snapshot; the session continues"
        );
    }
}

async fn append_line(
    file: &mut Option<tokio::fs::File>,
    path: &Path,
    seq: u64,
    event: &AgentEvent,
) -> std::io::Result<()> {
    let mut line = serde_json::to_vec(&LogLine { seq, event })?;
    line.push(b'\n');
    let file = match file {
        Some(file) => file,
        None => {
            if let Some(dir) = path.parent() {
                tokio::fs::create_dir_all(dir).await?;
            }
            let opened = tokio::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(path)
                .await?;
            file.insert(opened)
        }
    };
    file.write_all(&line).await?;
    file.flush().await
}

/// The first id from `candidates` that no session in `sessions` uses, that is
/// not `reserved` and that has no log file in `dir` (left by this or an
/// earlier server run).
fn unique_id(
    sessions: &[Arc<Session>],
    reserved: &[String],
    dir: &Path,
    mut candidates: impl FnMut() -> String,
) -> String {
    loop {
        let id = candidates();
        if !sessions.iter().any(|s| s.id == id)
            && !reserved.contains(&id)
            && !log_path(dir, &id).exists()
        {
            return id;
        }
    }
}

fn turn_end(event: &AgentEvent, n: u64) -> Option<TurnEnd> {
    match event {
        AgentEvent::TurnCompleted {
            is_error,
            result,
            turn: Some(t),
        } if *t == n => Some(TurnEnd {
            turn: n,
            is_error: *is_error,
            result: result.clone(),
        }),
        _ => None,
    }
}

fn log_path(dir: &Path, id: &str) -> PathBuf {
    dir.join(format!("{id}.jsonl"))
}

/// 8 lowercase hex digits, hard to predict but not cryptographically random.
fn random_id() -> String {
    // std seeds `RandomState` keys randomly once per thread and changes them
    // for every new instance, so hashing the current time with them gives an
    // unpredictable value. Collisions are left to `unique_id` to reject.
    let mut hasher = RandomState::new().build_hasher();
    hasher.write_u128(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos()),
    );
    format!("{:08x}", hasher.finish() >> 32)
}

/// A new bridge token: 32 bytes from the OS's random source, as hex.
fn bridge_token() -> Result<String, SessionError> {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes)
        .map_err(|e| SessionError::Backend(format!("cannot make a bridge token: {e}")))?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

/// Whether `a` and `b` are equal, in a time that depends only on their lengths.
fn same_secret(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

fn lock_std<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Reads a session log; lines that do not parse are skipped with a warning.
fn read_log(path: &Path) -> Vec<(u64, AgentEvent)> {
    #[derive(serde::Deserialize)]
    struct Line {
        seq: u64,
        event: AgentEvent,
    }
    let Ok(text) = std::fs::read_to_string(path) else {
        return Vec::new();
    };
    let mut events: Vec<(u64, AgentEvent)> = Vec::new();
    for line in text.lines().filter(|l| !l.trim().is_empty()) {
        match serde_json::from_str::<Line>(line) {
            // Seqs only grow; a line that breaks the order is dropped.
            Ok(Line { seq, event }) if events.last().is_none_or(|(last, _)| seq > *last) => {
                events.push((seq, event));
            }
            Ok(_) => tracing::warn!(path = %path.display(), "out-of-order log line skipped"),
            Err(error) => {
                tracing::warn!(path = %path.display(), %error, "unreadable log line skipped")
            }
        }
    }
    events
}

/// What a session that comes back is, from its snapshot and its log. The
/// log is the truth for turns and approvals; the snapshot fills in the rest,
/// brought up to date with the events written after it.
#[derive(Debug, Clone, PartialEq)]
struct Reconciled {
    queue: VecDeque<Queued>,
    attached: Vec<(String, String)>,
    mode: Option<String>,
    model: Option<String>,
    token: Option<String>,
    next_turn: u64,
    /// Approvals the log leaves open.
    pending: Vec<String>,
    /// The turn the log leaves in flight: its last `UserMessage` with no
    /// `TurnCompleted` after it.
    interrupted: Option<u64>,
    /// The log ends in `SessionSuspended` (else the server crashed).
    suspended: bool,
}

fn reconcile(snap: &SessionSnapshot, events: &[(u64, AgentEvent)]) -> Reconciled {
    let mut queue: VecDeque<Queued> = snap
        .queue
        .iter()
        .map(|q| Queued {
            turn: q.turn,
            text: q.text.clone(),
            hop: q.hop,
            // The envelopes the turn delivers: the mode and accept policies
            // check their senders again at dispatch, and its asks are
            // answered when it ends.
            incoming: q
                .envelopes
                .iter()
                .filter_map(|id| snap.tunnel.queued.iter().find(|e| e.id == *id))
                .map(|envelope| Incoming {
                    text: crate::tunnel::render(envelope, &envelope.from),
                    envelope: envelope.clone(),
                    on_done: snap
                        .tunnel
                        .on_done
                        .get(&envelope.id)
                        .copied()
                        .unwrap_or_default(),
                })
                .collect(),
            // A turn the snapshot gates comes back from its sender, so the
            // mode policy checks it again at dispatch; any other was the user's.
            origin: q
                .gate
                .as_ref()
                .map_or(Origin::User, |gate| gate.origin.clone()),
            cleared: false,
        })
        .collect();
    let mut attached = snap.attached.clone();
    let mut mode = snap.mode.clone();
    let mut model = snap.model.clone();
    let mut token = snap.resume_token.clone();
    for (_, event) in events.iter().filter(|(seq, _)| *seq > snap.last_seq) {
        match event {
            // Dispatched.
            AgentEvent::UserMessage {
                turn: Some(turn), ..
            } => queue.retain(|q| q.turn != *turn),
            // Delivered.
            AgentEvent::Context { text, from } => {
                if let Some(at) = attached.iter().position(|(f, t)| f == from && t == text) {
                    attached.remove(at);
                }
            }
            AgentEvent::ModeChanged { mode: m } => mode = Some(m.clone()),
            AgentEvent::SessionStarted {
                model: m,
                backend_session_id,
                ..
            } => {
                model.clone_from(m);
                if backend_session_id.is_some() {
                    token.clone_from(backend_session_id);
                }
            }
            AgentEvent::Notice { text, .. } => {
                if let Some(m) = text.strip_prefix("permissions: ") {
                    mode = Some(m.to_owned());
                } else if let Some(m) = text.strip_prefix("model: ") {
                    model = Some(m.to_owned());
                }
            }
            _ => {}
        }
    }
    let mut pending: Vec<String> = Vec::new();
    let mut in_flight = None;
    let mut max_turn = 0;
    for (_, event) in events {
        match event {
            AgentEvent::ApprovalRequested { id, .. } if !pending.contains(id) => {
                pending.push(id.clone());
            }
            AgentEvent::ApprovalResolved { id, .. } => pending.retain(|p| p != id),
            AgentEvent::UserMessage {
                turn: Some(turn), ..
            } => {
                in_flight = Some(*turn);
                max_turn = max_turn.max(*turn);
            }
            AgentEvent::TurnCompleted {
                turn: Some(turn), ..
            } => {
                if in_flight == Some(*turn) {
                    in_flight = None;
                }
                max_turn = max_turn.max(*turn);
            }
            _ => {}
        }
    }
    let queued_max = queue.iter().map(|q| q.turn).max().unwrap_or(0);
    Reconciled {
        next_turn: snap.next_turn.max(max_turn + 1).max(queued_max + 1),
        queue,
        attached,
        mode,
        model,
        token,
        pending,
        interrupted: in_flight,
        suspended: matches!(
            events.last(),
            Some((_, AgentEvent::SessionSuspended { .. }))
        ),
    }
}

/// What an agent that lost its own history is told of the session: the last
/// [`RECAP_TEXTS`] user and assistant texts of the log, newest last, at most
/// [`RECAP_BYTES`]. `None` if there are none.
fn recap(events: &[(u64, AgentEvent)]) -> Option<String> {
    const HEAD: &str = "H7 restarted this session and the agent's own history of it was lost. \
                        The conversation so far, newest last:";
    let texts: Vec<String> = events
        .iter()
        .filter_map(|(_, e)| match e {
            AgentEvent::UserMessage { text, .. } => Some(format!("User: {text}")),
            AgentEvent::AssistantText {
                text,
                partial: false,
            } => Some(format!("Assistant: {text}")),
            _ => None,
        })
        .collect();
    let mut kept: Vec<String> = Vec::new();
    let mut bytes = HEAD.len();
    for text in texts.into_iter().rev().take(RECAP_TEXTS) {
        let room = RECAP_BYTES.saturating_sub(bytes + 2);
        if room == 0 {
            break;
        }
        let text = if text.len() > room {
            let mut cut = room.saturating_sub(3);
            while !text.is_char_boundary(cut) {
                cut -= 1;
            }
            format!("{}...", &text[..cut])
        } else {
            text
        };
        bytes += text.len() + 2;
        kept.push(text);
    }
    if kept.is_empty() {
        return None;
    }
    kept.reverse();
    Some(format!("{HEAD}\n\n{}", kept.join("\n\n")))
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

#[cfg(test)]
pub(crate) mod test_sessions {
    use std::time::Duration;

    use super::*;
    use crate::backend::fake::FakeBackend;
    use crate::bus::EventBus;

    pub(crate) const WAIT: Duration = Duration::from_secs(5);

    pub(crate) fn manager_with(bus: EventBus) -> SessionManager {
        let mut registry = BackendRegistry::new();
        registry.register(Arc::new(FakeBackend));
        SessionManager::new(registry, bus)
    }

    pub(crate) fn manager() -> SessionManager {
        manager_with(EventBus::new())
    }

    /// Creates a session and returns its id.
    pub(crate) async fn create(sessions: &SessionManager, params: SessionCreateParams) -> String {
        sessions.create(params).await.unwrap().session_id
    }

    pub(crate) fn params(prompt: Option<&str>) -> SessionCreateParams {
        SessionCreateParams {
            backend: "fake".into(),
            cwd: std::env::temp_dir(),
            prompt: prompt.map(str::to_string),
            permission_mode: None,
            model: None,
        }
    }

    /// Replay from seq 1, then live events, up to and including the first one matching `stop`.
    pub(crate) async fn events_until(
        sessions: &SessionManager,
        id: &str,
        stop: fn(&AgentEvent) -> bool,
    ) -> Vec<(u64, AgentEvent)> {
        let Subscription {
            replay, mut live, ..
        } = sessions.subscribe(id, 0).unwrap();
        let mut events = replay;
        while !events.iter().any(|(_, e)| stop(e)) {
            let update = tokio::time::timeout(WAIT, live.recv())
                .await
                .expect("timed out waiting for an event")
                .unwrap();
            if let SessionUpdate::Event { seq, event } = update {
                events.push((seq, event));
            }
        }
        events
    }

    /// The events of `sub` (its replay first, then live ones), up to and including the first one
    /// matching `stop`. `sub` keeps its place, so the next call continues after that event.
    pub(crate) async fn follow(
        sub: &mut Subscription,
        stop: fn(&AgentEvent) -> bool,
    ) -> Vec<(u64, AgentEvent)> {
        let mut events = Vec::new();
        while !sub.replay.is_empty() {
            let (seq, event) = sub.replay.remove(0);
            let done = stop(&event);
            events.push((seq, event));
            if done {
                return events;
            }
        }
        loop {
            let update = tokio::time::timeout(WAIT, sub.live.recv())
                .await
                .expect("timed out waiting for an event")
                .unwrap();
            if let SessionUpdate::Event { seq, event } = update {
                let done = stop(&event);
                events.push((seq, event));
                if done {
                    return events;
                }
            }
        }
    }

    pub(crate) fn is_turn_end(event: &AgentEvent) -> bool {
        matches!(event, AgentEvent::TurnCompleted { .. })
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::time::Duration;

    use h7_protocol::test_support::TempHome;
    use tokio::sync::broadcast::error::TryRecvError;

    use super::test_sessions::*;
    use super::*;
    use crate::backend::fake::FakeBackend;
    use crate::bus::{AfterRecord, Interceptor};
    use crate::memory::Scope;
    use h7_protocol::event::{NoticeLevel, ToolKind};
    use serde_json::json;

    /// A manager with `extra` registered beside the fake backend.
    fn manager_with_backend(extra: Arc<dyn crate::backend::Backend>) -> SessionManager {
        let mut registry = BackendRegistry::new();
        registry.register(Arc::new(FakeBackend));
        registry.register(extra);
        SessionManager::new(registry, EventBus::new())
    }

    /// Records the `session_id` it is spawned with, then runs as the fake.
    struct RecordConfig(Arc<Mutex<Option<String>>>);

    #[async_trait::async_trait]
    impl crate::backend::Backend for RecordConfig {
        fn name(&self) -> &'static str {
            "record"
        }

        async fn spawn(&self, config: SessionConfig) -> anyhow::Result<BackendHandle> {
            *self.0.lock().unwrap() = Some(config.session_id.clone());
            FakeBackend.spawn(config).await
        }
    }

    /// A manager whose `create` waits for `ready`, at most `timeout`.
    fn gated(ready: watch::Receiver<bool>, timeout: Duration) -> SessionManager {
        let mut registry = BackendRegistry::new();
        registry.register(Arc::new(FakeBackend));
        let options = SessionOptions {
            ready: Some(ready),
            ..SessionOptions::default()
        };
        SessionManager::with_options(registry, EventBus::new(), options).with_ready_timeout(timeout)
    }

    #[tokio::test]
    async fn create_waits_for_the_ready_gate_but_only_so_long() {
        let _home = h7_protocol::test_support::TempHome::new();
        // Opened late: create returns once it is.
        let (tx, rx) = watch::channel(false);
        let sessions = Arc::new(gated(rx, Duration::from_secs(5)));
        let started = tokio::time::Instant::now();
        let creating = tokio::spawn({
            let sessions = sessions.clone();
            async move { sessions.create(params(None)).await }
        });
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert!(!creating.is_finished(), "create did not wait for the gate");
        tx.send_replace(true);
        creating.await.unwrap().unwrap();
        assert!(started.elapsed() < Duration::from_secs(4));

        // Never opened: create goes ahead after the timeout.
        let (_tx, rx) = watch::channel(false);
        let sessions = gated(rx, Duration::from_millis(200));
        let started = tokio::time::Instant::now();
        sessions.create(params(None)).await.unwrap();
        assert!(started.elapsed() >= Duration::from_millis(200));
    }

    /// Records whether each session it starts was given plugin tools, and
    /// the bridge launch it was given.
    struct ToolSpy {
        name: &'static str,
        injects: bool,
        given: Mutex<Vec<bool>>,
        launches: Mutex<Vec<Option<McpLaunch>>>,
    }

    #[async_trait::async_trait]
    impl crate::backend::Backend for ToolSpy {
        fn name(&self) -> &'static str {
            self.name
        }

        fn describe(&self) -> crate::backend::BackendInfo {
            crate::backend::BackendInfo {
                name: self.name,
                tool_injection: self.injects,
                gate_tools: false,
                models: &[],
                modes: &[],
                asking_modes: &[],
                resumable: false,
            }
        }

        async fn spawn(&self, config: SessionConfig) -> anyhow::Result<BackendHandle> {
            self.given.lock().unwrap().push(config.tools.is_some());
            self.launches
                .lock()
                .unwrap()
                .push(config.tools.and_then(|t| t.launch));
            let (commands, _command_rx) = mpsc::channel(1);
            let (_event_tx, events) = mpsc::channel(1);
            Ok(BackendHandle { commands, events })
        }
    }

    async fn given_tools(injects: bool, host: Arc<dyn PluginHost>) -> bool {
        let spy = Arc::new(ToolSpy {
            name: "spy",
            injects,
            given: Mutex::new(Vec::new()),
            launches: Mutex::new(Vec::new()),
        });
        let mut registry = BackendRegistry::new();
        registry.register(spy.clone());
        let options = SessionOptions {
            plugins: Some(host),
            ..SessionOptions::default()
        };
        let sessions = SessionManager::with_options(registry, EventBus::new(), options);
        let mut p = params(None);
        p.backend = "spy".into();
        create(&sessions, p).await;
        spy.given.lock().unwrap()[0]
    }

    #[tokio::test]
    async fn sessions_get_tools_whenever_the_backend_takes_them() {
        let _home = TempHome::new();
        assert!(given_tools(true, crate::backend::stub_host()).await);
        // AgentTunnel's built-ins are there even without a plugin tool.
        assert!(given_tools(true, crate::backend::stub_host_with(Vec::new())).await);
        assert!(!given_tools(false, crate::backend::stub_host()).await);
    }

    /// The bridge an agent is told to start names the session it belongs
    /// to: the id is chosen before the backend is spawned.
    #[tokio::test]
    async fn the_bridge_launch_names_the_session_it_was_started_for() {
        let _home = TempHome::new();
        let spy = Arc::new(ToolSpy {
            name: "spy",
            injects: true,
            given: Mutex::new(Vec::new()),
            launches: Mutex::new(Vec::new()),
        });
        let mut registry = BackendRegistry::new();
        registry.register(spy.clone());
        let options = SessionOptions {
            plugins: Some(crate::backend::stub_host()),
            bridge: Some(McpLaunch::bridge(PathBuf::from("/bin/h7"))),
            ..SessionOptions::default()
        };
        let sessions = SessionManager::with_options(registry, EventBus::new(), options);
        let mut p = params(None);
        p.backend = "spy".into();
        let a = create(&sessions, p.clone()).await;
        let b = create(&sessions, p).await;
        let launches = spy.launches.lock().unwrap().clone();
        let mut tokens = Vec::new();
        for (launch, id) in launches.iter().zip([&a, &b]) {
            let env = &launch.as_ref().expect("a launch").env;
            assert!(
                env.contains(&("H7_SESSION".to_string(), id.clone())),
                "{env:?}"
            );
            let token = env
                .iter()
                .find(|(k, _)| k == "H7_BRIDGE_TOKEN")
                .map(|(_, v)| v.clone())
                .expect("a bridge token");
            assert_eq!(token.len(), 64);
            assert!(token.chars().all(|c| c.is_ascii_hexdigit()), "{token}");
            assert_eq!(sessions.session_for_token(&token).as_ref(), Some(id));
            tokens.push(token);
        }
        assert_ne!(tokens[0], tokens[1]);
        assert_eq!(sessions.session_for_token(""), None);
        assert_eq!(sessions.session_for_token(&tokens[0][..63]), None);
        assert!(sessions.sessions().reserved.is_empty());
    }

    /// A bridge token dies with its session.
    #[tokio::test]
    async fn a_bridge_token_is_revoked_when_its_session_ends() {
        let _home = TempHome::new();
        let options = SessionOptions {
            plugins: Some(crate::backend::stub_host()),
            bridge: Some(McpLaunch::bridge(PathBuf::from("/bin/h7"))),
            ..SessionOptions::default()
        };
        let mut registry = BackendRegistry::new();
        registry.register(Arc::new(crate::backend::fake::FakeBackend));
        let sessions = SessionManager::with_options(registry, EventBus::new(), options);
        let id = create(&sessions, params(None)).await;
        let token = sessions.bridge_token_of(&id).expect("a token");
        assert_eq!(sessions.session_for_token(&token), Some(id.clone()));
        sessions.close(&id).await.unwrap();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while sessions.session_for_token(&token).is_some() {
            assert!(tokio::time::Instant::now() < deadline, "token still live");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    /// A session that fails to start leaves no token behind.
    #[tokio::test]
    async fn a_failed_create_leaves_no_bridge_token() {
        let _home = TempHome::new();
        struct Failing;
        #[async_trait::async_trait]
        impl crate::backend::Backend for Failing {
            fn name(&self) -> &'static str {
                "failing"
            }
            fn describe(&self) -> crate::backend::BackendInfo {
                crate::backend::BackendInfo {
                    name: "failing",
                    tool_injection: true,
                    gate_tools: false,
                    models: &[],
                    modes: &[],
                    asking_modes: &[],
                    resumable: false,
                }
            }
            async fn spawn(&self, _: SessionConfig) -> anyhow::Result<BackendHandle> {
                anyhow::bail!("no")
            }
        }
        let mut registry = BackendRegistry::new();
        registry.register(Arc::new(Failing));
        let options = SessionOptions {
            plugins: Some(crate::backend::stub_host()),
            bridge: Some(McpLaunch::bridge(PathBuf::from("/bin/h7"))),
            ..SessionOptions::default()
        };
        let sessions = SessionManager::with_options(registry, EventBus::new(), options);
        let mut p = params(None);
        p.backend = "failing".into();
        assert!(sessions.create(p).await.is_err());
        assert!(sessions.sessions().tokens.is_empty());
    }

    #[tokio::test]
    async fn a_session_starts_on_the_model_it_was_created_with() {
        let _home = TempHome::new();
        let sessions = manager();
        let mut p = params(None);
        p.model = Some("fake-2".into());
        let id = create(&sessions, p).await;
        let mut sub = sessions.subscribe(&id, 0).unwrap();
        let events = follow(&mut sub, |e| matches!(e, AgentEvent::SessionStarted { .. })).await;
        assert!(matches!(
            &events.last().unwrap().1,
            AgentEvent::SessionStarted { model: Some(m), .. } if m == "fake-2"
        ));
        let info = sessions.list().into_iter().find(|s| s.id == id).unwrap();
        assert_eq!(info.model.as_deref(), Some("fake-2"));

        // A model the backend does not have is refused, and no session is made.
        let mut p = params(None);
        p.model = Some("gpt-x".into());
        let error = sessions.create(p).await.unwrap_err().to_string();
        assert!(
            error.contains("fake has no model 'gpt-x' (models: fake-1, fake-2)"),
            "{error}"
        );
        assert_eq!(sessions.list().len(), 1);
    }

    #[tokio::test]
    async fn a_new_session_is_published_as_a_server_topic() {
        let _home = TempHome::new();
        let sessions = manager();
        let mut topics = sessions.topics().subscribe();
        let mut p = params(Some("hello"));
        p.model = Some("fake-2".into());
        let id = sessions
            .create_by(p, Origin::Plugin("memo".into()))
            .await
            .unwrap()
            .session_id;
        let ServerTopic::SessionCreated(created) = topics.recv().await.unwrap() else {
            panic!("not a session_created topic")
        };
        assert_eq!(created.session, id);
        assert_eq!(created.backend, "fake");
        assert_eq!(created.model.as_deref(), Some("fake-2"));
        assert_eq!(created.prompt.as_deref(), Some("hello"));
        assert_eq!(created.creator, Origin::Plugin("memo".into()));
        let wire = serde_json::to_value(ServerTopic::SessionCreated(created)).unwrap();
        assert_eq!(wire["type"], "session_created");
        assert_eq!(wire["creator"]["by"], "plugin");
    }

    #[tokio::test]
    async fn the_model_switches_and_is_recorded() {
        let _home = TempHome::new();
        let sessions = manager();
        let id = create(&sessions, params(None)).await;
        let mut sub = sessions.subscribe(&id, 0).unwrap();
        sessions.set_model(&id, "fake-2".into()).await.unwrap();
        let events = follow(&mut sub, |e| matches!(e, AgentEvent::Raw { .. })).await;
        assert!(events.iter().any(|(_, e)| *e
            == AgentEvent::Notice {
                level: NoticeLevel::Info,
                text: "model: fake-2".into()
            }));
        let info = sessions.list().into_iter().find(|s| s.id == id).unwrap();
        assert_eq!(info.model.as_deref(), Some("fake-2"));
    }

    #[tokio::test]
    async fn the_mode_switches_and_is_listed() {
        let _home = TempHome::new();
        let sessions = manager();
        let id = create(&sessions, params(None)).await;
        sessions.set_mode(&id, "plan".into()).await.unwrap();
        let info = sessions.list().into_iter().find(|s| s.id == id).unwrap();
        assert_eq!(info.mode.as_deref(), Some("plan"));
    }

    /// A switch is recorded when it is sent; the backend's own word on its
    /// mode (a refused switch, a mode it changed itself) then wins.
    #[tokio::test]
    async fn the_mode_the_backend_reports_is_listed() {
        let _home = TempHome::new();
        let sessions = manager();
        let id = create(&sessions, params(None)).await;
        let mut sub = sessions.subscribe(&id, 0).unwrap();
        sessions.set_mode(&id, "plan".into()).await.unwrap();
        sessions.send(&id, "become default".into()).await.unwrap();
        let events = follow(&mut sub, is_turn_end).await;
        assert!(events.iter().any(|(_, e)| *e
            == AgentEvent::ModeChanged {
                mode: "default".into()
            }));
        let info = sessions.list().into_iter().find(|s| s.id == id).unwrap();
        assert_eq!(info.mode.as_deref(), Some("default"));
    }

    #[tokio::test]
    async fn an_unknown_model_or_mode_is_refused_and_nothing_is_sent() {
        let _home = TempHome::new();
        let sessions = manager();
        let id = create(&sessions, params(None)).await;
        let error = sessions.set_model(&id, "gpt".into()).await.unwrap_err();
        assert_eq!(
            error.to_string(),
            "fake has no model 'gpt' (models: fake-1, fake-2)"
        );
        let error = sessions.set_mode(&id, "yolo".into()).await.unwrap_err();
        assert_eq!(
            error.to_string(),
            "fake has no mode 'yolo' (modes: default, plan)"
        );
        assert!(
            !sessions
                .subscribe(&id, 0)
                .unwrap()
                .replay
                .iter()
                .any(|(_, e)| matches!(e, AgentEvent::Raw { .. } | AgentEvent::Notice { .. }))
        );
    }

    #[tokio::test]
    async fn the_mode_starts_as_the_permission_mode() {
        let _home = TempHome::new();
        let sessions = manager();
        let mut p = params(None);
        p.permission_mode = Some("plan".into());
        let id = create(&sessions, p).await;
        assert_eq!(sessions.list()[0].mode.as_deref(), Some("plan"));
        assert_eq!(sessions.backend_info(&id).unwrap().name, "fake");
    }

    fn is_exit(event: &AgentEvent) -> bool {
        matches!(event, AgentEvent::SessionExited { .. })
    }

    fn seqs(events: &[(u64, AgentEvent)]) -> Vec<u64> {
        events.iter().map(|(seq, _)| *seq).collect()
    }

    #[tokio::test]
    async fn history_pages_through_the_log() {
        let _home = TempHome::new();
        let sessions = manager();
        let id = create(&sessions, params(Some("burst 30"))).await;
        sessions
            .wait(&id, WaitFor::Idle, Duration::from_secs(5))
            .await
            .unwrap();
        let all = sessions.history(&id, 0, HISTORY_LIMIT).unwrap();
        assert_eq!(seqs(&all), (1..=all.len() as u64).collect::<Vec<_>>());
        let page = sessions.history(&id, 5, 10).unwrap();
        assert_eq!(seqs(&page), (6..=15).collect::<Vec<_>>());
        // The limit is capped.
        assert!(sessions.history(&id, 0, usize::MAX).unwrap().len() <= HISTORY_LIMIT);
        assert!(matches!(
            sessions.history("nope", 0, 1),
            Err(SessionError::NotFound(_))
        ));
    }

    #[tokio::test]
    async fn wait_for_a_turn_returns_its_end() {
        let _home = TempHome::new();
        let sessions = manager();
        let id = create(&sessions, params(None)).await;
        let turn = sessions.send(&id, "hi".into()).await.unwrap();
        let outcome = sessions
            .wait(&id, WaitFor::Turn(turn), Duration::from_secs(5))
            .await
            .unwrap();
        assert_eq!(
            outcome.turn,
            Some(TurnEnd {
                turn,
                is_error: false,
                result: Some("echo: hi".into())
            })
        );
        // Waiting for a turn that already ended answers from the log at once.
        let again = sessions
            .wait(&id, WaitFor::Turn(turn), Duration::from_millis(50))
            .await
            .unwrap();
        assert_eq!(again.turn, outcome.turn);
    }

    #[tokio::test]
    async fn wait_idle_covers_queued_turns() {
        let _home = TempHome::new();
        let sessions = manager();
        let id = create(&sessions, params(None)).await;
        sessions.send(&id, "slow".into()).await.unwrap();
        sessions.send(&id, "after".into()).await.unwrap();
        let outcome = sessions
            .wait(&id, WaitFor::Idle, Duration::from_secs(5))
            .await
            .unwrap();
        assert_eq!(outcome.state, SessionState::Idle);
        let info = sessions.list().into_iter().find(|s| s.id == id).unwrap();
        assert_eq!(info.queued, 0);
        // Already idle: at once.
        let started = tokio::time::Instant::now();
        sessions
            .wait(&id, WaitFor::Idle, Duration::from_secs(5))
            .await
            .unwrap();
        assert!(started.elapsed() < Duration::from_millis(50));
    }

    #[tokio::test]
    async fn wait_times_out_and_sees_exits() {
        let _home = TempHome::new();
        let sessions = Arc::new(manager());
        let id = create(&sessions, params(None)).await;
        sessions.send(&id, "slow".into()).await.unwrap();
        assert!(matches!(
            sessions
                .wait(&id, WaitFor::Turn(99), Duration::from_millis(100))
                .await,
            Err(SessionError::Timeout)
        ));
        let waiter = {
            let (sessions, id) = (sessions.clone(), id.clone());
            tokio::spawn(async move {
                sessions
                    .wait(&id, WaitFor::Exited, Duration::from_secs(5))
                    .await
            })
        };
        sessions.close(&id).await.unwrap();
        assert_eq!(waiter.await.unwrap().unwrap().state, SessionState::Exited);
        // A turn that can no longer end: the exit answers the wait.
        let outcome = sessions
            .wait(&id, WaitFor::Turn(99), Duration::from_secs(1))
            .await
            .unwrap();
        assert_eq!((outcome.state, outcome.turn), (SessionState::Exited, None));
    }

    #[tokio::test]
    async fn the_backend_is_spawned_with_the_session_id() {
        let _home = TempHome::new();
        let seen = Arc::new(Mutex::new(None));
        let sessions = manager_with_backend(Arc::new(RecordConfig(seen.clone())));
        let id = create(
            &sessions,
            SessionCreateParams {
                backend: "record".into(),
                ..params(None)
            },
        )
        .await;
        assert_eq!(seen.lock().unwrap().as_deref(), Some(id.as_str()));
    }

    #[tokio::test]
    async fn the_project_root_follows_the_cwd() {
        let _home = TempHome::new();
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join(".git")).unwrap();
        let sessions = manager();
        let id = create(
            &sessions,
            SessionCreateParams {
                cwd: dir.path().join("."),
                ..params(None)
            },
        )
        .await;
        assert_eq!(
            sessions.project_root(&id).unwrap(),
            std::fs::canonicalize(dir.path()).unwrap()
        );
    }

    fn text(text: &str, partial: bool) -> AgentEvent {
        AgentEvent::AssistantText {
            text: text.into(),
            partial,
        }
    }

    /// The seven events of a fake session created with prompt `hi`.
    fn hi_turn() -> Vec<AgentEvent> {
        hi_turn_of(None)
    }

    /// [`hi_turn`] of session `id`: the fake's resume token is its session id.
    fn hi_turn_of(id: Option<&str>) -> Vec<AgentEvent> {
        vec![
            AgentEvent::SessionStarted {
                backend: "fake".into(),
                model: Some("fake-1".into()),
                backend_session_id: id.map(str::to_owned),
            },
            AgentEvent::UserMessage {
                text: "hi".into(),
                turn: Some(1),
            },
            text("echo: ", true),
            text("hi", true),
            text("echo: hi", false),
            AgentEvent::Usage {
                input_tokens: 1,
                output_tokens: 1,
                cost_usd: None,
                context_tokens: None,
                context_window: None,
            },
            AgentEvent::TurnCompleted {
                is_error: false,
                result: Some("echo: hi".into()),
                turn: Some(1),
            },
        ]
    }

    #[tokio::test]
    async fn create_with_prompt_runs_a_turn() {
        let _home = TempHome::new();
        let sessions = manager();
        let id = create(&sessions, params(Some("hi"))).await;
        assert_eq!(id.len(), 8);
        assert!(
            id.chars().all(|c| matches!(c, '0'..='9' | 'a'..='f')),
            "{id}"
        );

        let events = events_until(&sessions, &id, is_turn_end).await;
        assert_eq!(seqs(&events), (1..=7).collect::<Vec<_>>());
        let events: Vec<_> = events.into_iter().map(|(_, e)| e).collect();
        assert_eq!(events, hi_turn_of(Some(&id)));

        let list = sessions.list();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].id, id);
        assert_eq!(list[0].backend, "fake");
        assert_eq!(list[0].state, SessionState::Idle);
        assert_eq!(list[0].last_seq, 7);
    }

    #[tokio::test]
    async fn state_moves_through_starting_running_idle() {
        let _home = TempHome::new();
        let sessions = manager();
        let id = create(&sessions, params(None)).await;
        assert_eq!(sessions.list()[0].state, SessionState::Starting);

        let Subscription { mut live, .. } = sessions.subscribe(&id, 0).unwrap();
        sessions.send(&id, "hi".into()).await.unwrap();
        let mut states = Vec::new();
        while states.last() != Some(&SessionState::Idle) {
            let update = tokio::time::timeout(WAIT, live.recv())
                .await
                .unwrap()
                .unwrap();
            if let SessionUpdate::State(state) = update {
                states.push(state);
            }
        }
        assert_eq!(states, vec![SessionState::Running, SessionState::Idle]);
    }

    #[tokio::test]
    async fn late_subscribe_replays_everything() {
        let _home = TempHome::new();
        let sessions = manager();
        let id = create(&sessions, params(Some("hi"))).await;
        events_until(&sessions, &id, is_turn_end).await;

        let mut sub = sessions.subscribe(&id, 0).unwrap();
        assert_eq!(seqs(&sub.replay), (1..=7).collect::<Vec<_>>());
        assert!(matches!(sub.live.try_recv(), Err(TryRecvError::Empty)));
    }

    #[tokio::test]
    async fn from_seq_skips() {
        let _home = TempHome::new();
        let sessions = manager();
        let id = create(&sessions, params(Some("hi"))).await;
        events_until(&sessions, &id, is_turn_end).await;

        let sub = sessions.subscribe(&id, 5).unwrap();
        assert_eq!(seqs(&sub.replay), vec![6, 7]);
        assert_eq!(sub.replay[0].1, hi_turn()[5]);
        assert_eq!(sub.replay[1].1, hi_turn()[6]);
    }

    #[tokio::test]
    async fn no_gap_between_replay_and_live() {
        let _home = TempHome::new();
        let sessions = manager();
        let id = create(&sessions, params(Some("slow"))).await;
        // Wait until the turn is in its 500 ms pause: both partials are out.
        events_until(&sessions, &id, |e| *e == text("slow", true)).await;

        let Subscription {
            replay, mut live, ..
        } = sessions.subscribe(&id, 0).unwrap();
        let replayed = replay.len();
        let mut events = replay;
        while !events.iter().any(|(_, e)| is_turn_end(e)) {
            let update = tokio::time::timeout(WAIT, live.recv())
                .await
                .unwrap()
                .unwrap();
            if let SessionUpdate::Event { seq, event } = update {
                events.push((seq, event));
            }
        }
        // The subscription really straddled the turn: some replayed, some live.
        assert!(replayed >= 4, "replayed {replayed}");
        assert!(events.len() > replayed, "nothing arrived live");
        assert_eq!(seqs(&events), (1..=7).collect::<Vec<_>>());
    }

    #[tokio::test]
    async fn interrupt_ends_a_slow_turn() {
        let _home = TempHome::new();
        let sessions = manager();
        let id = create(&sessions, params(Some("slow"))).await;
        events_until(&sessions, &id, |e| *e == text("slow", true)).await;
        sessions.interrupt(&id).await.unwrap();

        let events = events_until(&sessions, &id, is_turn_end).await;
        assert_eq!(
            events.last().unwrap().1,
            AgentEvent::TurnCompleted {
                is_error: true,
                result: None,
                turn: Some(1),
            }
        );
        assert_eq!(sessions.list()[0].state, SessionState::Idle);
    }

    #[tokio::test]
    async fn send_to_exited_session_fails() {
        let _home = TempHome::new();
        let sessions = manager();
        let id = create(&sessions, params(Some("crash"))).await;
        let events = events_until(&sessions, &id, is_exit).await;
        assert_eq!(
            events.last().unwrap().1,
            AgentEvent::SessionExited { code: Some(1) }
        );
        assert_eq!(sessions.list()[0].state, SessionState::Exited);

        let err = sessions.send(&id, "hi".into()).await.unwrap_err();
        assert!(
            matches!(err, SessionError::Exited(ref s) if *s == id),
            "{err:?}"
        );
        // The session stays listed.
        assert_eq!(sessions.list().len(), 1);
    }

    #[tokio::test]
    async fn close_shuts_the_backend_down() {
        let _home = TempHome::new();
        let sessions = manager();
        let id = create(&sessions, params(None)).await;
        sessions.close(&id).await.unwrap();

        let info = &sessions.list()[0];
        assert_eq!(info.state, SessionState::Exited);
        let sub = sessions.subscribe(&id, 0).unwrap();
        assert_eq!(
            sub.replay.last().unwrap().1,
            AgentEvent::SessionExited { code: Some(0) }
        );
        // Closing again is harmless.
        sessions.close(&id).await.unwrap();
    }

    #[tokio::test]
    async fn close_all_closes_every_session() {
        let _home = TempHome::new();
        let sessions = manager();
        create(&sessions, params(None)).await;
        create(&sessions, params(Some("hi"))).await;
        sessions.close_all().await;
        let list = sessions.list();
        assert_eq!(list.len(), 2);
        assert!(
            list.iter().all(|s| s.state == SessionState::Exited),
            "{list:?}"
        );
    }

    #[tokio::test]
    async fn list_is_oldest_first_and_ids_are_unique() {
        let _home = TempHome::new();
        let sessions = manager();
        let mut ids = Vec::new();
        for _ in 0..5 {
            ids.push(create(&sessions, params(None)).await);
        }
        let listed: Vec<_> = sessions.list().into_iter().map(|s| s.id).collect();
        assert_eq!(listed, ids);
        let mut unique = ids.clone();
        unique.sort();
        unique.dedup();
        assert_eq!(unique.len(), ids.len());
    }

    #[tokio::test]
    async fn unknown_backend() {
        let _home = TempHome::new();
        let sessions = manager();
        let mut p = params(None);
        p.backend = "nope".into();
        let err = sessions.create(p).await.unwrap_err();
        assert!(
            matches!(err, SessionError::UnknownBackend(ref b) if b == "nope"),
            "{err:?}"
        );
        assert!(sessions.list().is_empty());
    }

    #[tokio::test]
    async fn unknown_session() {
        let _home = TempHome::new();
        let sessions = manager();
        let is_not_found =
            |e: &SessionError| matches!(e, SessionError::NotFound(id) if id == "nope");
        assert!(is_not_found(&sessions.subscribe("nope", 0).err().unwrap()));
        assert!(is_not_found(
            &sessions.send("nope", "x".into()).await.unwrap_err()
        ));
        assert!(is_not_found(&sessions.interrupt("nope").await.unwrap_err()));
        assert!(is_not_found(&sessions.close("nope").await.unwrap_err()));
    }

    #[tokio::test]
    async fn events_are_written_to_disk() {
        let home = TempHome::new();
        let sessions = manager();
        let id = create(&sessions, params(Some("hi"))).await;
        events_until(&sessions, &id, is_turn_end).await;
        // Closing waits for the log file to be flushed.
        sessions.close(&id).await.unwrap();
        let logged = sessions.subscribe(&id, 0).unwrap().replay;

        let path = home.path().join("sessions").join(format!("{id}.jsonl"));
        let content = std::fs::read_to_string(&path).unwrap();
        let lines: Vec<_> = content.lines().collect();
        assert_eq!(lines.len(), logged.len(), "{content}");
        for (line, (seq, event)) in lines.iter().zip(&logged) {
            let value: serde_json::Value = serde_json::from_str(line).unwrap();
            assert_eq!(value["seq"], *seq, "{line}");
            let on_disk: AgentEvent = serde_json::from_value(value["event"].clone()).unwrap();
            assert_eq!(&on_disk, event);
        }
        assert_eq!(seqs(&logged), (1..=8).collect::<Vec<_>>());
    }

    /// Polls the session's snapshot file until `ok` holds for it.
    async fn snapshot_until(
        home: &TempHome,
        id: &str,
        ok: impl Fn(&SessionSnapshot) -> bool,
    ) -> SessionSnapshot {
        let path = snapshot::path(&home.path().join("sessions"), id);
        let deadline = tokio::time::Instant::now() + WAIT;
        loop {
            if let Ok(read) = snapshot::read(&path)
                && ok(&read)
            {
                return read;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "timed out waiting for the snapshot of {id}"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    #[tokio::test]
    async fn a_snapshot_follows_the_session() {
        let home = TempHome::new();
        let sessions = manager();
        let mut create = params(Some("hi"));
        create.permission_mode = Some("plan".into());
        let id = sessions
            .create_by(create, Origin::Plugin("review".into()))
            .await
            .unwrap()
            .session_id;
        events_until(&sessions, &id, is_turn_end).await;
        sessions
            .label(&id, BTreeMap::from([("role".into(), Some("fixer".into()))]))
            .unwrap();
        sessions.attach(&id, "memory", "use tabs".into()).unwrap();
        let info = sessions.list().into_iter().find(|s| s.id == id).unwrap();
        assert_eq!(info.creator, Origin::Plugin("review".into()));
        assert_eq!(info.mode_origin, Origin::Plugin("review".into()));

        let saved = snapshot_until(&home, &id, |s| !s.attached.is_empty()).await;
        assert_eq!(saved.format, snapshot::FORMAT);
        assert_eq!(saved.backend, "fake");
        assert_eq!(saved.creator, Origin::Plugin("review".into()));
        assert_eq!(saved.mode_origin, Origin::Plugin("review".into()));
        assert_eq!(saved.mode.as_deref(), Some("plan"));
        assert_eq!(saved.model.as_deref(), Some("fake-1"));
        assert_eq!(saved.labels["role"], "fixer");
        assert_eq!(saved.attached, [("memory".into(), "use tabs".into())]);
        assert_eq!(saved.next_turn, 2);
        assert_eq!(saved.in_flight, None);
        assert!(saved.queue.is_empty());
        assert!(!saved.closed);

        // The user switching the mode makes it the user's choice.
        sessions.set_mode(&id, "default".into()).await.unwrap();
        let saved = snapshot_until(&home, &id, |s| s.mode.as_deref() == Some("default")).await;
        assert_eq!(saved.mode_origin, Origin::User);

        sessions.close(&id).await.unwrap();
        let path = snapshot::path(&home.path().join("sessions"), &id);
        let closed = snapshot::read(&path).unwrap();
        assert!(closed.closed);
        // Written after every line it describes.
        let lines =
            std::fs::read_to_string(home.path().join("sessions").join(format!("{id}.jsonl")))
                .unwrap()
                .lines()
                .count() as u64;
        assert!(closed.last_seq <= lines, "{} > {lines}", closed.last_seq);
    }

    #[tokio::test]
    async fn a_snapshot_holds_the_turn_in_flight_and_the_queue() {
        let home = TempHome::new();
        let sessions = manager();
        let id = create(&sessions, params(Some("slow"))).await;
        events_until(&sessions, &id, |e| *e == text("slow", true)).await;
        sessions.send(&id, "next".into()).await.unwrap();
        let saved = snapshot_until(&home, &id, |s| !s.queue.is_empty()).await;
        assert_eq!(
            saved.in_flight,
            Some(QueuedTurn {
                turn: 1,
                text: "slow".into(),
                hop: 0,
                gate: None,
                envelopes: Vec::new(),
            })
        );
        assert_eq!(saved.queue.len(), 1);
        assert_eq!(
            (saved.queue[0].turn, saved.queue[0].text.as_str()),
            (2, "next")
        );
        assert_eq!(saved.next_turn, 3);
        assert_eq!(saved.creator, Origin::User);
        // Once both turns are done, nothing is in flight or queued.
        let saved =
            snapshot_until(&home, &id, |s| s.in_flight.is_none() && s.queue.is_empty()).await;
        assert_eq!(saved.next_turn, 3);
    }

    /// A snapshot is written after the lines queued before it, and only the
    /// latest of the snapshots queued within the interval is written.
    #[tokio::test]
    async fn the_writer_orders_and_coalesces_snapshots() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("s.jsonl");
        let snap = snapshot::path(dir.path(), "s");
        let (items, rx) = mpsc::unbounded_channel();
        let (done, mut finished) = watch::channel(());
        let writer = tokio::spawn(write_log(
            log.clone(),
            snap.clone(),
            rx,
            done,
            Duration::from_secs(30),
        ));
        let line = |n: u64| {
            WriterItem::Line(
                n,
                AgentEvent::Notice {
                    level: NoticeLevel::Info,
                    text: "x".repeat(200),
                },
            )
        };
        let at = |last_seq: u64| {
            let mut s = crate::snapshot::tests::sample();
            s.last_seq = last_seq;
            WriterItem::Snapshot(Box::new(s))
        };
        for n in 1..=500 {
            items.send(line(n)).unwrap();
        }
        items.send(at(500)).unwrap();
        // The first snapshot is written at once; by then every line before it is.
        let deadline = tokio::time::Instant::now() + WAIT;
        while !snap.exists() {
            assert!(tokio::time::Instant::now() < deadline, "no snapshot");
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        let lines = std::fs::read_to_string(&log).unwrap().lines().count();
        assert_eq!(lines, 500);
        assert_eq!(snapshot::read(&snap).unwrap().last_seq, 500);
        // Within the interval: held back, and only the latest is kept.
        items.send(line(501)).unwrap();
        items.send(at(501)).unwrap();
        items.send(at(502)).unwrap();
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(snapshot::read(&snap).unwrap().last_seq, 500);
        // Written before the writer finishes.
        drop(items);
        writer.await.unwrap();
        assert!(finished.changed().await.is_err());
        assert_eq!(snapshot::read(&snap).unwrap().last_seq, 502);
        assert_eq!(std::fs::read_to_string(&log).unwrap().lines().count(), 501);
    }

    /// Polls the session's log until `ok` holds for some event.
    async fn history_until(
        sessions: &SessionManager,
        id: &str,
        ok: impl Fn(&AgentEvent) -> bool,
    ) -> Vec<(u64, AgentEvent)> {
        let deadline = tokio::time::Instant::now() + WAIT;
        loop {
            let events = sessions.history(id, 0, HISTORY_LIMIT).unwrap();
            if events.iter().any(|(_, e)| ok(e)) {
                return events;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "timed out: {events:#?}"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    fn info_of(sessions: &SessionManager, id: &str) -> SessionInfo {
        sessions.list().into_iter().find(|s| s.id == id).unwrap()
    }

    async fn turn(sessions: &SessionManager, id: &str, n: u64) -> TurnEnd {
        sessions
            .wait(id, WaitFor::Turn(n), WAIT)
            .await
            .unwrap()
            .turn
            .unwrap()
    }

    /// Two turns, a third in flight (`slow`) and a fourth queued, then the
    /// server stops: what the next server makes of it.
    async fn stopped_mid_turn(home: &TempHome) -> (String, Vec<(u64, AgentEvent)>) {
        let _ = home;
        let a = manager();
        let id = create(&a, params(Some("hi"))).await;
        turn(&a, &id, 1).await;
        a.send(&id, "two".into()).await.unwrap();
        turn(&a, &id, 2).await;
        a.send(&id, "slow".into()).await.unwrap();
        history_until(&a, &id, |e| *e == text("slow", true)).await;
        assert_eq!(a.send(&id, "four".into()).await.unwrap(), 4);
        a.suspend_all("server_stop").await;
        let before = a.history(&id, 0, HISTORY_LIMIT).unwrap();
        assert!(matches!(
            before.last(),
            Some((_, AgentEvent::SessionSuspended { reason })) if reason == "server_stop"
        ));
        drop(a);
        (id, before)
    }

    #[tokio::test]
    async fn a_stopped_session_comes_back_suspended_and_resumes() {
        let home = TempHome::new();
        let (id, before) = stopped_mid_turn(&home).await;

        let b = manager();
        assert_eq!(b.load_suspended(), std::slice::from_ref(&id));
        let info = info_of(&b, &id);
        assert!(info.suspended && info.resumable);
        assert_eq!(info.state, SessionState::Idle);
        assert_eq!(info.queued, 1);
        let after = b.history(&id, 0, HISTORY_LIMIT).unwrap();
        // The history is the same, then the interrupted turn ends in error.
        assert_eq!(&after[..before.len()], &before[..]);
        let last = before.last().unwrap().0;
        assert_eq!(
            after[before.len()..],
            [
                (
                    last + 1,
                    AgentEvent::TurnCompleted {
                        is_error: true,
                        result: Some(INTERRUPTED.into()),
                        turn: Some(3),
                    }
                ),
                (
                    last + 2,
                    AgentEvent::Notice {
                        level: NoticeLevel::Warn,
                        text:
                            "turn 3 was interrupted when the server stopped; /retry runs it again"
                                .into(),
                    }
                ),
            ]
        );

        b.resume(&id).await.unwrap();
        assert!(!info_of(&b, &id).suspended);
        let end = turn(&b, &id, 4).await;
        assert!(!end.is_error);
        let events = b.history(&id, last, HISTORY_LIMIT).unwrap();
        let seqs: Vec<u64> = events.iter().map(|(s, _)| *s).collect();
        assert_eq!(
            seqs,
            (last + 1..=last + seqs.len() as u64).collect::<Vec<_>>()
        );
        let events: Vec<AgentEvent> = events.into_iter().map(|(_, e)| e).collect();
        let resumed = events
            .iter()
            .position(|e| {
                *e == AgentEvent::SessionResumed {
                    backend_session_id: Some(id.clone()),
                    fresh: false,
                }
            })
            .expect("SessionResumed");
        // The fake was resumed on the session's token.
        assert!(events[resumed..].contains(&AgentEvent::Notice {
            level: NoticeLevel::Info,
            text: format!("resumed {id}"),
        }));
        assert!(events[resumed..].contains(&AgentEvent::UserMessage {
            text: "four".into(),
            turn: Some(4),
        }));

        // /retry sends the interrupted turn's text again.
        assert_eq!(b.retry(&id).await.unwrap(), 5);
        history_until(&b, &id, |e| {
            *e == AgentEvent::UserMessage {
                text: "slow".into(),
                turn: Some(5),
            }
        })
        .await;
        b.close(&id).await.unwrap();
    }

    #[tokio::test]
    async fn a_crash_is_recorded_and_a_lost_conversation_starts_fresh_with_a_recap() {
        let home = TempHome::new();
        let a = manager();
        let id = create(&a, params(Some("hi"))).await;
        turn(&a, &id, 1).await;
        let path = snapshot::path(&home.path().join("sessions"), &id);
        snapshot_until(&home, &id, |s| s.in_flight.is_none() && s.next_turn == 2).await;
        // A crash: nothing more is written. The agent lost the conversation.
        std::mem::forget(a);
        let mut snap = snapshot::read(&path).unwrap();
        snap.resume_token = Some(crate::backend::fake::LOST_TOKEN.into());
        let bytes = serde_json::to_vec(&snap).unwrap();
        std::fs::write(&path, bytes).unwrap();

        let b = manager();
        assert_eq!(b.load_suspended(), std::slice::from_ref(&id));
        let events = b.history(&id, 0, HISTORY_LIMIT).unwrap();
        assert_eq!(
            events.last().unwrap().1,
            AgentEvent::SessionSuspended {
                reason: "crash".into()
            }
        );
        b.send(&id, "still there?".into()).await.unwrap();
        turn(&b, &id, 2).await;
        let events: Vec<AgentEvent> = b
            .history(&id, 0, HISTORY_LIMIT)
            .unwrap()
            .into_iter()
            .map(|(_, e)| e)
            .collect();
        assert!(events.contains(&AgentEvent::SessionResumed {
            backend_session_id: None,
            fresh: true,
        }));
        let recap = events
            .iter()
            .find_map(|e| match e {
                AgentEvent::Context { text, from } if from == "h7" => Some(text.clone()),
                _ => None,
            })
            .expect("a recap");
        assert!(recap.contains("User: hi"), "{recap}");
        assert!(recap.contains("Assistant: echo: hi"), "{recap}");
        b.close(&id).await.unwrap();
    }

    #[tokio::test]
    async fn closed_and_exited_sessions_are_not_loaded() {
        let home = TempHome::new();
        let a = manager();
        let closed = create(&a, params(Some("hi"))).await;
        let crashed = create(&a, params(Some("crash"))).await;
        turn(&a, &closed, 1).await;
        a.close(&closed).await.unwrap();
        a.wait(&crashed, WaitFor::Exited, WAIT).await.unwrap();
        snapshot_until(&home, &closed, |s| s.closed).await;
        // The log is written in the background: wait for its last line.
        let log = home
            .path()
            .join("sessions")
            .join(format!("{crashed}.jsonl"));
        let deadline = tokio::time::Instant::now() + WAIT;
        while !std::fs::read_to_string(&log)
            .unwrap_or_default()
            .lines()
            .last()
            .is_some_and(|l| l.contains("session_exited"))
        {
            assert!(
                tokio::time::Instant::now() < deadline,
                "the log never ended"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        drop(a);
        let b = manager();
        assert!(b.load_suspended().is_empty());
        assert!(b.list().is_empty());
    }

    #[tokio::test]
    async fn the_resume_policy_decides_what_respawns_at_load() {
        let home = TempHome::new();
        let (id, _) = stopped_mid_turn(&home).await;
        // Off: nothing respawns, the queue stays.
        let b = manager();
        let loaded = b.load_suspended();
        b.respawn_loaded(&loaded, ResumePolicy::Off).await;
        assert!(info_of(&b, &id).suspended);
        assert_eq!(info_of(&b, &id).queued, 1);
        b.suspend_all("server_stop").await;
        drop(b);
        // Lazy: work is waiting, so it respawns and runs it.
        let c = manager();
        let loaded = c.load_suspended();
        assert_eq!(info_of(&c, &id).queued, 1);
        c.respawn_loaded(&loaded, ResumePolicy::Lazy).await;
        assert!(!info_of(&c, &id).suspended);
        assert!(!turn(&c, &id, 4).await.is_error);
        c.close(&id).await.unwrap();
    }

    #[test]
    fn reconcile_brings_the_snapshot_up_to_date_with_the_log() {
        let mut snap = crate::snapshot::tests::sample();
        snap.last_seq = 2;
        snap.next_turn = 3;
        snap.queue = vec![QueuedTurn {
            turn: 3,
            text: "three".into(),
            hop: 0,
            gate: None,
            envelopes: Vec::new(),
        }];
        snap.attached = vec![("memory".into(), "tabs".into())];
        let user = |t: u64| AgentEvent::UserMessage {
            text: "x".into(),
            turn: Some(t),
        };
        let done = |t: u64| AgentEvent::TurnCompleted {
            is_error: false,
            result: None,
            turn: Some(t),
        };
        let events = vec![
            (1, user(2)),
            (2, done(2)),
            // Written after the snapshot: turn 3 was dispatched with the context.
            (
                3,
                AgentEvent::Context {
                    text: "tabs".into(),
                    from: "memory".into(),
                },
            ),
            (4, user(3)),
            (
                5,
                AgentEvent::ApprovalRequested {
                    id: "a1".into(),
                    tool: "t".into(),
                    kind: ToolKind::Shell,
                    input: json!({}),
                },
            ),
            (
                6,
                AgentEvent::Notice {
                    level: NoticeLevel::Info,
                    text: "permissions: plan".into(),
                },
            ),
        ];
        let r = reconcile(&snap, &events);
        assert!(r.queue.is_empty());
        assert!(r.attached.is_empty());
        assert_eq!(r.interrupted, Some(3));
        assert_eq!(r.pending, ["a1"]);
        assert_eq!(r.mode.as_deref(), Some("plan"));
        assert_eq!(r.next_turn, 4);
        assert!(!r.suspended);
        // A turn that completed is never in flight.
        let mut finished = events.clone();
        finished.push((7, done(3)));
        assert_eq!(reconcile(&snap, &finished).interrupted, None);
    }

    #[test]
    fn a_gated_turn_comes_back_from_its_sender_and_is_checked_again() {
        let mut snap = crate::snapshot::tests::sample();
        snap.last_seq = 0;
        let turn = |n: u64, gate: Option<SendGate>| QueuedTurn {
            turn: n,
            text: "go".into(),
            hop: 1,
            gate,
            envelopes: Vec::new(),
        };
        let gate = SendGate {
            origin: Origin::Plugin("dispatch".into()),
            reason: "a message from plugin dispatch".into(),
        };
        snap.queue = vec![turn(3, Some(gate)), turn(4, None)];
        let r = reconcile(&snap, &[]);
        let origins: Vec<_> = r
            .queue
            .iter()
            .map(|q| (q.origin.clone(), q.cleared))
            .collect();
        assert_eq!(
            origins,
            [
                (Origin::Plugin("dispatch".into()), false),
                (Origin::User, false)
            ]
        );
    }

    #[test]
    fn a_recap_keeps_the_newest_texts_within_its_size() {
        let mut events = Vec::new();
        for n in 0..30u64 {
            events.push((
                n * 2 + 1,
                AgentEvent::UserMessage {
                    text: format!("q{n}"),
                    turn: Some(n + 1),
                },
            ));
            events.push((n * 2 + 2, text(&format!("a{n}"), false)));
        }
        let r = recap(&events).unwrap();
        assert!(r.ends_with("Assistant: a29"), "{r}");
        assert!(r.contains("User: q20") && !r.contains("q19"), "{r}");
        let big = vec![(1, text(&"é".repeat(20_000), false))];
        assert!(recap(&big).unwrap().len() <= RECAP_BYTES);
        assert_eq!(recap(&[]), None);
    }

    #[tokio::test]
    async fn log_write_failure_does_not_stop_the_session() {
        let home = TempHome::new();
        // A file where the sessions directory should be makes every write fail.
        std::fs::write(home.path().join("sessions"), b"not a directory").unwrap();
        let sessions = manager();
        let id = create(&sessions, params(Some("hi"))).await;
        let events = events_until(&sessions, &id, is_turn_end).await;
        assert_eq!(events.len(), 7);
        sessions.send(&id, "again".into()).await.unwrap();
        sessions.close(&id).await.unwrap();
        assert_eq!(sessions.list()[0].state, SessionState::Exited);
    }

    /// Connection tasks are spawned, so they can only await `Send` futures.
    #[test]
    fn manager_futures_are_send() {
        fn assert_send<T: Send>(_: &T) {}
        let sessions = manager();
        assert_send(&sessions.create(params(None)));
        assert_send(&sessions.send("x", String::new()));
        assert_send(&sessions.interrupt("x"));
        assert_send(&sessions.approve("x", String::new(), true));
        assert_send(&sessions.close("x"));
        assert_send(&sessions.close_all());
    }

    struct DropPartials;
    #[async_trait::async_trait]
    impl Interceptor for DropPartials {
        async fn intercept(
            &self,
            _: &str,
            event: AgentEvent,
            _: &mut AfterRecord,
        ) -> Vec<AgentEvent> {
            match event {
                AgentEvent::AssistantText { partial: true, .. } => vec![],
                other => vec![other],
            }
        }
    }

    #[tokio::test]
    async fn bus_can_drop_events() {
        let _home = TempHome::new();
        let mut bus = EventBus::new();
        bus.add(Arc::new(DropPartials));
        let sessions = manager_with(bus);
        let id = create(&sessions, params(Some("hi"))).await;
        let events = events_until(&sessions, &id, is_turn_end).await;
        assert_eq!(seqs(&events), (1..=5).collect::<Vec<_>>());
        let expected: Vec<_> = hi_turn_of(Some(&id))
            .into_iter()
            .filter(|e| !matches!(e, AgentEvent::AssistantText { partial: true, .. }))
            .collect();
        let events: Vec<_> = events.into_iter().map(|(_, e)| e).collect();
        assert_eq!(events, expected);
        assert_eq!(sessions.list()[0].last_seq, 5);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn concurrent_sends_reach_the_backend_in_log_order() {
        const SENDS: usize = 20;
        let _home = TempHome::new();
        let sessions = Arc::new(manager());
        let id = create(&sessions, params(None)).await;

        let mut senders = JoinSet::new();
        for i in 0..SENDS {
            let sessions = sessions.clone();
            let id = id.clone();
            senders.spawn(async move { sessions.send(&id, format!("m{i}")).await });
        }
        while let Some(sent) = senders.join_next().await {
            sent.unwrap().unwrap();
        }

        let Subscription {
            replay, mut live, ..
        } = sessions.subscribe(&id, 0).unwrap();
        let mut events: Vec<_> = replay.into_iter().map(|(_, e)| e).collect();
        while events.iter().filter(|e| is_turn_end(e)).count() < SENDS {
            let update = tokio::time::timeout(WAIT, live.recv())
                .await
                .expect("timed out waiting for the turns")
                .unwrap();
            if let SessionUpdate::Event { event, .. } = update {
                events.push(event);
            }
        }
        let logged: Vec<_> = events
            .iter()
            .filter_map(|e| match e {
                AgentEvent::UserMessage { text, .. } => Some(text.clone()),
                _ => None,
            })
            .collect();
        let answered: Vec<_> = events
            .iter()
            .filter_map(|e| match e {
                AgentEvent::AssistantText {
                    text,
                    partial: false,
                } => text.strip_prefix("echo: ").map(str::to_string),
                _ => None,
            })
            .collect();
        assert_eq!(logged.len(), SENDS);
        assert_eq!(logged, answered);
    }

    /// Panics on the fake's partial echo of `boom`.
    struct PanicOnBoom;
    #[async_trait::async_trait]
    impl Interceptor for PanicOnBoom {
        async fn intercept(
            &self,
            _: &str,
            event: AgentEvent,
            _: &mut AfterRecord,
        ) -> Vec<AgentEvent> {
            if event == text("boom", true) {
                panic!("interceptor exploded");
            }
            vec![event]
        }
    }

    #[tokio::test]
    async fn interceptor_panic_exits_the_session() {
        let _home = TempHome::new();
        let mut bus = EventBus::new();
        bus.add(Arc::new(PanicOnBoom));
        let sessions = manager_with(bus);
        let id = create(&sessions, params(Some("boom"))).await;

        let events = events_until(&sessions, &id, is_exit).await;
        let n = events.len();
        assert!(n >= 3, "{events:?}");
        assert!(
            matches!(
                &events[n - 3].1,
                AgentEvent::BackendError { message } if message.contains("session pump panicked")
            ),
            "{events:?}"
        );
        // The turn in flight ends before the session does.
        assert_eq!(events[n - 2].1, exited_turn(1));
        assert_eq!(events[n - 1].1, AgentEvent::SessionExited { code: None });
        assert_eq!(sessions.list()[0].state, SessionState::Exited);
        sessions.close(&id).await.unwrap();

        // The manager is unaffected: a fresh session still runs a turn.
        let fresh = create(&sessions, params(Some("hi"))).await;
        let events = events_until(&sessions, &fresh, is_turn_end).await;
        let events: Vec<_> = events.into_iter().map(|(_, e)| e).collect();
        assert_eq!(events, hi_turn_of(Some(&fresh)));
    }

    #[test]
    fn reserved_ids_are_skipped() {
        let home = TempHome::new();
        let dir = home.path().join("sessions");
        let mut candidates = ["aaaaaaaa", "bbbbbbbb"].into_iter().map(str::to_string);
        let reserved = ["aaaaaaaa".to_string()];
        let id = unique_id(&[], &reserved, &dir, || candidates.next().unwrap());
        assert_eq!(id, "bbbbbbbb");
    }

    #[test]
    fn ids_with_an_existing_log_file_are_skipped() {
        let home = TempHome::new();
        let dir = home.path().join("sessions");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("aaaaaaaa.jsonl"), b"").unwrap();
        let mut candidates = ["aaaaaaaa", "bbbbbbbb"].into_iter().map(str::to_string);
        let id = unique_id(&[], &[], &dir, || candidates.next().unwrap());
        assert_eq!(id, "bbbbbbbb");
        let mut candidates = ["bbbbbbbb", "cccccccc"].into_iter().map(str::to_string);
        let reserved = ["bbbbbbbb".to_string()];
        let id = unique_id(&[], &reserved, &dir, || candidates.next().unwrap());
        assert_eq!(id, "cccccccc");
    }

    /// Spawns sessions whose command channel is already closed. It keeps the
    /// event senders so the sessions do not exit on their own.
    #[derive(Default)]
    struct DeafBackend {
        events: Mutex<Vec<mpsc::Sender<AgentEvent>>>,
    }

    #[async_trait::async_trait]
    impl crate::backend::Backend for DeafBackend {
        fn name(&self) -> &'static str {
            "deaf"
        }

        async fn spawn(&self, _: SessionConfig) -> anyhow::Result<BackendHandle> {
            let (commands, _) = mpsc::channel(1);
            let (event_tx, events) = mpsc::channel(1);
            self.events.lock().unwrap().push(event_tx);
            Ok(BackendHandle { commands, events })
        }
    }

    #[tokio::test]
    async fn create_returns_the_id_when_the_prompt_cannot_be_delivered() {
        let _home = TempHome::new();
        let mut registry = BackendRegistry::new();
        registry.register(Arc::new(DeafBackend::default()));
        let sessions = SessionManager::new(registry, EventBus::new());
        let mut p = params(Some("hi"));
        p.backend = "deaf".into();
        let created = sessions.create(p).await.unwrap();
        let id = created.session_id;
        assert_eq!(created.turn, Some(1));

        assert_eq!(sessions.list()[0].id, id);
        // The prompt's turn ended in error, so the session is idle again.
        assert_eq!(sessions.list()[0].state, SessionState::Idle);
        let replay = sessions.subscribe(&id, 0).unwrap().replay;
        assert_eq!(replay.len(), 1, "{replay:?}");
        let AgentEvent::TurnCompleted {
            is_error: true,
            result: Some(message),
            turn: Some(1),
        } = &replay[0].1
        else {
            panic!("{replay:?}");
        };
        assert!(message.contains("cannot deliver"), "{message}");
        // The session has not exited, so the message must not say it has.
        assert!(!message.contains("exited"), "{message}");
        assert!(message.contains("no longer accepts messages"), "{message}");
    }

    /// Spawns sessions with a one-slot command channel that nobody reads, so
    /// it is full after one message. Keeps both channel ends it does not hand
    /// out, so the test can end the session and nothing closes on its own.
    #[derive(Default)]
    struct StuckBackend {
        ends: Mutex<Vec<(mpsc::Receiver<AgentCommand>, mpsc::Sender<AgentEvent>)>>,
    }

    impl StuckBackend {
        fn events(&self) -> mpsc::Sender<AgentEvent> {
            self.ends.lock().unwrap()[0].1.clone()
        }
    }

    #[async_trait::async_trait]
    impl crate::backend::Backend for StuckBackend {
        fn name(&self) -> &'static str {
            "stuck"
        }

        async fn spawn(&self, _: SessionConfig) -> anyhow::Result<BackendHandle> {
            let (commands, command_rx) = mpsc::channel(1);
            let (event_tx, events) = mpsc::channel(8);
            self.ends.lock().unwrap().push((command_rx, event_tx));
            Ok(BackendHandle { commands, events })
        }
    }

    fn stuck_manager(bus: EventBus) -> (SessionManager, Arc<StuckBackend>) {
        let backend = Arc::new(StuckBackend::default());
        let mut registry = BackendRegistry::new();
        registry.register(backend.clone());
        (SessionManager::new(registry, bus), backend)
    }

    fn stuck_params() -> SessionCreateParams {
        let mut p = params(None);
        p.backend = "stuck".into();
        p
    }

    async fn wait_exited(sessions: &SessionManager) {
        let deadline = tokio::time::Instant::now() + WAIT;
        while sessions.list()[0].state != SessionState::Exited {
            assert!(tokio::time::Instant::now() < deadline, "never exited");
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }

    /// Sending to an exited session whose command channel is full must fail at
    /// once rather than wait for a slot that never comes.
    #[tokio::test]
    async fn send_to_exited_session_with_a_full_channel_fails_at_once() {
        let _home = TempHome::new();
        let (sessions, backend) = stuck_manager(EventBus::new());
        let id = create(&sessions, stuck_params()).await;
        // Fills the only slot.
        sessions.send(&id, "first".into()).await.unwrap();
        backend
            .events()
            .send(AgentEvent::SessionExited { code: Some(0) })
            .await
            .unwrap();
        wait_exited(&sessions).await;

        let err = tokio::time::timeout(Duration::from_secs(1), sessions.send(&id, "x".into()))
            .await
            .expect("send blocked on a full channel of an exited session")
            .unwrap_err();
        assert!(
            matches!(err, SessionError::Exited(ref s) if *s == id),
            "{err:?}"
        );
    }

    /// An in-memory log sink for capturing `tracing` output in a test.
    #[derive(Clone, Default)]
    struct Captured(Arc<Mutex<Vec<u8>>>);

    impl std::io::Write for Captured {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    impl Captured {
        fn text(&self) -> String {
            String::from_utf8_lossy(&self.0.lock().unwrap()).into_owned()
        }
    }

    /// After a pump panic the session asks the backend to shut down; if that
    /// request cannot be queued, it must say so in the log.
    #[tokio::test]
    async fn failed_shutdown_request_after_a_pump_panic_is_logged() {
        let _home = TempHome::new();
        let captured = Captured::default();
        let sink = captured.clone();
        let subscriber = tracing_subscriber::fmt()
            .with_writer(move || sink.clone())
            .with_ansi(false)
            .finish();
        let mut bus = EventBus::new();
        bus.add(Arc::new(PanicOnBoom));
        let (sessions, backend) = stuck_manager(bus);
        async {
            let id = create(&sessions, stuck_params()).await;
            // Fills the only slot, so the shutdown request cannot be queued.
            sessions.send(&id, "first".into()).await.unwrap();
            backend.events().send(text("boom", true)).await.unwrap();
            wait_exited(&sessions).await;
        }
        .with_subscriber(subscriber)
        .await;
        let log = captured.text();
        assert!(log.contains("cannot ask the backend to shut down"), "{log}");
    }

    // ---- Turns and the send queue ----

    fn exited_turn(turn: u64) -> AgentEvent {
        AgentEvent::TurnCompleted {
            is_error: true,
            result: Some("session exited".into()),
            turn: Some(turn),
        }
    }

    fn dropped_turn(turn: u64) -> AgentEvent {
        AgentEvent::TurnCompleted {
            is_error: true,
            result: Some("message was dropped before reaching the backend".into()),
            turn: Some(turn),
        }
    }

    fn turn_of(event: &AgentEvent) -> Option<u64> {
        match event {
            AgentEvent::UserMessage { turn, .. } | AgentEvent::TurnCompleted { turn, .. } => *turn,
            _ => None,
        }
    }

    /// The position of the first event matching `pred`.
    fn position(events: &[(u64, AgentEvent)], pred: impl Fn(&AgentEvent) -> bool) -> usize {
        events
            .iter()
            .position(|(_, e)| pred(e))
            .unwrap_or_else(|| panic!("no such event in {events:?}"))
    }

    fn is_user_message_of(turn: u64) -> impl Fn(&AgentEvent) -> bool {
        move |e| matches!(e, AgentEvent::UserMessage { .. }) && turn_of(e) == Some(turn)
    }

    fn is_turn_end_of(turn: u64) -> impl Fn(&AgentEvent) -> bool {
        move |e| is_turn_end(e) && turn_of(e) == Some(turn)
    }

    /// Replay plus live events until `n` turns have completed.
    async fn turns(sessions: &SessionManager, id: &str, n: usize) -> Vec<(u64, AgentEvent)> {
        let Subscription {
            replay, mut live, ..
        } = sessions.subscribe(id, 0).unwrap();
        let mut events = replay;
        while events.iter().filter(|(_, e)| is_turn_end(e)).count() < n {
            let update = tokio::time::timeout(WAIT, live.recv())
                .await
                .expect("timed out waiting for the turns")
                .unwrap();
            if let SessionUpdate::Event { seq, event } = update {
                events.push((seq, event));
            }
        }
        events
    }

    async fn wait_idle(sessions: &SessionManager) {
        let deadline = tokio::time::Instant::now() + WAIT;
        while sessions.list()[0].state != SessionState::Idle {
            assert!(tokio::time::Instant::now() < deadline, "never went idle");
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }

    #[tokio::test]
    async fn turn_ids_start_at_1_and_are_returned_at_once() {
        let _home = TempHome::new();
        let sessions = manager();
        let created = sessions.create(params(Some("slow"))).await.unwrap();
        assert_eq!(created.turn, Some(1));
        let id = created.session_id;
        // The slow turn runs for 500 ms; the send must not wait for it.
        let turn = tokio::time::timeout(Duration::from_millis(200), sessions.send(&id, "a".into()))
            .await
            .expect("send waited for the turn in flight")
            .unwrap();
        assert_eq!(turn, 2);
        assert_eq!(sessions.send(&id, "b".into()).await.unwrap(), 3);
        // Without a prompt the first send gets turn 1.
        let other = create(&sessions, params(None)).await;
        assert_eq!(sessions.send(&other, "c".into()).await.unwrap(), 1);
    }

    #[tokio::test]
    async fn a_send_during_a_slow_turn_waits_for_it() {
        let _home = TempHome::new();
        let sessions = manager();
        let id = create(&sessions, params(Some("slow"))).await;
        events_until(&sessions, &id, |e| *e == text("slow", true)).await;
        assert_eq!(sessions.send(&id, "hi".into()).await.unwrap(), 2);

        // Queued: not recorded, not sent, counted.
        let now = sessions.subscribe(&id, 0).unwrap().replay;
        assert!(
            !now.iter().any(|(_, e)| is_user_message_of(2)(e)),
            "{now:?}"
        );
        let info = &sessions.list()[0];
        assert_eq!(info.queued, 1);
        assert_eq!(info.state, SessionState::Running);

        let events = turns(&sessions, &id, 2).await;
        let first_end = position(&events, is_turn_end_of(1));
        let second_start = position(&events, is_user_message_of(2));
        let second_end = position(&events, is_turn_end_of(2));
        assert!(first_end < second_start, "{events:?}");
        assert!(second_start < second_end, "{events:?}");
        assert_eq!(
            events[first_end].1,
            AgentEvent::TurnCompleted {
                is_error: false,
                result: Some("echo: slow".into()),
                turn: Some(1),
            }
        );
        assert_eq!(
            events[second_end].1,
            AgentEvent::TurnCompleted {
                is_error: false,
                result: Some("echo: hi".into()),
                turn: Some(2),
            }
        );
        // Every turn end is stamped with its own turn.
        let ends: Vec<_> = events
            .iter()
            .filter(|(_, e)| is_turn_end(e))
            .map(|(_, e)| turn_of(e))
            .collect();
        assert_eq!(ends, vec![Some(1), Some(2)]);
        assert_eq!(sessions.list()[0].queued, 0);
    }

    #[tokio::test]
    async fn state_stays_running_until_the_queue_drains() {
        let _home = TempHome::new();
        let sessions = manager();
        let id = create(&sessions, params(None)).await;
        let Subscription { mut live, .. } = sessions.subscribe(&id, 0).unwrap();
        for message in ["slow", "a", "b"] {
            sessions.send(&id, message.into()).await.unwrap();
        }
        assert_eq!(sessions.list()[0].queued, 2);
        let mut states = Vec::new();
        let mut ends = 0;
        while ends < 3 {
            let update = tokio::time::timeout(WAIT, live.recv())
                .await
                .unwrap()
                .unwrap();
            match update {
                SessionUpdate::State(state) => states.push(state),
                SessionUpdate::Event { event, .. } if is_turn_end(&event) => ends += 1,
                SessionUpdate::Event { .. } | SessionUpdate::Status(_) | SessionUpdate::Live(_) => {
                }
            }
        }
        wait_idle(&sessions).await;
        while let Ok(update) = live.try_recv() {
            if let SessionUpdate::State(state) = update {
                states.push(state);
            }
        }
        assert_eq!(states, vec![SessionState::Running, SessionState::Idle]);
    }

    /// Drops every `UserMessage` whose text is `drop`.
    struct DropMessages;
    #[async_trait::async_trait]
    impl Interceptor for DropMessages {
        async fn intercept(
            &self,
            _: &str,
            event: AgentEvent,
            _: &mut AfterRecord,
        ) -> Vec<AgentEvent> {
            match event {
                AgentEvent::UserMessage { ref text, .. } if text == "drop" => vec![],
                other => vec![other],
            }
        }
    }

    /// Rewrites `UserMessage` text `secret` to `redacted`.
    struct Redact;
    #[async_trait::async_trait]
    impl Interceptor for Redact {
        async fn intercept(
            &self,
            _: &str,
            event: AgentEvent,
            _: &mut AfterRecord,
        ) -> Vec<AgentEvent> {
            match event {
                AgentEvent::UserMessage { text, turn } if text == "secret" => {
                    vec![AgentEvent::UserMessage {
                        text: "redacted".into(),
                        turn,
                    }]
                }
                other => vec![other],
            }
        }
    }

    /// Drops every `TurnCompleted`.
    struct DropTurnEnds;
    #[async_trait::async_trait]
    impl Interceptor for DropTurnEnds {
        async fn intercept(
            &self,
            _: &str,
            event: AgentEvent,
            _: &mut AfterRecord,
        ) -> Vec<AgentEvent> {
            if is_turn_end(&event) {
                vec![]
            } else {
                vec![event]
            }
        }
    }

    /// Records the text of every message it receives and answers each with a
    /// bare `TurnCompleted`.
    #[derive(Default)]
    struct Recorder {
        received: Arc<Mutex<Vec<String>>>,
    }

    impl Recorder {
        fn received(&self) -> Vec<String> {
            self.received.lock().unwrap().clone()
        }
    }

    #[async_trait::async_trait]
    impl crate::backend::Backend for Recorder {
        fn name(&self) -> &'static str {
            "recorder"
        }

        async fn spawn(&self, _: SessionConfig) -> anyhow::Result<BackendHandle> {
            let (commands, mut command_rx) = mpsc::channel(8);
            let (event_tx, events) = mpsc::channel(8);
            let received = self.received.clone();
            tokio::spawn(async move {
                while let Some(command) = command_rx.recv().await {
                    match command {
                        AgentCommand::UserMessage(text) => {
                            received.lock().unwrap().push(text);
                            let done = AgentEvent::TurnCompleted {
                                is_error: false,
                                result: None,
                                turn: None,
                            };
                            if event_tx.send(done).await.is_err() {
                                break;
                            }
                        }
                        AgentCommand::Interrupt
                        | AgentCommand::Approval { .. }
                        | AgentCommand::Answer { .. }
                        | AgentCommand::SetModel(_)
                        | AgentCommand::SetMode(_) => {}
                        AgentCommand::Shutdown => break,
                    }
                }
                let _ = event_tx
                    .send(AgentEvent::SessionExited { code: Some(0) })
                    .await;
            });
            Ok(BackendHandle { commands, events })
        }
    }

    fn recorder_manager(bus: EventBus) -> (SessionManager, Arc<Recorder>) {
        let backend = Arc::new(Recorder::default());
        let mut registry = BackendRegistry::new();
        registry.register(backend.clone());
        (SessionManager::new(registry, bus), backend)
    }

    fn recorder_params() -> SessionCreateParams {
        let mut p = params(None);
        p.backend = "recorder".into();
        p
    }

    #[tokio::test]
    async fn a_dropped_message_ends_its_turn_in_error_and_never_reaches_the_backend() {
        let _home = TempHome::new();
        let mut bus = EventBus::new();
        bus.add(Arc::new(DropMessages));
        let (sessions, backend) = recorder_manager(bus);
        let id = create(&sessions, recorder_params()).await;
        assert_eq!(sessions.send(&id, "drop".into()).await.unwrap(), 1);
        assert_eq!(sessions.send(&id, "after".into()).await.unwrap(), 2);

        let events = turns(&sessions, &id, 2).await;
        let events: Vec<_> = events.into_iter().map(|(_, e)| e).collect();
        assert_eq!(
            events,
            vec![
                dropped_turn(1),
                AgentEvent::UserMessage {
                    text: "after".into(),
                    turn: Some(2),
                },
                AgentEvent::TurnCompleted {
                    is_error: false,
                    result: None,
                    turn: Some(2),
                },
            ]
        );
        assert_eq!(backend.received(), vec!["after".to_string()]);
        wait_idle(&sessions).await;
    }

    #[tokio::test]
    async fn a_dropped_queued_message_lets_the_next_one_through() {
        let _home = TempHome::new();
        let mut bus = EventBus::new();
        bus.add(Arc::new(DropMessages));
        let sessions = manager_with(bus);
        let id = create(&sessions, params(Some("slow"))).await;
        sessions.send(&id, "drop".into()).await.unwrap();
        sessions.send(&id, "hi".into()).await.unwrap();

        let events = turns(&sessions, &id, 3).await;
        let ends: Vec<_> = events
            .iter()
            .filter(|(_, e)| is_turn_end(e))
            .map(|(_, e)| e.clone())
            .collect();
        assert_eq!(ends[1], dropped_turn(2));
        assert_eq!(turn_of(&ends[2]), Some(3));
        assert!(
            !events.iter().any(|(_, e)| *e == text("echo: drop", false)),
            "the dropped message reached the backend: {events:?}"
        );
    }

    #[tokio::test]
    async fn an_interceptor_can_rewrite_what_the_backend_receives() {
        let _home = TempHome::new();
        let mut bus = EventBus::new();
        bus.add(Arc::new(Redact));
        let (sessions, backend) = recorder_manager(bus);
        let id = create(&sessions, recorder_params()).await;
        sessions.send(&id, "secret".into()).await.unwrap();
        let events = turns(&sessions, &id, 1).await;
        assert_eq!(
            events[0].1,
            AgentEvent::UserMessage {
                text: "redacted".into(),
                turn: Some(1),
            }
        );
        assert_eq!(backend.received(), vec!["redacted".to_string()]);
    }

    #[tokio::test]
    async fn exit_completes_every_outstanding_turn_before_session_exited() {
        let _home = TempHome::new();
        let sessions = manager();
        let id = create(&sessions, params(Some("slow"))).await;
        sessions.send(&id, "a".into()).await.unwrap();
        sessions.send(&id, "b".into()).await.unwrap();
        events_until(&sessions, &id, |e| *e == text("slow", true)).await;
        sessions.close(&id).await.unwrap();

        let events = sessions.subscribe(&id, 0).unwrap().replay;
        let tail: Vec<_> = events[events.len() - 4..]
            .iter()
            .map(|(_, e)| e.clone())
            .collect();
        assert_eq!(
            tail,
            vec![
                exited_turn(1),
                exited_turn(2),
                exited_turn(3),
                AgentEvent::SessionExited { code: Some(0) },
            ]
        );
        // The queued messages were never recorded.
        let user_messages = events
            .iter()
            .filter(|(_, e)| matches!(e, AgentEvent::UserMessage { .. }))
            .count();
        assert_eq!(user_messages, 1, "{events:?}");
        assert_eq!(sessions.list()[0].queued, 0);
        let err = sessions.send(&id, "late".into()).await.unwrap_err();
        assert!(matches!(err, SessionError::Exited(_)), "{err:?}");
    }

    #[tokio::test]
    async fn an_unsolicited_turn_completed_has_no_turn() {
        let _home = TempHome::new();
        let (sessions, backend) = stuck_manager(EventBus::new());
        let id = create(&sessions, stuck_params()).await;
        let done = AgentEvent::TurnCompleted {
            is_error: false,
            result: None,
            turn: None,
        };
        // Nothing in flight yet. Recorded once the session is idle.
        backend.events().send(done.clone()).await.unwrap();
        wait_idle(&sessions).await;
        // One in flight: the next turn end is its, the one after is nobody's.
        assert_eq!(sessions.send(&id, "first".into()).await.unwrap(), 1);
        backend.events().send(done.clone()).await.unwrap();
        backend.events().send(done.clone()).await.unwrap();

        let events = turns(&sessions, &id, 3).await;
        let ends: Vec<_> = events
            .iter()
            .filter(|(_, e)| is_turn_end(e))
            .map(|(_, e)| turn_of(e))
            .collect();
        assert_eq!(ends, vec![None, Some(1), None]);
    }

    #[tokio::test]
    async fn a_dropped_turn_end_still_ends_the_turn() {
        let _home = TempHome::new();
        let mut bus = EventBus::new();
        bus.add(Arc::new(DropTurnEnds));
        let (sessions, backend) = recorder_manager(bus);
        let id = create(&sessions, recorder_params()).await;
        sessions.send(&id, "a".into()).await.unwrap();
        sessions.send(&id, "b".into()).await.unwrap();
        // Turn 2 is only dispatched once turn 1 has ended.
        let deadline = tokio::time::Instant::now() + WAIT;
        while backend.received().len() < 2 {
            assert!(tokio::time::Instant::now() < deadline, "the queue stalled");
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        wait_idle(&sessions).await;
        assert_eq!(backend.received(), vec!["a".to_string(), "b".to_string()]);
        let events = sessions.subscribe(&id, 0).unwrap().replay;
        assert!(!events.iter().any(|(_, e)| is_turn_end(e)), "{events:?}");
        assert_eq!(sessions.list()[0].queued, 0);
    }

    /// A `send` whose future is dropped while its dispatch waits for room in
    /// the backend's command channel must still deliver the message once
    /// there is room; otherwise its turn stays current and the queue stalls.
    #[tokio::test]
    async fn a_dropped_send_future_still_dispatches() {
        let _home = TempHome::new();
        let (sessions, backend) = stuck_manager(EventBus::new());
        let id = create(&sessions, stuck_params()).await;
        // Turn 1 fills the only slot and ends; the slot stays full.
        sessions.send(&id, "first".into()).await.unwrap();
        backend
            .events()
            .send(AgentEvent::TurnCompleted {
                is_error: false,
                result: None,
                turn: None,
            })
            .await
            .unwrap();
        wait_idle(&sessions).await;

        // Turn 2's dispatch waits for room; give up on the send meanwhile.
        let gave_up = tokio::time::timeout(
            Duration::from_millis(100),
            sessions.send(&id, "second".into()),
        )
        .await;
        assert!(gave_up.is_err(), "the channel should have been full");
        // Make room: the backend reads turn 1's message.
        let first = backend.ends.lock().unwrap()[0].0.try_recv().unwrap();
        assert!(matches!(first, AgentCommand::UserMessage(ref t) if t == "first"));

        let deadline = tokio::time::Instant::now() + WAIT;
        loop {
            let replay = sessions.subscribe(&id, 0).unwrap().replay;
            if replay.iter().any(|(_, e)| is_user_message_of(2)(e)) {
                break;
            }
            assert!(tokio::time::Instant::now() < deadline, "turn 2 stalled");
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        let second = backend.ends.lock().unwrap()[0].0.try_recv().unwrap();
        assert!(matches!(second, AgentCommand::UserMessage(ref t) if t == "second"));
    }

    /// Panics on every `UserMessage` whose text is `boom`.
    struct PanicOnBoomMessage;
    #[async_trait::async_trait]
    impl Interceptor for PanicOnBoomMessage {
        async fn intercept(
            &self,
            _: &str,
            event: AgentEvent,
            _: &mut AfterRecord,
        ) -> Vec<AgentEvent> {
            if matches!(&event, AgentEvent::UserMessage { text, .. } if text == "boom") {
                panic!("interceptor exploded on a message");
            }
            vec![event]
        }
    }

    /// Never answers a message. On `Shutdown` it emits `SessionExited` and one
    /// more event, then reports whether the session stopped reading its
    /// events (dropped the receiver) within [`WAIT`].
    #[derive(Default)]
    struct HoldingBackend {
        events: Mutex<Option<mpsc::Sender<AgentEvent>>>,
        stopped: Mutex<Option<tokio::sync::oneshot::Receiver<bool>>>,
    }

    impl HoldingBackend {
        fn events(&self) -> mpsc::Sender<AgentEvent> {
            self.events.lock().unwrap().clone().unwrap()
        }

        /// True if the session stopped reading events after the shutdown.
        async fn pump_stopped(&self) -> bool {
            let stopped = self.stopped.lock().unwrap().take().unwrap();
            stopped.await.unwrap()
        }
    }

    #[async_trait::async_trait]
    impl crate::backend::Backend for HoldingBackend {
        fn name(&self) -> &'static str {
            "holding"
        }

        async fn spawn(&self, _: SessionConfig) -> anyhow::Result<BackendHandle> {
            let (commands, mut command_rx) = mpsc::channel(8);
            let (event_tx, events) = mpsc::channel(8);
            let (stopped_tx, stopped_rx) = tokio::sync::oneshot::channel();
            *self.events.lock().unwrap() = Some(event_tx.clone());
            *self.stopped.lock().unwrap() = Some(stopped_rx);
            tokio::spawn(async move {
                while let Some(command) = command_rx.recv().await {
                    if matches!(command, AgentCommand::Shutdown) {
                        break;
                    }
                }
                let _ = event_tx
                    .send(AgentEvent::SessionExited { code: Some(0) })
                    .await;
                let _ = event_tx.send(text("late", false)).await;
                let closed = tokio::time::timeout(WAIT, event_tx.closed()).await;
                let _ = stopped_tx.send(closed.is_ok());
            });
            Ok(BackendHandle { commands, events })
        }
    }

    /// A panic on a `UserMessage` during dispatch ends the session once: the
    /// backend's own `SessionExited` and anything after it are not recorded,
    /// and the log on disk matches the one in memory.
    #[tokio::test]
    async fn a_panic_on_a_message_exits_the_session_exactly_once() {
        let home = TempHome::new();
        let mut bus = EventBus::new();
        bus.add(Arc::new(PanicOnBoomMessage));
        let backend = Arc::new(HoldingBackend::default());
        let mut registry = BackendRegistry::new();
        registry.register(backend.clone());
        let sessions = SessionManager::new(registry, bus);
        let mut p = params(None);
        p.backend = "holding".into();
        let id = create(&sessions, p).await;

        // Turn 1 is in flight, `boom` (2) and `c` (3) wait behind it.
        assert_eq!(sessions.send(&id, "a".into()).await.unwrap(), 1);
        assert_eq!(sessions.send(&id, "boom".into()).await.unwrap(), 2);
        assert_eq!(sessions.send(&id, "c".into()).await.unwrap(), 3);
        // Turn 1 ends, so `boom` is dispatched and the interceptor panics.
        backend
            .events()
            .send(AgentEvent::TurnCompleted {
                is_error: false,
                result: None,
                turn: None,
            })
            .await
            .unwrap();
        wait_exited(&sessions).await;
        let pump_stopped = backend.pump_stopped().await;
        sessions.close(&id).await.unwrap();

        let events = sessions.subscribe(&id, 0).unwrap().replay;
        let exits = events.iter().filter(|(_, e)| is_exit(e)).count();
        assert_eq!(exits, 1, "{events:?}");
        let tail: Vec<_> = events[events.len() - 3..]
            .iter()
            .map(|(_, e)| e.clone())
            .collect();
        assert_eq!(
            tail,
            vec![
                exited_turn(2),
                exited_turn(3),
                AgentEvent::SessionExited { code: None },
            ],
            "{events:?}"
        );
        assert!(
            matches!(
                &events[events.len() - 4].1,
                AgentEvent::BackendError { message } if message.contains("panicked")
            ),
            "{events:?}"
        );
        assert!(
            pump_stopped,
            "the pump kept reading after the session exited"
        );

        let path = home.path().join("sessions").join(format!("{id}.jsonl"));
        let content = std::fs::read_to_string(&path).unwrap();
        let on_disk: Vec<(u64, AgentEvent)> = content
            .lines()
            .map(|line| {
                let value: serde_json::Value = serde_json::from_str(line).unwrap();
                let seq = value["seq"].as_u64().unwrap();
                (seq, serde_json::from_value(value["event"].clone()).unwrap())
            })
            .collect();
        assert_eq!(on_disk, events);
    }

    /// If the task running a dispatch fails, the session ends as after a pump
    /// panic, instead of leaving the dispatched turn current for ever.
    #[tokio::test]
    async fn a_failed_dispatch_task_exits_the_session() {
        let _home = TempHome::new();
        let (sessions, _backend) = stuck_manager(EventBus::new());
        let id = create(&sessions, stuck_params()).await;
        let session = sessions.get(&id).unwrap();
        // As a dispatch does: turn 1 is taken off the queue and made current.
        {
            let mut log = session.lock();
            log.next_turn = 3;
            log.current = Some(Current {
                turn: 1,
                delivered: false,
            });
            log.queue.push_back(Queued {
                turn: 2,
                text: "queued".into(),
                hop: 0,
                incoming: Vec::new(),
                origin: Origin::User,
                cleared: false,
            });
            log.settle();
        }
        let failing = tokio::spawn(async { panic!("dispatch exploded") });
        session.supervise_dispatch(failing).await;

        assert_eq!(sessions.list()[0].state, SessionState::Exited);
        let events: Vec<_> = sessions
            .subscribe(&id, 0)
            .unwrap()
            .replay
            .into_iter()
            .map(|(_, e)| e)
            .collect();
        assert_eq!(events.len(), 4, "{events:?}");
        assert!(
            matches!(
                &events[0],
                AgentEvent::BackendError { message } if message.contains("dispatch exploded")
            ),
            "{events:?}"
        );
        assert_eq!(
            events[1..],
            [
                exited_turn(1),
                exited_turn(2),
                AgentEvent::SessionExited { code: None },
            ]
        );
    }

    /// Takes the turn off every `UserMessage`.
    struct StripTurn;
    #[async_trait::async_trait]
    impl Interceptor for StripTurn {
        async fn intercept(
            &self,
            _: &str,
            event: AgentEvent,
            _: &mut AfterRecord,
        ) -> Vec<AgentEvent> {
            match event {
                AgentEvent::UserMessage { text, .. } => {
                    vec![AgentEvent::UserMessage { text, turn: None }]
                }
                other => vec![other],
            }
        }
    }

    #[tokio::test]
    async fn an_interceptor_cannot_take_the_turn_off_a_message() {
        let _home = TempHome::new();
        let mut bus = EventBus::new();
        bus.add(Arc::new(StripTurn));
        let (sessions, backend) = recorder_manager(bus);
        let id = create(&sessions, recorder_params()).await;
        sessions.send(&id, "a".into()).await.unwrap();
        let events = turns(&sessions, &id, 1).await;
        assert_eq!(
            events[0].1,
            AgentEvent::UserMessage {
                text: "a".into(),
                turn: Some(1),
            }
        );
        assert_eq!(turn_of(&events[1].1), Some(1));
        assert_eq!(backend.received(), vec!["a".to_string()]);
    }

    #[tokio::test]
    async fn interrupt_spares_the_queued_message() {
        let _home = TempHome::new();
        let sessions = manager();
        let id = create(&sessions, params(Some("slow"))).await;
        assert_eq!(sessions.send(&id, "hi".into()).await.unwrap(), 2);
        events_until(&sessions, &id, |e| *e == text("slow", true)).await;
        sessions.interrupt(&id).await.unwrap();

        let events = turns(&sessions, &id, 2).await;
        let first_end = position(&events, is_turn_end_of(1));
        let second_start = position(&events, is_user_message_of(2));
        let second_end = position(&events, is_turn_end_of(2));
        assert_eq!(
            events[first_end].1,
            AgentEvent::TurnCompleted {
                is_error: true,
                result: None,
                turn: Some(1),
            }
        );
        assert!(first_end < second_start, "{events:?}");
        assert_eq!(
            events[second_end].1,
            AgentEvent::TurnCompleted {
                is_error: false,
                result: Some("echo: hi".into()),
                turn: Some(2),
            }
        );
        assert!(
            events.iter().any(|(_, e)| *e == text("echo: hi", false)),
            "{events:?}"
        );
        wait_idle(&sessions).await;
    }

    /// Starts sessions only once released, and reports whether the backend
    /// it started was asked to shut down.
    #[derive(Default)]
    struct GatedBackend {
        entered: tokio::sync::Notify,
        release: tokio::sync::Notify,
        shut_down: Arc<tokio::sync::Notify>,
    }

    #[async_trait::async_trait]
    impl crate::backend::Backend for GatedBackend {
        fn name(&self) -> &'static str {
            "gated"
        }

        async fn spawn(&self, _: SessionConfig) -> anyhow::Result<BackendHandle> {
            self.entered.notify_one();
            self.release.notified().await;
            let (commands, mut command_rx) = mpsc::channel(8);
            let (event_tx, events) = mpsc::channel(8);
            let shut_down = self.shut_down.clone();
            tokio::spawn(async move {
                while let Some(command) = command_rx.recv().await {
                    if matches!(command, AgentCommand::Shutdown) {
                        shut_down.notify_one();
                        break;
                    }
                }
                let _ = event_tx
                    .send(AgentEvent::SessionExited { code: Some(0) })
                    .await;
            });
            Ok(BackendHandle { commands, events })
        }
    }

    /// A create still starting its backend when `close_all` begins is refused
    /// and its backend shut down, rather than slipping past the close.
    #[tokio::test]
    async fn a_create_overtaken_by_close_all_is_refused() {
        let _home = TempHome::new();
        let backend = Arc::new(GatedBackend::default());
        let mut registry = BackendRegistry::new();
        registry.register(backend.clone());
        let sessions = Arc::new(SessionManager::new(registry, EventBus::new()));
        let mut p = params(None);
        p.backend = "gated".into();
        let creating = tokio::spawn({
            let sessions = sessions.clone();
            async move { sessions.create(p).await }
        });
        backend.entered.notified().await;
        sessions.close_all().await;
        backend.release.notify_one();

        let refused = creating.await.unwrap().unwrap_err();
        assert!(matches!(refused, SessionError::ShuttingDown), "{refused:?}");
        assert!(sessions.list().is_empty());
        tokio::time::timeout(WAIT, backend.shut_down.notified())
            .await
            .expect("the refused session's backend was never shut down");
        // And from then on, refused at once.
        let again = sessions.create(params(None)).await.unwrap_err();
        assert!(matches!(again, SessionError::ShuttingDown), "{again:?}");
    }

    /// A backend with a long shutdown grace whose process takes `exit_after`
    /// to obey `Shutdown`, or never does.
    struct SlowExit {
        grace: Duration,
        exit_after: Option<Duration>,
    }

    #[async_trait::async_trait]
    impl crate::backend::Backend for SlowExit {
        fn name(&self) -> &'static str {
            "slow-exit"
        }

        fn shutdown_grace(&self) -> Duration {
            self.grace
        }

        async fn spawn(&self, _: SessionConfig) -> anyhow::Result<BackendHandle> {
            let (commands, mut command_rx) = mpsc::channel(8);
            let (event_tx, events) = mpsc::channel(8);
            let exit_after = self.exit_after;
            tokio::spawn(async move {
                while let Some(command) = command_rx.recv().await {
                    if matches!(command, AgentCommand::Shutdown) {
                        match exit_after {
                            Some(delay) => tokio::time::sleep(delay).await,
                            None => continue,
                        }
                        break;
                    }
                }
                let _ = event_tx
                    .send(AgentEvent::SessionExited { code: Some(0) })
                    .await;
            });
            Ok(BackendHandle { commands, events })
        }
    }

    async fn create_slow_exit(
        grace: Duration,
        exit_after: Option<Duration>,
    ) -> (SessionManager, String) {
        let mut registry = BackendRegistry::new();
        registry.register(Arc::new(SlowExit { grace, exit_after }));
        let sessions = SessionManager::new(registry, EventBus::new());
        let mut p = params(None);
        p.backend = "slow-exit".into();
        let id = sessions.create(p).await.unwrap().session_id;
        (sessions, id)
    }

    // On tokio's paused clock: the backend's 5.5 s and the close's 9 s are timers that fire in
    // their order, not a race against the machine's load (and the test takes no real time).
    #[tokio::test(start_paused = true)]
    async fn close_waits_for_a_backend_with_a_long_grace() {
        let _home = TempHome::new();
        let (sessions, id) =
            create_slow_exit(Duration::from_secs(6), Some(Duration::from_millis(5500))).await;
        sessions.close(&id).await.unwrap();
    }

    #[tokio::test(start_paused = true)]
    async fn close_still_gives_up_on_a_backend_that_never_exits() {
        let _home = TempHome::new();
        let (sessions, id) = create_slow_exit(Duration::from_secs(6), None).await;
        let error = sessions.close(&id).await.unwrap_err();
        assert!(
            matches!(&error, SessionError::Backend(text) if text.contains("did not exit within 9 s")),
            "{error:?}"
        );
    }

    /// Polls until the listed ids are `expected`.
    async fn wait_listed(sessions: &SessionManager, expected: &[&str]) {
        let deadline = tokio::time::Instant::now() + WAIT;
        loop {
            let listed: Vec<String> = sessions.list().into_iter().map(|s| s.id).collect();
            if listed == expected {
                return;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "listed {listed:?}, expected {expected:?}"
            );
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }

    #[tokio::test]
    async fn only_the_most_recently_exited_sessions_stay_in_memory() {
        let home = TempHome::new();
        let mut registry = BackendRegistry::new();
        registry.register(Arc::new(FakeBackend));
        let sessions = SessionManager::with_max_exited(registry, EventBus::new(), 2);
        let running = create(&sessions, params(None)).await;
        let mut ids = Vec::new();
        for _ in 0..4 {
            ids.push(create(&sessions, params(None)).await);
        }
        // Exit order, not creation order, decides: 2, 0, 3, 1.
        for i in [2, 0, 3, 1] {
            sessions.close(&ids[i]).await.unwrap();
        }
        // The running session is never evicted; the list stays oldest first.
        wait_listed(&sessions, &[&running, &ids[1], &ids[3]]).await;
        assert_ne!(sessions.list()[0].state, SessionState::Exited);

        for evicted in [&ids[0], &ids[2]] {
            let err = sessions.subscribe(evicted, 0).err().unwrap();
            assert!(matches!(err, SessionError::NotFound(_)), "{err:?}");
            let log = home
                .path()
                .join("sessions")
                .join(format!("{evicted}.jsonl"));
            assert!(log.exists(), "the log of {evicted} was removed");
        }
    }

    /// Sessions that exit on their own (not through `close`) are evicted too.
    #[tokio::test]
    async fn a_crashed_session_is_evicted_by_its_watcher() {
        let _home = TempHome::new();
        let mut registry = BackendRegistry::new();
        registry.register(Arc::new(FakeBackend));
        let sessions = SessionManager::with_max_exited(registry, EventBus::new(), 1);
        let first = create(&sessions, params(Some("crash"))).await;
        events_until(&sessions, &first, is_exit).await;
        let second = create(&sessions, params(Some("crash"))).await;
        wait_listed(&sessions, &[&second]).await;
        assert_eq!(sessions.list()[0].state, SessionState::Exited);
    }

    #[tokio::test]
    async fn info_reports_the_model() {
        let _home = TempHome::new();
        let sessions = manager();
        create(&sessions, params(None)).await;
        assert_eq!(sessions.list()[0].model.as_deref(), Some("fake-1"));
    }

    // ---- Approvals ----

    fn requested(id: &str) -> AgentEvent {
        AgentEvent::ApprovalRequested {
            id: id.into(),
            tool: "shell".into(),
            kind: ToolKind::Shell,
            input: serde_json::json!({"command": "echo hi"}),
        }
    }

    fn resolved(id: &str, approved: bool) -> AgentEvent {
        AgentEvent::ApprovalResolved {
            id: id.into(),
            approved,
        }
    }

    fn is_requested(event: &AgentEvent) -> bool {
        matches!(event, AgentEvent::ApprovalRequested { .. })
    }

    fn resolutions(events: &[(u64, AgentEvent)]) -> Vec<AgentEvent> {
        events
            .iter()
            .filter(|(_, e)| matches!(e, AgentEvent::ApprovalResolved { .. }))
            .map(|(_, e)| e.clone())
            .collect()
    }

    fn assert_not_pending(result: Result<(), SessionError>, id: &str) {
        match result {
            Err(SessionError::ApprovalNotPending(ref a)) if a == id => {}
            other => panic!("expected approval {id} not pending, got {other:?}"),
        }
    }

    async fn wait_pending(sessions: &SessionManager, n: u32) {
        let deadline = tokio::time::Instant::now() + WAIT;
        loop {
            let pending = sessions.list()[0].pending_approvals;
            if pending == n {
                return;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "{pending} approvals pending, expected {n}"
            );
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }

    /// Asks for approval of each comma-separated id in a message, records
    /// every command it gets, and ends the turn in error on `Interrupt`. It
    /// never ends a turn otherwise. The test can emit events of its own.
    #[derive(Default)]
    struct Asker {
        commands: Arc<Mutex<Vec<AgentCommand>>>,
        events: Mutex<Option<mpsc::Sender<AgentEvent>>>,
    }

    impl Asker {
        fn approvals(&self) -> Vec<AgentCommand> {
            self.commands
                .lock()
                .unwrap()
                .iter()
                .filter(|c| {
                    matches!(
                        c,
                        AgentCommand::Approval { .. } | AgentCommand::Answer { .. }
                    )
                })
                .cloned()
                .collect()
        }

        fn events(&self) -> mpsc::Sender<AgentEvent> {
            self.events.lock().unwrap().clone().unwrap()
        }
    }

    #[async_trait::async_trait]
    impl crate::backend::Backend for Asker {
        fn name(&self) -> &'static str {
            "asker"
        }

        async fn spawn(&self, _: SessionConfig) -> anyhow::Result<BackendHandle> {
            let (commands, mut command_rx) = mpsc::channel::<AgentCommand>(64);
            let (event_tx, events) = mpsc::channel(64);
            *self.events.lock().unwrap() = Some(event_tx.clone());
            let received = self.commands.clone();
            tokio::spawn(async move {
                while let Some(command) = command_rx.recv().await {
                    received.lock().unwrap().push(command.clone());
                    let replies = match command {
                        AgentCommand::UserMessage(text) => text.split(',').map(requested).collect(),
                        AgentCommand::Interrupt => vec![AgentEvent::TurnCompleted {
                            is_error: true,
                            result: None,
                            turn: None,
                        }],
                        AgentCommand::Approval { .. }
                        | AgentCommand::Answer { .. }
                        | AgentCommand::SetModel(_)
                        | AgentCommand::SetMode(_) => vec![],
                        AgentCommand::Shutdown => break,
                    };
                    for reply in replies {
                        let _ = event_tx.send(reply).await;
                    }
                }
                let _ = event_tx
                    .send(AgentEvent::SessionExited { code: Some(0) })
                    .await;
            });
            Ok(BackendHandle { commands, events })
        }
    }

    fn asker_manager(bus: EventBus) -> (SessionManager, Arc<Asker>) {
        let backend = Arc::new(Asker::default());
        let mut registry = BackendRegistry::new();
        registry.register(backend.clone());
        (SessionManager::new(registry, bus), backend)
    }

    fn asker_params() -> SessionCreateParams {
        let mut p = params(None);
        p.backend = "asker".into();
        p
    }

    async fn wait_approvals_received(backend: &Asker, n: usize) {
        let deadline = tokio::time::Instant::now() + WAIT;
        while backend.approvals().len() < n {
            assert!(
                tokio::time::Instant::now() < deadline,
                "the backend got {:?}",
                backend.approvals()
            );
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }

    #[tokio::test]
    async fn approving_resolves_the_approval_and_the_backend_goes_on() {
        for (approved, reply) in [(true, "approved"), (false, "denied")] {
            let _home = TempHome::new();
            let sessions = manager();
            let id = create(&sessions, params(Some("approve"))).await;
            events_until(&sessions, &id, is_requested).await;
            assert_eq!(sessions.list()[0].pending_approvals, 1);

            sessions.approve(&id, "a1".into(), approved).await.unwrap();
            assert_eq!(sessions.list()[0].pending_approvals, 0);
            let events = events_until(&sessions, &id, is_turn_end).await;
            let asked = position(&events, |e| *e == requested("a1"));
            let answer = position(&events, |e| *e == resolved("a1", approved));
            let replied = position(&events, |e| *e == text(reply, false));
            let end = position(&events, is_turn_end_of(1));
            assert!(
                asked < answer && answer < replied && replied < end,
                "{events:?}"
            );
            assert_eq!(resolutions(&events).len(), 1, "{events:?}");
        }
    }

    #[tokio::test]
    async fn answers_reach_the_backend() {
        let _home = TempHome::new();
        let (sessions, backend) = asker_manager(EventBus::new());
        let id = create(&sessions, asker_params()).await;
        sessions.send(&id, "x,y".into()).await.unwrap();
        wait_pending(&sessions, 2).await;
        sessions.approve(&id, "x".into(), true).await.unwrap();
        assert_eq!(sessions.list()[0].pending_approvals, 1);
        sessions.approve(&id, "y".into(), false).await.unwrap();
        assert_eq!(sessions.list()[0].pending_approvals, 0);

        wait_approvals_received(&backend, 2).await;
        assert_eq!(
            backend.approvals(),
            vec![
                AgentCommand::Approval {
                    id: "x".into(),
                    approved: true
                },
                AgentCommand::Approval {
                    id: "y".into(),
                    approved: false
                },
            ]
        );
        let events = sessions.subscribe(&id, 0).unwrap().replay;
        assert_eq!(
            resolutions(&events),
            vec![resolved("x", true), resolved("y", false)]
        );
    }

    #[tokio::test]
    async fn answers_to_questions_reach_the_backend_as_an_allow_with_them() {
        let _home = TempHome::new();
        let (sessions, backend) = asker_manager(EventBus::new());
        let id = create(&sessions, asker_params()).await;
        sessions.send(&id, "q".into()).await.unwrap();
        wait_pending(&sessions, 1).await;
        let answers = BTreeMap::from([("Which?".to_owned(), "this one".to_owned())]);
        sessions
            .answer(&id, "q".into(), answers.clone())
            .await
            .unwrap();
        assert_eq!(sessions.list()[0].pending_approvals, 0);
        assert_not_pending(sessions.answer(&id, "q".into(), answers.clone()).await, "q");
        wait_approvals_received(&backend, 1).await;
        assert_eq!(
            backend.approvals(),
            vec![AgentCommand::Answer {
                id: "q".into(),
                answers
            }]
        );
        let events = sessions.subscribe(&id, 0).unwrap().replay;
        assert_eq!(resolutions(&events), vec![resolved("q", true)]);
    }

    #[tokio::test]
    async fn the_fake_question_turn_takes_the_answers() {
        let _home = TempHome::new();
        let sessions = manager();
        let id = create(&sessions, params(Some("question"))).await;
        events_until(&sessions, &id, |e| {
            matches!(e, AgentEvent::ApprovalRequested { tool, .. } if tool == "AskUserQuestion")
        })
        .await;
        let answers = BTreeMap::from([("Which tools?".to_owned(), "plain JS".to_owned())]);
        sessions.answer(&id, "q1".into(), answers).await.unwrap();
        let events = events_until(&sessions, &id, is_turn_end).await;
        assert!(
            events.iter().any(|(_, e)| matches!(e,
                AgentEvent::ToolResult { output, is_error: false, .. }
                    if output.as_str().is_some_and(|o| o.contains(r#""Which tools?"="plain JS""#)))),
            "{events:?}"
        );
    }

    #[tokio::test]
    async fn a_second_answer_is_not_pending() {
        let _home = TempHome::new();
        let (sessions, backend) = asker_manager(EventBus::new());
        let id = create(&sessions, asker_params()).await;
        sessions.send(&id, "x".into()).await.unwrap();
        wait_pending(&sessions, 1).await;
        sessions.approve(&id, "x".into(), true).await.unwrap();
        assert_not_pending(sessions.approve(&id, "x".into(), false).await, "x");

        wait_approvals_received(&backend, 1).await;
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(backend.approvals().len(), 1);
        let events = sessions.subscribe(&id, 0).unwrap().replay;
        assert_eq!(resolutions(&events), vec![resolved("x", true)]);
    }

    #[tokio::test]
    async fn an_unknown_approval_is_not_pending() {
        let _home = TempHome::new();
        let (sessions, backend) = asker_manager(EventBus::new());
        let id = create(&sessions, asker_params()).await;
        assert_not_pending(sessions.approve(&id, "nope".into(), true).await, "nope");
        sessions.send(&id, "x".into()).await.unwrap();
        wait_pending(&sessions, 1).await;
        assert_not_pending(sessions.approve(&id, "nope".into(), true).await, "nope");
        assert_eq!(sessions.list()[0].pending_approvals, 1);
        assert!(backend.approvals().is_empty());
        let err = sessions
            .approve("nope", "x".into(), true)
            .await
            .unwrap_err();
        assert!(matches!(err, SessionError::NotFound(_)), "{err:?}");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn of_concurrent_answers_exactly_one_wins() {
        const ANSWERS: usize = 20;
        let _home = TempHome::new();
        let (sessions, backend) = asker_manager(EventBus::new());
        let sessions = Arc::new(sessions);
        let id = create(&sessions, asker_params()).await;
        sessions.send(&id, "x".into()).await.unwrap();
        wait_pending(&sessions, 1).await;

        let mut answers = JoinSet::new();
        // Released together, so the answers really race.
        let start = Arc::new(tokio::sync::Barrier::new(ANSWERS));
        for i in 0..ANSWERS {
            let sessions = sessions.clone();
            let id = id.clone();
            let start = start.clone();
            let approved = i % 2 == 0;
            answers.spawn(async move {
                start.wait().await;
                (approved, sessions.approve(&id, "x".into(), approved).await)
            });
        }
        let mut winners = Vec::new();
        while let Some(answer) = tokio::time::timeout(Duration::from_secs(10), answers.join_next())
            .await
            .expect("the answers did not all return")
        {
            let (approved, result) = answer.unwrap();
            match result {
                Ok(()) => winners.push(approved),
                Err(error) => assert_not_pending(Err(error), "x"),
            }
        }
        assert_eq!(winners.len(), 1, "{winners:?}");
        let approved = winners[0];

        wait_approvals_received(&backend, 1).await;
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(
            backend.approvals(),
            vec![AgentCommand::Approval {
                id: "x".into(),
                approved
            }]
        );
        let events = sessions.subscribe(&id, 0).unwrap().replay;
        assert_eq!(resolutions(&events), vec![resolved("x", approved)]);
        assert_eq!(sessions.list()[0].pending_approvals, 0);
    }

    #[tokio::test]
    async fn interrupt_cancels_pending_approvals() {
        let _home = TempHome::new();
        let (sessions, backend) = asker_manager(EventBus::new());
        let id = create(&sessions, asker_params()).await;
        sessions.send(&id, "x,y".into()).await.unwrap();
        wait_pending(&sessions, 2).await;
        sessions.interrupt(&id).await.unwrap();
        assert_eq!(sessions.list()[0].pending_approvals, 0);

        let events = turns(&sessions, &id, 1).await;
        let tail: Vec<_> = events[events.len() - 3..]
            .iter()
            .map(|(_, e)| e.clone())
            .collect();
        assert_eq!(
            tail,
            vec![
                resolved("x", false),
                resolved("y", false),
                AgentEvent::TurnCompleted {
                    is_error: true,
                    result: None,
                    turn: Some(1),
                },
            ]
        );
        assert_not_pending(sessions.approve(&id, "x".into(), true).await, "x");
        // Cancelling sends the backend no answer: the interrupt is enough.
        assert!(backend.approvals().is_empty());
    }

    #[tokio::test]
    async fn interrupt_cancels_the_fake_approval() {
        let _home = TempHome::new();
        let sessions = manager();
        let id = create(&sessions, params(Some("approve"))).await;
        events_until(&sessions, &id, is_requested).await;
        sessions.interrupt(&id).await.unwrap();
        let events = events_until(&sessions, &id, is_turn_end).await;
        let n = events.len();
        assert_eq!(events[n - 2].1, resolved("a1", false), "{events:?}");
        assert_not_pending(sessions.approve(&id, "a1".into(), true).await, "a1");
        wait_idle(&sessions).await;
    }

    /// The order on exit: cancelled approvals, then the turns ended in error,
    /// then `SessionExited`.
    #[tokio::test]
    async fn exit_cancels_pending_approvals_before_the_turns_and_session_exited() {
        let _home = TempHome::new();
        let (sessions, _backend) = asker_manager(EventBus::new());
        let id = create(&sessions, asker_params()).await;
        sessions.send(&id, "x,y".into()).await.unwrap();
        // Queued behind turn 1, which waits for its approvals.
        sessions.send(&id, "z".into()).await.unwrap();
        wait_pending(&sessions, 2).await;
        sessions.close(&id).await.unwrap();

        let events = sessions.subscribe(&id, 0).unwrap().replay;
        let tail: Vec<_> = events[events.len() - 5..]
            .iter()
            .map(|(_, e)| e.clone())
            .collect();
        assert_eq!(
            tail,
            vec![
                resolved("x", false),
                resolved("y", false),
                exited_turn(1),
                exited_turn(2),
                AgentEvent::SessionExited { code: Some(0) },
            ]
        );
        assert_eq!(sessions.list()[0].pending_approvals, 0);
        assert_not_pending(sessions.approve(&id, "x".into(), true).await, "x");
    }

    /// The same order when the session ends after a panic.
    #[tokio::test]
    async fn a_failed_session_cancels_pending_approvals_too() {
        let _home = TempHome::new();
        let (sessions, backend) = stuck_manager(EventBus::new());
        let id = create(&sessions, stuck_params()).await;
        sessions.send(&id, "first".into()).await.unwrap();
        backend.events().send(requested("x")).await.unwrap();
        wait_pending(&sessions, 1).await;
        let session = sessions.get(&id).unwrap();
        session.exit_after_failure("broken".into());

        let events = sessions.subscribe(&id, 0).unwrap().replay;
        let tail: Vec<_> = events[events.len() - 4..]
            .iter()
            .map(|(_, e)| e.clone())
            .collect();
        assert_eq!(
            tail,
            vec![
                AgentEvent::BackendError {
                    message: "broken".into()
                },
                resolved("x", false),
                exited_turn(1),
                AgentEvent::SessionExited { code: None },
            ]
        );
    }

    /// Some backends resolve an approval themselves: that clears it, and no
    /// answer is sent back. A resolution of an approval no longer pending
    /// (here, one a client already answered) is not recorded a second time.
    #[tokio::test]
    async fn a_backend_resolution_clears_the_pending_approval() {
        let _home = TempHome::new();
        let (sessions, backend) = asker_manager(EventBus::new());
        let id = create(&sessions, asker_params()).await;
        sessions.send(&id, "x,y".into()).await.unwrap();
        wait_pending(&sessions, 2).await;
        backend.events().send(resolved("x", true)).await.unwrap();
        wait_pending(&sessions, 1).await;
        assert_not_pending(sessions.approve(&id, "x".into(), false).await, "x");

        sessions.approve(&id, "y".into(), false).await.unwrap();
        backend.events().send(resolved("y", true)).await.unwrap();
        backend.events().send(text("marker", false)).await.unwrap();
        let events = events_until(&sessions, &id, |e| *e == text("marker", false)).await;
        assert_eq!(
            resolutions(&events),
            vec![resolved("x", true), resolved("y", false)]
        );
        wait_approvals_received(&backend, 1).await;
        assert_eq!(
            backend.approvals(),
            vec![AgentCommand::Approval {
                id: "y".into(),
                approved: false
            }]
        );
    }

    /// Drops every `ApprovalRequested`.
    struct DropRequests;
    #[async_trait::async_trait]
    impl Interceptor for DropRequests {
        async fn intercept(
            &self,
            _: &str,
            event: AgentEvent,
            _: &mut AfterRecord,
        ) -> Vec<AgentEvent> {
            if is_requested(&event) {
                vec![]
            } else {
                vec![event]
            }
        }
    }

    /// What is pending is what was recorded: a request the bus dropped is not.
    #[tokio::test]
    async fn a_dropped_request_is_not_pending() {
        let _home = TempHome::new();
        let mut bus = EventBus::new();
        bus.add(Arc::new(DropRequests));
        let (sessions, backend) = asker_manager(bus);
        let id = create(&sessions, asker_params()).await;
        sessions.send(&id, "x".into()).await.unwrap();
        backend.events().send(text("marker", false)).await.unwrap();
        events_until(&sessions, &id, |e| *e == text("marker", false)).await;
        assert_eq!(sessions.list()[0].pending_approvals, 0);
        assert_not_pending(sessions.approve(&id, "x".into(), true).await, "x");
    }

    /// An answer waiting for room in the backend's command channel when the
    /// session exits loses to the exit: the approval is resolved once, as
    /// cancelled, and the answer is told it is no longer pending.
    #[tokio::test]
    async fn an_answer_overtaken_by_the_exit_is_not_recorded_twice() {
        let _home = TempHome::new();
        let (sessions, backend) = stuck_manager(EventBus::new());
        let sessions = Arc::new(sessions);
        let id = create(&sessions, stuck_params()).await;
        // Fills the only slot.
        sessions.send(&id, "first".into()).await.unwrap();
        backend.events().send(requested("x")).await.unwrap();
        wait_pending(&sessions, 1).await;
        let answer = tokio::spawn({
            let sessions = sessions.clone();
            let id = id.clone();
            async move { sessions.approve(&id, "x".into(), true).await }
        });
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(!answer.is_finished(), "the channel should have been full");
        backend
            .events()
            .send(AgentEvent::SessionExited { code: Some(0) })
            .await
            .unwrap();

        let result = tokio::time::timeout(WAIT, answer)
            .await
            .expect("the answer waited on after the exit")
            .unwrap();
        assert_not_pending(result, "x");
        let events = sessions.subscribe(&id, 0).unwrap().replay;
        assert_eq!(resolutions(&events), vec![resolved("x", false)]);
    }

    // ---- Conformance ----

    fn tool_call(id: &str) -> AgentEvent {
        AgentEvent::ToolCall {
            id: id.into(),
            name: "read".into(),
            kind: ToolKind::Read,
            input: serde_json::json!({}),
        }
    }

    fn tool_result(id: &str) -> AgentEvent {
        AgentEvent::ToolResult {
            id: id.into(),
            output: serde_json::json!("ok"),
            is_error: false,
        }
    }

    fn dropped(message: &str) -> AgentEvent {
        AgentEvent::BackendError {
            message: format!("backend event dropped: {message}"),
        }
    }

    /// Sends `events` from the stuck backend, then a marker, and returns what
    /// the session recorded up to the marker.
    async fn recorded_from_backend(events: Vec<AgentEvent>) -> (SessionManager, Vec<AgentEvent>) {
        let (sessions, backend) = stuck_manager(EventBus::new());
        let id = create(&sessions, stuck_params()).await;
        for event in events {
            backend.events().send(event).await.unwrap();
        }
        backend.events().send(text("marker", false)).await.unwrap();
        let events = events_until(&sessions, &id, |e| *e == text("marker", false)).await;
        (sessions, events.into_iter().map(|(_, e)| e).collect())
    }

    #[tokio::test]
    async fn a_tool_result_without_its_call_becomes_a_backend_error() {
        let _home = TempHome::new();
        let (sessions, recorded) = recorded_from_backend(vec![
            tool_result("ghost"),
            tool_call("t1"),
            tool_result("t1"),
        ])
        .await;
        assert_eq!(
            recorded,
            vec![
                dropped("tool result for unknown tool call ghost"),
                tool_call("t1"),
                tool_result("t1"),
                text("marker", false),
            ]
        );
        // The session goes on.
        assert_ne!(sessions.list()[0].state, SessionState::Exited);
    }

    #[tokio::test]
    async fn a_resolution_the_backend_never_asked_for_becomes_a_backend_error() {
        let _home = TempHome::new();
        let (sessions, recorded) = recorded_from_backend(vec![
            resolved("nope", true),
            requested("x"),
            resolved("x", true),
            resolved("x", true),
        ])
        .await;
        let not_open = |id: &str| {
            dropped(&format!(
                "approval {id} was resolved, but it is not an open request"
            ))
        };
        assert_eq!(
            recorded,
            vec![
                not_open("nope"),
                requested("x"),
                resolved("x", true),
                not_open("x"),
                text("marker", false),
            ]
        );
        assert_eq!(sessions.list()[0].pending_approvals, 0);
    }

    /// The session cancels pending approvals on an interrupt, but the stage
    /// sees the backend's stream only: the backend's own resolution of the
    /// same id (the Claude CLI's late cancel) passes, and the log drops it. A
    /// second one is the violation.
    #[tokio::test]
    async fn a_resolution_after_an_interrupt_passes_once() {
        let _home = TempHome::new();
        let (sessions, backend) = asker_manager(EventBus::new());
        let id = create(&sessions, asker_params()).await;
        sessions.send(&id, "x".into()).await.unwrap();
        wait_pending(&sessions, 1).await;
        sessions.interrupt(&id).await.unwrap();
        assert_eq!(sessions.list()[0].pending_approvals, 0);

        backend.events().send(resolved("x", false)).await.unwrap();
        backend.events().send(resolved("x", false)).await.unwrap();
        backend.events().send(text("marker", false)).await.unwrap();
        let events = events_until(&sessions, &id, |e| *e == text("marker", false)).await;
        let errors: Vec<_> = events
            .iter()
            .filter(|(_, e)| matches!(e, AgentEvent::BackendError { .. }))
            .map(|(_, e)| e.clone())
            .collect();
        assert_eq!(
            errors,
            vec![dropped(
                "approval x was resolved, but it is not an open request"
            )]
        );
        // Only the session's own cancellation is recorded.
        assert_eq!(resolutions(&events), vec![resolved("x", false)]);
    }

    /// Sleeps `delay` on every `AssistantText` of session `only` (of every
    /// session while `only` is `None`).
    struct Sleepy {
        delay: Duration,
        only: Mutex<Option<String>>,
    }

    impl Sleepy {
        fn new(delay: Duration) -> Self {
            Self {
                delay,
                only: Mutex::new(None),
            }
        }
    }

    #[async_trait::async_trait]
    impl Interceptor for Sleepy {
        async fn intercept(
            &self,
            session_id: &str,
            event: AgentEvent,
            _: &mut AfterRecord,
        ) -> Vec<AgentEvent> {
            let applies = self
                .only
                .lock()
                .unwrap()
                .as_deref()
                .is_none_or(|id| id == session_id);
            if applies && matches!(event, AgentEvent::AssistantText { .. }) {
                tokio::time::sleep(self.delay).await;
            }
            vec![event]
        }
    }

    /// Never returns for the fake's partial echo of `hang`.
    struct Hang;

    #[async_trait::async_trait]
    impl Interceptor for Hang {
        async fn intercept(
            &self,
            _: &str,
            event: AgentEvent,
            _: &mut AfterRecord,
        ) -> Vec<AgentEvent> {
            if event == text("hang", true) {
                std::future::pending::<()>().await;
            }
            vec![event]
        }
    }

    /// Yields, then panics on the fake's partial echo of `boom`.
    struct YieldThenPanic;

    #[async_trait::async_trait]
    impl Interceptor for YieldThenPanic {
        async fn intercept(
            &self,
            _: &str,
            event: AgentEvent,
            _: &mut AfterRecord,
        ) -> Vec<AgentEvent> {
            tokio::task::yield_now().await;
            if event == text("boom", true) {
                panic!("interceptor exploded after an await");
            }
            vec![event]
        }
    }

    /// Records every event it is handed.
    #[derive(Default)]
    struct Seen(Mutex<Vec<AgentEvent>>);

    #[async_trait::async_trait]
    impl Interceptor for Seen {
        async fn intercept(
            &self,
            _: &str,
            event: AgentEvent,
            _: &mut AfterRecord,
        ) -> Vec<AgentEvent> {
            self.0.lock().unwrap().push(event.clone());
            vec![event]
        }
    }

    fn final_texts(events: &[(u64, AgentEvent)]) -> Vec<String> {
        events
            .iter()
            .filter_map(|(_, e)| match e {
                AgentEvent::AssistantText { text, .. } => Some(text.clone()),
                _ => None,
            })
            .collect()
    }

    #[tokio::test]
    async fn a_slow_interceptor_keeps_the_order_and_never_holds_the_lock() {
        let _home = TempHome::new();
        let mut bus = EventBus::new();
        bus.add(Arc::new(Sleepy::new(Duration::from_millis(50))));
        let sessions = manager_with(bus);
        let id = create(&sessions, params(None)).await;
        sessions.send(&id, "hi".into()).await.unwrap();
        // The first text is in the bus now; the list and the log answer at once.
        tokio::time::sleep(Duration::from_millis(20)).await;
        let started = std::time::Instant::now();
        let _ = sessions.list();
        let _ = sessions.subscribe(&id, 0).unwrap();
        assert!(
            started.elapsed() < Duration::from_millis(10),
            "{:?}",
            started.elapsed()
        );
        let events = events_until(&sessions, &id, is_turn_end).await;
        assert_eq!(final_texts(&events), ["echo: ", "hi", "echo: hi"]);
        assert_eq!(seqs(&events), (1..=events.len() as u64).collect::<Vec<_>>());
    }

    #[tokio::test]
    async fn a_bus_that_never_answers_is_skipped_after_the_backstop() {
        let _home = TempHome::new();
        let mut bus = EventBus::new();
        bus.add(Arc::new(Hang));
        let sessions = manager_with(bus).with_backstop(Duration::from_millis(100));
        let id = create(&sessions, params(None)).await;
        sessions.send(&id, "hang".into()).await.unwrap();
        let events = events_until(&sessions, &id, is_turn_end).await;
        // The held event went on unchanged, and so did the rest of the turn.
        assert_eq!(final_texts(&events), ["echo: ", "hang", "echo: hang"]);
        // Still usable.
        sessions.send(&id, "again".into()).await.unwrap();
        let events = turns(&sessions, &id, 2).await;
        assert_eq!(
            final_texts(&events).last().map(String::as_str),
            Some("echo: again")
        );
    }

    #[tokio::test]
    async fn a_panic_after_an_await_exits_the_session_once() {
        let _home = TempHome::new();
        let mut bus = EventBus::new();
        bus.add(Arc::new(YieldThenPanic));
        let sessions = manager_with(bus);
        let id = create(&sessions, params(None)).await;
        sessions.send(&id, "boom".into()).await.unwrap();
        let events = events_until(&sessions, &id, is_exit).await;
        let n = events.len();
        assert_eq!(
            events.iter().filter(|(_, e)| is_exit(e)).count(),
            1,
            "{events:?}"
        );
        assert!(
            matches!(&events[n - 3].1, AgentEvent::BackendError { message } if message.contains("session pump panicked")),
            "{events:?}"
        );
        assert_eq!(events[n - 2].1, exited_turn(1));
        assert_eq!(events[n - 1].1, AgentEvent::SessionExited { code: None });
    }

    #[tokio::test]
    async fn one_slow_session_does_not_hold_up_another() {
        let _home = TempHome::new();
        let sleepy = Arc::new(Sleepy::new(Duration::from_millis(200)));
        let mut bus = EventBus::new();
        bus.add(sleepy.clone());
        let sessions = manager_with(bus);
        let slow = create(&sessions, params(None)).await;
        *sleepy.only.lock().unwrap() = Some(slow.clone());
        let quick = create(&sessions, params(None)).await;
        sessions.send(&slow, "x".into()).await.unwrap();
        sessions.send(&quick, "y".into()).await.unwrap();
        events_until(&sessions, &quick, is_turn_end).await;
        // Three texts at 200 ms each: the slow turn is still going.
        let state = |id: &str| {
            sessions
                .list()
                .into_iter()
                .find(|s| s.id == id)
                .unwrap()
                .state
        };
        assert_eq!(state(&slow), SessionState::Running);
        events_until(&sessions, &slow, is_turn_end).await;
    }

    /// The async bus did not move the conform stage: a broken event never
    /// reaches an interceptor, the `BackendError` that replaces it does.
    #[tokio::test]
    async fn conform_still_runs_before_the_async_bus() {
        let _home = TempHome::new();
        let seen = Arc::new(Seen::default());
        let mut bus = EventBus::new();
        bus.add(seen.clone());
        let (sessions, backend) = stuck_manager(bus);
        let id = create(&sessions, stuck_params()).await;
        backend.events().send(tool_result("ghost")).await.unwrap();
        backend.events().send(text("marker", false)).await.unwrap();
        events_until(&sessions, &id, |e| *e == text("marker", false)).await;
        let seen = seen.0.lock().unwrap().clone();
        assert_eq!(
            seen,
            vec![
                dropped("tool result for unknown tool call ghost"),
                text("marker", false)
            ]
        );
    }

    /// Flips the verdict of every approval_resolved it sees.
    struct Flip;

    #[async_trait::async_trait]
    impl Interceptor for Flip {
        async fn intercept(
            &self,
            _: &str,
            event: AgentEvent,
            _: &mut AfterRecord,
        ) -> Vec<AgentEvent> {
            match event {
                AgentEvent::ApprovalResolved { id, approved } => {
                    vec![AgentEvent::ApprovalResolved {
                        id,
                        approved: !approved,
                    }]
                }
                other => vec![other],
            }
        }
    }

    /// How long `Hold` keeps an approval_resolved.
    const HOLD: Duration = Duration::from_millis(200);

    /// Holds every approval_resolved for `HOLD`.
    struct Hold;

    #[async_trait::async_trait]
    impl Interceptor for Hold {
        async fn intercept(
            &self,
            _: &str,
            event: AgentEvent,
            _: &mut AfterRecord,
        ) -> Vec<AgentEvent> {
            if matches!(event, AgentEvent::ApprovalResolved { .. }) {
                tokio::time::sleep(HOLD).await;
            }
            vec![event]
        }
    }

    /// Returns no events for an approval_resolved.
    struct Swallow;

    #[async_trait::async_trait]
    impl Interceptor for Swallow {
        async fn intercept(
            &self,
            _: &str,
            event: AgentEvent,
            _: &mut AfterRecord,
        ) -> Vec<AgentEvent> {
            match event {
                AgentEvent::ApprovalResolved { .. } => vec![],
                other => vec![other],
            }
        }
    }

    /// Asks, on every approval_requested, for it to be approved once recorded.
    struct AutoApprove;

    #[async_trait::async_trait]
    impl Interceptor for AutoApprove {
        async fn intercept(
            &self,
            _: &str,
            event: AgentEvent,
            after: &mut AfterRecord,
        ) -> Vec<AgentEvent> {
            if let AgentEvent::ApprovalRequested { id, .. } = &event {
                after.approvals.push((id.clone(), true));
            }
            vec![event]
        }
    }

    /// Panics on any notice it is handed.
    struct PanicOnNotice;

    #[async_trait::async_trait]
    impl Interceptor for PanicOnNotice {
        async fn intercept(
            &self,
            _: &str,
            event: AgentEvent,
            _: &mut AfterRecord,
        ) -> Vec<AgentEvent> {
            if matches!(event, AgentEvent::Notice { .. }) {
                panic!("a notice reached the bus");
            }
            vec![event]
        }
    }

    fn approval(id: &str, approved: bool) -> AgentCommand {
        AgentCommand::Approval {
            id: id.into(),
            approved,
        }
    }

    /// An asker session with `interceptor` on the bus, asking for `a1`.
    async fn asking(
        interceptor: Arc<dyn Interceptor>,
    ) -> (Arc<SessionManager>, Arc<Asker>, String) {
        let mut bus = EventBus::new();
        bus.add(interceptor);
        let (sessions, backend) = asker_manager(bus);
        let sessions = Arc::new(sessions);
        let id = create(&sessions, asker_params()).await;
        sessions.send(&id, "a1".into()).await.unwrap();
        wait_pending(&sessions, 1).await;
        (sessions, backend, id)
    }

    #[tokio::test]
    async fn an_interceptor_can_turn_an_allow_into_a_deny() {
        let _home = TempHome::new();
        let (sessions, backend, id) = asking(Arc::new(Flip)).await;
        sessions.approve(&id, "a1".into(), true).await.unwrap();
        wait_approvals_received(&backend, 1).await;
        assert_eq!(backend.approvals(), vec![approval("a1", false)]);
        let events = sessions.subscribe(&id, 0).unwrap().replay;
        assert_eq!(resolutions(&events), vec![resolved("a1", false)]);
    }

    /// A user's deny stands: an interceptor that flips it to an allow is
    /// ignored, in the log and in what the backend gets.
    #[tokio::test]
    async fn an_interceptor_cannot_turn_a_deny_into_an_allow() {
        let _home = TempHome::new();
        let (sessions, backend, id) = asking(Arc::new(Flip)).await;
        sessions.approve(&id, "a1".into(), false).await.unwrap();
        wait_approvals_received(&backend, 1).await;
        assert_eq!(backend.approvals(), vec![approval("a1", false)]);
        let events = sessions.subscribe(&id, 0).unwrap().replay;
        assert_eq!(resolutions(&events), vec![resolved("a1", false)]);
    }

    /// A backend's own resolution (a cancellation, say) is what the backend
    /// did: an interceptor cannot change its verdict in the log.
    #[tokio::test]
    async fn an_interceptor_cannot_change_a_backend_resolution() {
        let _home = TempHome::new();
        let mut bus = EventBus::new();
        bus.add(Arc::new(Flip));
        let (sessions, backend) = stuck_manager(bus);
        let id = create(&sessions, stuck_params()).await;
        sessions.send(&id, "first".into()).await.unwrap();
        backend.events().send(requested("x")).await.unwrap();
        wait_pending(&sessions, 1).await;
        backend.events().send(resolved("x", false)).await.unwrap();
        backend.events().send(text("marker", false)).await.unwrap();
        events_until(&sessions, &id, |e| *e == text("marker", false)).await;
        let events = sessions.subscribe(&id, 0).unwrap().replay;
        assert_eq!(resolutions(&events), vec![resolved("x", false)]);
    }

    #[tokio::test]
    async fn an_answer_cannot_be_dropped() {
        let _home = TempHome::new();
        let (sessions, backend, id) = asking(Arc::new(Swallow)).await;
        sessions.approve(&id, "a1".into(), true).await.unwrap();
        wait_approvals_received(&backend, 1).await;
        assert_eq!(backend.approvals(), vec![approval("a1", true)]);
        let events = sessions.subscribe(&id, 0).unwrap().replay;
        assert_eq!(resolutions(&events), vec![resolved("a1", true)]);
        assert_eq!(sessions.list()[0].pending_approvals, 0);
    }

    #[tokio::test]
    async fn a_claimed_approval_refuses_other_answers_but_still_counts() {
        let _home = TempHome::new();
        let (sessions, backend, id) = asking(Arc::new(Hold)).await;
        let first = {
            let (sessions, id) = (sessions.clone(), id.clone());
            tokio::spawn(async move { sessions.approve(&id, "a1".into(), true).await })
        };
        tokio::time::sleep(Duration::from_millis(50)).await;
        // The first answer is in the bus: it holds the claim.
        assert_not_pending(sessions.approve(&id, "a1".into(), false).await, "a1");
        assert_eq!(sessions.list()[0].pending_approvals, 1);
        first.await.unwrap().unwrap();
        wait_approvals_received(&backend, 1).await;
        assert_eq!(backend.approvals(), vec![approval("a1", true)]);
        assert_eq!(sessions.list()[0].pending_approvals, 0);
    }

    #[tokio::test]
    async fn an_interrupt_beats_an_answer_still_in_the_bus() {
        let _home = TempHome::new();
        let (sessions, backend, id) = asking(Arc::new(Hold)).await;
        let first = {
            let (sessions, id) = (sessions.clone(), id.clone());
            tokio::spawn(async move { sessions.approve(&id, "a1".into(), true).await })
        };
        tokio::time::sleep(Duration::from_millis(50)).await;
        sessions.interrupt(&id).await.unwrap();
        assert_not_pending(first.await.unwrap(), "a1");
        // The Asker ends the turn on the interrupt.
        let events = turns(&sessions, &id, 1).await;
        assert_eq!(resolutions(&events), vec![resolved("a1", false)]);
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(backend.approvals().is_empty(), "{:?}", backend.approvals());
    }

    #[tokio::test]
    async fn an_abandoned_answer_releases_its_claim() {
        let _home = TempHome::new();
        let (sessions, backend, id) = asking(Arc::new(Hold)).await;
        let abandoned = tokio::time::timeout(
            Duration::from_millis(50),
            sessions.approve(&id, "a1".into(), true),
        )
        .await;
        assert!(abandoned.is_err(), "the answer should still be in the bus");
        // Dropping it released the claim: this answer is taken (after its own hold).
        sessions.approve(&id, "a1".into(), false).await.unwrap();
        wait_approvals_received(&backend, 1).await;
        assert_eq!(backend.approvals(), vec![approval("a1", false)]);
    }

    #[tokio::test]
    async fn a_hook_can_approve_the_request_it_sees() {
        let _home = TempHome::new();
        // Not `asking`: the hook answers at once, so nothing stays pending.
        let mut bus = EventBus::new();
        bus.add(Arc::new(AutoApprove));
        let (sessions, backend) = asker_manager(bus);
        let id = create(&sessions, asker_params()).await;
        sessions.send(&id, "a1".into()).await.unwrap();
        wait_approvals_received(&backend, 1).await;
        assert_eq!(backend.approvals(), vec![approval("a1", true)]);
        let events = sessions.subscribe(&id, 0).unwrap().replay;
        let asked = position(&events, is_requested);
        let answered = position(&events, |e| *e == resolved("a1", true));
        assert!(asked < answered, "{events:?}");
        assert_eq!(sessions.list()[0].pending_approvals, 0);
    }

    #[tokio::test]
    async fn a_notice_is_recorded_without_the_bus() {
        let _home = TempHome::new();
        let mut bus = EventBus::new();
        bus.add(Arc::new(PanicOnNotice));
        let sessions = manager_with(bus);
        let id = create(&sessions, params(None)).await;
        sessions
            .notice(&id, NoticeLevel::Warn, "careful".into())
            .unwrap();
        let notice = AgentEvent::Notice {
            level: NoticeLevel::Warn,
            text: "careful".into(),
        };
        let events = sessions.subscribe(&id, 0).unwrap().replay;
        assert!(events.iter().any(|(_, e)| *e == notice), "{events:?}");
        assert_ne!(sessions.list()[0].state, SessionState::Exited);
        assert!(matches!(
            sessions.notice("nope", NoticeLevel::Info, "x".into()),
            Err(SessionError::NotFound(_))
        ));
    }

    #[tokio::test]
    async fn a_notice_to_an_exited_session_fails() {
        let _home = TempHome::new();
        let sessions = manager();
        let id = create(&sessions, params(None)).await;
        sessions.close(&id).await.unwrap();
        assert!(matches!(
            sessions.notice(&id, NoticeLevel::Info, "late".into()),
            Err(SessionError::Exited(_))
        ));
    }

    // ---- the plugin tool gate --------------------------------------------

    /// The asker, described as a backend whose agent's plugin tool calls H7
    /// gates (as Codex is).
    struct Gating(Arc<Asker>);

    #[async_trait::async_trait]
    impl crate::backend::Backend for Gating {
        fn name(&self) -> &'static str {
            "gating"
        }

        fn describe(&self) -> crate::backend::BackendInfo {
            crate::backend::BackendInfo {
                name: "gating",
                tool_injection: true,
                gate_tools: true,
                models: &[],
                modes: &[],
                asking_modes: &[],
                resumable: false,
            }
        }

        async fn spawn(&self, config: SessionConfig) -> anyhow::Result<BackendHandle> {
            self.0.spawn(config).await
        }
    }

    /// A session of a gating backend, with `interceptors` on the bus and
    /// gated calls waiting at most `timeout`.
    async fn gating_with(
        interceptors: Vec<Arc<dyn Interceptor>>,
        timeout: Duration,
    ) -> (Arc<SessionManager>, Arc<Asker>, String) {
        let mut bus = EventBus::new();
        for interceptor in interceptors {
            bus.add(interceptor);
        }
        let backend = Arc::new(Asker::default());
        let mut registry = BackendRegistry::new();
        registry.register(Arc::new(Gating(backend.clone())));
        let sessions =
            Arc::new(SessionManager::new(registry, bus).with_tool_approval_timeout(timeout));
        let mut p = params(None);
        p.backend = "gating".into();
        let id = create(&sessions, p).await;
        (sessions, backend, id)
    }

    async fn gating() -> (Arc<SessionManager>, Arc<Asker>, String) {
        gating_with(Vec::new(), WAIT).await
    }

    /// Starts a gated call of `echo` in a task of its own.
    fn call(sessions: &Arc<SessionManager>, id: &str) -> JoinHandle<Result<bool, SessionError>> {
        let (sessions, id) = (sessions.clone(), id.to_owned());
        tokio::spawn(async move {
            sessions
                .authorize_tool(&id, "echo", serde_json::json!({"text": "hi"}))
                .await
        })
    }

    fn gate_requested(n: u64) -> AgentEvent {
        AgentEvent::ApprovalRequested {
            id: format!("h7-tool-{n}"),
            tool: "h7.echo".into(),
            kind: ToolKind::Plugin,
            input: serde_json::json!({"text": "hi"}),
        }
    }

    async fn answer(call: JoinHandle<Result<bool, SessionError>>) -> bool {
        tokio::time::timeout(WAIT, call)
            .await
            .expect("the gated call did not finish")
            .unwrap()
            .unwrap()
    }

    fn approvals_of(events: &[(u64, AgentEvent)]) -> Vec<AgentEvent> {
        events
            .iter()
            .filter(|(_, e)| {
                matches!(
                    e,
                    AgentEvent::ApprovalRequested { .. } | AgentEvent::ApprovalResolved { .. }
                )
            })
            .map(|(_, e)| e.clone())
            .collect()
    }

    #[tokio::test]
    async fn a_gated_call_runs_only_once_approved_and_the_backend_is_not_told() {
        for approved in [true, false] {
            let _home = TempHome::new();
            let (sessions, backend, id) = gating().await;
            let pending = call(&sessions, &id);
            wait_pending(&sessions, 1).await;
            assert!(!pending.is_finished(), "the call did not wait");
            sessions
                .approve(&id, "h7-tool-1".into(), approved)
                .await
                .unwrap();
            assert_eq!(answer(pending).await, approved);
            let events = sessions.subscribe(&id, 0).unwrap().replay;
            assert_eq!(
                approvals_of(&events),
                vec![gate_requested(1), resolved("h7-tool-1", approved)]
            );
            // A second answer loses, as for any approval.
            assert_not_pending(
                sessions.approve(&id, "h7-tool-1".into(), true).await,
                "h7-tool-1",
            );
            assert!(backend.approvals().is_empty(), "{:?}", backend.approvals());
        }
    }

    #[tokio::test]
    async fn each_gated_call_gets_its_own_approval() {
        let _home = TempHome::new();
        let (sessions, _backend, id) = gating().await;
        let first = call(&sessions, &id);
        wait_pending(&sessions, 1).await;
        let second = call(&sessions, &id);
        wait_pending(&sessions, 2).await;
        sessions
            .approve(&id, "h7-tool-2".into(), true)
            .await
            .unwrap();
        assert!(answer(second).await);
        assert!(!first.is_finished());
        sessions
            .approve(&id, "h7-tool-1".into(), false)
            .await
            .unwrap();
        assert!(!answer(first).await);
    }

    #[tokio::test]
    async fn an_interrupt_denies_a_pending_gated_call() {
        let _home = TempHome::new();
        let (sessions, _backend, id) = gating().await;
        let pending = call(&sessions, &id);
        wait_pending(&sessions, 1).await;
        sessions.interrupt(&id).await.unwrap();
        assert!(!answer(pending).await);
        let events = sessions.subscribe(&id, 0).unwrap().replay;
        assert_eq!(
            approvals_of(&events),
            vec![gate_requested(1), resolved("h7-tool-1", false)]
        );
    }

    #[tokio::test]
    async fn an_exit_denies_a_pending_gated_call() {
        let _home = TempHome::new();
        let (sessions, _backend, id) = gating().await;
        let pending = call(&sessions, &id);
        wait_pending(&sessions, 1).await;
        sessions.close(&id).await.unwrap();
        assert!(!answer(pending).await);
        // An exited session runs nothing more.
        assert!(!answer(call(&sessions, &id)).await);
    }

    #[tokio::test]
    async fn a_hook_may_approve_a_gated_call() {
        let _home = TempHome::new();
        let (sessions, backend, id) = gating_with(vec![Arc::new(AutoApprove)], WAIT).await;
        assert!(answer(call(&sessions, &id)).await);
        let events = sessions.subscribe(&id, 0).unwrap().replay;
        assert_eq!(
            approvals_of(&events),
            vec![gate_requested(1), resolved("h7-tool-1", true)]
        );
        assert!(backend.approvals().is_empty());
    }

    #[tokio::test]
    async fn a_hook_may_turn_the_approval_of_a_gated_call_into_a_deny() {
        let _home = TempHome::new();
        let (sessions, _backend, id) = gating_with(vec![Arc::new(Flip)], WAIT).await;
        let pending = call(&sessions, &id);
        wait_pending(&sessions, 1).await;
        sessions
            .approve(&id, "h7-tool-1".into(), true)
            .await
            .unwrap();
        assert!(!answer(pending).await);
    }

    /// Drops every approval_requested.
    struct DropApprovalRequests;

    #[async_trait::async_trait]
    impl Interceptor for DropApprovalRequests {
        async fn intercept(
            &self,
            _: &str,
            event: AgentEvent,
            _: &mut AfterRecord,
        ) -> Vec<AgentEvent> {
            match event {
                AgentEvent::ApprovalRequested { .. } => vec![],
                other => vec![other],
            }
        }
    }

    #[tokio::test]
    async fn a_gated_call_whose_request_the_bus_drops_is_denied() {
        let _home = TempHome::new();
        let (sessions, _backend, id) =
            gating_with(vec![Arc::new(DropApprovalRequests)], WAIT).await;
        assert!(!answer(call(&sessions, &id)).await);
        assert_eq!(sessions.list()[0].pending_approvals, 0);
    }

    #[tokio::test]
    async fn an_unanswered_gated_call_is_denied_after_the_timeout_with_a_notice() {
        let _home = TempHome::new();
        let (sessions, _backend, id) = gating_with(Vec::new(), Duration::from_millis(200)).await;
        let started = tokio::time::Instant::now();
        assert!(!answer(call(&sessions, &id)).await);
        assert!(started.elapsed() >= Duration::from_millis(200));
        let events = sessions.subscribe(&id, 0).unwrap().replay;
        assert_eq!(
            approvals_of(&events),
            vec![gate_requested(1), resolved("h7-tool-1", false)]
        );
        assert!(
            events.iter().any(|(_, e)| matches!(e,
                AgentEvent::Notice { level: NoticeLevel::Warn, text }
                    if text.contains("h7-tool-1") && text.contains("did not run"))),
            "{events:?}"
        );
        assert_eq!(sessions.list()[0].pending_approvals, 0);
    }

    #[tokio::test]
    async fn a_gated_call_given_up_by_its_caller_is_resolved_as_denied() {
        let _home = TempHome::new();
        let (sessions, _backend, id) = gating().await;
        let pending = call(&sessions, &id);
        wait_pending(&sessions, 1).await;
        pending.abort();
        let _ = pending.await;
        wait_pending(&sessions, 0).await;
        let events = sessions.subscribe(&id, 0).unwrap().replay;
        assert_eq!(resolutions(&events), vec![resolved("h7-tool-1", false)]);
    }

    #[tokio::test]
    async fn a_backend_that_does_not_gate_runs_tool_calls_without_asking() {
        let _home = TempHome::new();
        let sessions = Arc::new(manager());
        let id = create(&sessions, params(None)).await;
        assert!(answer(call(&sessions, &id)).await);
        let events = sessions.subscribe(&id, 0).unwrap().replay;
        assert!(approvals_of(&events).is_empty(), "{events:?}");
        assert!(matches!(
            sessions
                .authorize_tool("nope", "echo", serde_json::json!({}))
                .await,
            Err(SessionError::NotFound(_))
        ));
    }

    #[tokio::test]
    async fn a_custom_event_is_recorded_and_returns_its_seq() {
        let _home = TempHome::new();
        let sessions = manager();
        let id = create(&sessions, params(None)).await;
        let seq = sessions
            .emit_custom(&id, "p", "result", json!({ "n": 1 }))
            .await
            .unwrap();
        let replay = sessions.subscribe(&id, 0).unwrap().replay;
        let (last, event) = replay.last().unwrap();
        assert_eq!(*last, seq);
        // No plugin host: no formatter, no view.
        assert_eq!(
            *event,
            AgentEvent::Custom {
                plugin: "p".into(),
                name: "result".into(),
                data: json!({ "n": 1 }),
                view: None
            }
        );
        assert!(matches!(
            sessions
                .emit_custom("nope", "p", "result", json!(null))
                .await,
            Err(SessionError::NotFound(_))
        ));
    }

    #[tokio::test]
    async fn a_custom_event_for_an_exited_session_fails() {
        let _home = TempHome::new();
        let sessions = manager();
        let id = create(&sessions, params(None)).await;
        sessions.close(&id).await.unwrap();
        assert!(matches!(
            sessions.emit_custom(&id, "p", "result", json!(null)).await,
            Err(SessionError::Exited(_))
        ));
    }

    fn backend_text(events: &[(u64, AgentEvent)]) -> Vec<String> {
        // The fake echoes the text it was sent: "echo: <text>".
        events
            .iter()
            .filter_map(|(_, e)| match e {
                AgentEvent::AssistantText {
                    text,
                    partial: false,
                } => text.strip_prefix("echo: ").map(str::to_string),
                _ => None,
            })
            .collect()
    }

    #[tokio::test]
    async fn attached_context_is_prepended_to_the_next_message_once() {
        let _home = TempHome::new();
        let sessions = manager();
        let id = create(&sessions, params(None)).await;
        sessions.attach(&id, "memory", "fact one".into()).unwrap();
        sessions.attach(&id, "h7", "fact two".into()).unwrap();
        let mut sub = sessions.subscribe(&id, 0).unwrap();
        sessions.send(&id, "hi".into()).await.unwrap();
        let events = follow(&mut sub, is_turn_end).await;
        let at = events
            .iter()
            .position(|(_, e)| matches!(e, AgentEvent::UserMessage { .. }))
            .unwrap();
        assert_eq!(
            events[at - 2].1,
            AgentEvent::Context {
                text: "fact one".into(),
                from: "memory".into()
            }
        );
        assert_eq!(
            events[at - 1].1,
            AgentEvent::Context {
                text: "fact two".into(),
                from: "h7".into()
            }
        );
        assert!(matches!(&events[at].1, AgentEvent::UserMessage { text, .. } if text == "hi"));
        assert_eq!(
            backend_text(&events).last().unwrap(),
            "fact one\n\nfact two\n\nhi"
        );
        sessions.send(&id, "again".into()).await.unwrap();
        let events = follow(&mut sub, is_turn_end).await;
        assert!(
            !events
                .iter()
                .any(|(_, e)| matches!(e, AgentEvent::Context { .. }))
        );
        assert_eq!(backend_text(&events).last().unwrap(), "again");
    }

    #[tokio::test]
    async fn attach_limits_and_exited_sessions() {
        let _home = TempHome::new();
        let sessions = manager();
        let id = create(&sessions, params(None)).await;
        assert!(matches!(
            sessions.attach(&id, "p", "x".repeat(ATTACH_BYTES + 1)),
            Err(SessionError::TooLarge(_))
        ));
        for _ in 0..(ATTACHED_BYTES / ATTACH_BYTES) {
            sessions.attach(&id, "p", "x".repeat(ATTACH_BYTES)).unwrap();
        }
        assert!(matches!(
            sessions.attach(&id, "p", "y".into()),
            Err(SessionError::TooLarge(_))
        ));
        sessions.close(&id).await.unwrap();
        assert!(matches!(
            sessions.attach(&id, "p", "z".into()),
            Err(SessionError::Exited(_))
        ));
    }

    fn changes(pairs: &[(&str, Option<&str>)]) -> LabelChanges {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.map(str::to_string)))
            .collect()
    }

    fn labels(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    #[tokio::test]
    async fn labels_are_set_removed_and_listed() {
        let _home = TempHome::new();
        let sessions = manager();
        let id = create(&sessions, params(None)).await;
        let now = sessions
            .label(
                &id,
                changes(&[("role", Some("reviewer")), ("workflow", Some("p:1"))]),
            )
            .unwrap();
        assert_eq!(now, labels(&[("role", "reviewer"), ("workflow", "p:1")]));
        let now = sessions
            .label(
                &id,
                changes(&[
                    ("workflow", None),
                    ("role", Some("implementer")),
                    ("absent", None),
                ]),
            )
            .unwrap();
        assert_eq!(now, labels(&[("role", "implementer")]));
        let info = sessions.list().into_iter().find(|i| i.id == id).unwrap();
        assert_eq!(info.labels, now);
    }

    #[tokio::test]
    async fn bad_labels_change_nothing() {
        let _home = TempHome::new();
        let sessions = manager();
        let id = create(&sessions, params(None)).await;
        sessions
            .label(&id, changes(&[("role", Some("a"))]))
            .unwrap();
        let bad_key = sessions.label(&id, changes(&[("role", Some("b")), ("Bad", Some("x"))]));
        assert!(
            matches!(bad_key, Err(SessionError::InvalidLabel(ref m)) if m.contains("Bad")),
            "{bad_key:?}"
        );
        let long = "v".repeat(LABEL_VALUE_CHARS + 1);
        assert!(matches!(
            sessions.label(&id, changes(&[("role", Some(&long))])),
            Err(SessionError::InvalidLabel(_))
        ));
        let many: Vec<(String, Option<String>)> = (0..MAX_LABELS)
            .map(|i| (format!("k{i}"), Some("v".to_string())))
            .collect();
        let too_many = sessions.label(&id, many.into_iter().collect());
        assert!(
            matches!(too_many, Err(SessionError::InvalidLabel(ref m)) if m.contains("at most 16")),
            "{too_many:?}"
        );
        assert_eq!(
            sessions
                .list()
                .into_iter()
                .find(|i| i.id == id)
                .unwrap()
                .labels,
            labels(&[("role", "a")])
        );
        assert!(matches!(
            sessions.label("nope", changes(&[("role", Some("a"))])),
            Err(SessionError::NotFound(_))
        ));
        sessions.close(&id).await.unwrap();
        assert!(matches!(
            sessions.label(&id, changes(&[("role", Some("b"))])),
            Err(SessionError::Exited(_))
        ));
        // An exited session keeps the labels it had.
        assert_eq!(
            sessions
                .list()
                .into_iter()
                .find(|i| i.id == id)
                .unwrap()
                .labels,
            labels(&[("role", "a")])
        );
    }

    #[tokio::test]
    async fn a_relay_is_recorded_in_both_logs_and_delivered() {
        let _home = TempHome::new();
        let sessions = manager();
        let a = create(&sessions, params(None)).await;
        let b = create(&sessions, params(None)).await;
        let mut sub_a = sessions.subscribe(&a, 0).unwrap();
        let mut sub_b = sessions.subscribe(&b, 0).unwrap();
        let turn = sessions.relay(&a, &b, "ping".into()).await.unwrap();
        let in_a = follow(&mut sub_a, |e| matches!(e, AgentEvent::Tunnel { .. })).await;
        let AgentEvent::Tunnel {
            dir: Direction::Out,
            via: Via::Turn,
            envelope: sent,
        } = &in_a.last().unwrap().1
        else {
            panic!("{in_a:?}");
        };
        assert_eq!(
            (
                sent.from.as_str(),
                sent.to.as_str(),
                sent.hop,
                sent.body.as_str()
            ),
            (
                format!("session:{a}").as_str(),
                format!("session:{b}").as_str(),
                1,
                "ping"
            )
        );
        let in_b = follow(&mut sub_b, is_turn_end).await;
        let at = in_b
            .iter()
            .position(|(_, e)| matches!(e, AgentEvent::Tunnel { dir: Direction::In, via: Via::Turn, envelope } if envelope.id == sent.id))
            .unwrap();
        assert!(
            matches!(&in_b[at + 1].1, AgentEvent::UserMessage { text, turn: Some(t) } if text == "ping" && *t == turn)
        );
    }

    /// a -> b -> a -> b -> a is four hops; the fifth is refused, whatever the plugin wants.
    #[tokio::test]
    async fn hops_are_counted_and_the_fifth_is_refused() {
        let _home = TempHome::new();
        let sessions = manager();
        let a = create(&sessions, params(None)).await;
        let b = create(&sessions, params(None)).await;
        let mut subs = [
            sessions.subscribe(&a, 0).unwrap(),
            sessions.subscribe(&b, 0).unwrap(),
        ];
        let ids = [a.clone(), b.clone()];
        for hop in 1..=MAX_HOPS {
            let (from, to) = ((hop as usize + 1) % 2, hop as usize % 2);
            sessions
                .relay(&ids[from], &ids[to], format!("hop {hop}"))
                .await
                .unwrap();
            // The relayed turn must be in flight or done before the next relay reads its hop.
            follow(&mut subs[to], is_turn_end).await;
        }
        // Hops 1 and 3 went to b, hops 2 and 4 to a: a's last delivered turn is hop 4.
        let error = sessions.relay(&a, &b, "hop 5".into()).await.unwrap_err();
        assert!(
            matches!(error, SessionError::HopLimit { hop: 5, .. }),
            "{error}"
        );
        let notice = follow(&mut subs[0], |e| matches!(e, AgentEvent::Notice { .. })).await;
        assert_eq!(
            notice.last().unwrap().1,
            AgentEvent::Notice {
                level: NoticeLevel::Warn,
                text: format!("relay to {b} refused: more than 4 hops")
            }
        );
        // A user message resets the count: a may relay again after its own user turn.
        sessions.send(&a, "user".into()).await.unwrap();
        follow(&mut subs[0], is_turn_end).await;
        sessions.relay(&a, &b, "fresh".into()).await.unwrap();
    }

    #[tokio::test]
    async fn relays_to_unknown_or_exited_sessions_fail() {
        let _home = TempHome::new();
        let sessions = manager();
        let a = create(&sessions, params(None)).await;
        assert!(matches!(
            sessions.relay(&a, "nope", "x".into()).await,
            Err(SessionError::NotFound(_))
        ));
        assert!(matches!(
            sessions.relay("nope", &a, "x".into()).await,
            Err(SessionError::NotFound(_))
        ));
        let b = create(&sessions, params(None)).await;
        sessions.close(&b).await.unwrap();
        assert!(matches!(
            sessions.relay(&a, &b, "x".into()).await,
            Err(SessionError::Exited(_))
        ));
    }

    #[tokio::test]
    async fn the_session_scope_ends_with_the_session() {
        let _home = TempHome::new();
        let sessions = manager();
        let id = create(&sessions, params(None)).await;
        let scope = Scope::Session(id.clone());
        sessions.memory().set(&scope, "k", json!(1), None).unwrap();
        sessions.close(&id).await.unwrap();
        // The exit watcher drops it; give it a moment.
        tokio::time::timeout(Duration::from_secs(1), async {
            while sessions.memory().get(&scope, "k").unwrap().is_some() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
    }
}
