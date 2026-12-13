//! AgentTunnel: the one way messages move between sessions, plugins and the
//! user. The router lives here; what a session does with a message it is
//! handed (its tunnel queue, its inbox, the turn boundary) lives in
//! `session.rs`, and plugin and mailbox inboxes in [`store`].
//!
//! # Addresses
//!
//! `session:<id>` (a bare `<id>` too), `@<role>` (the one live session of the
//! sender's project with that `role` label, resolved at send time),
//! `plugin:<name>`, `box:<scope>/<mailbox>/<to>` and `user`.
//!
//! # Delivery
//!
//! A message is a **turn** message (the target should act on it) or an
//! **inbox** message. Into a session, a turn message starts a turn at once if
//! the session is idle; otherwise it waits in the session's tunnel queue
//! until the turn in flight ends. Then, if the user has a message queued, the
//! user's message goes first and every waiting envelope is prepended to it as
//! context; otherwise all waiting envelopes run as one batched turn. Plugins,
//! boxes and the user only ever receive inbox messages.
//!
//! # Asks
//!
//! Every ask is answered exactly once: by the agent (`h7_reply`), by H7 at
//! the end of the turn that delivered it (the **auto-reply**, from the turn's
//! final text: the fix for a review verdict that never reached the session
//! that asked), or by expiry (the asker's timeout, interrupt or exit). A reply
//! that comes after the asker stopped waiting goes to the asker's inbox.
//!
//! A wait-for graph (asker -> target, for each open ask and `h7_wait`) refuses
//! an ask or a wait that would close a cycle.
//!
//! # Locking
//!
//! The router's mutex is never held across an `.await`, and never while a
//! session's lock is taken: it decides under its own lock, releases it, then
//! records in the sessions one at a time (the sender first, then the target).

pub(crate) mod methods;
pub mod store;
#[cfg(test)]
mod tests;
pub mod tools;

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use h7_protocol::event::{AgentEvent, NoticeLevel};
use h7_protocol::tunnel::{
    AcceptPolicy, BODY_BYTES, DATA_BYTES, Direction, Envelope, MAX_HOPS, MessageKind,
    SUBJECT_CHARS, StoredEnvelope, TunnelActivity, TunnelStatusKind, USER, Via,
};
use serde_json::{Value, json};
use tokio::sync::{broadcast, oneshot};
use tracing::instrument::WithSubscriber;

use crate::session::{Registry, Session, find_session, live_sessions};
use crate::snapshot::OpenAskState;
use store::TunnelStore;

/// Tunnel sends one session may make in one turn.
pub const SENDS_PER_TURN: u32 = 20;
/// Asks one session may have open at once.
pub const OPEN_ASKS: usize = 6;
/// Envelopes the whole server accepts per minute.
pub const SERVER_PER_MINUTE: usize = 600;
/// Envelopes kept for `tunnel.thread`, `tunnel.recent` and `/tunnel`.
pub const RECENT: usize = 1000;
/// What an `on_done` notification carries of the target's final text.
pub const DONE_BYTES: usize = 4 * 1024;
/// The longest and the default wait of an ask.
pub const ASK_MAX: Duration = Duration::from_secs(1800);
pub const ASK_DEFAULT: Duration = Duration::from_secs(600);
/// Answered or expired asks remembered (for late replies) at most.
const ASKS_REMEMBERED: usize = 1000;
/// Activity a slow listener may fall behind by.
const ACTIVITY_CAPACITY: usize = 256;

/// Why a tunnel call failed.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum TunnelError {
    #[error("{0}")]
    NotFound(String),
    #[error("{0}")]
    Exited(String),
    #[error("{0}")]
    Limit(String),
    #[error("{0}")]
    Timeout(String),
    #[error("{0}")]
    Refused(String),
    #[error("{0}")]
    Deadlock(String),
    #[error("{0}")]
    Invalid(String),
    #[error("{0}")]
    Expired(String),
    #[error("the server is shutting down")]
    ShuttingDown,
}

impl TunnelError {
    /// The error code agents and plugins see (`not_found`, `refused`, ...).
    pub fn code(&self) -> &'static str {
        match self {
            Self::NotFound(_) => "not_found",
            Self::Exited(_) => "exited",
            Self::Limit(_) => "limit",
            Self::Timeout(_) => "timeout",
            Self::Refused(_) => "refused",
            Self::Deadlock(_) => "deadlock",
            Self::Invalid(_) => "invalid_argument",
            Self::Expired(_) => "expired",
            Self::ShuttingDown => "shutting_down",
        }
    }
}

/// How a message should reach a session.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Deliver {
    #[default]
    Turn,
    Inbox,
}

impl Deliver {
    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "turn" => Some(Self::Turn),
            "inbox" => Some(Self::Inbox),
            _ => None,
        }
    }
}

/// What the sender of a turn message hears when the turn that delivered it ends.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OnDone {
    /// A `System` envelope in the sender's inbox.
    #[default]
    Inbox,
    /// The same envelope as a turn message (it counts a hop).
    Wake,
    None,
}

impl OnDone {
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }

    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "inbox" => Some(Self::Inbox),
            "wake" => Some(Self::Wake),
            "none" => Some(Self::None),
            _ => None,
        }
    }
}

/// A message to send. `from` is an address (`session:<id>`, `plugin:<name>`,
/// `user`); the caller vouches for it (the bridge token, the plugin's name,
/// the window).
#[derive(Debug, Clone, Default)]
pub struct Outgoing {
    pub from: String,
    pub to: String,
    pub body: String,
    pub subject: Option<String>,
    pub data: Option<Value>,
    pub reply_to: Option<String>,
    pub deliver: Deliver,
    pub on_done: OnDone,
    /// A plugin's causal hop (the envelope its running handler answers);
    /// sessions and the user get theirs from H7.
    pub hop: Option<u32>,
}

impl Outgoing {
    pub fn new(from: impl Into<String>, to: impl Into<String>, body: impl Into<String>) -> Self {
        Self {
            from: from.into(),
            to: to.into(),
            body: body.into(),
            ..Self::default()
        }
    }
}

/// What a send returns.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sent {
    pub id: String,
    pub correlation: String,
    pub via: Via,
}

/// A tunnel message handed to a session, with what its sender asked for.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Incoming {
    pub envelope: Envelope,
    pub on_done: OnDone,
    /// What the agent reads (see [`render`]).
    pub text: String,
}

/// What the end of a turn tells the router.
#[derive(Debug, Clone)]
pub(crate) struct TurnEnded {
    pub session: String,
    pub turn: Option<u64>,
    pub is_error: bool,
    /// The turn's final text: its `TurnCompleted.result`, else the last final `AssistantText`.
    pub text: Option<String>,
    pub incoming: Vec<Incoming>,
}

/// A recent envelope and what became of it.
#[derive(Debug, Clone, PartialEq)]
pub struct RecentEnvelope {
    pub envelope: Envelope,
    pub status: TunnelStatusKind,
    pub via: Option<Via>,
}

struct OpenAsk {
    envelope: Envelope,
    /// `None` once the asker stopped waiting; a reply then goes to its inbox.
    waiter: Option<oneshot::Sender<Result<Envelope, TunnelError>>>,
    opened: Instant,
    /// An ask taken back after a restart: the tool call that waited is gone,
    /// but the asker still waits until then, and a reply that comes in time
    /// reaches it as a turn message.
    resumed_until: Option<Instant>,
}

impl OpenAsk {
    /// Whether the asker still waits for the reply.
    fn waiting(&self) -> bool {
        self.waiter.is_some() || self.resumed_until.is_some_and(|d| Instant::now() < d)
    }

    /// The asker -> target edge of the wait-for graph, when both are sessions.
    fn edge(&self) -> Option<(String, String)> {
        match (
            Address::parse(&self.envelope.from),
            Address::parse(&self.envelope.to),
        ) {
            (Ok(Address::Session(asker)), Ok(Address::Session(target))) => Some((asker, target)),
            _ => None,
        }
    }
}

#[derive(Default)]
struct TunnelState {
    /// By ask id, until answered.
    asks: HashMap<String, OpenAsk>,
    /// The wait-for graph: session id -> the session ids it waits on (one
    /// entry per open ask or `h7_wait`).
    waits: HashMap<String, Vec<String>>,
    recent: VecDeque<RecentEnvelope>,
    /// When the server accepted each envelope of the last minute.
    accepted: VecDeque<Instant>,
}

impl TunnelState {
    fn recent_mut(&mut self, id: &str) -> Option<&mut RecentEnvelope> {
        self.recent.iter_mut().rev().find(|r| r.envelope.id == id)
    }

    fn recent(&self, id: &str) -> Option<&RecentEnvelope> {
        self.recent.iter().rev().find(|r| r.envelope.id == id)
    }

    fn remember(&mut self, envelope: Envelope, status: TunnelStatusKind, via: Option<Via>) {
        if self.recent.len() >= RECENT {
            self.recent.pop_front();
        }
        self.recent.push_back(RecentEnvelope {
            envelope,
            status,
            via,
        });
    }

    fn add_wait(&mut self, from: &str, to: &str) {
        self.waits
            .entry(from.to_owned())
            .or_default()
            .push(to.to_owned());
    }

    fn remove_wait(&mut self, from: &str, to: &str) {
        if let Some(targets) = self.waits.get_mut(from) {
            if let Some(index) = targets.iter().position(|t| t == to) {
                targets.remove(index);
            }
            if targets.is_empty() {
                self.waits.remove(from);
            }
        }
    }

    /// The chain from `start` to `goal` through the wait-for graph, if any
    /// (`[start, ..., goal]`).
    fn path(&self, start: &str, goal: &str) -> Option<Vec<String>> {
        let mut stack = vec![vec![start.to_owned()]];
        let mut seen = vec![start.to_owned()];
        while let Some(path) = stack.pop() {
            let Some(last) = path.last() else { continue };
            if last == goal {
                return Some(path);
            }
            for next in self.waits.get(last).into_iter().flatten() {
                if !seen.contains(next) {
                    seen.push(next.clone());
                    let mut longer = path.clone();
                    longer.push(next.clone());
                    stack.push(longer);
                }
            }
        }
        None
    }

    fn open_asks_of(&self, asker: &str) -> usize {
        self.asks
            .values()
            .filter(|a| a.envelope.from == asker && a.waiter.is_some())
            .count()
    }

    fn forget_old_asks(&mut self) {
        if self.asks.len() <= ASKS_REMEMBERED {
            return;
        }
        let mut done: Vec<(Instant, String)> = self
            .asks
            .iter()
            .filter(|(_, a)| !a.waiting())
            .map(|(id, a)| (a.opened, id.clone()))
            .collect();
        done.sort();
        for (_, id) in done.into_iter().take(self.asks.len() - ASKS_REMEMBERED) {
            self.asks.remove(&id);
        }
    }

    fn rate_check(&mut self) -> Result<(), TunnelError> {
        let now = Instant::now();
        while self
            .accepted
            .front()
            .is_some_and(|at| now.duration_since(*at) >= Duration::from_secs(60))
        {
            self.accepted.pop_front();
        }
        if self.accepted.len() >= SERVER_PER_MINUTE {
            return Err(TunnelError::Limit(format!(
                "the server accepts at most {SERVER_PER_MINUTE} tunnel messages per minute"
            )));
        }
        self.accepted.push_back(now);
        Ok(())
    }
}

/// A parsed address.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Address {
    Session(String),
    Role(String),
    Plugin(String),
    Box(String),
    User,
}

impl Address {
    /// Parses `text`; a bare word is a session id.
    pub fn parse(text: &str) -> Result<Self, TunnelError> {
        let bad = || TunnelError::Invalid(format!("not an H7 address: '{text}'"));
        let word = |s: &str| {
            !s.is_empty()
                && s.chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
        };
        if text == USER {
            return Ok(Self::User);
        }
        if let Some(id) = text.strip_prefix("session:") {
            return word(id)
                .then(|| Self::Session(id.to_owned()))
                .ok_or_else(bad);
        }
        if let Some(role) = text.strip_prefix('@') {
            return word(role)
                .then(|| Self::Role(role.to_owned()))
                .ok_or_else(bad);
        }
        if let Some(name) = text.strip_prefix("plugin:") {
            return word(name)
                .then(|| Self::Plugin(name.to_owned()))
                .ok_or_else(bad);
        }
        if let Some(path) = text.strip_prefix("box:") {
            let parts: Vec<&str> = path.split('/').collect();
            let ok = parts.len() == 3
                && parts.iter().all(|p| {
                    !p.is_empty() && !p.chars().any(|c| c.is_control() || c.is_whitespace())
                });
            return ok.then(|| Self::Box(path.to_owned())).ok_or_else(bad);
        }
        word(text)
            .then(|| Self::Session(text.to_owned()))
            .ok_or_else(bad)
    }

    /// The canonical form.
    pub fn render(&self) -> String {
        match self {
            Self::Session(id) => format!("session:{id}"),
            Self::Role(role) => format!("@{role}"),
            Self::Plugin(name) => format!("plugin:{name}"),
            Self::Box(path) => format!("box:{path}"),
            Self::User => USER.to_owned(),
        }
    }

    pub fn session_id(&self) -> Option<&str> {
        match self {
            Self::Session(id) => Some(id),
            _ => None,
        }
    }
}

/// Whether the user lets H7 answer approvals of one class of tunnel tools
/// itself (`[tunnel] auto_approve` in `config.toml`).
pub type AutoApprove = Arc<dyn Fn(tools::Class) -> bool + Send + Sync>;

/// How H7 reads the user's grants for messages into sessions that do not
/// ask: a plugin's `allow_modes` and `[tunnel] trust_unasked`, from
/// `config.toml` at each use.
pub trait ModeGrants: Send + Sync {
    fn allowed_modes(&self, plugin: &str) -> Vec<String>;
    fn trust_unasked(&self) -> bool;
}

/// The router. Shared by the session manager and every session.
pub struct Tunnel {
    registry: Weak<Mutex<Registry>>,
    state: Mutex<TunnelState>,
    activity: broadcast::Sender<TunnelActivity>,
    store: TunnelStore,
    auto_approve: Mutex<Option<AutoApprove>>,
    mode_grants: Mutex<Option<Arc<dyn ModeGrants>>>,
    waker: Mutex<Option<Waker>>,
}

/// Respawns a suspended session (by id) that a turn message was delivered to.
pub type Waker = Arc<dyn Fn(String) + Send + Sync>;

/// Runs the built-in tools for the fake backend, in process.
pub(crate) struct BuiltinTools(pub(crate) Weak<Tunnel>);

#[async_trait::async_trait]
impl crate::backend::ToolRunner for BuiltinTools {
    async fn call_tool(
        &self,
        session_id: &str,
        name: &str,
        input: Value,
    ) -> h7_protocol::plugin::ToolCallResult {
        match self.0.upgrade() {
            Some(tunnel) => tunnel.call_tool(session_id, name, input).await,
            None => h7_protocol::plugin::ToolCallResult {
                text: "the server is shutting down".into(),
                is_error: true,
            },
        }
    }
}

impl Tunnel {
    pub(crate) fn new(registry: Weak<Mutex<Registry>>, store: TunnelStore) -> Self {
        Self {
            registry,
            state: Mutex::new(TunnelState::default()),
            activity: broadcast::channel(ACTIVITY_CAPACITY).0,
            store,
            auto_approve: Mutex::new(None),
            mode_grants: Mutex::new(None),
            waker: Mutex::new(None),
        }
    }

    /// Sets how a suspended session is respawned when a turn message
    /// reaches it (the session manager's `resume`, from whoever owns it).
    pub fn set_waker(&self, waker: Waker) {
        *self.waker.lock().unwrap_or_else(PoisonError::into_inner) = Some(waker);
    }

    fn wake(&self, id: &str) {
        let waker = self
            .waker
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        match waker {
            Some(waker) => waker(id.to_owned()),
            None => {
                tracing::debug!(session_id = %id, "a turn message waits for a suspended session")
            }
        }
    }

    /// Sets how H7 learns the user's `[tunnel] auto_approve`.
    pub fn set_auto_approve(&self, auto_approve: AutoApprove) {
        *self
            .auto_approve
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(auto_approve);
    }

    /// Sets how H7 learns the user's grants for sessions that do not ask.
    pub fn set_mode_grants(&self, grants: Arc<dyn ModeGrants>) {
        *self
            .mode_grants
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(grants);
    }

    /// The user's grants (none without a configuration).
    pub(crate) fn mode_grants(&self) -> Option<Arc<dyn ModeGrants>> {
        self.mode_grants
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// The creator of live session `id`, if there is one.
    pub(crate) fn creator_of(&self, id: &str) -> Option<h7_protocol::methods::Origin> {
        self.session(id).map(|s| s.creator())
    }

    /// True if the user lets H7 approve calls of tunnel tool `tool` itself.
    pub fn auto_approved(&self, tool: &str) -> bool {
        let Some(class) = tools::class(tool) else {
            return false;
        };
        let check = self
            .auto_approve
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        check.is_some_and(|check| check(class))
    }

    fn lock(&self) -> MutexGuard<'_, TunnelState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn session(&self, id: &str) -> Option<Arc<Session>> {
        find_session(&*self.registry.upgrade()?, id)
    }

    /// Plugin and mailbox inboxes.
    pub fn store(&self) -> &TunnelStore {
        &self.store
    }

    /// Every accepted envelope and every status change, server-wide.
    pub fn activity(&self) -> broadcast::Receiver<TunnelActivity> {
        self.activity.subscribe()
    }

    /// The last `limit` envelopes, oldest first, with their status.
    pub fn recent(&self, limit: usize) -> Vec<RecentEnvelope> {
        let state = self.lock();
        let skip = state.recent.len().saturating_sub(limit);
        state.recent.iter().skip(skip).cloned().collect()
    }

    /// The recent envelopes of one thread, oldest first.
    pub fn thread(&self, correlation: &str) -> Vec<Envelope> {
        self.lock()
            .recent
            .iter()
            .filter(|r| r.envelope.correlation == correlation)
            .map(|r| r.envelope.clone())
            .collect()
    }

    /// The sessions `session` waits on in an ask or `h7_wait`.
    pub fn waiting_on(&self, session: &str) -> Vec<String> {
        let mut targets = self.lock().waits.get(session).cloned().unwrap_or_default();
        targets.dedup();
        targets
    }

    fn announce(&self, envelope: &Envelope, via: Option<Via>, status: TunnelStatusKind) {
        // An error only means nobody listens.
        let _ = self.activity.send(TunnelActivity {
            id: envelope.id.clone(),
            from: envelope.from.clone(),
            to: envelope.to.clone(),
            kind: envelope.kind,
            subject: envelope.subject.clone(),
            via,
            status,
        });
    }

    /// Records `status` for envelope `id`: in the recent index, in the
    /// sender's log (when the sender is a session) and as activity.
    pub(crate) fn set_status(&self, id: &str, status: TunnelStatusKind, detail: Option<String>) {
        let found = {
            let mut state = self.lock();
            state.recent_mut(id).map(|recent| {
                recent.status = status;
                (recent.envelope.clone(), recent.via)
            })
        };
        let Some((envelope, via)) = found else {
            return;
        };
        if let Ok(Address::Session(sender)) = Address::parse(&envelope.from)
            && let Some(session) = self.session(&sender)
        {
            let _ = session.tunnel_record(AgentEvent::TunnelStatus {
                id: id.to_owned(),
                status,
                detail,
            });
        }
        self.announce(&envelope, via, status);
    }

    fn set_via(&self, id: &str, via: Via) {
        if let Some(recent) = self.lock().recent_mut(id) {
            recent.via = Some(via);
        }
    }

    /// Resolves `to` for a message from `from` (an address): `@role` among
    /// the live sessions of the sender's project (every live session for a
    /// sender that is not a session).
    pub fn resolve(&self, from: &str, to: &str) -> Result<Address, TunnelError> {
        let address = Address::parse(to)?;
        let Address::Role(role) = &address else {
            return Ok(address);
        };
        let registry = self.registry.upgrade().ok_or(TunnelError::ShuttingDown)?;
        let sessions = live_sessions(&registry);
        let project = match Address::parse(from) {
            Ok(Address::Session(id)) => sessions
                .iter()
                .find(|s| s.id() == id)
                .map(|s| crate::project::project_root(s.cwd())),
            _ => None,
        };
        let candidates: Vec<&Arc<Session>> = sessions
            .iter()
            .filter(|s| s.tunnel_role().as_deref() == Some(role.as_str()))
            .filter(|s| {
                project
                    .as_ref()
                    .is_none_or(|p| crate::project::project_root(s.cwd()) == *p)
            })
            .collect();
        match candidates.as_slice() {
            [one] => Ok(Address::Session(one.id().to_owned())),
            [] => Err(TunnelError::NotFound(format!(
                "no live session with role '{role}'{}",
                if project.is_some() {
                    " in this project"
                } else {
                    ""
                }
            ))),
            many => Err(TunnelError::NotFound(format!(
                "several live sessions have role '{role}': {}; name one by id",
                many.iter().map(|s| s.id()).collect::<Vec<_>>().join(", ")
            ))),
        }
    }

    /// How the agent of a session sees a sender: `session 3f2a (role reviewer)`.
    pub(crate) fn describe(&self, address: &str) -> String {
        match Address::parse(address) {
            Ok(Address::Session(id)) => match self.session(&id).and_then(|s| s.tunnel_role()) {
                Some(role) => format!("session {id} (role {role})"),
                None => format!("session {id}"),
            },
            Ok(Address::Plugin(name)) => format!("plugin {name}"),
            Ok(Address::Box(path)) => format!("mailbox {path}"),
            Ok(Address::User) => "the user".to_owned(),
            _ => address.to_owned(),
        }
    }

    /// Checks the sender and gives the envelope its hop: a session's turn
    /// hop + 1 (counting the send against the turn's limit), the user's 0, a
    /// plugin's own.
    fn sender_hop(&self, from: &Address, plugin_hop: Option<u32>) -> Result<u32, TunnelError> {
        match from {
            Address::Session(id) => {
                let session = self
                    .session(id)
                    .ok_or_else(|| TunnelError::NotFound(format!("no session {id}")))?;
                session.tunnel_send_hop()
            }
            Address::User => Ok(0),
            Address::Plugin(_) => Ok(plugin_hop.unwrap_or(0)),
            Address::Box(_) | Address::Role(_) => Err(TunnelError::Invalid(
                "a mailbox or a role cannot send".to_owned(),
            )),
        }
    }

    /// Sends a `tell` (or, with `reply_to`, a reply). See the module docs.
    pub async fn send(&self, outgoing: Outgoing) -> Result<Sent, TunnelError> {
        let kind = if outgoing.reply_to.is_some() {
            MessageKind::Reply
        } else {
            MessageKind::Tell
        };
        self.send_kind(outgoing, kind, false).await
    }

    /// Asks and waits for the reply, at most `timeout` (clamped to
    /// [`ASK_MAX`]). Refused at once if the target already waits on the asker.
    pub async fn ask(
        &self,
        outgoing: Outgoing,
        timeout: Duration,
    ) -> Result<Envelope, TunnelError> {
        let timeout = timeout.min(ASK_MAX);
        let from = Address::parse(&outgoing.from)?;
        let to = self.resolve(&outgoing.from, &outgoing.to)?;
        let (tx, rx) = oneshot::channel();
        // Check the graph and open the ask under one lock: two sessions
        // asking each other at once cannot both get in.
        let envelope = self.envelope(&outgoing, &from, &to, MessageKind::Ask)?;
        {
            let mut state = self.lock();
            if let (Address::Session(asker), Address::Session(target)) = (&from, &to) {
                if let Some(cycle) = state.path(target, asker) {
                    return Err(deadlock(&cycle, asker));
                }
                if state.open_asks_of(&outgoing.from) >= OPEN_ASKS {
                    return Err(TunnelError::Limit(format!(
                        "at most {OPEN_ASKS} open asks per session"
                    )));
                }
                state.add_wait(asker, target);
            }
            state.asks.insert(
                envelope.id.clone(),
                OpenAsk {
                    envelope: envelope.clone(),
                    waiter: Some(tx),
                    opened: Instant::now(),
                    resumed_until: None,
                },
            );
        }
        let asker = from.session_id().and_then(|id| self.session(id));
        let mut guard = AskGuard {
            tunnel: self,
            id: envelope.id.clone(),
            edge: match (&from, &to) {
                (Address::Session(a), Address::Session(t)) => Some((a.clone(), t.clone())),
                _ => None,
            },
            dispatched: false,
        };
        let outcome = match self
            .dispatch(envelope.clone(), &from, &to, outgoing.deliver, OnDone::None)
            .await
        {
            Err(error) => Err(error),
            Ok(_) => {
                guard.dispatched = true;
                // Kept in the asker's snapshot: after a restart the ask waits
                // on until its deadline.
                if let Some(asker) = &asker {
                    asker.tunnel_ask_opened(OpenAskState {
                        envelope: envelope.clone(),
                        deadline_ms: now_ms()
                            .saturating_add(u64::try_from(timeout.as_millis()).unwrap_or(u64::MAX)),
                    });
                }
                match tokio::time::timeout(timeout, rx).await {
                    Ok(Ok(result)) => result,
                    Ok(Err(_)) => Err(TunnelError::Expired(format!(
                        "ask {} was given up",
                        envelope.id
                    ))),
                    Err(_) => {
                        self.set_status(
                            &envelope.id,
                            TunnelStatusKind::Expired,
                            Some("timeout".to_owned()),
                        );
                        Err(TunnelError::Timeout(format!(
                            "no reply to {} within {} s; a later reply goes to your inbox",
                            envelope.id,
                            timeout.as_secs()
                        )))
                    }
                }
            }
        };
        drop(guard);
        if let Some(asker) = &asker {
            asker.tunnel_ask_closed(&envelope.id);
        }
        outcome
    }

    /// The envelope of a relay (`h7.sessions.send(to, text, { from })`):
    /// a `tell` from session `from` to session `to` at `hop`, remembered and
    /// announced; the session manager queues it as a turn of its own.
    pub(crate) fn relay_envelope(
        &self,
        from: &str,
        to: &str,
        text: &str,
        hop: u32,
    ) -> Result<Envelope, TunnelError> {
        let outgoing = Outgoing::new(format!("session:{from}"), format!("session:{to}"), text);
        check_sizes(&outgoing)?;
        self.lock().rate_check()?;
        let id = message_id()?;
        let envelope = Envelope {
            correlation: id.clone(),
            id,
            from: outgoing.from,
            to: outgoing.to,
            kind: MessageKind::Tell,
            reply_to: None,
            hop,
            subject: None,
            body: outgoing.body,
            data: None,
            auto: false,
            sent_at_ms: now_ms(),
        };
        self.lock()
            .remember(envelope.clone(), TunnelStatusKind::Sent, Some(Via::Turn));
        self.announce(&envelope, Some(Via::Turn), TunnelStatusKind::Sent);
        Ok(envelope)
    }

    async fn send_kind(
        &self,
        outgoing: Outgoing,
        kind: MessageKind,
        auto: bool,
    ) -> Result<Sent, TunnelError> {
        let from = Address::parse(&outgoing.from)?;
        if kind == MessageKind::Reply
            && let Some(id) = outgoing.reply_to.clone()
        {
            return self.reply(outgoing, &id, auto).await;
        }
        let to = self.resolve(&outgoing.from, &outgoing.to)?;
        let envelope = self.envelope(&outgoing, &from, &to, kind)?;
        let via = self
            .dispatch(
                envelope.clone(),
                &from,
                &to,
                outgoing.deliver,
                outgoing.on_done,
            )
            .await?;
        Ok(Sent {
            id: envelope.id,
            correlation: envelope.correlation,
            via,
        })
    }

    /// Answers envelope `id` with `outgoing.body`: into the asker's waiting
    /// `h7_ask` when it waits, else as a normal message to its sender.
    pub async fn reply(
        &self,
        mut outgoing: Outgoing,
        id: &str,
        auto: bool,
    ) -> Result<Sent, TunnelError> {
        let from = Address::parse(&outgoing.from)?;
        let original = {
            let state = self.lock();
            state
                .asks
                .get(id)
                .map(|a| a.envelope.clone())
                .or_else(|| state.recent(id).map(|r| r.envelope.clone()))
        };
        let original = match original {
            Some(original) => original,
            None => self
                .find_in_inbox(&outgoing.from, id)
                .ok_or_else(|| TunnelError::NotFound(format!("no message {id} to answer")))?,
        };
        outgoing.reply_to = Some(id.to_owned());
        outgoing.to.clone_from(&original.from);
        let to = Address::parse(&original.from)?;
        let mut envelope = self.envelope(&outgoing, &from, &to, MessageKind::Reply)?;
        envelope.correlation.clone_from(&original.correlation);
        envelope.auto = auto;
        // The asker still waiting: the reply is the result of its tool call.
        let mut resumed = false;
        let waiter = {
            let mut state = self.lock();
            match state.asks.get_mut(id) {
                Some(ask) => match ask.waiter.take() {
                    Some(waiter) => {
                        state.asks.remove(id);
                        Some(waiter)
                    }
                    None => {
                        let ask = state.asks.remove(id);
                        // Waiting across a restart: the reply wakes the
                        // asker as a turn message (one it may take: past
                        // the hop limit it is stored instead). Else nobody
                        // waits: on to the inbox.
                        resumed = ask.as_ref().is_some_and(OpenAsk::waiting);
                        if resumed && let Some((asker, target)) = ask.and_then(|a| a.edge()) {
                            state.remove_wait(&asker, &target);
                        }
                        outgoing.deliver = if resumed && envelope.hop <= MAX_HOPS {
                            Deliver::Turn
                        } else {
                            Deliver::Inbox
                        };
                        None
                    }
                },
                None => None,
            }
        };
        if resumed {
            self.close_saved(&original);
        }
        let sent = match waiter {
            Some(waiter) => {
                self.accept(&envelope, &from)?;
                self.lock().remember(
                    envelope.clone(),
                    TunnelStatusKind::Delivered,
                    Some(Via::ToolResult),
                );
                self.record_out(&from, &envelope, Via::ToolResult);
                if let Address::Session(asker) = &to
                    && let Some(session) = self.session(asker)
                {
                    let _ = session.tunnel_record(AgentEvent::Tunnel {
                        dir: Direction::In,
                        via: Via::ToolResult,
                        envelope: Box::new(envelope.clone()),
                    });
                }
                self.announce(
                    &envelope,
                    Some(Via::ToolResult),
                    TunnelStatusKind::Delivered,
                );
                if waiter.send(Ok(envelope.clone())).is_err() {
                    // Gave up just now: keep it in the inbox instead.
                    let _ = self.deliver_inbox(&to, &envelope);
                }
                Sent {
                    id: envelope.id.clone(),
                    correlation: envelope.correlation.clone(),
                    via: Via::ToolResult,
                }
            }
            None => {
                let via = self
                    .dispatch(envelope.clone(), &from, &to, outgoing.deliver, OnDone::None)
                    .await?;
                Sent {
                    id: envelope.id.clone(),
                    correlation: envelope.correlation.clone(),
                    via,
                }
            }
        };
        self.set_status(id, TunnelStatusKind::Answered, None);
        self.mark_answered(&outgoing.from, id);
        Ok(sent)
    }

    fn find_in_inbox(&self, owner: &str, id: &str) -> Option<Envelope> {
        match Address::parse(owner).ok()? {
            Address::Session(sid) => self.session(&sid)?.tunnel_find(id),
            other => self.store.find(&other.render(), id),
        }
    }

    fn mark_answered(&self, owner: &str, id: &str) {
        match Address::parse(owner) {
            Ok(Address::Session(sid)) => {
                if let Some(session) = self.session(&sid) {
                    session.tunnel_mark_answered(id);
                }
            }
            Ok(other) => self.store.mark_answered(&other.render(), id),
            Err(_) => {}
        }
    }

    /// Builds and checks an envelope from `from` to `to`.
    fn envelope(
        &self,
        outgoing: &Outgoing,
        from: &Address,
        to: &Address,
        kind: MessageKind,
    ) -> Result<Envelope, TunnelError> {
        check_sizes(outgoing)?;
        if matches!(to, Address::Role(_)) {
            return Err(TunnelError::Invalid("unresolved role".to_owned()));
        }
        let hop = self.sender_hop(from, outgoing.hop)?;
        let id = message_id()?;
        let correlation = outgoing
            .reply_to
            .as_ref()
            .and_then(|r| {
                let state = self.lock();
                state
                    .asks
                    .get(r)
                    .map(|a| a.envelope.correlation.clone())
                    .or_else(|| state.recent(r).map(|e| e.envelope.correlation.clone()))
            })
            .unwrap_or_else(|| id.clone());
        Ok(Envelope {
            id,
            from: from.render(),
            to: to.render(),
            kind,
            reply_to: outgoing.reply_to.clone(),
            correlation,
            hop,
            subject: outgoing.subject.clone(),
            body: outgoing.body.clone(),
            data: outgoing.data.clone(),
            auto: false,
            sent_at_ms: now_ms(),
        })
    }

    /// The server-wide rate.
    fn accept(&self, _envelope: &Envelope, _from: &Address) -> Result<(), TunnelError> {
        self.lock().rate_check()
    }

    fn record_out(&self, from: &Address, envelope: &Envelope, via: Via) {
        if let Address::Session(id) = from
            && let Some(session) = self.session(id)
        {
            let _ = session.tunnel_record(AgentEvent::Tunnel {
                dir: Direction::Out,
                via,
                envelope: Box::new(envelope.clone()),
            });
        }
    }

    /// Delivers an accepted envelope to `to`; returns how.
    async fn dispatch(
        &self,
        envelope: Envelope,
        from: &Address,
        to: &Address,
        deliver: Deliver,
        on_done: OnDone,
    ) -> Result<Via, TunnelError> {
        match to {
            Address::Session(id) => {
                let target = self
                    .session(id)
                    .ok_or_else(|| TunnelError::NotFound(format!("no session {id}")))?;
                if target.tunnel_is_exited() {
                    return Err(TunnelError::Exited(format!("session {id} has exited")));
                }
                if target.tunnel_accept() == AcceptPolicy::Closed
                    && !self.answers_own_ask(&envelope, id)
                {
                    return Err(TunnelError::Refused(format!(
                        "session {id} takes no messages (accept: closed)"
                    )));
                }
                let via = match deliver {
                    Deliver::Turn => Via::Turn,
                    Deliver::Inbox => Via::Inbox,
                };
                if via == Via::Turn && envelope.hop > MAX_HOPS {
                    self.refuse_hops(from, &envelope);
                    return Err(TunnelError::Refused(format!(
                        "hop limit: hop {} is more than {MAX_HOPS}",
                        envelope.hop
                    )));
                }
                self.accept(&envelope, from)?;
                self.lock()
                    .remember(envelope.clone(), TunnelStatusKind::Sent, Some(via));
                self.record_out(from, &envelope, via);
                self.announce(&envelope, Some(via), TunnelStatusKind::Sent);
                match via {
                    Via::Inbox => {
                        if let Err(error) =
                            target.tunnel_deliver_inbox(&envelope, &self.describe(&envelope.from))
                        {
                            self.set_status(
                                &envelope.id,
                                TunnelStatusKind::Refused,
                                Some(error.to_string()),
                            );
                            return Err(error);
                        }
                        self.set_status(&envelope.id, TunnelStatusKind::Delivered, None);
                    }
                    _ => {
                        let incoming = Incoming {
                            text: render(&envelope, &self.describe(&envelope.from)),
                            envelope: envelope.clone(),
                            on_done,
                        };
                        if let Err(error) = target.tunnel_deliver_turn(incoming).await {
                            self.set_status(
                                &envelope.id,
                                TunnelStatusKind::Refused,
                                Some(error.to_string()),
                            );
                            return Err(error);
                        }
                        if target.tunnel_is_suspended() {
                            self.wake(id);
                        }
                    }
                }
                Ok(via)
            }
            Address::Plugin(_) | Address::Box(_) | Address::User => {
                self.accept(&envelope, from)?;
                self.lock()
                    .remember(envelope.clone(), TunnelStatusKind::Sent, Some(Via::Inbox));
                self.record_out(from, &envelope, Via::Inbox);
                self.announce(&envelope, Some(Via::Inbox), TunnelStatusKind::Sent);
                if let Err(error) = self.deliver_inbox(to, &envelope) {
                    self.set_status(
                        &envelope.id,
                        TunnelStatusKind::Refused,
                        Some(error.to_string()),
                    );
                    return Err(error);
                }
                self.set_status(&envelope.id, TunnelStatusKind::Delivered, None);
                Ok(Via::Inbox)
            }
            Address::Role(_) => Err(TunnelError::Invalid("unresolved role".to_owned())),
        }
    }

    /// True if `envelope` is a reply to an ask session `id` made.
    pub(crate) fn answers_own_ask(&self, envelope: &Envelope, id: &str) -> bool {
        envelope.kind == MessageKind::Reply
            && envelope.reply_to.as_ref().is_some_and(|r| {
                let state = self.lock();
                let asker = state
                    .asks
                    .get(r)
                    .map(|a| a.envelope.from.clone())
                    .or_else(|| state.recent(r).map(|e| e.envelope.from.clone()));
                asker.as_deref() == Some(&format!("session:{id}"))
            })
    }

    fn refuse_hops(&self, from: &Address, envelope: &Envelope) {
        self.lock()
            .remember(envelope.clone(), TunnelStatusKind::Refused, None);
        if let Address::Session(id) = from
            && let Some(session) = self.session(id)
        {
            let _ = session.tunnel_record(AgentEvent::TunnelStatus {
                id: envelope.id.clone(),
                status: TunnelStatusKind::Refused,
                detail: Some("hop limit".to_owned()),
            });
            let _ = session.tunnel_record(AgentEvent::Notice {
                level: NoticeLevel::Warn,
                text: format!(
                    "message to {} refused: more than {MAX_HOPS} hops",
                    envelope.to
                ),
            });
        }
        self.announce(envelope, None, TunnelStatusKind::Refused);
    }

    /// Stores `envelope` in the inbox of `to` (a session's, a plugin's or a box's).
    fn deliver_inbox(&self, to: &Address, envelope: &Envelope) -> Result<(), TunnelError> {
        match to {
            Address::Session(id) => {
                let session = self
                    .session(id)
                    .ok_or_else(|| TunnelError::NotFound(format!("no session {id}")))?;
                session.tunnel_deliver_inbox(envelope, &self.describe(&envelope.from))
            }
            Address::Plugin(_) | Address::Box(_) => self.store.push(&to.render(), envelope.clone()),
            // The user reads tunnel activity in every window.
            Address::User => Ok(()),
            Address::Role(_) => Err(TunnelError::Invalid("unresolved role".to_owned())),
        }
    }

    /// The inbox of `address`, oldest first, marking what it returns read
    /// (unless `mark_read` is false) and recording `read` for each sender.
    pub fn inbox(
        &self,
        address: &str,
        unread_only: bool,
        limit: usize,
        mark_read: bool,
    ) -> Result<Vec<StoredEnvelope>, TunnelError> {
        let address = Address::parse(address)?;
        let messages = match &address {
            Address::Session(id) => self
                .session(id)
                .ok_or_else(|| TunnelError::NotFound(format!("no session {id}")))?
                .tunnel_inbox(unread_only, limit, mark_read),
            Address::Plugin(_) | Address::Box(_) => {
                self.store
                    .list(&address.render(), unread_only, limit, mark_read)
            }
            _ => {
                return Err(TunnelError::Invalid(format!(
                    "{} has no inbox",
                    address.render()
                )));
            }
        };
        if mark_read {
            for message in messages.iter().filter(|m| !m.read) {
                self.set_status(&message.envelope.id, TunnelStatusKind::Read, None);
            }
        }
        Ok(messages)
    }

    /// The oldest unread message to `address` (a plugin or a mailbox) that
    /// `pick` selects, marked read; waits for one at most `timeout`, without
    /// polling. `None` when the time is up.
    pub async fn recv(
        &self,
        address: &str,
        timeout: Duration,
        mut pick: impl FnMut(&Envelope) -> bool,
    ) -> Option<Envelope> {
        let mut changes = self.store.changes();
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            // Marked seen first, so a message pushed after the look below
            // still wakes the wait.
            changes.borrow_and_update();
            if let Some(envelope) = self.store.next_unread(address, &mut pick) {
                self.set_status(&envelope.id, TunnelStatusKind::Read, None);
                return Some(envelope);
            }
            match tokio::time::timeout_at(deadline, changes.changed()).await {
                Ok(Ok(())) => {}
                Ok(Err(_)) | Err(_) => return None,
            }
        }
    }

    /// The accept policy of session `id`, set first when `accept` is given.
    pub fn policy(
        &self,
        id: &str,
        accept: Option<AcceptPolicy>,
    ) -> Result<AcceptPolicy, TunnelError> {
        let session = self
            .session(id)
            .ok_or_else(|| TunnelError::NotFound(format!("no session {id}")))?;
        if let Some(accept) = accept {
            session.tunnel_set_accept(accept);
        }
        Ok(session.tunnel_accept())
    }

    /// Waits for session `target` as `h7_wait` does, refusing a wait that
    /// would close a cycle in the wait-for graph.
    pub(crate) fn open_wait(
        &self,
        caller: &str,
        target: &str,
    ) -> Result<WaitEdge<'_>, TunnelError> {
        let mut state = self.lock();
        if let Some(cycle) = state.path(target, caller) {
            return Err(deadlock(&cycle, caller));
        }
        state.add_wait(caller, target);
        Ok(WaitEdge {
            tunnel: self,
            from: caller.to_owned(),
            to: target.to_owned(),
        })
    }

    /// `h7_wait`: waits, at most `timeout`, until session `target` is idle
    /// or has exited, for session `caller`; refused at once if `target`
    /// already waits on `caller`.
    pub async fn wait(
        &self,
        caller: &str,
        target: &str,
        until: crate::session::WaitFor,
        timeout: Duration,
    ) -> Result<crate::session::WaitOutcome, TunnelError> {
        let session = self
            .session(target)
            .ok_or_else(|| TunnelError::NotFound(format!("no session {target}")))?;
        let _edge = self.open_wait(caller, target)?;
        tokio::time::timeout(timeout.min(ASK_MAX), session.wait(until))
            .await
            .map_err(|_| TunnelError::Timeout(format!("session {target} still busy")))
    }

    /// Called by a session when it hands its turn messages to the backend.
    pub(crate) fn delivered(&self, incoming: &[(Incoming, Via)]) {
        for (message, via) in incoming {
            self.set_via(&message.envelope.id, *via);
            self.set_status(&message.envelope.id, TunnelStatusKind::Delivered, None);
        }
    }

    /// The end of a turn that delivered tunnel messages: auto-replies to the
    /// asks nobody answered and tells the senders who asked for it.
    pub(crate) async fn turn_ended(&self, ended: TurnEnded) {
        let me = format!("session:{}", ended.session);
        let text = ended.text.clone().unwrap_or_default();
        for incoming in &ended.incoming {
            let envelope = &incoming.envelope;
            if envelope.kind == MessageKind::Ask {
                let open = self.lock().asks.contains_key(&envelope.id);
                if open {
                    let mut reply =
                        Outgoing::new(me.clone(), envelope.from.clone(), cut(&text, BODY_BYTES));
                    if ended.is_error {
                        reply.data = Some(json!({"error": true}));
                    }
                    if let Err(error) = self.reply(reply, &envelope.id, true).await {
                        tracing::debug!(id = %envelope.id, %error, "auto-reply not delivered");
                    }
                }
                continue;
            }
            if incoming.on_done == OnDone::None || envelope.kind == MessageKind::System {
                continue;
            }
            let data = json!({"event": "done", "turn": ended.turn, "is_error": ended.is_error});
            self.notify_sender(
                &me,
                envelope,
                incoming.on_done,
                data,
                cut(&text, DONE_BYTES),
            )
            .await;
        }
    }

    /// Sends the sender of `about` a `System` envelope from `me`.
    async fn notify_sender(
        &self,
        me: &str,
        about: &Envelope,
        on_done: OnDone,
        data: Value,
        body: String,
    ) {
        let Ok(to) = Address::parse(&about.from) else {
            return;
        };
        if to == Address::User {
            return;
        }
        let deliver = match (on_done, &to) {
            (OnDone::Wake, Address::Session(_)) => Deliver::Turn,
            _ => Deliver::Inbox,
        };
        let id = match message_id() {
            Ok(id) => id,
            Err(error) => {
                tracing::warn!(%error, "no id for a tunnel notification");
                return;
            }
        };
        let envelope = Envelope {
            id,
            from: me.to_owned(),
            to: to.render(),
            kind: MessageKind::System,
            reply_to: Some(about.id.clone()),
            correlation: about.correlation.clone(),
            hop: about.hop.saturating_add(1),
            subject: about.subject.clone(),
            body,
            data: Some(data),
            auto: false,
            sent_at_ms: now_ms(),
        };
        // From H7 itself: nothing to record on the sending side.
        if let Err(error) = self
            .dispatch(envelope, &Address::User, &to, deliver, OnDone::None)
            .await
        {
            tracing::debug!(%error, "tunnel notification not delivered");
        }
    }

    /// Session `id` exited: its waiting messages expire (their senders hear
    /// `exited`), asks it was answering fail with `exited`, and its own open
    /// asks and waits end.
    pub(crate) async fn session_exited(
        &self,
        id: &str,
        undelivered: Vec<Incoming>,
        in_flight: Vec<Incoming>,
    ) {
        let me = format!("session:{id}");
        let mut resumed: Vec<Envelope> = Vec::new();
        let failed: Vec<(String, oneshot::Sender<Result<Envelope, TunnelError>>)> = {
            let mut state = self.lock();
            state.waits.remove(id);
            for targets in state.waits.values_mut() {
                targets.retain(|t| t != id);
            }
            state.waits.retain(|_, t| !t.is_empty());
            let ids: Vec<String> = state
                .asks
                .iter()
                .filter(|(_, a)| a.envelope.to == me || a.envelope.from == me)
                .map(|(id, _)| id.clone())
                .collect();
            ids.into_iter()
                .filter_map(|ask| {
                    let open = state.asks.remove(&ask)?;
                    if open.waiter.is_none() && open.waiting() {
                        resumed.push(open.envelope.clone());
                    }
                    open.waiter.map(|w| (ask, w))
                })
                .collect()
        };
        for envelope in resumed {
            self.set_status(
                &envelope.id,
                TunnelStatusKind::Expired,
                Some("exited".to_owned()),
            );
            self.close_saved(&envelope);
        }
        for (ask, waiter) in failed {
            let _ = waiter.send(Err(TunnelError::Exited(format!(
                "session {id} exited before answering {ask}"
            ))));
            self.set_status(&ask, TunnelStatusKind::Expired, Some("exited".to_owned()));
        }
        for incoming in undelivered.iter().chain(&in_flight) {
            let envelope = &incoming.envelope;
            self.set_status(
                &envelope.id,
                TunnelStatusKind::Expired,
                Some("exited".to_owned()),
            );
            if envelope.kind == MessageKind::System {
                continue;
            }
            self.notify_sender(
                &me,
                envelope,
                OnDone::Inbox,
                json!({"event": "exited"}),
                String::new(),
            )
            .await;
        }
    }

    /// A held message was denied (or never answered): each envelope is
    /// refused and an ask waiting on one fails with `refused`.
    pub(crate) fn held_refused(&self, incoming: &[Incoming], reason: &str) {
        let waiters: Vec<oneshot::Sender<Result<Envelope, TunnelError>>> = {
            let mut state = self.lock();
            let asks: Vec<OpenAsk> = incoming
                .iter()
                .filter_map(|i| state.asks.remove(&i.envelope.id))
                .collect();
            for (asker, target) in asks
                .iter()
                .filter(|a| a.waiter.is_none())
                .filter_map(OpenAsk::edge)
            {
                state.remove_wait(&asker, &target);
            }
            asks.into_iter().filter_map(|ask| ask.waiter).collect()
        };
        for message in incoming {
            self.close_saved(&message.envelope);
        }
        for waiter in waiters {
            let _ = waiter.send(Err(TunnelError::Refused(reason.to_owned())));
        }
        for message in incoming {
            self.set_status(
                &message.envelope.id,
                TunnelStatusKind::Refused,
                Some(reason.to_owned()),
            );
        }
    }

    /// The asker's turn was interrupted: its waiting asks end.
    pub(crate) fn asker_interrupted(&self, id: &str) {
        let me = format!("session:{id}");
        let waiters: Vec<(String, oneshot::Sender<Result<Envelope, TunnelError>>)> = {
            let mut state = self.lock();
            state
                .asks
                .iter_mut()
                .filter(|(_, a)| a.envelope.from == me)
                .filter_map(|(ask, a)| a.waiter.take().map(|w| (ask.clone(), w)))
                .collect()
        };
        for (ask, waiter) in waiters {
            let _ = waiter.send(Err(TunnelError::Expired(format!(
                "ask {ask} ended: your turn was interrupted"
            ))));
            self.set_status(
                &ask,
                TunnelStatusKind::Expired,
                Some("interrupted".to_owned()),
            );
        }
    }

    /// Takes back the asks session `asker` had open when an earlier server
    /// stopped (from its snapshot): each waits on until its deadline, and a
    /// reply that comes in time reaches the asker as a turn message. One
    /// whose deadline has passed expires now.
    pub(crate) fn restore_asks(self: &Arc<Self>, asker: &str, asks: Vec<OpenAskState>) {
        let now = now_ms();
        for OpenAskState {
            envelope,
            deadline_ms,
        } in asks
        {
            if envelope.from != format!("session:{asker}") {
                continue;
            }
            let id = envelope.id.clone();
            if deadline_ms <= now {
                self.lock()
                    .remember(envelope.clone(), TunnelStatusKind::Delivered, None);
                self.set_status(&id, TunnelStatusKind::Expired, Some("timeout".to_owned()));
                self.close_saved(&envelope);
                continue;
            }
            let deadline = Instant::now() + Duration::from_millis(deadline_ms - now);
            {
                let mut state = self.lock();
                let ask = OpenAsk {
                    envelope: envelope.clone(),
                    waiter: None,
                    opened: Instant::now(),
                    resumed_until: Some(deadline),
                };
                if let Some((from, to)) = ask.edge() {
                    state.add_wait(&from, &to);
                }
                state.asks.insert(id.clone(), ask);
                if state.recent(&id).is_none() {
                    state.remember(envelope, TunnelStatusKind::Delivered, None);
                }
            }
            let tunnel = Arc::downgrade(self);
            tokio::spawn(
                async move {
                    tokio::time::sleep_until(deadline.into()).await;
                    if let Some(tunnel) = tunnel.upgrade() {
                        tunnel.expire_resumed(&id);
                    }
                }
                .with_current_subscriber(),
            );
        }
    }

    /// A restored ask's deadline passed: it expires, and a later reply goes
    /// to the asker's inbox.
    fn expire_resumed(&self, id: &str) {
        let expired = {
            let mut state = self.lock();
            let Some(ask) = state.asks.get_mut(id) else {
                return;
            };
            if ask.waiter.is_some() || ask.resumed_until.take().is_none() {
                return;
            }
            let (envelope, edge) = (ask.envelope.clone(), ask.edge());
            if let Some((from, to)) = edge {
                state.remove_wait(&from, &to);
            }
            state.forget_old_asks();
            envelope
        };
        self.set_status(id, TunnelStatusKind::Expired, Some("timeout".to_owned()));
        self.close_saved(&expired);
    }

    /// The asker of `ask` no longer keeps it in its snapshot.
    fn close_saved(&self, ask: &Envelope) {
        if ask.kind != MessageKind::Ask {
            return;
        }
        if let Ok(Address::Session(asker)) = Address::parse(&ask.from)
            && let Some(session) = self.session(&asker)
        {
            session.tunnel_ask_closed(&ask.id);
        }
    }

    /// Runs `turn_ended` in a task of its own: a turn end never waits for it.
    pub(crate) fn spawn_turn_ended(self: &Arc<Self>, ended: TurnEnded) {
        let tunnel = Arc::clone(self);
        tokio::spawn(async move { tunnel.turn_ended(ended).await }.with_current_subscriber());
    }
}

/// Ends an ask however its call ends: the waiter and the wait-for edge go.
/// An ask that was never delivered is forgotten.
struct AskGuard<'a> {
    tunnel: &'a Tunnel,
    id: String,
    edge: Option<(String, String)>,
    dispatched: bool,
}

impl Drop for AskGuard<'_> {
    fn drop(&mut self) {
        let mut state = self.tunnel.lock();
        if !self.dispatched {
            state.asks.remove(&self.id);
        } else if let Some(ask) = state.asks.get_mut(&self.id) {
            ask.waiter = None;
        }
        if let Some((from, to)) = &self.edge {
            state.remove_wait(from, to);
        }
        state.forget_old_asks();
    }
}

/// An `h7_wait` edge of the wait-for graph, removed when dropped.
pub(crate) struct WaitEdge<'a> {
    tunnel: &'a Tunnel,
    from: String,
    to: String,
}

impl Drop for WaitEdge<'_> {
    fn drop(&mut self) {
        self.tunnel.lock().remove_wait(&self.from, &self.to);
    }
}

fn deadlock(cycle: &[String], caller: &str) -> TunnelError {
    let waiter = cycle.first().cloned().unwrap_or_default();
    TunnelError::Deadlock(format!(
        "deadlock: {} is waiting on you ({}); answer it with h7_reply instead",
        waiter,
        cycle
            .iter()
            .map(String::as_str)
            .chain(std::iter::once(caller))
            .collect::<Vec<_>>()
            .join(" -> ")
    ))
}

fn check_sizes(outgoing: &Outgoing) -> Result<(), TunnelError> {
    if outgoing.body.len() > BODY_BYTES {
        return Err(TunnelError::Limit(format!(
            "the body is {} bytes; at most {BODY_BYTES}",
            outgoing.body.len()
        )));
    }
    if let Some(data) = &outgoing.data {
        let size = serde_json::to_vec(data).map_or(usize::MAX, |v| v.len());
        if size > DATA_BYTES {
            return Err(TunnelError::Limit(format!(
                "data is {size} bytes of JSON; at most {DATA_BYTES}"
            )));
        }
    }
    if let Some(subject) = &outgoing.subject
        && (subject.chars().count() > SUBJECT_CHARS || subject.chars().any(char::is_control))
    {
        return Err(TunnelError::Invalid(format!(
            "a subject is one line of at most {SUBJECT_CHARS} characters"
        )));
    }
    Ok(())
}

/// What the agent of a session reads for `envelope`:
///
/// ```text
/// [h7 message msg_9f2c4e1a7b3d5e60 · ask · from session 3f2a (role reviewer) · re: review verdict]
/// APPROVE.
/// [answer with h7_reply id=msg_9f2c4e1a7b3d5e60]
/// ```
pub fn render(envelope: &Envelope, from: &str) -> String {
    let kind = match envelope.kind {
        MessageKind::Tell => "tell",
        MessageKind::Ask => "ask",
        MessageKind::Reply => "reply",
        MessageKind::System => "system",
        MessageKind::Unknown => "message",
    };
    let mut head = format!("[h7 message {} · {kind} · from {from}", envelope.id);
    if let Some(subject) = &envelope.subject {
        head.push_str(" · re: ");
        head.push_str(subject);
    }
    if let Some(reply_to) = &envelope.reply_to {
        head.push_str(" · answers ");
        head.push_str(reply_to);
    }
    head.push(']');
    let mut text = format!("{head}\n{}", envelope.body);
    if let Some(data) = &envelope.data {
        text.push_str("\n[data] ");
        text.push_str(&data.to_string());
    }
    if envelope.kind == MessageKind::Ask {
        text.push_str(&format!("\n[answer with h7_reply id={}]", envelope.id));
    }
    text
}

/// `text` cut to at most `max` bytes, on a character boundary.
pub fn cut(text: &str, max: usize) -> String {
    if text.len() <= max {
        return text.to_owned();
    }
    let mut end = max;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].to_owned()
}

/// `msg_` + 16 lowercase hex from the OS RNG.
fn message_id() -> Result<String, TunnelError> {
    let mut bytes = [0u8; 8];
    getrandom::fill(&mut bytes)
        .map_err(|e| TunnelError::Invalid(format!("cannot make a message id: {e}")))?;
    Ok(format!(
        "msg_{}",
        bytes.iter().map(|b| format!("{b:02x}")).collect::<String>()
    ))
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}
