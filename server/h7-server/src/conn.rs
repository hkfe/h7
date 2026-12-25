//! One client connection: the handshake, then requests in lanes if the
//! client asked for them, otherwise one at a time apart from `chats.list`.
//! Everything the server sends goes through the connection's outbox, so
//! replies and events leave in the order they were queued.
//!
//! The outbox is bounded, by the bytes waiting: a client that stops
//! reading (a suspended or stuck window) while messages keep coming is
//! disconnected, rather than growing the server's memory. A window that
//! only pauses (a console held by a text selection, a slow redraw) has
//! [`STALL`] to catch up from over [`BACKLOG`], up to [`MAX_BACKLOG`]; one
//! disconnected comes back by itself (it reconnects and reopens its
//! thread).

use std::collections::HashMap;
use std::io;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use h7_protocol::caps::{self, CapSet};
use h7_protocol::debug::{TapKind, TapRecord};
use h7_protocol::framing::{MAX_LINE, encode};
use h7_protocol::view;
use h7_protocol::{
    Agent, ClientDeclaration, ClientKind, ClientMessage, ErrorCode, Event, Limits, MIN_PROTOCOL,
    PROTOCOL, ServerMessage, SessionInfo, UiPiece, transport,
};
use serde::Serialize;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::sync::{Notify, Semaphore, mpsc, oneshot, watch};
use tokio::task::JoinSet;

use crate::crash;
use crate::hub::Hub;
use crate::log;
use crate::requests::{self, Flow};
use crate::tap;

static NEXT_ID: AtomicU64 = AtomicU64::new(1);

/// The protocol that has plugin views (`view.*`): an older window gets
/// core chrome and a notice instead.
const VIEW_PROTOCOL: u32 = 8;

/// The `ui_id` of the notice an older window gets in place of plugin UI.
const UPDATE_NOTICE: &str = "h7/plugin-ui-update";

/// Past this many bytes waiting for the client, it has [`STALL`] to get
/// back under it.
pub const BACKLOG: usize = 4 * 1024 * 1024;

/// How long a client may stay over [`BACKLOG`].
pub const STALL: Duration = Duration::from_secs(30);

/// Overrides [`STALL`], in milliseconds; for tests.
pub const STALL_ENV: &str = "H7_OUTBOX_STALL_MS";

/// A client with this many bytes waiting is disconnected at once: what one
/// window can cost the server.
pub const MAX_BACKLOG: usize = 64 * 1024 * 1024;

/// What a queued message costs besides its line.
const OVERHEAD: usize = 64;

/// What waits in a connection's outbox.
struct Backlog {
    /// Bytes queued and not yet written.
    waiting: AtomicUsize,
    /// When `waiting` went over [`BACKLOG`], in ms from `start`; 0 if it
    /// is under.
    over_since: AtomicU64,
    start: Instant,
    /// Told when the client must go.
    stalled: Notify,
    /// [`STALL`], or the test override.
    stall: Duration,
}

impl Backlog {
    fn now(&self) -> u64 {
        self.start.elapsed().as_millis() as u64 + 1
    }

    fn queued(&self, bytes: usize) {
        let waiting = self.waiting.fetch_add(bytes, Ordering::Relaxed) + bytes;
        if waiting > MAX_BACKLOG {
            self.stalled.notify_one();
        } else {
            self.over(waiting);
        }
    }

    /// Counts a session reply's lines once they are made: a client that
    /// does not take them goes after [`STALL`], but a long chat is no
    /// reason on its own to drop a window (no [`MAX_BACKLOG`]).
    fn queued_reply(&self, bytes: usize) {
        let waiting = self.waiting.fetch_add(bytes, Ordering::Relaxed) + bytes;
        self.over(waiting);
    }

    fn over(&self, waiting: usize) {
        if waiting > BACKLOG {
            let _ = (self.over_since).compare_exchange(
                0,
                self.now(),
                Ordering::Relaxed,
                Ordering::Relaxed,
            );
        }
    }

    fn written(&self, bytes: usize) {
        let waiting = self
            .waiting
            .fetch_sub(bytes, Ordering::Relaxed)
            .saturating_sub(bytes);
        if waiting <= BACKLOG {
            self.over_since.store(0, Ordering::Relaxed);
        }
    }

    /// Returns once the client has been over [`BACKLOG`] for [`STALL`], or
    /// over [`MAX_BACKLOG`].
    async fn stalled(&self) {
        loop {
            tokio::select! {
                _ = self.stalled.notified() => return,
                _ = tokio::time::sleep(self.stall / 10) => {}
            }
            let since = self.over_since.load(Ordering::Relaxed);
            if since != 0 && self.now().saturating_sub(since) >= self.stall.as_millis() as u64 {
                return;
            }
        }
    }
}

enum Outgoing {
    /// A message, already a line (so what waits is what it costs); shared
    /// by every client it goes to.
    Line(Arc<str>),
    /// A `session.open` reply, cut into lines that fit; with `true`, its
    /// tool output as whole lines (see [`crate::events::WholeLines`]).
    Attach(Box<Attach>, bool),
    /// Answered once everything queued before it is written.
    Flush(oneshot::Sender<()>),
}

impl Outgoing {
    /// What it holds while it waits. An attach's transcript is shared with
    /// the session's log: it costs no more until the writer makes its
    /// lines (then they count, see [`Backlog::queued_reply`]).
    fn cost(&self) -> usize {
        match self {
            Outgoing::Line(line) => line.len() + OVERHEAD,
            Outgoing::Attach(..) | Outgoing::Flush(_) => OVERHEAD,
        }
    }
}

/// The reply to `session.open`: request `id`, the
/// session's record and its whole transcript.
pub struct Attach {
    pub id: u64,
    pub session_id: String,
    pub session: SessionInfo,
    /// Shared with the session's log: taking it copies no event.
    pub transcript: Vec<Arc<Event>>,
    /// The seq of the session's newest event.
    pub seq: u64,
}

/// The most the transcript in a reply, or in one `transcript` message,
/// takes as JSON (plus one event, at most [`crate::events::MAX_ASK`]); lines stay
/// under [`MAX_LINE`].
const PART: usize = 4 * 1024 * 1024;

/// How long a leaving client gets to take the messages queued for it.
const FLUSH_TIMEOUT: Duration = Duration::from_secs(10);

/// Who a client said it is, once it said hello.
#[derive(Debug, Clone)]
pub struct ClientInfo {
    pub conn: u64,
    /// Its declaration; a protocol-6 hello's is made up (`legacy`).
    pub declaration: ClientDeclaration,
    pub protocol: u32,
    /// What it was granted (none for protocol 6).
    pub caps: CapSet,
    /// When it said hello, in Unix milliseconds.
    pub connected_ms: u64,
}

impl ClientInfo {
    /// A protocol-6 client: served as before, with every piece.
    pub fn legacy(&self) -> bool {
        self.protocol < 7
    }
}

/// Why a view message was not sent, as [`Conn::mount_view`] and
/// [`Conn::patch_view`] return it ([`Conn::send`] only logs it).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ViewRefused {
    /// Too big or too deep for a client to read, or a patch that leaves
    /// such a view: the plugin gets problem [`ViewRefused::TOO_LARGE`].
    TooLarge(String),
    /// An op of a patch does not fit the view's tree.
    Op(view::OpError),
    /// A mount for another window than this client's, or a surface this
    /// build does not know ([`view::Surface::Other`]), which no client
    /// reads: a producer bug.
    Invalid(String),
}

impl ViewRefused {
    /// The problem a plugin gets for a view too large to send (design
    /// §6.5).
    pub const TOO_LARGE: &'static str = "h7/view_too_large";
}

impl std::fmt::Display for ViewRefused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ViewRefused::TooLarge(why) => write!(f, "{}: {why}", ViewRefused::TOO_LARGE),
            ViewRefused::Op(why) => write!(f, "a patch op does not fit: {why}"),
            ViewRefused::Invalid(why) => write!(f, "not a view for this client: {why}"),
        }
    }
}

/// A handle to send to one client. Clones share the connection.
#[derive(Clone)]
pub struct Conn {
    pub id: u64,
    outbox: mpsc::UnboundedSender<Outgoing>,
    backlog: Arc<Backlog>,
    info: Arc<OnceLock<ClientInfo>>,
    /// Whether the client was told that plugin UI needs an update.
    told_update: Arc<AtomicBool>,
    /// Set once the connection ends, before the hub hears it left.
    gone: Arc<AtomicBool>,
    /// The window's size, columns in the high half and rows in the low,
    /// as its last `ui.key` or `view.size` said: 0 until one does.
    size: Arc<AtomicU64>,
    /// What the window last said of its user (`window.state`).
    presence: Arc<Presence>,
}

/// What a window says of its user (`window.state`): the terminal's
/// focus and its last key or click.
#[derive(Default)]
pub struct Presence {
    /// 0 until the window says, 1 focused, 2 not.
    focus: AtomicU8,
    /// The last key or click, Unix ms: 0 until the window says.
    last_input: AtomicU64,
}

impl Conn {
    /// Sends `message`; a UI piece the client did not ask for (see
    /// [`Conn::wants`]) is left out. A view mount or unmount goes as
    /// `send_view` sends it, a refusal only logged: a producer that must
    /// tell the plugin mounts with [`Conn::mount_view`]. A producer sends
    /// a mount to every window, with or without `view`: an older window
    /// is told that plugin UI needs an update only when a mount reaches
    /// it. A patch goes only through [`Conn::patch_view`], which checks
    /// the view it leaves: one given here is logged and not sent.
    pub fn send(&self, message: ServerMessage) {
        if let ServerMessage::ViewPatch { view, .. } = &message {
            log::write(format!(
                "client {}: a patch of view {view} not made by patch_view: not sent",
                self.id
            ));
            return;
        }
        if matches!(
            message,
            ServerMessage::ViewMount { .. } | ServerMessage::ViewUnmount { .. }
        ) {
            if let Err(why) = self.send_view(message) {
                log::write(format!("client {}: {why}: not sent", self.id));
            }
            return;
        }
        if let ServerMessage::Ui { piece, .. } = &message
            && !self.wants(piece)
        {
            return;
        }
        self.send_line(line(&self.for_client(message)));
    }

    /// Sends view message `message`, to a client granted `view`. A client
    /// without `view` gets nothing, and that is no error: it draws no
    /// plugin view (an older one gets a notice instead), so the view
    /// still moves on for the clients that do. One too big or deep for a
    /// client to read ([`view_fits`]) is refused and not sent, whatever
    /// the client. So is a mount for another window, or one with a surface
    /// no client reads ([`ViewRefused::Invalid`]). A patch comes only from
    /// [`Conn::patch_view`].
    fn send_view(&self, message: ServerMessage) -> Result<(), ViewRefused> {
        self.view_valid(&message).map_err(ViewRefused::Invalid)?;
        // Not `line`: it would make a line too long an empty one, which fits.
        let line = encode(&message);
        view_fits(&message, &line).map_err(ViewRefused::TooLarge)?;
        if self.has(caps::VIEW) {
            self.send_line(line.into());
        } else if matches!(message, ServerMessage::ViewMount { .. }) {
            self.tell_update();
        }
        Ok(())
    }

    /// Records the window's size, `columns` by `rows` cells (a `ui.key`
    /// or `view.size` says it); 0 by 0 says nothing.
    pub fn set_size(&self, columns: u32, rows: u32) {
        if columns > 0 && rows > 0 {
            let packed = (u64::from(columns) << 32) | u64::from(rows);
            self.size.store(packed, Ordering::Relaxed);
        }
    }

    /// Records what the window says of its user (`window.state`): its
    /// focus, and its last key or click as `idle_ms` before `now_ms`
    /// (Unix ms). Whether its focus changed.
    pub fn set_presence(&self, focused: Option<bool>, idle_ms: Option<u64>, now_ms: u64) -> bool {
        if let Some(idle_ms) = idle_ms {
            // Never 0, which says no input yet.
            let at = now_ms.saturating_sub(idle_ms).max(1);
            self.presence.last_input.store(at, Ordering::Relaxed);
        }
        focused.is_some_and(|focused| {
            let code = if focused { 1 } else { 2 };
            self.presence.focus.swap(code, Ordering::Relaxed) != code
        })
    }

    /// Whether the window has the terminal's focus: true until it says it
    /// lost it, as a terminal that never reports focus leaves it.
    pub fn focused(&self) -> bool {
        self.presence.focus.load(Ordering::Relaxed) != 2
    }

    /// The window's last key or click, Unix ms, as it said: 0 until it
    /// has.
    pub fn last_input_ms(&self) -> u64 {
        self.presence.last_input.load(Ordering::Relaxed)
    }

    /// The window's size as it last said, columns and rows: 0 by 0 until
    /// it has.
    #[allow(clippy::cast_possible_truncation)]
    pub fn size(&self) -> (u32, u32) {
        let packed = self.size.load(Ordering::Relaxed);
        ((packed >> 32) as u32, packed as u32)
    }

    /// Whether the client is an older window (below protocol
    /// [`VIEW_PROTOCOL`]): one that draws no plugin view and is told so
    /// ([`Conn::tell_update`]). A newer window without `view` chose not
    /// to draw them, and a client that is not a window has no person to
    /// tell.
    pub(crate) fn older_window(&self) -> bool {
        self.info()
            .is_some_and(|info| info.protocol < VIEW_PROTOCOL)
            && self.is_window()
    }

    /// Tells an older window ([`Conn::older_window`]), once, that plugin
    /// UI needs an update: it draws core chrome and today's pieces, but
    /// no plugin view. Any other client is told nothing.
    pub(crate) fn tell_update(&self) {
        if !self.older_window() || self.told_update.swap(true, Ordering::Relaxed) {
            return;
        }
        self.send(ServerMessage::Ui {
            ui_id: UPDATE_NOTICE.into(),
            session_id: None,
            piece: UiPiece::Notice {
                text: "plugin UI needs an update: run h7 update to see it here".into(),
                level: h7_protocol::Level::Warn,
            },
        });
    }

    /// Why view message `message` is not for this client: a mount for
    /// another window (a client's window is its connection id), or a
    /// mount or patch with surface [`view::Surface::Other`], which
    /// serializes as `{"kind":"other"}` and no client reads.
    fn view_valid(&self, message: &ServerMessage) -> Result<(), String> {
        let surface = match message {
            ServerMessage::ViewMount {
                window, surface, ..
            } => {
                if *window != self.id {
                    return Err(format!("window {window} is not window {}", self.id));
                }
                Some(surface)
            }
            ServerMessage::ViewPatch { surface, .. } => surface.as_ref(),
            _ => None,
        };
        if matches!(surface, Some(view::Surface::Other)) {
            return Err("surface \"other\"".into());
        }
        Ok(())
    }

    /// Mounts `view` on this client. Refused with
    /// [`ViewRefused::TooLarge`], and nothing sent, when its mount is too
    /// big or deep for a client to read ([`view_fits`]): the plugin gets
    /// problem [`ViewRefused::TOO_LARGE`]; with [`ViewRefused::Invalid`]
    /// when it is for another window or its surface is
    /// [`view::Surface::Other`].
    ///
    /// A client without `view` gets nothing; an older window is told,
    /// once, that plugin UI needs an update. The surface manager keeps
    /// only windows that draw views, so it tells the older ones itself
    /// ([`Conn::tell_update`]) when plugin UI would be shown on them.
    pub fn mount_view(&self, view: &view::Mounted) -> Result<(), ViewRefused> {
        self.send_view(view.mount())
    }

    /// Patches `view` with `ops` and, if there is one, a new `surface`
    /// ([`view::Mounted::patch`]): the view at its next `rev`, to keep in
    /// its place. Refused, with nothing sent, when an op does not fit, or
    /// when the view it leaves could not be mounted again on
    /// `view.resync` ([`view_fits`]), or when that view or the new
    /// surface is not for this client (another window, or
    /// [`view::Surface::Other`]), so `rev` only moves to what a client
    /// can read. A client without `view` gets nothing, as from
    /// `send_view`, and the view still moves to its next `rev`.
    pub fn patch_view(
        &self,
        view: &view::Mounted,
        ops: Vec<view::Op>,
        surface: Option<view::Surface>,
    ) -> Result<view::Mounted, ViewRefused> {
        let (next, patch) = view.patch(ops, surface).map_err(ViewRefused::Op)?;
        let mount = next.mount();
        view_fits(&mount, &encode(&mount)).map_err(ViewRefused::TooLarge)?;
        self.view_valid(&mount).map_err(ViewRefused::Invalid)?;
        self.send_view(patch)?;
        Ok(next)
    }

    /// An error as this client reads it: without `errors.v2`, a code it
    /// knows ([`ErrorCode::older`]) and no `retry`, `after_ms` or
    /// `details`. Before hello the client is not known yet: likewise,
    /// except that a refused hello keeps its `details` (a client ignores
    /// fields it does not know).
    fn for_client(&self, message: ServerMessage) -> ServerMessage {
        let ServerMessage::Error {
            id,
            code,
            message: text,
            retry,
            after_ms,
            details,
        } = message
        else {
            return message;
        };
        match self.info().map(|info| info.caps.has(caps::ERRORS_V2)) {
            Some(true) => ServerMessage::Error {
                id,
                code,
                message: text,
                retry,
                after_ms,
                details,
            },
            Some(false) => ServerMessage::Error {
                id,
                code: code.older(),
                message: text,
                retry: false,
                after_ms: None,
                details: None,
            },
            // Only a refused hello says more: both protocol ranges.
            None if code == ErrorCode::ProtocolMismatch => ServerMessage::Error {
                id,
                code,
                message: text,
                retry,
                after_ms,
                details,
            },
            None => ServerMessage::Error {
                id,
                code: code.older(),
                message: text,
                retry: false,
                after_ms: None,
                details: None,
            },
        }
    }

    /// Marks the connection ended: a greeting still running (see
    /// [`Hub::greet`]) leaves nothing behind for it.
    pub fn leave(&self) {
        self.gone.store(true, Ordering::SeqCst);
    }

    /// Whether the connection ended ([`Conn::leave`]).
    pub fn gone(&self) -> bool {
        self.gone.load(Ordering::SeqCst)
    }

    /// Who the client is, once it said hello.
    pub fn info(&self) -> Option<&ClientInfo> {
        self.info.get()
    }

    /// Whether the client takes UI `piece`: a protocol-6 client takes
    /// every piece, as before; a protocol-7 one only those its
    /// capabilities cover. The one gate for pieces: [`Conn::send`] and the
    /// `ui.load` reply use it.
    pub fn wants(&self, piece: &UiPiece) -> bool {
        // A form is new in protocol 7: only a client that says it reads
        // one gets it.
        if let UiPiece::Form { .. } = piece {
            return self.info().is_some_and(|info| info.caps.has(caps::UI_FORM));
        }
        let Some(info) = self.info() else {
            return true;
        };
        if info.legacy() {
            return true;
        }
        match piece {
            UiPiece::Screen { .. } | UiPiece::Popup { .. } => info.caps.has(caps::UI_SCREEN),
            UiPiece::Keys { .. } => info.caps.has(caps::UI_KEYS),
            UiPiece::List { .. } => info.caps.has(caps::UI_LIST),
            _ => true,
        }
    }

    /// Whether the client is a window a person looks at (a protocol-6
    /// one, or a `tui`, `web`, `desktop` or `mobile` one): only a window
    /// takes the server's start-up warnings.
    pub fn is_window(&self) -> bool {
        self.info()
            .is_none_or(|info| info.legacy() || info.declaration.kind.is_window())
    }

    /// Sends a message already made a line by [`line`]: one message to
    /// many clients is encoded once.
    pub fn send_line(&self, line: Arc<str>) {
        self.queue(Outgoing::Line(line));
    }

    /// Replies with a session's record and transcript: the transcript is
    /// turned into lines by the connection's writer, not by the caller.
    /// Without `output.delta`, its tool output comes as whole lines, made
    /// by the writer too: not under the hub's lock.
    pub fn attach(&self, mut attach: Attach) {
        attach.session = self.record(attach.session);
        let whole = !self.has(caps::OUTPUT_DELTA);
        self.queue(Outgoing::Attach(Box::new(attach), whole));
    }

    /// Whether the client said hello in protocol 6.
    pub fn legacy(&self) -> bool {
        self.info().is_some_and(ClientInfo::legacy)
    }

    /// A session's record as this client reads it: a protocol-6 client
    /// gets nothing protocol 7 added (see [`legacy_record`]).
    pub fn record(&self, info: SessionInfo) -> SessionInfo {
        if self.legacy() {
            legacy_record(info)
        } else {
            info
        }
    }

    /// Bytes queued for the client and not yet written.
    pub fn waiting(&self) -> usize {
        self.backlog.waiting.load(Ordering::Relaxed)
    }

    /// The kind the client declared, once it said hello.
    pub fn kind(&self) -> Option<ClientKind> {
        self.info().map(|info| info.declaration.kind)
    }

    /// Whether the client was granted `cap` (none before hello, nor for
    /// a protocol-6 client).
    pub fn has(&self, cap: &str) -> bool {
        self.info().is_some_and(|info| info.caps.has(cap))
    }

    /// Queues without waiting (see [`Backlog`]).
    fn queue(&self, outgoing: Outgoing) {
        let record = if tap::wire_tapped() {
            self.tap_out(&outgoing)
        } else {
            None
        };
        let bytes = outgoing.cost();
        // Counted before the writer can take it.
        self.backlog.queued(bytes);
        if self.outbox.send(outgoing).is_err() {
            self.backlog.written(bytes);
        } else if let Some(record) = record {
            tap::emit(|| record);
        }
    }

    /// What the tap shows of a message queued for this client. A
    /// `session.open` reply is shown by its size: the transcript is made
    /// into lines later, by the writer.
    fn tap_out(&self, outgoing: &Outgoing) -> Option<TapRecord> {
        match outgoing {
            Outgoing::Line(text) => tap::wire(TapKind::WireOut, self.id, self.kind(), text),
            Outgoing::Attach(attach, _) => {
                let body = json!({
                    "type": "ok",
                    "id": attach.id,
                    "session_id": attach.session_id,
                    "transcript_events": attach.transcript.len(),
                    "seq": attach.seq,
                });
                Some(tap::record(
                    TapKind::WireOut,
                    Some(self.id),
                    self.kind(),
                    body,
                ))
            }
            Outgoing::Flush(_) => None,
        }
    }

    pub fn ok(&self, id: u64, result: impl Serialize) {
        let result = serde_json::to_value(result).unwrap_or(Value::Null);
        self.send(ServerMessage::Ok { id, result });
    }

    pub fn error(&self, id: Option<u64>, code: ErrorCode, message: impl Into<String>) {
        self.send(ServerMessage::Error {
            id,
            code,
            message: message.into(),
            retry: false,
            after_ms: None,
            details: None,
        });
    }

    /// [`Conn::error`] with `details` (`errors.v2`).
    pub fn error_details(
        &self,
        id: Option<u64>,
        code: ErrorCode,
        message: impl Into<String>,
        details: serde_json::Value,
    ) {
        self.send(ServerMessage::Error {
            id,
            code,
            message: message.into(),
            retry: false,
            after_ms: None,
            details: Some(details),
        });
    }

    async fn flush(&self) {
        let (done, wait) = oneshot::channel();
        self.backlog.queued(OVERHEAD);
        if self.outbox.send(Outgoing::Flush(done)).is_ok() {
            let _ = wait.await;
        }
    }
}

/// Serves one client until it disconnects (or asks the server to stop).
/// `key` is the home's server key, to prove this is its server.
pub async fn serve<S>(stream: S, hub: Arc<Hub>, stop: Arc<Notify>, key: Arc<str>)
where
    S: AsyncRead + AsyncWrite + Send + 'static,
{
    let (read, write) = tokio::io::split(stream);
    let (outbox, queue) = mpsc::unbounded_channel();
    let backlog = Arc::new(Backlog {
        waiting: AtomicUsize::new(0),
        over_since: AtomicU64::new(0),
        start: Instant::now(),
        stalled: Notify::new(),
        stall: stall(),
    });
    let conn = Conn {
        id: NEXT_ID.fetch_add(1, Ordering::Relaxed),
        outbox,
        backlog: Arc::clone(&backlog),
        info: Arc::default(),
        told_update: Arc::default(),
        gone: Arc::default(),
        size: Arc::default(),
        presence: Arc::default(),
    };
    let writer = tokio::spawn(write_all(write, queue, Arc::clone(&backlog)));
    log::write(format!("client {} connected", conn.id));
    life(conn.id, None, json!({"event": "connected"}));
    // A stalled outbox can drop the reader while a blocking server.stop
    // is already running, or while the lanes drain after one. Keep what
    // is known of it until we can notify the server.
    let mut signal = StopSignal::default();
    let stopping = tokio::select! {
        stopping = read_all(read, &conn, &hub, &key, &mut signal) => Some(stopping),
        _ = backlog.stalled() => None,
    };
    // What is queued goes out, unless the client stops reading: then it
    // is dropped (after a while at most, if the client already left), so
    // the client always leaves its sessions.
    match stopping {
        Some(_) => {
            let flushed = tokio::select! {
                _ = conn.flush() => true,
                _ = backlog.stalled() => false,
                _ = tokio::time::sleep(FLUSH_TIMEOUT) => false,
            };
            if !flushed {
                log::write(format!(
                    "client {}: did not take its last messages, disconnected",
                    conn.id
                ));
                writer.abort();
            }
        }
        None => {
            let waiting = backlog.waiting.load(Ordering::Relaxed);
            log::write(format!(
                "client {}: stopped reading ({waiting} bytes waiting), disconnected",
                conn.id
            ));
            // What waits is dropped, and the pipe with it.
            writer.abort();
        }
    }
    let stopping = signal.asked
        || match signal.wait {
            Some(wait) => matches!(wait.await, Ok(Flow::Stop)),
            None => stopping.unwrap_or(false),
        };
    // Before the hub hears it: a greeting still running then sees it.
    conn.leave();
    let hub_for_disconnect = Arc::clone(&hub);
    let id = conn.id;
    let kind = conn.kind();
    let _ = tokio::task::spawn_blocking(move || hub_for_disconnect.disconnect(id)).await;
    drop(conn);
    // A handler still running holds the connection, and a client that
    // stopped reading holds the writer: neither may keep a stop waiting.
    // Otherwise a detached handler's reply still goes out when it ends.
    let mut writer = writer;
    if stopping {
        if tokio::time::timeout(FLUSH_TIMEOUT, &mut writer)
            .await
            .is_err()
        {
            writer.abort();
        }
    } else {
        let _ = writer.await;
    }
    log::write(format!("client {id} disconnected"));
    life(
        id,
        kind,
        json!({"event": "disconnected", "stopping": stopping}),
    );
    if stopping {
        stop.notify_one();
    }
}

/// What the reader knows of a `server.stop` it admitted.
#[derive(Default)]
struct StopSignal {
    /// Its outcome, while a lane runs it.
    wait: Option<oneshot::Receiver<Flow>>,
    /// It ran and the server is stopping.
    asked: bool,
}

/// Reads requests until the client goes. True if it asked to stop.
/// With lanes, every request it admitted is answered before this returns:
/// it ran, or (once the server stops) it is refused as `unavailable`.
/// Without, the ones queued run first, unless the server stops.
async fn read_all(
    read: impl AsyncRead + Unpin,
    conn: &Conn,
    hub: &Arc<Hub>,
    key: &str,
    signal: &mut StopSignal,
) -> bool {
    let mut lanes = None;
    let mut serial = None;
    let stop = read_requests(read, conn, hub, key, signal, &mut lanes, &mut serial).await;
    if let Some(lanes) = lanes {
        lanes.drain(stop || hub.is_stopping()).await;
    }
    if let Some(serial) = serial {
        serial.drain().await;
    }
    stop
}

async fn read_requests(
    read: impl AsyncRead + Unpin,
    conn: &Conn,
    hub: &Arc<Hub>,
    key: &str,
    signal: &mut StopSignal,
    lanes: &mut Option<Lanes>,
    serial: &mut Option<Serial>,
) -> bool {
    let mut reader = BufReader::new(read);
    let mut greeted = false;
    // This client's `debug.tap`, while it runs.
    let mut tapping: Option<tap::Tapping> = None;
    loop {
        let line = match read_line(&mut reader).await {
            Ok(Some(Line::Text(line))) => line,
            Ok(Some(Line::TooLong(id))) => {
                log::write(format!(
                    "client {}: a request over 16 MiB, refused",
                    conn.id
                ));
                conn.error_details(
                    id,
                    ErrorCode::TooLarge,
                    "the message is over 16 MiB: send fewer or smaller images, or less text",
                    serde_json::json!({ "limit": MAX_LINE }),
                );
                continue;
            }
            // A client can close its write half and still take replies:
            // read_all lets the lanes finish.
            Ok(None) => return false,
            Err(e) => {
                log::write(format!("client {}: {e}", conn.id));
                return false;
            }
        };
        if line.trim().is_empty() {
            continue;
        }
        if hub.is_stopping() {
            // Its threads are being closed: served now, it would hear
            // they are gone. The window waits for a server instead.
            log::write(format!("client {}: the server is stopping", conn.id));
            return false;
        }
        // `h7-server mcp` for a thread's launch: its first line holds the
        // launch's token, so it is read before the tap sees it.
        if !greeted && crate::mcp::bridge::is_hello(&line) {
            crate::mcp::bridge::serve(&mut reader, conn, hub, &line).await;
            return false;
        }
        if tap::wire_tapped()
            && let Some(record) = tap::wire(TapKind::WireIn, conn.id, conn.kind(), &line)
        {
            tap::emit(|| record);
        }
        let message = match parse(&line) {
            Ok(message) => message,
            Err((id, why)) => {
                conn.error(id, ErrorCode::BadRequest, why);
                // Before hello it is most likely a hello this server
                // cannot read (a malformed declaration): the connection
                // closes, as for any refused hello.
                if !greeted {
                    return false;
                }
                continue;
            }
        };
        if let ClientMessage::Hello {
            id,
            protocol,
            client,
            version,
            nonce,
            min_protocol,
            declaration,
        } = message
        {
            if greeted {
                conn.error(Some(id), ErrorCode::BadRequest, "already said hello");
                continue;
            }
            let spoken = match h7_protocol::negotiate(protocol, min_protocol) {
                Ok(spoken) => spoken,
                Err(mismatch) => {
                    let (low, high) = mismatch.client;
                    let theirs = if low == high {
                        format!("{high}")
                    } else {
                        format!("{low} to {high}")
                    };
                    // "speaks protocol N" with N the lowest this server
                    // serves: `h7 stop` of any version reads it, and
                    // says hello again with it.
                    let why = if high < MIN_PROTOCOL {
                        // An older window would show a long chat cut
                        // short, so it is told to update rather than served.
                        format!(
                            "this H7 is older than h7-server, which speaks protocol \
                             {MIN_PROTOCOL} to {PROTOCOL}, not {theirs}: update H7, or stop the \
                             server with `h7 stop`"
                        )
                    } else {
                        format!(
                            "the server speaks protocol {MIN_PROTOCOL} to {PROTOCOL}, not {theirs}"
                        )
                    };
                    log::write(format!("client {}: hello refused: {why}", conn.id));
                    let details = serde_json::json!({
                        "server": [mismatch.server.0, mismatch.server.1],
                        "client": [low, high],
                    });
                    conn.error_details(Some(id), ErrorCode::ProtocolMismatch, why, details);
                    return false;
                }
            };
            let declaration = match (spoken, declaration) {
                (6, _) => ClientDeclaration::legacy(&client, &version, conn.id),
                (_, Some(declaration)) => match declaration.check() {
                    Ok(()) => *declaration,
                    Err(why) => {
                        conn.error(Some(id), ErrorCode::BadRequest, why);
                        return false;
                    }
                },
                (_, None) => {
                    let why = format!("a protocol-{spoken} hello needs a declaration");
                    conn.error(Some(id), ErrorCode::BadRequest, why);
                    return false;
                }
            };
            let granted = match spoken {
                6 => CapSet::default(),
                // Views are protocol 8, for a client that says what it
                // draws. A debug client is read-only, so it could never
                // size a window nor resync a view: it gets none.
                7 => CapSet::grant(&declaration.caps).without(caps::VIEW),
                _ if declaration.view.is_none() || declaration.kind == ClientKind::Debug => {
                    CapSet::grant(&declaration.caps).without(caps::VIEW)
                }
                _ => CapSet::grant(&declaration.caps),
            };
            // Read-only, a debug client could not answer a clipboard
            // request, nor say what its user does (no window).
            let granted = match declaration.kind {
                ClientKind::Debug => (granted.without(caps::CLIPBOARD)).without(caps::WINDOW_STATE),
                _ => granted,
            };
            let info = ClientInfo {
                conn: conn.id,
                declaration,
                protocol: spoken,
                caps: granted,
                connected_ms: crate::hub::now_ms(),
            };
            let before = hub.note_instance(&info);
            log::write(hello_line(&info, before));
            life(
                conn.id,
                Some(info.declaration.kind),
                json!({
                    "event": "hello",
                    "protocol": info.protocol,
                    "declaration": info.declaration,
                    "caps": info.caps.names(),
                    "was": before,
                }),
            );
            let _ = conn.info.set(info);
            greeted = true;
            let v7 = spoken >= 7;
            let use_lanes = v7 && granted.has(caps::LANES);
            conn.send(ServerMessage::HelloOk {
                id,
                protocol: spoken,
                server_version: env!("CARGO_PKG_VERSION").into(),
                epoch: hub.epoch(),
                proof: if nonce.is_empty() {
                    String::new()
                } else {
                    transport::proof(key, &nonce)
                },
                conn: v7.then_some(conn.id),
                caps: if v7 { granted.names() } else { Vec::new() },
                limits: v7.then_some(limits(use_lanes)),
            });
            // Every thread there is, before anything about one of them.
            let (greeting, greeted_conn) = (Arc::clone(hub), conn.clone());
            let _ = tokio::task::spawn_blocking(move || greeting.greet(&greeted_conn)).await;
            if use_lanes {
                *lanes = Some(Lanes::new(hub, conn));
            } else {
                *serial = Some(Serial::new(hub, conn));
            }
            continue;
        }
        if !greeted {
            conn.error(
                Some(message.id()),
                ErrorCode::BadRequest,
                "send hello first",
            );
            continue;
        }
        let Some(message) = debug_request(conn, hub, &mut tapping, message).await else {
            continue;
        };
        let wait = if let Some(lanes) = lanes.as_mut() {
            lanes.dispatch(conn, message, line.len() as u64)
        } else if matches!(
            message,
            ClientMessage::ChatsList { .. } | ClientMessage::ClipboardReply { .. }
        ) {
            // Listing chats reads Claude's files and can take long; the
            // window's sends, approvals and interrupts are not held behind
            // it. A clipboard reply may answer the script call running in
            // the queue, so it never waits behind it. Replies carry their
            // request's id, so order does not matter.
            let (hub, request_conn) = (Arc::clone(hub), conn.clone());
            tokio::task::spawn_blocking(move || handle(&hub, &request_conn, message));
            None
        } else if let Some(serial) = serial.as_ref() {
            serial.push(conn, message)
        } else {
            None
        };
        if let Some(wait) = wait {
            // Don't let EOF or another request race the stop notification.
            let result = signal.wait.insert(wait).await;
            signal.wait = None;
            if matches!(result, Ok(Flow::Stop)) {
                signal.asked = true;
                return true;
            }
        }
    }
}

/// A request for [`Serial`], with where `server.stop` says how it went.
type Queued = (ClientMessage, Option<oneshot::Sender<Flow>>);

/// A client without lanes: its requests run one at a time, in order, on
/// a task of their own, so the reader goes on reading. A script call
/// that waits for the window's clipboard reply can then get it.
struct Serial {
    /// Dropping it stops the task (a reader dropped on a stall drops its
    /// queued work); a handler already running still answers.
    task: JoinSet<()>,
    queue: mpsc::Sender<Queued>,
}

impl Serial {
    fn new(hub: &Arc<Hub>, conn: &Conn) -> Self {
        // As many as the lanes take; more are refused.
        let (queue, mut queued) = mpsc::channel::<Queued>(IN_FLIGHT);
        let (hub, conn) = (Arc::clone(hub), conn.clone());
        let mut task = JoinSet::new();
        task.spawn(async move {
            while let Some((message, stop)) = queued.recv().await {
                // A stopping server serves nothing more, as the reader.
                if hub.is_stopping() {
                    break;
                }
                let id = message.id();
                let (hub, request_conn) = (Arc::clone(&hub), conn.clone());
                let flow =
                    match tokio::task::spawn_blocking(move || handle(&hub, &request_conn, message))
                        .await
                    {
                        Ok(flow) => flow,
                        Err(e) => {
                            failed(&conn, id, &e.to_string());
                            Flow::Continue
                        }
                    };
                if let Some(stop) = stop {
                    let _ = stop.send(flow);
                }
                if flow == Flow::Stop {
                    break;
                }
            }
        });
        Serial { task, queue }
    }

    /// Queues `message`; for `server.stop`, where its outcome comes. A
    /// full queue refuses it as the lanes do, so the reader never waits
    /// and a clipboard reply still reaches the script that waits for it.
    fn push(&self, conn: &Conn, message: ClientMessage) -> Option<oneshot::Receiver<Flow>> {
        let id = message.id();
        let (stop, wait) = matches!(message, ClientMessage::ServerStop { .. })
            .then(oneshot::channel)
            .unzip();
        match self.queue.try_send((message, stop)) {
            Ok(()) => wait,
            Err(mpsc::error::TrySendError::Full(_)) => {
                conn.send(ServerMessage::Error {
                    id: Some(id),
                    code: ErrorCode::Overloaded,
                    message: "too many requests in flight".into(),
                    retry: true,
                    after_ms: Some(200),
                    details: None,
                });
                None
            }
            // Gone only once the server stops: nothing more is served then.
            Err(mpsc::error::TrySendError::Closed(_)) => None,
        }
    }

    /// Lets the queued requests run.
    async fn drain(self) {
        let Serial { mut task, queue } = self;
        drop(queue);
        while task.join_next().await.is_some() {}
    }
}

/// A `life` record for the tap.
fn life(conn: u64, kind: Option<ClientKind>, body: Value) {
    tap::emit(|| tap::record(TapKind::Life, Some(conn), kind, body));
}

/// Answers `debug.*` (for a client granted `debug`), and refuses what a
/// `debug` client may not send: it only watches. The message back when
/// it is an ordinary request.
async fn debug_request(
    conn: &Conn,
    hub: &Arc<Hub>,
    tapping: &mut Option<tap::Tapping>,
    message: ClientMessage,
) -> Option<ClientMessage> {
    let id = message.id();
    let is_debug = matches!(
        message,
        ClientMessage::DebugTap { .. }
            | ClientMessage::DebugUntap { .. }
            | ClientMessage::DebugState { .. }
    );
    if is_debug && !conn.has(caps::DEBUG) {
        conn.error(
            Some(id),
            ErrorCode::Forbidden,
            "debug requests need the debug capability (protocol 7)",
        );
        return None;
    }
    match message {
        ClientMessage::DebugTap { filter, .. } => {
            let filter = filter.unwrap_or_default();
            // Nothing gated by a capability the client did not get.
            if filter.wants(TapKind::Lock) && !conn.has(caps::DEBUG_LOCK) {
                conn.error(
                    Some(id),
                    ErrorCode::Forbidden,
                    "the lock kind needs the debug.lock capability",
                );
                return None;
            }
            // The old tap stops first: one stream per client, and no
            // record of it comes after this reply. Records of the new
            // one come after it.
            *tapping = None;
            let mut started = tap::Tapping::start(conn.clone(), filter);
            conn.ok(id, json!({}));
            started.go();
            *tapping = Some(started);
            None
        }
        ClientMessage::DebugUntap { .. } => {
            let was = tapping.take().is_some();
            conn.ok(id, json!({ "tapping": was }));
            None
        }
        ClientMessage::DebugState { .. } => {
            let (hub, request_conn) = (Arc::clone(hub), conn.clone());
            let state = tokio::task::spawn_blocking(move || debug_state(&hub)).await;
            match state {
                Ok(state) => request_conn.ok(id, state),
                Err(e) => failed(&request_conn, id, &e.to_string()),
            }
            None
        }
        listed @ (ClientMessage::SessionsList { .. }
        | ClientMessage::ChatsList { .. }
        | ClientMessage::BackendsList { .. }) => Some(listed),
        other if conn.kind() == Some(ClientKind::Debug) => {
            conn.error(
                Some(other.id()),
                ErrorCode::Forbidden,
                "a debug client is read-only",
            );
            None
        }
        other => Some(other),
    }
}

/// `debug.state`: this server, and every client that said hello.
fn debug_state(hub: &Hub) -> Value {
    let clients: Vec<Value> = (hub.clients().into_iter())
        .map(|c| {
            json!({
                "conn": c.conn,
                "kind": c.kind,
                "name": c.name,
                "version": c.version,
                "label": c.label,
                "platform": c.platform,
                "caps": c.caps,
                "instance": c.instance,
                "protocol": c.protocol,
                "session": c.session,
                "since": c.since,
            })
        })
        .collect();
    json!({
        "server": {
            "version": env!("CARGO_PKG_VERSION"),
            "protocol": [MIN_PROTOCOL, PROTOCOL],
            "pid": std::process::id(),
            "epoch": hub.epoch(),
            "home": hub.core.h7_home().display().to_string(),
            "tappers": tap::tappers(),
        },
        "clients": clients,
    })
}

/// Runs on the blocking pool, whichever way the request got there.
fn handle(hub: &Arc<Hub>, conn: &Conn, message: ClientMessage) -> Flow {
    let id = message.id();
    crash::guarded(|| requests::handle(hub, conn, message)).unwrap_or_else(|_| {
        failed(conn, id, "it panicked");
        Flow::Continue
    })
}

/// Queued and running requests together, across all three lanes.
const IN_FLIGHT: usize = 64;
const IN_FLIGHT_BYTES: u64 = 32 * 1024 * 1024;
const PARALLEL_READS: usize = 4;

/// Answers to the server's own questions (approvals, answers, interrupts)
/// get room of their own past the limits, so a client with the lanes full
/// can still let a waiting turn go. Small lines only: at most
/// `RESERVED` × `RESERVED_LINE` = 4 MiB more per connection.
const RESERVED: usize = 16;
const RESERVED_LINE: u64 = 256 * 1024;

/// How long a stopping server waits for a connection's running requests.
const STOP_DRAIN: Duration = Duration::from_secs(3);

/// What one connection may cost the server, as `hello_ok` says.
fn limits(lanes: bool) -> Limits {
    Limits {
        max_line: MAX_LINE as u64,
        backlog: BACKLOG as u64,
        max_backlog: MAX_BACKLOG as u64,
        in_flight: lanes.then_some(IN_FLIGHT as u32),
        in_flight_bytes: lanes.then_some(IN_FLIGHT_BYTES),
    }
}

enum Lane {
    Control,
    Ui,
    Read,
}

/// Session changes stay in order, as do calls into the window's scripts.
/// Lists and agent transcripts share the read lane.
fn lane(message: &ClientMessage) -> Lane {
    use ClientMessage::*;
    match message {
        Hello { .. }
        | SessionOpen { .. }
        | SessionDetach { .. }
        | SessionClose { .. }
        | SessionSend { .. }
        | SessionChipRemove { .. }
        | SessionApprove { .. }
        | SessionSeen { .. }
        | SessionAnswer { .. }
        | SessionInterrupt { .. }
        | SessionQueue { .. }
        | SessionSetModel { .. }
        | SessionSetMode { .. }
        | ServerStop { .. }
        | ServerUpdateReady { .. } => Lane::Control,
        CommandRun { .. }
        | UiLoad { .. }
        | UiKey { .. }
        | UiReply { .. }
        | UiFormReply { .. }
        | ViewEvent { .. }
        | ViewResync { .. }
        | ViewSize { .. }
        | WindowState { .. } => Lane::Ui,
        ChatsList { .. }
        | SessionsList { .. }
        | CommandsList { .. }
        | SessionAgent { .. }
        | BackendsList { .. }
        | DebugTap { .. }
        | DebugUntap { .. }
        | DebugState { .. } => Lane::Read,
        // Not the UI lane: a script call there may be what waits for it.
        ClipboardReply { .. } => Lane::Read,
    }
}

/// A turn waits on these: refusing one could leave it waiting for good.
fn reserved(message: &ClientMessage) -> bool {
    matches!(
        message,
        ClientMessage::SessionApprove { .. }
            | ClientMessage::SessionAnswer { .. }
            | ClientMessage::SessionInterrupt { .. }
    )
}

/// The reader owns admission. Each admitted request costs its line's
/// bytes until its handler finishes, including the time it spends waiting
/// for a worker. Requests are counted by a ticket of the server's, not by
/// their id: a client may reuse an id once it has the reply, even while
/// the handler that sent it is still finishing.
#[derive(Default)]
struct Registry {
    next: u64,
    /// Ticket to its bytes, and whether it took a reserved slot.
    in_flight: HashMap<u64, (u64, bool)>,
    /// Requests and bytes within the limits.
    count: usize,
    bytes: u64,
    /// Requests in the reserved slots.
    extra: usize,
}

impl Registry {
    /// A ticket, or `None` once the client has been told to wait.
    fn admit(&mut self, conn: &Conn, id: u64, bytes: u64, reserved: bool) -> Option<u64> {
        let fits = self.count < IN_FLIGHT && self.bytes + bytes <= IN_FLIGHT_BYTES;
        let extra = !fits && reserved && self.extra < RESERVED && bytes <= RESERVED_LINE;
        if !fits && !extra {
            conn.send(ServerMessage::Error {
                id: Some(id),
                code: ErrorCode::Overloaded,
                message: "too many requests or bytes in flight".into(),
                retry: true,
                after_ms: Some(200),
                details: None,
            });
            return None;
        }
        if extra {
            self.extra += 1;
        } else {
            self.count += 1;
            self.bytes += bytes;
        }
        self.next += 1;
        self.in_flight.insert(self.next, (bytes, extra));
        Some(self.next)
    }

    fn finish(&mut self, ticket: u64) {
        match self.in_flight.remove(&ticket) {
            Some((_, true)) => self.extra -= 1,
            Some((bytes, false)) => {
                self.count -= 1;
                self.bytes -= bytes;
            }
            None => {}
        }
    }
}

struct Request {
    ticket: u64,
    message: ClientMessage,
    /// Only `server.stop` needs the reader to wait for its outcome.
    stop: Option<oneshot::Sender<Flow>>,
}

struct Lanes {
    /// First, so dropping `Lanes` stops the workers before anything else
    /// (a reader dropped on a stall drops its queued work).
    workers: JoinSet<()>,
    registry: Registry,
    finished: mpsc::UnboundedReceiver<u64>,
    control: mpsc::Sender<Request>,
    ui: mpsc::Sender<Request>,
    read: mpsc::Sender<Request>,
    /// Set when the server stops: queued requests are refused, not run.
    stopping: watch::Sender<bool>,
}

impl Lanes {
    fn new(hub: &Arc<Hub>, conn: &Conn) -> Self {
        // At most IN_FLIGHT + RESERVED completions wait for the next admission.
        let (done, finished) = mpsc::unbounded_channel();
        let (stopping, stopped) = watch::channel(false);
        let mut workers = JoinSet::new();
        let mut start = |parallel| {
            let (send, queue) = mpsc::channel(IN_FLIGHT + RESERVED);
            workers.spawn(worker(
                parallel,
                queue,
                Arc::clone(hub),
                conn.clone(),
                done.clone(),
                stopped.clone(),
            ));
            send
        };
        let (control, ui, read) = (start(1), start(1), start(PARALLEL_READS));
        Self {
            workers,
            registry: Registry::default(),
            finished,
            control,
            ui,
            read,
            stopping,
        }
    }

    /// Admits or refuses a request without waiting. Only an admitted
    /// `server.stop` gives the reader a result to wait for.
    fn dispatch(
        &mut self,
        conn: &Conn,
        message: ClientMessage,
        bytes: u64,
    ) -> Option<oneshot::Receiver<Flow>> {
        while let Ok(ticket) = self.finished.try_recv() {
            self.registry.finish(ticket);
        }
        let id = message.id();
        let ticket = self.registry.admit(conn, id, bytes, reserved(&message))?;
        let queue = match lane(&message) {
            Lane::Control => &self.control,
            Lane::Ui => &self.ui,
            Lane::Read => &self.read,
        };
        let (stop, wait) = matches!(message, ClientMessage::ServerStop { .. })
            .then(oneshot::channel)
            .unzip();
        // Each queue fits the entire allowance, so admission never waits.
        let request = Request {
            ticket,
            message,
            stop,
        };
        if queue.try_send(request).is_err() {
            self.registry.finish(ticket);
            failed(conn, id, "the lane worker is gone");
            return None;
        }
        wait
    }

    /// Lets every admitted request finish, or once the server stops,
    /// refuses the ones that have not started. Running ones get a while
    /// to finish, so a stop never hangs on one. A client that closed its
    /// write half waits for all of them, as it would without lanes.
    async fn drain(self, stopping: bool) {
        let Lanes {
            mut workers,
            control,
            ui,
            read,
            stopping: stop,
            ..
        } = self;
        if stopping {
            let _ = stop.send(true);
        }
        drop((control, ui, read));
        let joined = async { while workers.join_next().await.is_some() {} };
        if stopping {
            let _ = tokio::time::timeout(STOP_DRAIN, joined).await;
        } else {
            joined.await;
        }
        // Past the wait, `workers` drops here and stops the lane tasks;
        // a handler already running still answers when it ends.
        drop(stop);
    }
}

fn unavailable(conn: &Conn, id: u64) {
    conn.error(Some(id), ErrorCode::Unavailable, "the server is stopping");
}

/// Take a permit before spawning and keep it through the blocking call.
/// With one permit the next handler cannot start until this one finishes.
async fn worker(
    parallel: usize,
    mut queue: mpsc::Receiver<Request>,
    hub: Arc<Hub>,
    conn: Conn,
    finished: mpsc::UnboundedSender<u64>,
    mut stopped: watch::Receiver<bool>,
) {
    let slots = Arc::new(Semaphore::new(parallel));
    while let Some(request) = queue.recv().await {
        let permit = if *stopped.borrow() {
            None
        } else {
            tokio::select! {
                permit = Arc::clone(&slots).acquire_owned() => permit.ok(),
                _ = stopped.wait_for(|stopping| *stopping) => None,
            }
        };
        let Some(permit) = permit.filter(|_| !hub.is_stopping()) else {
            // Its threads are being closed: run now, it would hear they
            // are gone. Answered all the same, so no client waits for it.
            unavailable(&conn, request.message.id());
            let _ = finished.send(request.ticket);
            continue;
        };
        let (hub, conn, finished) = (Arc::clone(&hub), conn.clone(), finished.clone());
        tokio::task::spawn_blocking(move || {
            let _permit = permit;
            let ticket = request.ticket;
            // The pool can start it after the server began to stop.
            if hub.is_stopping() {
                unavailable(&conn, request.message.id());
                let _ = finished.send(ticket);
                return;
            }
            let flow = handle(&hub, &conn, request.message);
            let _ = finished.send(ticket);
            if let Some(stop) = request.stop {
                let _ = stop.send(flow);
            }
        });
    }
    // At EOF, queue all outstanding replies before the reader flushes.
    let _all = slots.acquire_many(parallel as u32).await;
}

/// The log line for a hello: `client 17 hello: tui h7-tui 0.3.0
/// windows/x86_64 bun 1.3.4 inst 7f3a9c1e protocol 7 caps ui.list`, and
/// the connection the same client instance had before, if any.
fn hello_line(info: &ClientInfo, before: Option<u64>) -> String {
    let mut line = format!(
        "client {} hello: {} protocol {}",
        info.conn,
        info.declaration.summary(),
        info.protocol
    );
    let caps = info.caps.names();
    if !caps.is_empty() {
        line.push_str(&format!(" caps {}", caps.join(",")));
    }
    if let Some(before) = before {
        let short: String = info.declaration.instance.chars().take(8).collect();
        line.push_str(&format!(" (instance {short} was client {before})"));
    }
    line
}

/// A request, or the `id` (if any) and what is wrong with it. A lone
/// UTF-16 surrogate escape (which JavaScript writes) is read as U+FFFD; a
/// line that is still not JSON is answered under the `id` at its start or
/// end, so the client's request does not wait for ever. What is wrong is
/// cut to [`WHY`] characters: serde repeats a mistyped string whole, and
/// an error longer than the line could not be sent.
fn parse(line: &str) -> Result<ClientMessage, (Option<u64>, String)> {
    let line = h7_claude::json::lenient(line);
    let value: Value = serde_json::from_str(&line).map_err(|e| {
        (
            line_id(line.as_bytes(), line.as_bytes()),
            cut(format!("not JSON: {e}")),
        )
    })?;
    let id = value.get("id").and_then(Value::as_u64);
    serde_json::from_value(value).map_err(|e| (id, cut(format!("not a request: {e}"))))
}

/// The most characters of a parse error sent back.
const WHY: usize = 200;

/// `why`, at most [`WHY`] characters, then `...`.
fn cut(why: String) -> String {
    match why.char_indices().nth(WHY) {
        Some((end, _)) => format!("{}...", &why[..end]),
        None => why,
    }
}

/// A request line, or one over [`MAX_LINE`] that was read past.
pub(crate) enum Line {
    Text(String),
    /// Its `id`, when it shows at the line's start or end.
    TooLong(Option<u64>),
}

/// How much of a long line's start and end is kept to find its `id`.
const EDGE: usize = 64;

pub(crate) async fn read_line(
    reader: &mut (impl tokio::io::AsyncBufRead + Unpin),
) -> io::Result<Option<Line>> {
    let mut bytes = Vec::new();
    let read = (&mut *reader)
        .take(MAX_LINE as u64 + 1)
        .read_until(b'\n', &mut bytes)
        .await?;
    if read == 0 {
        return Ok(None);
    }
    if bytes.last() == Some(&b'\n') {
        bytes.pop();
        if bytes.last() == Some(&b'\r') {
            bytes.pop();
        }
    } else if bytes.len() > MAX_LINE {
        // The rest of the line is skipped, so the connection stays usable
        // and the request can be answered.
        let head = bytes[..EDGE].to_vec();
        let mut tail = bytes[bytes.len() - EDGE..].to_vec();
        drop(bytes);
        loop {
            let buf = reader.fill_buf().await?;
            if buf.is_empty() {
                return Ok(None);
            }
            let (part, used, done) = match buf.iter().position(|&b| b == b'\n') {
                Some(at) => (&buf[..at], at + 1, true),
                None => (buf, buf.len(), false),
            };
            tail.extend_from_slice(part);
            let extra = tail.len().saturating_sub(EDGE);
            tail.drain(..extra);
            reader.consume(used);
            if done {
                return Ok(Some(Line::TooLong(line_id(&head, &tail))));
            }
        }
    }
    String::from_utf8(bytes)
        .map(|text| Some(Line::Text(text)))
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
}

/// The `id` of a request from its line's first and last bytes: `{"id":N,`
/// at the start or `,"id":N}` at the end, as clients put it.
fn line_id(head: &[u8], tail: &[u8]) -> Option<u64> {
    head_id(&String::from_utf8_lossy(head)).or_else(|| tail_id(&String::from_utf8_lossy(tail)))
}

fn head_id(head: &str) -> Option<u64> {
    let rest = head
        .trim_start()
        .strip_prefix('{')?
        .trim_start()
        .strip_prefix("\"id\"")?
        .trim_start()
        .strip_prefix(':')?
        .trim_start();
    let end = rest
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(rest.len());
    if !rest[end..].trim_start().starts_with(',') {
        return None;
    }
    rest[..end].parse().ok()
}

fn tail_id(tail: &str) -> Option<u64> {
    let tail = tail.trim_end().strip_suffix('}')?.trim_end();
    let before = tail.trim_end_matches(|c: char| c.is_ascii_digit());
    let id = &tail[before.len()..];
    let key = before
        .trim_end()
        .strip_suffix(':')?
        .trim_end()
        .strip_suffix("\"id\"")?;
    if !key.trim_end().ends_with(',') {
        return None;
    }
    id.parse().ok()
}

async fn write_all(
    mut write: impl AsyncWrite + Unpin,
    mut queue: mpsc::UnboundedReceiver<Outgoing>,
    backlog: Arc<Backlog>,
) {
    // What waits stops counting once it is written, not when it is taken
    // from the queue.
    while let Some(outgoing) = queue.recv().await {
        let cost = outgoing.cost();
        match outgoing {
            Outgoing::Line(line) => {
                let sent = chaos_write() && write.write_all(line.as_bytes()).await.is_ok();
                backlog.written(cost);
                if !sent {
                    return;
                }
            }
            Outgoing::Attach(attach, whole) => {
                // Turning a long transcript into JSON takes a while.
                let t0 = std::time::Instant::now();
                let lines = tokio::task::spawn_blocking(move || attach_lines(*attach, whole))
                    .await
                    .unwrap_or_default();
                eprintln!(
                    "H7PROF writer attach_lines {:?} ({} lines)",
                    t0.elapsed(),
                    lines.len()
                );
                backlog.queued_reply(lines.iter().map(String::len).sum());
                backlog.written(cost);
                for line in lines {
                    let sent = chaos_write() && write.write_all(line.as_bytes()).await.is_ok();
                    backlog.written(line.len());
                    if !sent {
                        return;
                    }
                }
            }
            Outgoing::Flush(done) => {
                let _ = write.flush().await;
                backlog.written(cost);
                let _ = done.send(());
            }
        }
    }
    let _ = write.flush().await;
}

/// A handler that panicked still answers, so the client does not wait for
/// ever (its record is in `<home>/crashes`).
fn failed(conn: &Conn, request_id: u64, why: &str) {
    log::write(format!(
        "client {}: request {request_id} failed: {why}",
        conn.id
    ));
    conn.error(
        Some(request_id),
        ErrorCode::Internal,
        "the server failed on this request",
    );
}

/// False when a chaos test breaks this write (`conn.write`). A pause
/// waits off the runtime's few workers, so other clients go on.
fn chaos_write() -> bool {
    if !h7_core::testkit::ON {
        return true;
    }
    let multi = tokio::runtime::Handle::try_current()
        .is_ok_and(|h| h.runtime_flavor() == tokio::runtime::RuntimeFlavor::MultiThread);
    if multi {
        tokio::task::block_in_place(|| h7_core::testkit::fault("conn.write")).is_ok()
    } else {
        h7_core::testkit::fault("conn.write").is_ok()
    }
}

/// [`STALL`], or the test override.
fn stall() -> Duration {
    stall_from(std::env::var(STALL_ENV).ok())
}

/// [`STALL`], or `ms` (a test's), never under [`crate::hub::MIN_OVERRIDE`]:
/// a value left in a shell must not make the server spin or drop windows
/// at once.
fn stall_from(ms: Option<String>) -> Duration {
    (ms.and_then(|ms| ms.trim().parse().ok()))
        .map(|ms: u64| Duration::from_millis(ms).max(crate::hub::MIN_OVERRIDE))
        .unwrap_or(STALL)
}

/// A session's record as a protocol-6 client reads it: with no queue
/// (`queued` is new in protocol 7).
pub fn legacy_record(mut info: SessionInfo) -> SessionInfo {
    info.queued = Vec::new();
    info
}

/// Whether view message `message`, encoded as `line`, may go out: a
/// mount of at most [`view::MAX_MOUNT_BYTES`] of JSON whose tree nests at
/// most [`view::MAX_TREE_NESTING`] deep (so any patch carrying it fits
/// too), and any view message nesting at most [`view::MAX_NESTING`] deep
/// (a client's JSON reader refuses deeper), within [`MAX_LINE`]. Why not,
/// if not.
fn view_fits(message: &ServerMessage, line: &str) -> Result<(), String> {
    // MAX_LINE does not count the newline.
    let json = line.trim_end_matches('\n');
    if json.len() > MAX_LINE {
        return Err(format!("a view message is {} bytes", json.len()));
    }
    if let ServerMessage::ViewMount { view: id, tree, .. } = message {
        if json.len() > view::MAX_MOUNT_BYTES {
            return Err(format!("view {id}'s mount is {} bytes", json.len()));
        }
        let deep = tree.nesting();
        if deep > view::MAX_TREE_NESTING {
            return Err(format!("view {id}'s tree nests {deep} deep"));
        }
    }
    let deep = view::nesting(json);
    if deep > view::MAX_NESTING {
        return Err(format!("a view message nests {deep} deep"));
    }
    Ok(())
}

/// `message` as a line, to send with [`Conn::send_line`]: encoded once
/// for every client it goes to.
pub fn line(message: &ServerMessage) -> Arc<str> {
    fitting(message).into()
}

/// `message` as a line. One over [`MAX_LINE`] never goes out, as the client
/// would drop the connection: a reply becomes an error, anything else is
/// left out.
fn fitting(message: &ServerMessage) -> String {
    let line = encode(message);
    if line.len() <= MAX_LINE {
        return line;
    }
    log::write(format!(
        "a message of {} bytes was too long to send",
        line.len()
    ));
    match message {
        ServerMessage::Ok { id, .. } => encode(&ServerMessage::Error {
            id: Some(*id),
            code: ErrorCode::Internal,
            message: "the reply is too long to send".into(),
            retry: false,
            after_ms: None,
            details: None,
        }),
        _ => String::new(),
    }
}

/// The lines of a session reply: the reply with the transcript's latest
/// events, at most [`PART`] of them, then, if there were more, the earlier
/// ones in `transcript` messages of at most [`PART`] each, oldest first.
/// With `whole`, its tool output as whole lines.
fn attach_lines(attach: Attach, whole: bool) -> Vec<String> {
    let Attach {
        id,
        session_id,
        session,
        mut transcript,
        seq,
    } = attach;
    if whole {
        transcript = crate::events::WholeLines::shared(&transcript);
    }
    let session = serde_json::to_string(&session).unwrap_or_else(|_| "{}".into());
    let t0 = std::time::Instant::now();
    let out = paged_lines(
        id,
        &session_id,
        transcript.iter().map(|e| &**e),
        |list, more| {
            format!(
                "{{\"type\":\"ok\",\"id\":{id},\"result\":{{\"session\":{session},\"transcript\":{list},\"more\":{more},\"seq\":{seq}}}}}\n"
            )
        },
    );
    eprintln!("H7PROF attach_lines paged {:?}", t0.elapsed());
    out
}

/// The lines of a `session.agent` reply: like [`attach_lines`], the reply
/// with the subagent's latest events, at most [`PART`] of them, then the
/// earlier ones in `transcript` messages, oldest first.
pub fn agent_lines(
    id: u64,
    session_id: &str,
    agent: &Agent,
    events: &[Event],
    next: u64,
) -> Vec<String> {
    let agent = serde_json::to_string(agent).unwrap_or_else(|_| "{}".into());
    paged_lines(id, session_id, events.iter(), |list, more| {
        format!(
            "{{\"type\":\"ok\",\"id\":{id},\"result\":{{\"agent\":{agent},\"events\":{list},\"more\":{more},\"next\":{next}}}}}\n"
        )
    })
}

/// `events` cut into parts that fit a line: `reply` makes the first line
/// from the latest part (a JSON list) and whether more follow, then the
/// earlier parts follow in `transcript` messages for request `id`.
fn paged_lines<'a>(
    id: u64,
    session_id: &str,
    events: impl Iterator<Item = &'a Event>,
    reply: impl FnOnce(&str, bool) -> String,
) -> Vec<String> {
    let t0 = std::time::Instant::now();
    let events: Vec<String> = events
        .map(|e| {
            let line = serde_json::to_string(e).unwrap_or_else(|_| "null".into());
            // The log keeps only events that fit; never a line too long.
            if line.len() <= crate::events::MAX_ASK {
                return line;
            }
            let fitted = crate::events::fit(e.clone());
            serde_json::to_string(&fitted).unwrap_or_else(|_| "null".into())
        })
        .collect();
    eprintln!("H7PROF paged serialize {:?}", t0.elapsed());
    let t0 = std::time::Instant::now();
    // From the end: the reply's part, then the earlier parts.
    let mut parts: Vec<&[String]> = Vec::new();
    let mut end = events.len();
    while end > 0 || parts.is_empty() {
        let mut start = end;
        let mut size = 0;
        while start > 0 && (start == end || size + events[start - 1].len() <= PART) {
            start -= 1;
            size += events[start].len() + 1;
        }
        parts.push(&events[start..end]);
        end = start;
    }
    let list = |part: &[String]| format!("[{}]", part.join(","));
    let more = parts.len() > 1;
    let mut lines = vec![reply(&list(parts[0]), more)];
    let session_id = serde_json::to_string(session_id).unwrap_or_default();
    let earlier = &parts[1..];
    for (i, part) in earlier.iter().rev().enumerate() {
        let last = i + 1 == earlier.len();
        lines.push(format!(
            "{{\"type\":\"transcript\",\"id\":{id},\"session_id\":{session_id},\"events\":{},\"last\":{last}}}\n",
            list(part)
        ));
    }
    eprintln!("H7PROF paged join {:?}", t0.elapsed());
    lines
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::events;

    fn text(n: usize) -> Event {
        Event::Text {
            text: "x".repeat(n),
        }
    }

    #[test]
    fn a_long_transcript_comes_in_parts_that_fit_and_add_up() {
        let transcript: Vec<Event> = (0..40).map(|_| text(PART / 8)).collect();
        let lines = attach_lines(
            Attach {
                id: 7,
                session_id: "s1".into(),
                session: SessionInfo::default(),
                transcript: transcript.iter().cloned().map(Arc::new).collect(),
                seq: 0,
            },
            false,
        );
        assert!(lines.len() > 2, "{}", lines.len());
        let mut parts: Vec<ServerMessage> = lines
            .iter()
            .map(|l| {
                assert!(l.len() < MAX_LINE && l.ends_with('\n'));
                serde_json::from_str(l).unwrap()
            })
            .collect();
        let ServerMessage::Ok { id: 7, result } = parts.remove(0) else {
            panic!("not the reply")
        };
        let reply: h7_protocol::SessionResult = serde_json::from_value(result).unwrap();
        assert!(reply.more);
        let mut whole = Vec::new();
        for (i, part) in parts.iter().enumerate() {
            let ServerMessage::Transcript {
                id: 7,
                session_id,
                events,
                last,
            } = part
            else {
                panic!("not a part")
            };
            assert_eq!(session_id, "s1");
            assert_eq!(*last, i + 1 == parts.len());
            whole.extend(events.iter().cloned());
        }
        whole.extend(reply.transcript);
        assert_eq!(whole, transcript);
    }

    // A long subagent's events once went in one reply, and a reply over
    // MAX_LINE became an error: its transcript could never be opened.
    #[test]
    fn a_long_agent_comes_in_parts_that_fit_and_add_up() {
        let events: Vec<Event> = (0..40).map(|_| text(MAX_LINE / 20)).collect();
        let agent = Agent {
            id: "toolu_a".into(),
            n: 1,
            name: "refactor".into(),
            kind: "general-purpose".into(),
            state: h7_protocol::AgentState::Running,
            action: None,
            started_at: 0,
            ended_at: None,
            tools: 0,
            tokens: 0,
            todos: Vec::new(),
            result: None,
            todo: None,
        };
        let lines = agent_lines(9, "s1", &agent, &events, 40);
        assert!(lines.len() > 2, "{}", lines.len());
        let mut parts: Vec<ServerMessage> = lines
            .iter()
            .map(|l| {
                assert!(l.len() < MAX_LINE && l.ends_with('\n'));
                serde_json::from_str(l).unwrap()
            })
            .collect();
        let ServerMessage::Ok { id: 9, result } = parts.remove(0) else {
            panic!("not the reply")
        };
        let reply: h7_protocol::AgentResult = serde_json::from_value(result).unwrap();
        assert!(reply.more);
        assert_eq!(reply.next, 40);
        assert_eq!(reply.agent, agent);
        let mut whole = Vec::new();
        for (i, part) in parts.iter().enumerate() {
            let ServerMessage::Transcript {
                id: 9,
                session_id,
                events,
                last,
            } = part
            else {
                panic!("not a part")
            };
            assert_eq!(session_id, "s1");
            assert_eq!(*last, i + 1 == parts.len());
            whole.extend(events.iter().cloned());
        }
        whole.extend(reply.events);
        assert_eq!(whole, events);

        let short = agent_lines(10, "s1", &agent, &events[..1], 1);
        assert_eq!(short.len(), 1);
        let ServerMessage::Ok { result, .. } = serde_json::from_str(&short[0]).unwrap() else {
            panic!()
        };
        assert_eq!(result["more"], false);
        assert_eq!(result["events"].as_array().unwrap().len(), 1);
    }

    #[test]
    fn a_short_transcript_is_one_reply() {
        let lines = attach_lines(
            Attach {
                id: 1,
                session_id: "s1".into(),
                session: SessionInfo::default(),
                transcript: vec![Arc::new(text(10))],
                seq: 0,
            },
            false,
        );
        assert_eq!(lines.len(), 1);
        let message: ServerMessage = serde_json::from_str(&lines[0]).unwrap();
        let ServerMessage::Ok { result, .. } = message else {
            panic!()
        };
        assert_eq!(result["more"], false);
        assert_eq!(result["transcript"][0]["text"], "x".repeat(10));
        let empty = attach_lines(
            Attach {
                id: 2,
                session_id: "s1".into(),
                session: SessionInfo::default(),
                transcript: Vec::new(),
                seq: 0,
            },
            false,
        );
        assert_eq!(empty.len(), 1);
    }

    // The log keeps only events that fit, but a line is never too long
    // even if one did not.
    #[test]
    fn a_huge_event_in_a_transcript_still_makes_lines_that_fit() {
        let thinking = Event::Thinking {
            id: "t1".into(),
            text: "z".repeat(20 * 1024 * 1024),
            duration_ms: None,
        };
        let lines = attach_lines(
            Attach {
                id: 3,
                session_id: "s1".into(),
                session: SessionInfo::default(),
                transcript: vec![Arc::new(text(10)), Arc::new(thinking)],
                seq: 0,
            },
            false,
        );
        assert!(lines.iter().all(|l| l.len() < MAX_LINE));
        let whole = lines.concat();
        assert!(whole.contains("more bytes cut]"));
    }

    #[test]
    fn a_test_override_is_never_under_the_floor() {
        assert_eq!(stall_from(None), STALL);
        assert_eq!(stall_from(Some("0".into())), crate::hub::MIN_OVERRIDE);
        assert_eq!(stall_from(Some("1000".into())), Duration::from_secs(1));
    }

    // T4b-14: an attach counted 64 bytes however long its transcript, so a
    // window stuck in one held it all and never went.
    #[tokio::test]
    async fn the_lines_of_a_reply_count_until_they_are_written() {
        let (ours, mut theirs) = tokio::io::duplex(1024);
        let backlog = Arc::new(Backlog {
            waiting: AtomicUsize::new(0),
            over_since: AtomicU64::new(0),
            start: Instant::now(),
            stalled: Notify::new(),
            stall: STALL,
        });
        let (outbox, queue) = mpsc::unbounded_channel();
        let writer = tokio::spawn(write_all(ours, queue, Arc::clone(&backlog)));
        let conn = Conn {
            id: 1,
            outbox,
            backlog: Arc::clone(&backlog),
            info: Arc::default(),
            told_update: Arc::default(),
            gone: Arc::default(),
            size: Arc::default(),
            presence: Arc::default(),
        };
        let transcript: Vec<Arc<Event>> = (0..8).map(|_| Arc::new(text(1024 * 1024))).collect();
        conn.attach(Attach {
            id: 1,
            session_id: "s1".into(),
            session: SessionInfo::default(),
            transcript,
            seq: 0,
        });
        // The client reads nothing: the reply's 8 MiB wait, and count.
        let deadline = Instant::now() + Duration::from_secs(10);
        while backlog.waiting.load(Ordering::Relaxed) < 8 * 1024 * 1024 {
            assert!(Instant::now() < deadline, "the reply was not counted");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_ne!(backlog.over_since.load(Ordering::Relaxed), 0);
        // Once read, nothing waits.
        drop(conn);
        let mut sink = Vec::new();
        tokio::io::AsyncReadExt::read_to_end(&mut theirs, &mut sink)
            .await
            .unwrap();
        writer.await.unwrap();
        assert_eq!(backlog.waiting.load(Ordering::Relaxed), 0);
    }

    // A send over 16 MiB (a few large screenshots) dropped the window's
    // connection: it is skipped and answered instead.
    #[tokio::test]
    async fn a_line_over_the_limit_is_skipped_and_its_id_found() {
        let mut input = br#"{"type":"session.send","session_id":"s1","text":""#.to_vec();
        input.resize(input.len() + MAX_LINE, b'x');
        input.extend_from_slice(b"\",\"id\":42}\n{\"id\":43}\n");
        let mut reader = BufReader::new(&input[..]);
        let first = read_line(&mut reader).await.unwrap();
        assert!(matches!(first, Some(Line::TooLong(Some(42)))));
        let second = read_line(&mut reader).await.unwrap();
        assert!(matches!(second, Some(Line::Text(t)) if t == r#"{"id":43}"#));
        assert!(read_line(&mut reader).await.unwrap().is_none());
    }

    // The reader's edges: a line of exactly MAX_LINE is served, one byte
    // more is refused, CRLF counts as LF, a last line without its `\n` is
    // read, and bytes that are not UTF-8 are an error (the connection
    // closes).
    #[tokio::test]
    async fn the_line_reader_s_edges() {
        let mut input = vec![b'x'; MAX_LINE];
        input.push(b'\n');
        input.extend_from_slice(&[b'y'; MAX_LINE + 1]);
        input.extend_from_slice(b"\n{\"a\":1}\r\n{}");
        let mut reader = BufReader::new(&input[..]);
        let fits = read_line(&mut reader).await.unwrap();
        assert!(matches!(fits, Some(Line::Text(t)) if t.len() == MAX_LINE));
        let over = read_line(&mut reader).await.unwrap();
        assert!(matches!(over, Some(Line::TooLong(None))));
        let crlf = read_line(&mut reader).await.unwrap();
        assert!(matches!(crlf, Some(Line::Text(t)) if t == r#"{"a":1}"#));
        let last = read_line(&mut reader).await.unwrap();
        assert!(matches!(last, Some(Line::Text(t)) if t == "{}"));
        assert!(read_line(&mut reader).await.unwrap().is_none());

        let mut reader = BufReader::new(&b"{\"a\":\"\xff\"}\n"[..]);
        assert!(read_line(&mut reader).await.is_err());
    }

    // JavaScript writes a lone surrogate (text cut inside an emoji) as an
    // escape serde_json rejects: the request is read, and a line that is
    // still not JSON is answered under its id.
    #[test]
    fn a_lone_surrogate_is_read_and_bad_json_keeps_its_id() {
        let message = parse(r#"{"id":5,"type":"chats.list","cwd":"C:\\w\ud83d","scope":"here"}"#);
        let Ok(ClientMessage::ChatsList { cwd, .. }) = &message else {
            panic!("{message:?}");
        };
        assert_eq!(cwd.as_str(), "C:\\w\u{fffd}");
        let Err((id, why)) = parse(r#"{"id":6,"type":"chats.list","cwd":}"#) else {
            panic!("parsed");
        };
        assert_eq!(id, Some(6));
        assert!(why.starts_with("not JSON"), "{why}");
    }

    // serde repeats a mistyped string whole: the error is cut, so one
    // for a line near the limit can still be sent, under its id.
    #[test]
    fn a_mistyped_long_string_gives_a_short_error() {
        let node = "\u{e9}".repeat(MAX_LINE / 4);
        let line = serde_json::json!({"id":9,"type":"view.event","view":"v",
            "node":node,"event":"activate","rev":1})
        .to_string();
        let Err((id, why)) = parse(&line) else {
            panic!("parsed");
        };
        assert_eq!(id, Some(9));
        assert!(why.starts_with("not a request"), "{why}");
        assert!(why.chars().count() <= WHY + 3, "{why}");
    }

    #[test]
    fn a_long_line_s_id_is_found_at_either_end() {
        assert_eq!(line_id(br#"{"id": 7, "type":"#, br#"xx"}"#), Some(7));
        assert_eq!(
            line_id(br#"{"type":"x""#, b"\"x\" , \"id\" : 9 }\r"),
            Some(9)
        );
        assert_eq!(line_id(br#"{"type":"x""#, br#"{"a":1,"id":9}}"#), None);
        assert_eq!(line_id(br#"{"a":{"id":3,"#, br#"x"}"#), None);
    }

    #[test]
    fn a_huge_event_is_cut_to_fit() {
        let huge = Event::ToolResult {
            id: "t1".into(),
            output: "y".repeat(20 * 1024 * 1024),
            is_error: false,
        };
        let cut = events::fit(huge);
        assert!(events::size(&cut) <= events::MAX_EVENT);
        let Event::ToolResult { output, .. } = cut else {
            panic!("{cut:?}")
        };
        assert!(output.starts_with("yyy") && output.ends_with("more bytes cut]"));
        let small = text(5);
        assert_eq!(events::fit(small.clone()), small);
    }
}

/// Properties of request lines: any bytes, any split.
#[cfg(test)]
mod props {
    use std::pin::Pin;
    use std::task::{Context, Poll};

    use proptest::prelude::*;
    use tokio::io::{BufReader, ReadBuf};

    use super::*;

    /// A reader that hands out its bytes in the given chunk sizes, in turn.
    struct Chunks {
        data: Vec<u8>,
        at: usize,
        sizes: Vec<usize>,
        turn: usize,
    }

    impl tokio::io::AsyncRead for Chunks {
        fn poll_read(
            mut self: Pin<&mut Self>,
            _: &mut Context<'_>,
            buf: &mut ReadBuf<'_>,
        ) -> Poll<io::Result<()>> {
            let this = &mut *self;
            let size = this.sizes[this.turn % this.sizes.len()].max(1);
            this.turn += 1;
            let end = (this.at + size)
                .min(this.data.len())
                .min(this.at + buf.remaining());
            buf.put_slice(&this.data[this.at..end]);
            this.at = end;
            Poll::Ready(Ok(()))
        }
    }

    #[derive(Debug, PartialEq)]
    enum Seen {
        Text(String),
        TooLong(Option<u64>),
        Error(io::ErrorKind),
    }

    /// Every line `read_line` finds in `data`, split as `sizes` say and
    /// read through a buffer of `capacity` bytes; it stops at an error.
    fn read_all(data: Vec<u8>, sizes: Vec<usize>, capacity: usize) -> Vec<Seen> {
        let chunks = Chunks {
            data,
            at: 0,
            sizes,
            turn: 0,
        };
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        runtime.block_on(async {
            let mut reader = BufReader::with_capacity(capacity, chunks);
            let mut seen = Vec::new();
            loop {
                match read_line(&mut reader).await {
                    Ok(None) => return seen,
                    Ok(Some(Line::Text(t))) => seen.push(Seen::Text(t)),
                    Ok(Some(Line::TooLong(id))) => seen.push(Seen::TooLong(id)),
                    Err(e) => {
                        seen.push(Seen::Error(e.kind()));
                        return seen;
                    }
                }
            }
        })
    }

    /// A line's text: anything but a line break, not ending in CR (which
    /// would read as a CRLF).
    fn text() -> impl Strategy<Value = String> {
        "[^\n]{0,40}".prop_filter("ends in CR", |t| !t.ends_with('\r'))
    }

    fn sizes() -> impl Strategy<Value = Vec<usize>> {
        prop::collection::vec(1usize..64, 1..8)
    }

    proptest! {
        #[test]
        fn lines_are_the_same_however_they_are_split(
            lines in prop::collection::vec((text(), any::<bool>()), 0..8),
            open_end in any::<bool>(),
            sizes in sizes(),
            capacity in 1usize..64,
        ) {
            let mut data = Vec::new();
            let mut want = Vec::new();
            let n = lines.len();
            for (i, (line, crlf)) in lines.into_iter().enumerate() {
                data.extend_from_slice(line.as_bytes());
                // The last line may come without its line break, unless it
                // is empty (then there is no line).
                let last = i + 1 == n;
                if !(last && open_end && !line.is_empty()) {
                    data.extend_from_slice(if crlf { b"\r\n" } else { b"\n" });
                }
                want.push(Seen::Text(line));
            }
            prop_assert_eq!(read_all(data, sizes, capacity), want);
        }

        #[test]
        fn bytes_that_are_not_utf8_are_an_error_wherever_they_are_cut(
            before in text(),
            after in text(),
            bad in prop::sample::select(vec![vec![0xffu8], vec![0xc3], vec![0xed, 0xa0, 0x80], vec![0xf8, 0x88]]),
            sizes in sizes(),
            capacity in 1usize..64,
        ) {
            let mut data = before.into_bytes();
            data.extend_from_slice(&bad);
            data.extend_from_slice(after.as_bytes());
            data.extend_from_slice(b"\n{}\n");
            prop_assert_eq!(
                read_all(data, sizes, capacity),
                vec![Seen::Error(io::ErrorKind::InvalidData)]
            );
        }

        #[test]
        fn parse_never_panics(line in "\\PC{0,200}") {
            let _ = parse(&line);
        }

        #[test]
        fn a_bad_line_is_answered_under_the_id_at_its_start_or_end(
            id in any::<u64>(),
            junk in "[a-z\"{}:, ]{0,30}",
            at_start in any::<bool>(),
        ) {
            // A control character outside a string: never JSON.
            let line = if at_start {
                format!("{{\"id\":{id},\u{1}{junk}")
            } else {
                format!("{{{junk}\u{1},\"id\":{id}}}")
            };
            prop_assert_eq!(parse(&line).map_err(|(id, _)| id).err(), Some(Some(id)));
        }

        #[test]
        fn an_encoded_request_parses_back_the_same(
            id in any::<u64>(),
            protocol in any::<u32>(),
            client in "\\PC{0,20}",
            version in "\\PC{0,20}",
            nonce in "[0-9a-f]{0,32}",
        ) {
            let message = ClientMessage::Hello {
                id,
                protocol,
                min_protocol: None,
                client,
                version,
                nonce,
                declaration: None,
            };
            let line = encode(&message);
            let line = line.strip_suffix('\n').unwrap();
            prop_assert_eq!(parse(line).ok(), Some(message));
        }
    }

    proptest! {
        // Lines over the limit are 16 MiB: a few cases.
        #![proptest_config(ProptestConfig::with_cases(4))]

        #[test]
        fn a_line_over_the_limit_is_skipped_whatever_the_split(
            id in any::<u64>(),
            sizes in prop::collection::vec(1usize..(1 << 20), 1..4),
            capacity in 1usize..8192,
            next in text(),
        ) {
            let mut data = br#"{"type":"session.send","text":""#.to_vec();
            data.resize(data.len() + MAX_LINE, b'x');
            data.extend_from_slice(format!("\",\"id\":{id}}}\n{next}\n").as_bytes());
            prop_assert_eq!(
                read_all(data, sizes, capacity),
                vec![Seen::TooLong(Some(id)), Seen::Text(next)]
            );
        }
    }
}

/// Connections for tests of what is sent to a client.
#[cfg(test)]
pub(crate) mod testing {
    use super::*;

    /// What is queued for a test connection.
    pub(crate) struct Lines(pub(super) mpsc::UnboundedReceiver<Outgoing>);

    impl Lines {
        /// The messages queued since the last take.
        pub(crate) fn take(&mut self) -> Vec<Value> {
            let mut lines = Vec::new();
            while let Ok(outgoing) = self.0.try_recv() {
                if let Outgoing::Line(line) = outgoing {
                    lines.push(serde_json::from_str(line.trim_end()).unwrap_or(Value::Null));
                }
            }
            lines
        }
    }

    /// Connection `id`, a protocol-8 client granted `caps` whose
    /// declaration's `view` is `view`, and what is queued for it.
    pub(crate) fn viewer(id: u64, caps: &[&str], view: Value) -> (Conn, Lines) {
        client(id, "qa", 8, caps, view)
    }

    /// [`viewer`], but a `tui` client: a window.
    pub(crate) fn window(id: u64, caps: &[&str], view: Value) -> (Conn, Lines) {
        client(id, "tui", 8, caps, view)
    }

    /// Connection `id`, a `kind` client on protocol `protocol` granted
    /// `caps` whose declaration's `view` is `view`, and what is queued for
    /// it.
    pub(crate) fn client(
        id: u64,
        kind: &str,
        protocol: u32,
        caps: &[&str],
        view: Value,
    ) -> (Conn, Lines) {
        let (outbox, queue) = mpsc::unbounded_channel();
        let conn = Conn {
            id,
            outbox,
            backlog: Arc::new(Backlog {
                waiting: AtomicUsize::new(0),
                over_since: AtomicU64::new(0),
                start: Instant::now(),
                stalled: Notify::new(),
                stall: STALL,
            }),
            info: Arc::default(),
            told_update: Arc::default(),
            gone: Arc::default(),
            size: Arc::default(),
            presence: Arc::default(),
        };
        let declaration: Result<ClientDeclaration, _> = serde_json::from_value(json!({
            "kind":kind,"name":"h7-qa","version":"0.5.0","caps":caps,
            "instance":"0123456789abcdef","view":view}));
        let info = ClientInfo {
            conn: id,
            declaration: declaration.unwrap_or_else(|e| panic!("a test declaration: {e}")),
            protocol,
            caps: CapSet::grant(caps),
            connected_ms: 0,
        };
        assert!(conn.info.set(info).is_ok());
        (conn, Lines(queue))
    }
}

#[cfg(test)]
mod view_tests {
    use h7_protocol::ServerMessage;
    use h7_protocol::view::{MAX_MOUNT_BYTES, MAX_NESTING, MAX_TREE_NESTING, Node, Surface};

    use super::*;

    /// A protocol-8 connection granted `caps`, and what is queued for it.
    fn viewer(caps: &[&str]) -> (Conn, mpsc::UnboundedReceiver<Outgoing>) {
        let (conn, lines) = testing::viewer(1, caps, json!({"components":["Text"]}));
        (conn, lines.0)
    }

    /// A `kind` client on protocol `protocol` granted `caps`, and what is
    /// queued for it.
    fn connected(
        kind: &str,
        protocol: u32,
        caps: &[&str],
    ) -> (Conn, mpsc::UnboundedReceiver<Outgoing>) {
        let view = json!({"components":["Text"]});
        let (conn, lines) = testing::client(1, kind, protocol, caps, view);
        (conn, lines.0)
    }

    fn sent(queue: &mut mpsc::UnboundedReceiver<Outgoing>) -> Vec<String> {
        let mut lines = Vec::new();
        while let Ok(outgoing) = queue.try_recv() {
            if let Outgoing::Line(line) = outgoing {
                lines.push(line.to_string());
            }
        }
        lines
    }

    fn mount(tree: Node) -> ServerMessage {
        ServerMessage::ViewMount {
            view: "v".into(),
            window: 1,
            surface: Surface::Screen {
                title: None,
                keys: Vec::new(),
            },
            rev: 1,
            tree,
        }
    }

    /// A mount whose JSON is `bytes` long.
    fn mount_of(bytes: usize) -> ServerMessage {
        let text = |n: usize| mount(Node::new("Text").prop("text", json!("x".repeat(n))));
        let empty = encode(&text(0)).len() - 1;
        text(bytes - empty)
    }

    /// A mount of a tree `levels` deep.
    fn deep(levels: usize) -> ServerMessage {
        let tree = (1..levels).fold(Node::new("Text"), |inner, _| {
            Node::new("Column").child(inner)
        });
        mount(tree)
    }

    /// The view `message`, a mount, mounts.
    fn mounted_by(message: ServerMessage) -> view::Mounted {
        let ServerMessage::ViewMount {
            view,
            window,
            surface,
            rev,
            tree,
        } = message
        else {
            unreachable!()
        };
        view::Mounted {
            view,
            window,
            surface,
            rev,
            tree,
        }
    }

    #[test]
    fn view_messages_go_only_to_a_client_with_view() {
        let unmount = || ServerMessage::ViewUnmount { view: "v".into() };
        let set = || view::Op::Set {
            path: vec![],
            props: [("text".to_string(), json!("y"))].into(),
        };
        let view = mounted_by(mount_of(1000));
        // Without `view`: nothing is sent, and that is no error; the view
        // still moves to its next rev.
        let (conn, mut queue) = viewer(&["lanes"]);
        conn.send(mount_of(1000));
        assert_eq!(conn.mount_view(&view), Ok(()));
        let next = conn.patch_view(&view, vec![set()], None).unwrap();
        assert_eq!(next.rev, 2);
        conn.send(unmount());
        assert!(sent(&mut queue).is_empty());
        // A view too large is refused all the same.
        let refused = conn.mount_view(&mounted_by(mount_of(MAX_MOUNT_BYTES + 1)));
        assert!(matches!(refused, Err(ViewRefused::TooLarge(_))));
        let (conn, mut queue) = viewer(&["view"]);
        conn.send(mount_of(1000));
        assert_eq!(conn.mount_view(&view), Ok(()));
        assert_eq!(conn.patch_view(&view, vec![set()], None), Ok(next));
        conn.send(unmount());
        assert_eq!(sent(&mut queue).len(), 4);
    }

    /// The plugin-UI notices among `lines`.
    fn told(lines: &[String]) -> usize {
        lines
            .iter()
            .filter(|line| {
                matches!(
                    serde_json::from_str(line),
                    Ok(ServerMessage::Ui {
                        session_id: None,
                        piece: UiPiece::Notice { level: h7_protocol::Level::Warn, ref text },
                        ..
                    }) if text.contains("plugin UI needs an update")
                )
            })
            .count()
    }

    #[test]
    fn an_older_window_is_told_once_that_plugin_ui_needs_an_update() {
        let view = mounted_by(mount_of(1000));
        let set = || view::Op::Set {
            path: vec![],
            props: [("text".to_string(), json!("y"))].into(),
        };
        for protocol in [6, 7] {
            let (conn, mut queue) = connected("tui", protocol, &["lanes"]);
            // An unmount alone, or a mount refused, says nothing.
            conn.send(ServerMessage::ViewUnmount { view: "v".into() });
            let refused = conn.mount_view(&mounted_by(mount_of(MAX_MOUNT_BYTES + 1)));
            assert!(matches!(refused, Err(ViewRefused::TooLarge(_))));
            assert!(sent(&mut queue).is_empty());
            // The first mount it cannot draw tells it, once; no view
            // message goes, and the view still moves on.
            conn.send(mount_of(1000));
            assert_eq!(conn.mount_view(&view), Ok(()));
            assert_eq!(conn.patch_view(&view, vec![set()], None).unwrap().rev, 2);
            conn.send(ServerMessage::ViewUnmount { view: "v".into() });
            let lines = sent(&mut queue);
            assert_eq!(lines.len(), 1, "protocol {protocol}: {lines:?}");
            assert_eq!(told(&lines), 1, "protocol {protocol}: {lines:?}");
            // Clones share the connection, so share the notice too.
            conn.clone().send(mount_of(1000));
            assert!(sent(&mut queue).is_empty());
        }
    }

    #[test]
    fn only_an_older_window_is_told_that_plugin_ui_needs_an_update() {
        // A protocol-8 window without `view` chose not to draw plugin
        // UI; a protocol-7 client that is not a window has no person to
        // tell; one with `view` draws the view.
        for (kind, protocol, caps, lines) in [
            ("tui", 8, &["lanes"][..], 0),
            ("qa", 7, &["lanes"][..], 0),
            ("debug", 7, &["debug"][..], 0),
            ("tui", 8, &["view"][..], 1),
        ] {
            let (conn, mut queue) = connected(kind, protocol, caps);
            conn.send(mount_of(1000));
            let sent = sent(&mut queue);
            assert_eq!(sent.len(), lines, "{kind} {protocol}: {sent:?}");
            assert_eq!(told(&sent), 0, "{kind} {protocol}: {sent:?}");
        }
    }

    #[test]
    fn a_view_line_may_be_max_line_long_without_its_newline() {
        let patch = |n: usize| ServerMessage::ViewPatch {
            view: "v".into(),
            rev: 2,
            ops: vec![view::Op::Set {
                path: vec![],
                props: [("text".to_string(), json!("x".repeat(n)))].into(),
            }],
            surface: None,
        };
        let empty = encode(&patch(0)).len() - 1;
        let fits = patch(MAX_LINE - empty);
        let line = encode(&fits);
        assert_eq!(line.len(), MAX_LINE + 1, "the JSON and its newline");
        assert_eq!(view_fits(&fits, &line), Ok(()));
        let over = patch(MAX_LINE - empty + 1);
        assert!(view_fits(&over, &encode(&over)).is_err());
    }

    #[test]
    fn a_patch_goes_only_through_patch_view() {
        // A raw patch skips the check of the view it leaves: not sent.
        let (conn, mut queue) = viewer(&["view"]);
        conn.send(ServerMessage::ViewPatch {
            view: "v".into(),
            rev: 2,
            ops: vec![],
            surface: None,
        });
        assert!(sent(&mut queue).is_empty());
    }

    #[test]
    fn a_view_message_over_max_line_is_refused() {
        let (conn, mut queue) = viewer(&["view"]);
        let huge = || json!("x".repeat(MAX_LINE + 1));
        // A mount too long for a line.
        let tree = Node::new("Text").prop("text", huge());
        let refused = conn.send_view(mount(tree)).unwrap_err();
        assert!(matches!(refused, ViewRefused::TooLarge(_)), "{refused}");
        // A patch too long for a line, though the view it leaves is small:
        // refused, and the view's rev does not move.
        let view = view::Mounted {
            view: "v".into(),
            window: 1,
            surface: Surface::Screen {
                title: None,
                keys: Vec::new(),
            },
            rev: 1,
            tree: Node::new("Text"),
        };
        let set = |text: Value| view::Op::Set {
            path: vec![],
            props: [("text".to_string(), text)].into(),
        };
        let refused = conn
            .patch_view(&view, vec![set(huge()), set(json!("x"))], None)
            .unwrap_err();
        assert!(matches!(refused, ViewRefused::TooLarge(_)), "{refused}");
        assert!(sent(&mut queue).is_empty());
    }

    #[test]
    fn a_mount_over_256_kib_is_not_sent() {
        let (conn, mut queue) = viewer(&["view"]);
        assert_eq!(
            conn.mount_view(&mounted_by(mount_of(MAX_MOUNT_BYTES))),
            Ok(())
        );
        let lines = sent(&mut queue);
        assert_eq!(lines.len(), 1);
        assert_eq!(
            lines[0].len(),
            MAX_MOUNT_BYTES + 1,
            "the JSON and its newline"
        );
        // Refused to the producer, which tells the plugin.
        let refused = conn
            .mount_view(&mounted_by(mount_of(MAX_MOUNT_BYTES + 1)))
            .unwrap_err();
        assert!(matches!(refused, ViewRefused::TooLarge(_)), "{refused}");
        assert!(refused.to_string().starts_with("h7/view_too_large: "));
        assert!(sent(&mut queue).is_empty());
        // Through `send`, only logged.
        conn.send(mount_of(MAX_MOUNT_BYTES + 1));
        assert!(sent(&mut queue).is_empty());
    }

    #[test]
    fn a_mount_too_deep_to_read_is_not_sent() {
        // Two levels of JSON a node.
        let deepest = MAX_TREE_NESTING / 2;
        let (conn, mut queue) = viewer(&["view"]);
        conn.send(deep(deepest));
        let lines = sent(&mut queue);
        assert_eq!(lines.len(), 1);
        assert!(view::nesting(&lines[0]) <= MAX_NESTING);
        // What is sent, a client reads.
        let read: Value = serde_json::from_str(&lines[0]).unwrap();
        assert!(serde_json::from_value::<ServerMessage>(read).is_ok());
        conn.send(deep(deepest + 1));
        assert!(sent(&mut queue).is_empty());
    }

    #[test]
    fn a_tree_that_mounts_is_also_sent_in_a_patch() {
        let (conn, mut queue) = viewer(&["view"]);
        for levels in [MAX_TREE_NESTING / 2, MAX_TREE_NESTING / 2 + 1] {
            let ServerMessage::ViewMount { tree, .. } = deep(levels) else {
                unreachable!()
            };
            let fits = levels == MAX_TREE_NESTING / 2;
            conn.send(mount(tree.clone()));
            assert_eq!(sent(&mut queue).len(), usize::from(fits), "{levels}: mount");
            let patch = conn.send_view(ServerMessage::ViewPatch {
                view: "v".into(),
                rev: 2,
                ops: vec![view::Op::Replace {
                    path: vec![],
                    node: tree,
                }],
                surface: None,
            });
            assert_eq!(sent(&mut queue).len(), usize::from(fits), "{levels}: patch");
            assert_eq!(patch.is_ok(), fits, "{levels}: {patch:?}");
            if let Err(why) = patch {
                assert!(matches!(why, ViewRefused::TooLarge(_)), "{why}");
                assert!(why.to_string().starts_with("h7/view_too_large: "));
            }
        }
    }

    /// The view `deep(levels)` mounts, at rev 1.
    fn mounted(levels: usize) -> view::Mounted {
        let ServerMessage::ViewMount { tree, .. } = deep(levels) else {
            unreachable!()
        };
        view::Mounted {
            view: "v".into(),
            window: 1,
            surface: Surface::Screen {
                title: None,
                keys: Vec::new(),
            },
            rev: 1,
            tree,
        }
    }

    #[test]
    fn a_patch_that_leaves_a_view_too_deep_to_mount_is_refused() {
        let deepest = MAX_TREE_NESTING / 2;
        let (conn, mut queue) = viewer(&["view"]);
        let view = mounted(deepest);
        // A shallow insert under the deepest node: the patch itself is
        // small, but the tree it leaves could not be mounted on resync.
        let insert = view::Op::Insert {
            path: vec![0; deepest - 1],
            index: 0,
            node: Node::new("Text"),
        };
        let refused = conn.patch_view(&view, vec![insert], None).unwrap_err();
        assert!(matches!(refused, ViewRefused::TooLarge(_)), "{refused}");
        assert!(sent(&mut queue).is_empty());
        // One that leaves it as deep goes, and the view moves to rev 2.
        let set = view::Op::Set {
            path: vec![0; deepest - 1],
            props: [("text".to_string(), json!("x"))].into(),
        };
        let next = conn.patch_view(&view, vec![set], None).unwrap();
        assert_eq!(next.rev, 2);
        assert_eq!(sent(&mut queue).len(), 1);
        // An op that does not fit is refused too, and nothing is sent.
        let remove = view::Op::Remove { path: vec![] };
        let refused = conn.patch_view(&next, vec![remove], None).unwrap_err();
        assert!(matches!(refused, ViewRefused::Op(_)), "{refused}");
        assert!(sent(&mut queue).is_empty());
    }

    #[test]
    fn a_patch_that_leaves_a_view_over_256_kib_is_refused() {
        let (conn, mut queue) = viewer(&["view"]);
        let view = view::Mounted {
            view: "v".into(),
            window: 1,
            surface: Surface::Screen {
                title: None,
                keys: Vec::new(),
            },
            rev: 1,
            tree: Node::new("Column"),
        };
        let text = |n: usize| view::Op::Insert {
            path: vec![],
            index: 0,
            node: Node::new("Text").prop("text", json!("x".repeat(n))),
        };
        let next = conn.patch_view(&view, vec![text(MAX_MOUNT_BYTES / 2)], None);
        assert!(next.is_ok());
        let refused = conn.patch_view(&next.unwrap(), vec![text(MAX_MOUNT_BYTES / 2)], None);
        assert!(
            matches!(refused, Err(ViewRefused::TooLarge(_))),
            "{refused:?}"
        );
        assert_eq!(sent(&mut queue).len(), 1);
    }

    #[test]
    fn a_mount_for_another_window_or_an_unknown_surface_is_refused() {
        let (conn, mut queue) = viewer(&["view"]);
        let mut view = mounted_by(mount_of(1000));
        view.window = 2;
        let refused = conn.mount_view(&view).unwrap_err();
        assert!(matches!(refused, ViewRefused::Invalid(_)), "{refused}");
        let mut view = mounted_by(mount_of(1000));
        view.surface = Surface::Other;
        let refused = conn.mount_view(&view).unwrap_err();
        assert!(matches!(refused, ViewRefused::Invalid(_)), "{refused}");
        // Through `send`, only logged.
        conn.send(view.mount());
        assert!(sent(&mut queue).is_empty());
    }

    #[test]
    fn a_patch_to_an_unknown_surface_is_refused() {
        let (conn, mut queue) = viewer(&["view"]);
        let view = view::Mounted {
            surface: Surface::Other,
            ..mounted_by(mount_of(1000))
        };
        // Other to Other passes `Mounted::patch`, but no client reads it:
        // refused, and the view's rev does not move.
        let refused = conn
            .patch_view(&view, vec![], Some(Surface::Other))
            .unwrap_err();
        assert!(matches!(refused, ViewRefused::Invalid(_)), "{refused}");
        assert!(sent(&mut queue).is_empty());
    }

    #[test]
    fn a_patch_that_keeps_another_window_or_an_unknown_surface_is_refused() {
        let (conn, mut queue) = viewer(&["view"]);
        // The patch has no window and no surface, but the view it leaves
        // could not be mounted again on `view.resync`.
        let view = view::Mounted {
            window: 2,
            ..mounted_by(mount_of(1000))
        };
        let refused = conn.patch_view(&view, vec![], None).unwrap_err();
        assert!(matches!(refused, ViewRefused::Invalid(_)), "{refused}");
        let view = view::Mounted {
            surface: Surface::Other,
            ..mounted_by(mount_of(1000))
        };
        let refused = conn.patch_view(&view, vec![], None).unwrap_err();
        assert!(matches!(refused, ViewRefused::Invalid(_)), "{refused}");
        assert!(sent(&mut queue).is_empty());
    }
}
