//! The messages: requests from clients, replies, events and UI from the
//! server.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::debug::{TapFilter, TapRecord};
use crate::{Agent, Chat, ClientDeclaration, Command, Event, SessionInfo, UiPiece};

/// A message a client sends. Every one carries an `id` the reply repeats.
#[cfg_attr(test, derive(ts_rs::TS))]
#[cfg_attr(test, ts(optional_fields))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum ClientMessage {
    #[serde(rename = "hello")]
    Hello {
        id: u64,
        protocol: u32,
        client: String,
        version: String,
        /// Random text the server must answer with its `proof`: a client
        /// that sends one knows it reached its own server, not a program
        /// that took the pipe's name (see `transport`).
        #[serde(default, skip_serializing_if = "String::is_empty")]
        #[cfg_attr(test, ts(as = "Option<String>", optional))]
        nonce: String,
        /// Protocol 7: the lowest protocol the client speaks; `protocol`
        /// is its highest. Without it the client speaks only `protocol`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        min_protocol: Option<u32>,
        /// Protocol 7: who the client is. Required when protocol 7 is
        /// spoken; a protocol-6 hello has none.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        declaration: Option<Box<ClientDeclaration>>,
    },
    #[serde(rename = "chats.list")]
    ChatsList { id: u64, cwd: String, scope: Scope },
    /// Puts this window on a thread, and leaves the one it was on (which
    /// ends if nobody used it): thread `session_id` if the server holds
    /// it; else the thread that has chat `chat_id`, reopened from
    /// Claude's files if need be; else a new thread in `cwd`. Only a
    /// `chat_id` that names no chat is an error (`not_found`). The reply
    /// ([`SessionResult`]) carries the thread's transcript; its live
    /// events follow, in order.
    #[serde(rename = "session.open")]
    SessionOpen {
        id: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        session_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        chat_id: Option<String>,
        cwd: String,
        /// Protocol 7: the opening shell's toolchain variables (PATH, a
        /// venv, nvm's ...; the server keeps only those it allows). A
        /// thread this open makes keeps them and runs its CLI in them; a
        /// thread held already keeps its own.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(test, ts(type = "Record<string, string>"))]
        env: Option<BTreeMap<String, String>>,
        /// The window has nothing of the thread: the reply carries its
        /// whole transcript, and its pieces follow, even if the window is
        /// on it already (it dropped them for an open that overtook this one).
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        #[cfg_attr(test, ts(as = "Option<bool>", optional))]
        full: bool,
    },
    #[serde(rename = "session.detach")]
    SessionDetach { id: u64, session_id: String },
    /// Ends a session for good: its `claude` stops, every window on it
    /// gets `ended`, and it is no longer listed. Its chat, if Claude
    /// stored one, opens again with `session.open`.
    #[serde(rename = "session.close")]
    SessionClose { id: u64, session_id: String },
    #[serde(rename = "session.send")]
    SessionSend {
        id: u64,
        session_id: String,
        text: String,
        /// Images sent with the text (files go in the text as `@path`).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        attachments: Option<Vec<Attachment>>,
        /// Protocol 7: the client's own id for this message, unique per
        /// thread. The reply is then a [`SendResult`], and the same id sent
        /// again (after a reconnect, or to the next server) is never sent
        /// twice: the reply says what became of the first.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        send_id: Option<String>,
        /// Steer (`ctrl+enter`): it goes ahead of the queued messages.
        /// Any message goes into the running turn where the agent takes
        /// one; where this one cannot, a notice says that it is first in
        /// the queue. Idle, it is sent as any message.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        #[cfg_attr(test, ts(as = "Option<bool>", optional))]
        steer: bool,
    },
    /// With `chips`: the user removes context chip `chip` of thread
    /// `session_id`; the plugin that attached it hears it was dismissed.
    /// `not_found` if it is gone already (sent, or removed elsewhere).
    #[serde(rename = "session.chip_remove")]
    SessionChipRemove {
        id: u64,
        session_id: String,
        chip: u64,
    },
    #[serde(rename = "session.approve")]
    SessionApprove {
        id: u64,
        session_id: String,
        request_id: String,
        decision: Decision,
        /// Run the tool with this input instead (allow only).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(test, ts(type = "unknown"))]
        input: Option<Value>,
        /// What Claude is told (deny only).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
        /// Where `always` keeps the rule (always only): one of the
        /// approval's `always_scopes`; `session` if none.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        scope: Option<ApproveScope>,
    },
    /// Capability `approvals.seen`: approval `request_id` of the thread
    /// is on this window's screen now. Said once per approval; `ok` also
    /// when it was answered meanwhile.
    #[serde(rename = "session.seen")]
    SessionSeen {
        id: u64,
        session_id: String,
        request_id: String,
    },
    #[serde(rename = "session.answer")]
    SessionAnswer {
        id: u64,
        session_id: String,
        request_id: String,
        /// Question text to the chosen label.
        #[cfg_attr(test, ts(type = "Record<string, string>"))]
        answers: BTreeMap<String, String>,
    },
    #[serde(rename = "session.interrupt")]
    SessionInterrupt { id: u64, session_id: String },
    /// Protocol 7: changes queued message `item` of the thread (see
    /// `SessionInfo.queued`), if `rev` is still its rev; else
    /// `bad_request`, and `not_found` once it was sent or withdrawn.
    #[serde(rename = "session.queue")]
    SessionQueue {
        id: u64,
        session_id: String,
        item: String,
        rev: u64,
        op: QueueOp,
    },
    #[serde(rename = "session.set_model")]
    SessionSetModel {
        id: u64,
        session_id: String,
        model: String,
    },
    #[serde(rename = "session.set_mode")]
    SessionSetMode {
        id: u64,
        session_id: String,
        mode: String,
    },
    /// A subagent and its own events so far.
    #[serde(rename = "session.agent")]
    SessionAgent {
        id: u64,
        session_id: String,
        agent_id: String,
    },
    #[serde(rename = "sessions.list")]
    SessionsList { id: u64 },
    #[serde(rename = "commands.list")]
    CommandsList {
        id: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        session_id: Option<String>,
        cwd: String,
    },
    #[serde(rename = "command.run")]
    CommandRun {
        id: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        session_id: Option<String>,
        cwd: String,
        name: String,
        args: String,
    },
    /// The answer to a `pick`: the chosen index, or `null` if dismissed.
    #[serde(rename = "ui.reply")]
    UiReply {
        id: u64,
        ui_id: String,
        #[serde(default)]
        #[cfg_attr(test, ts(optional = false))]
        value: Option<u64>,
    },
    /// The answer to a `form` (the item's `ui_id`): save the fields
    /// changed (`values`, by field id; `null` unsets an optional one),
    /// reset one field to its default, or close it. `rev` is the form's.
    /// Only for a client with the `ui.form` capability.
    #[serde(rename = "ui.form.reply")]
    UiFormReply {
        id: u64,
        ui_id: String,
        rev: String,
        op: FormOp,
        #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
        #[cfg_attr(test, ts(type = "Record<string, unknown>", optional))]
        values: BTreeMap<String, Value>,
    },
    /// The folder's lasting script UI (`theme`, `keys`), in the reply.
    #[serde(rename = "ui.load")]
    UiLoad { id: u64, cwd: String },
    /// A key scripts bound (see the `keys` piece), or a key for the
    /// screen or popup `view` (also `tick`). `columns` and `rows` are the
    /// window's size.
    #[serde(rename = "ui.key")]
    UiKey {
        id: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        session_id: Option<String>,
        cwd: String,
        key: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        view: Option<String>,
        #[serde(default)]
        columns: u32,
        #[serde(default)]
        rows: u32,
        /// The id of the row selected in list `view`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        row: Option<String>,
    },
    #[serde(rename = "server.stop")]
    ServerStop { id: u64 },
    /// Protocol 7: `h7 update` has `version` ready and waits for every
    /// thread to be idle before it stops the server and switches. Windows
    /// with `update` hear it (`update_ready`) until this connection closes.
    #[serde(rename = "server.update_ready")]
    ServerUpdateReady { id: u64, version: String },
    /// Protocol 7: the agent CLIs a thread can run on, from the server's
    /// `config.toml` (`[backends.<id>]`). Claude Code is always first.
    #[serde(rename = "backends.list")]
    BackendsList { id: u64 },
    /// Protocol 7, `debug`: `tap` messages follow the `ok`, each a record
    /// `filter` lets through (all, without one), until `debug.untap`. A
    /// second `debug.tap` replaces the filter.
    #[serde(rename = "debug.tap")]
    DebugTap {
        id: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        filter: Option<TapFilter>,
    },
    /// Protocol 7, `debug`: stops the tap; `ok {tapping}` says whether one
    /// ran.
    #[serde(rename = "debug.untap")]
    DebugUntap { id: u64 },
    /// Protocol 7, `debug`: the server and every client, as `ok`.
    #[serde(rename = "debug.state")]
    DebugState { id: u64 },
    /// Protocol 8, `view`: the user acted on node `node` of view `view`,
    /// as of `rev`. `node` is a path of child indices from the root, as an
    /// op's `path` is: with `rev` it names one node. An event is stale
    /// when a patch after `rev` inserted, removed, moved or replaced a
    /// node on its path (the path may name another node now); a `set`
    /// does not make it stale. The server drops a stale event and answers
    /// `ok` with `stale: true` ([`crate::view::EventResult`]; see
    /// [`crate::view::event_target`]). `value` absent and `null` are the
    /// same: no value (a `change` without one clears the field). Two-way
    /// fields are last writer wins: the server answers with the value it
    /// keeps in a patch.
    #[serde(rename = "view.event")]
    ViewEvent {
        id: u64,
        view: String,
        node: Vec<u32>,
        event: crate::view::EventKind,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(test, ts(type = "unknown"))]
        value: Option<Value>,
        rev: u64,
    },
    /// Protocol 8, `view`: the client missed a patch of `view` (a `rev`
    /// skipped, or an op that does not fit): a fresh `view.mount` follows
    /// the `ok`.
    #[serde(rename = "view.resync")]
    ViewResync { id: u64, view: String },
    /// Protocol 8, `view`: window `window` is now `columns` by `rows`
    /// cells; its views are laid out again. A window is one connection:
    /// `window` is the `conn` of its `hello_ok` (as `view.mount` names
    /// it), so a client sends its size once after `hello_ok`, before any
    /// mount, and again on each resize. Another window is `not_found`.
    #[serde(rename = "view.size")]
    ViewSize {
        id: u64,
        window: u64,
        columns: u32,
        rows: u32,
    },
    /// Capability `clipboard`: the answer to `clipboard.copy` or
    /// `clipboard.read` number `req`. `ok` is false when the window could
    /// not copy or read; `text` is what a read found.
    #[serde(rename = "clipboard.reply")]
    ClipboardReply {
        id: u64,
        req: u64,
        ok: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        text: Option<String>,
    },
    /// Capability `window.state`: what window `window` (the `conn` of its
    /// `hello_ok`, as `view.size` names it) knows of its user. `focused`:
    /// the terminal gained (true) or lost (false) the focus. `idle_ms`:
    /// milliseconds since the window's last key or click, as of sending
    /// (0 for one just now). A field left out says nothing new. A client
    /// sends `idle_ms` once after `hello_ok` and then as input comes, at
    /// most every few seconds; `focused` when the terminal reports it
    /// (one that never does leaves the window focused). Another window is
    /// `not_found`.
    #[serde(rename = "window.state")]
    WindowState {
        id: u64,
        window: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        focused: Option<bool>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        idle_ms: Option<u64>,
    },
}

impl ClientMessage {
    pub fn id(&self) -> u64 {
        match self {
            ClientMessage::Hello { id, .. }
            | ClientMessage::ChatsList { id, .. }
            | ClientMessage::SessionOpen { id, .. }
            | ClientMessage::SessionDetach { id, .. }
            | ClientMessage::SessionClose { id, .. }
            | ClientMessage::SessionSend { id, .. }
            | ClientMessage::SessionChipRemove { id, .. }
            | ClientMessage::SessionApprove { id, .. }
            | ClientMessage::SessionSeen { id, .. }
            | ClientMessage::SessionAnswer { id, .. }
            | ClientMessage::SessionInterrupt { id, .. }
            | ClientMessage::SessionQueue { id, .. }
            | ClientMessage::SessionSetModel { id, .. }
            | ClientMessage::SessionSetMode { id, .. }
            | ClientMessage::SessionAgent { id, .. }
            | ClientMessage::SessionsList { id }
            | ClientMessage::CommandsList { id, .. }
            | ClientMessage::CommandRun { id, .. }
            | ClientMessage::UiReply { id, .. }
            | ClientMessage::UiFormReply { id, .. }
            | ClientMessage::UiLoad { id, .. }
            | ClientMessage::UiKey { id, .. }
            | ClientMessage::ServerStop { id }
            | ClientMessage::ServerUpdateReady { id, .. }
            | ClientMessage::BackendsList { id }
            | ClientMessage::DebugTap { id, .. }
            | ClientMessage::DebugUntap { id }
            | ClientMessage::DebugState { id }
            | ClientMessage::ViewEvent { id, .. }
            | ClientMessage::ViewResync { id, .. }
            | ClientMessage::ViewSize { id, .. }
            | ClientMessage::ClipboardReply { id, .. }
            | ClientMessage::WindowState { id, .. } => *id,
        }
    }
}

/// A message the server sends.
#[cfg_attr(test, derive(ts_rs::TS))]
#[cfg_attr(test, ts(optional_fields))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ServerMessage {
    HelloOk {
        id: u64,
        protocol: u32,
        server_version: String,
        /// This server's epoch: each server of the home has a higher one
        /// than the last. A thread id names one thread across restarts.
        epoch: u64,
        /// `transport::proof` of the home's server key and the `hello`'s
        /// nonce; left out when the client sent none.
        #[serde(default, skip_serializing_if = "String::is_empty")]
        #[cfg_attr(test, ts(as = "Option<String>", optional))]
        proof: String,
        /// Protocol 7: this connection's number, as the server's log and
        /// `h7 debug` name it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        conn: Option<u64>,
        /// Protocol 7: the capabilities granted, of those the client
        /// declared.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        #[cfg_attr(test, ts(as = "Option<Vec<String>>", optional))]
        caps: Vec<String>,
        /// Protocol 7: what one connection may cost the server.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        limits: Option<Limits>,
    },
    /// A request succeeded; `result` has the request's result shape.
    Ok {
        id: u64,
        #[cfg_attr(test, ts(type = "unknown"))]
        result: Value,
    },
    /// A request failed. A line that could not be read at all gets an
    /// error without an `id`.
    Error {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        id: Option<u64>,
        code: ErrorCode,
        message: String,
        /// `errors.v2`: the same request may work if sent again.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        #[cfg_attr(test, ts(as = "Option<bool>", optional))]
        retry: bool,
        /// `errors.v2`: wait at least this long before sending it again.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        after_ms: Option<u64>,
        /// `errors.v2`: what the code is about (a limit, both protocol
        /// ranges).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(test, ts(type = "unknown"))]
        details: Option<Value>,
    },
    Event {
        session_id: String,
        seq: u64,
        event: Event,
    },
    Ui {
        ui_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        session_id: Option<String>,
        piece: UiPiece,
    },
    /// A chat was renamed, pinned or unpinned: sent to every client, so
    /// lists of chats stay right whether the chat is open or not.
    ChatsChanged { chat: Chat },
    /// Sessions were added, changed or removed: sent to every client,
    /// attached or not, so any window knows every thread. Changes close
    /// together come as one message. `sessions` holds the new records
    /// (keep the highest `rev` of each), `removed` the ids of sessions
    /// gone. With `full`, `sessions` is every session there is: it
    /// replaces what the client knew (sent once, after `hello_ok`).
    SessionsChanged {
        sessions: Vec<SessionInfo>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        #[cfg_attr(test, ts(as = "Option<Vec<String>>", optional))]
        removed: Vec<String>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        #[cfg_attr(test, ts(as = "Option<bool>", optional))]
        full: bool,
    },
    /// The server stops because a client asked (`server.stop`, as `h7
    /// stop` does), not because it failed: sent to every client before it
    /// goes. A window then does not start a new server; it waits for one
    /// to appear (an upgrade), or leaves.
    ServerStopping {},
    /// Protocol 7, `update`: `h7 update` has `version` ready and switches
    /// to it once no thread runs a turn or waits for an answer. Sent when
    /// it starts waiting, and after `hello` while it waits; without a
    /// `version`, it no longer waits (it was cancelled).
    UpdateReady {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        version: Option<String>,
    },
    /// Part of the transcript of a `session.open`, `session.attach` or
    /// `session.agent` reply with `more` (see [`SessionResult`] and
    /// [`AgentResult`]); `id` is the request's.
    Transcript {
        id: u64,
        session_id: String,
        events: Vec<Event>,
        last: bool,
    },
    /// Protocol 7, after `debug.tap`: one thing the server did.
    Tap { record: TapRecord },
    /// With `chips`: thread `session_id`'s context chips, all of them,
    /// oldest first. Sent to each window on the thread when they change,
    /// and after each `session.open` reply, even when there are none.
    Chips {
        session_id: String,
        chips: Vec<Chip>,
    },
    /// Protocol 8, `view`: view `view` (unique on the connection:
    /// `<plugin>/<name>#w<window>`, as `git/branch#w3`) is
    /// drawn in window `window` (the connection's `hello_ok.conn`), on
    /// `surface`, as `tree`, at `rev`. One over
    /// [`crate::view::MAX_MOUNT_BYTES`], or with a tree nesting past
    /// [`crate::view::MAX_TREE_NESTING`], is not sent. A mount
    /// of a view already there replaces it (after `view.resync`). A
    /// view's `rev` only grows on the connection: a new mount of an id
    /// that was unmounted takes the next `rev`, so events from the old
    /// mount are stale.
    #[serde(rename = "view.mount")]
    ViewMount {
        view: String,
        window: u64,
        surface: crate::view::Surface,
        rev: u64,
        tree: crate::view::Node,
    },
    /// Protocol 8, `view`: `ops` change view `view`, in order, to `rev`,
    /// and `surface`, when there is one, takes the place of the view's
    /// (a float's new title, say). A new surface is not an op: it moves
    /// no node, so it leaves events fresh, as a remount would not. It is
    /// of the view's kind (a kind change needs a new mount). A patch of
    /// the surface alone has `ops` empty, never left out. A
    /// client that did not see `rev - 1`, or whose tree an op does not
    /// fit, sends `view.resync`.
    #[serde(rename = "view.patch")]
    ViewPatch {
        view: String,
        rev: u64,
        ops: Vec<crate::view::Op>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        surface: Option<crate::view::Surface>,
    },
    /// Protocol 8, `view`: view `view` is gone.
    #[serde(rename = "view.unmount")]
    ViewUnmount { view: String },
    /// Capability `clipboard`: put `text` on the clipboard where the
    /// window runs (through the terminal, OSC 52, and the system's own),
    /// then answer `clipboard.reply` with this `req`.
    #[serde(rename = "clipboard.copy")]
    ClipboardCopy { req: u64, text: String },
    /// Capability `clipboard`: answer `clipboard.reply` with this `req`
    /// and the clipboard's text. Sent only while a key or command the
    /// user pressed runs.
    #[serde(rename = "clipboard.read")]
    ClipboardRead { req: u64 },
}

/// Context a plugin added to a thread's next message (design spec 10.4),
/// shown as a chip above the composer. On send its body goes before the
/// message as `<context source="<plugin>: <title>">`, and the chip goes,
/// unless it is `sticky`.
#[cfg_attr(test, derive(ts_rs::TS))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Chip {
    /// Unique in the thread.
    pub id: u64,
    pub plugin: String,
    /// One line.
    pub title: String,
    /// At most 64 KiB.
    pub body: String,
    /// `text`, `diff` or `log`: how the pager shows the body.
    pub kind: String,
    pub sticky: bool,
}

/// What one connection may cost the server (`hello_ok`, protocol 7).
#[cfg_attr(test, derive(ts_rs::TS))]
#[cfg_attr(test, ts(optional_fields))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Limits {
    /// The longest line, in bytes, either way.
    pub max_line: u64,
    /// Bytes waiting for the client past which it must catch up soon.
    pub backlog: u64,
    /// Bytes waiting for the client at which it is disconnected.
    pub max_backlog: u64,
    /// With `lanes`, the most requests queued or running at once.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub in_flight: Option<u32>,
    /// With `lanes`, the most bytes in those requests' lines together.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub in_flight_bytes: Option<u64>,
}

#[cfg_attr(test, derive(ts_rs::TS))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    ProtocolMismatch,
    BadRequest,
    NotFound,
    Busy,
    ClaudeFailed,
    Internal,
    /// `errors.v2` from here on; a client without it gets the older code
    /// [`ErrorCode::older`] gives.
    Unauthorized,
    Forbidden,
    /// The server has too much to do; try again later.
    Overloaded,
    DeadlineExceeded,
    Cancelled,
    /// Over a limit (`details.limit`).
    TooLarge,
    /// The server cannot serve it now (it is stopping).
    Unavailable,
    /// A code this build does not know (from a newer server). Never sent.
    #[serde(other)]
    Unknown,
}

impl ErrorCode {
    /// What a client without `errors.v2` is sent instead: one of the six
    /// codes it knows.
    pub fn older(self) -> ErrorCode {
        match self {
            ErrorCode::Overloaded | ErrorCode::DeadlineExceeded | ErrorCode::Unavailable => {
                ErrorCode::Busy
            }
            ErrorCode::Unauthorized
            | ErrorCode::Forbidden
            | ErrorCode::Cancelled
            | ErrorCode::TooLarge => ErrorCode::BadRequest,
            ErrorCode::Unknown => ErrorCode::Internal,
            old => old,
        }
    }
}

/// Something sent with a message.
#[cfg_attr(test, derive(ts_rs::TS))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Attachment {
    /// An image: `image/png`, `image/jpeg`, `image/gif` or `image/webp`,
    /// base64; at most [`MAX_IMAGE_BYTES`] of base64.
    Image { media_type: String, data: String },
}

/// The largest image a message takes, as base64: the API refuses a longer
/// one, so the image itself can be at most 3.75 MiB.
pub const MAX_IMAGE_BYTES: usize = 5 * 1024 * 1024;
/// The most images a message takes.
pub const MAX_IMAGES: usize = 10;

#[cfg_attr(test, derive(ts_rs::TS))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Scope {
    Here,
    All,
}

/// Where "don't ask again" keeps its rule: for the rest of this session,
/// for every thread in this folder, or for every thread.
#[cfg_attr(test, derive(ts_rs::TS))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApproveScope {
    Session,
    Folder,
    Global,
}

/// What a `session.queue` does to a queued message.
#[cfg_attr(test, derive(ts_rs::TS))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum QueueOp {
    /// Replaces its text; its images stay.
    Edit { text: String },
    /// Takes it back: it is not sent.
    Withdraw,
    /// Moves it to place `to` (0 goes next).
    Move { to: u32 },
    /// Sends it at once if no turn runs; else it goes next. A paused
    /// queue goes on.
    SendNow,
    /// Reads it whole: its text (a record lists a long one by its start)
    /// and images. The result is a [`QueueGetResult`].
    Get,
}

/// What a `ui.form.reply` does.
#[cfg_attr(test, derive(ts_rs::TS))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum FormOp {
    /// Checks and saves `values`.
    Save,
    /// Puts field `field` back to its default.
    Reset { field: String },
    /// Closes the form; nothing is saved.
    Cancel,
}

#[cfg_attr(test, derive(ts_rs::TS))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Decision {
    Allow,
    /// Allow, and allow the calls the approval's `always` rule covers
    /// without asking for the rest of the session.
    Always,
    Deny,
}

/// `result` of `backends.list`.
#[cfg_attr(test, derive(ts_rs::TS))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BackendsListResult {
    pub backends: Vec<BackendEntry>,
}

/// One agent CLI in `backends.list`.
#[cfg_attr(test, derive(ts_rs::TS))]
#[cfg_attr(test, ts(optional_fields))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BackendEntry {
    /// `claude`, `codex`, `gemini`, `opencode`, or a `config.toml` name.
    pub id: String,
    /// The name to show.
    pub name: String,
    /// A thread may run on it.
    pub enabled: bool,
    /// Its driver is not proven against the real CLI yet.
    pub experimental: bool,
    /// Why it is off, if it is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub why: Option<String>,
}

/// `result` of `chats.list`.
#[cfg_attr(test, derive(ts_rs::TS))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChatsListResult {
    pub chats: Vec<Chat>,
}

/// `result` of `session.open` and `session.attach`. Live events for the
/// session follow this reply, continuing after the transcript's last event.
///
/// A long transcript does not fit one line: the reply then has its latest
/// events and `more`, and `transcript` messages with the same `id` follow
/// at once with the events before them, oldest first, the last one marked
/// `last`. Live events come after those.
#[cfg_attr(test, derive(ts_rs::TS))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionResult {
    pub session: SessionInfo,
    pub transcript: Vec<Event>,
    /// Earlier events follow in `transcript` messages.
    #[serde(default)]
    pub more: bool,
    /// The `seq` of the newest event the transcript has seen: the live
    /// events that follow the reply go on from it, one after another.
    #[serde(default)]
    pub seq: u64,
}

/// `result` of `session.send` with a `send_id` (protocol 7).
#[cfg_attr(test, derive(ts_rs::TS))]
#[cfg_attr(test, ts(optional_fields))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SendResult {
    pub send_id: String,
    pub state: SendState,
    /// The id was sent before: nothing was sent now.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[cfg_attr(test, ts(as = "Option<bool>", optional))]
    pub duplicate: bool,
}

/// What became of a message sent with a `send_id` (protocol 7).
#[cfg_attr(test, derive(ts_rs::TS))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SendState {
    /// On its way to the agent now.
    Sending,
    /// It waits for the running turn to end.
    Queued,
    /// Written to the agent's input. Should the agent stop before its
    /// turn ends, it becomes `unknown`.
    Accepted,
    /// The agent had it, and the server stopped before its turn ended.
    Interrupted,
    /// The server stopped while sending it, or the agent stopped during
    /// its turn: whether the agent got it is not known. The transcript
    /// shows. (A queued message stays `queued` across a restart: the
    /// server keeps its queue.)
    Unknown,
    /// Taken back from the queue (`session.queue` `withdraw`) before it
    /// went: the agent never had it.
    Withdrawn,
}

/// `result` of a `session.queue` with `get`: a queued message whole.
#[cfg_attr(test, derive(ts_rs::TS))]
#[cfg_attr(test, ts(optional_fields))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct QueueGetResult {
    pub rev: u64,
    pub text: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[cfg_attr(test, ts(as = "Option<Vec<Attachment>>", optional))]
    pub attachments: Vec<Attachment>,
}

/// `result` of `sessions.list`.
#[cfg_attr(test, derive(ts_rs::TS))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionsListResult {
    pub sessions: Vec<SessionInfo>,
}

/// `result` of `commands.list`.
#[cfg_attr(test, derive(ts_rs::TS))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CommandsListResult {
    pub commands: Vec<Command>,
}

/// `result` of `command.run`. `false`: no H7 command has the name; send the
/// text to Claude.
#[cfg_attr(test, derive(ts_rs::TS))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CommandRunResult {
    pub handled: bool,
}

/// `result` of `session.agent`.
///
/// Many events do not fit one line: as with [`SessionResult`], the reply
/// then has the latest events and `more`, and `transcript` messages with
/// the same `id` follow at once with the events before them, oldest first,
/// the last one marked `last`.
#[cfg_attr(test, derive(ts_rs::TS))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AgentResult {
    pub agent: Agent,
    pub events: Vec<Event>,
    /// Earlier events follow in `transcript` messages.
    #[serde(default)]
    pub more: bool,
    /// The `index` of the subagent's next `agent_event`: one below it is
    /// in this reply already, whenever it reaches the client.
    #[serde(default)]
    pub next: u64,
}

/// A script UI piece and its id.
#[cfg_attr(test, derive(ts_rs::TS))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UiItem {
    pub ui_id: String,
    pub piece: UiPiece,
}

/// `result` of `ui.load`.
#[cfg_attr(test, derive(ts_rs::TS))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UiLoadResult {
    pub pieces: Vec<UiItem>,
}

/// `result` of `ui.key`: false when no script took the key. What the
/// script shows comes as `ui` messages before the reply.
#[cfg_attr(test, derive(ts_rs::TS))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UiKeyResult {
    pub handled: bool,
}
