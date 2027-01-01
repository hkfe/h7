//! Intent delivery (spec contract 5.5). `gateway.deliver` sends an intent
//! to the windows its target names: a caller token's window, every window
//! of the owner, or the most recently active one. Each window's session
//! writes it into its attach stream, in order. What a window says back
//! (`intents.decline`, `intents.closed`, `diagnostics.report` about a
//! plugin) and the end of its session go to the [`IntentListener`], the
//! plugin host.

use std::sync::{Arc, PoisonError, RwLock};

use h7_kernel::Address;
use h7_services_api::pb::intents as i;
use h7_statetree::Value;
use h7_statetree::traits::TreeRead;
use tokio::sync::mpsc::error::TrySendError;

use crate::GatewayError;
use crate::gateway::Shared;
use crate::session::SessionMsg;

/// A window could not do an intent it was sent.
#[derive(Clone, Debug, PartialEq)]
pub struct Declined {
    /// The window that declined.
    pub client: Address,
    /// The intent's id.
    pub intent: String,
    /// Who sent it (`server` or `plugin:<name>`). None when this gateway
    /// did not deliver it, as for an intent in a command reply: its sender
    /// knows the id.
    pub from: Option<String>,
    pub reason: i::DeclineReason,
    pub detail: String,
    /// The declines of this window's session so far, this one included.
    pub count: u64,
}

/// A window could not read something a plugin sent (`diagnostics.report`,
/// contract spec 8.4), such as a UI tree it refused.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Reported {
    /// The window that reported it.
    pub client: Address,
    /// The plugin whose output it was.
    pub plugin: String,
    /// The client's warning: `unknown_ui_component`, `bad_value`...
    pub kind: String,
    /// The name the client did not know.
    pub detail: String,
    /// The node it is about, if any.
    pub address: Option<String>,
}

/// Who hears what windows say back. The plugin host sets it. Its calls
/// run on the gateway's own tasks: hand the work on, never block.
pub trait IntentListener: Send + Sync + 'static {
    /// A window could not do an intent.
    fn declined(&self, d: Declined);
    /// The person closed a view in a window.
    fn closed(&self, client: &Address, view: i::View);
    /// A window's session ended. What only that window drew can go.
    fn ended(&self, client: &Address);
    /// A window could not read a plugin's output: it goes to that
    /// plugin's log. The default drops it.
    fn reported(&self, _r: Reported) {}
}

/// The gateway's delivery state: the listener. Caller tokens live in
/// the caller table (`callers.rs`).
#[derive(Default)]
pub(crate) struct Delivery {
    listener: RwLock<Option<Arc<dyn IntentListener>>>,
}

impl Delivery {
    pub(crate) fn set_listener(&self, l: Arc<dyn IntentListener>) {
        *self
            .listener
            .write()
            .unwrap_or_else(PoisonError::into_inner) = Some(l);
    }

    pub(crate) fn listener(&self) -> Option<Arc<dyn IntentListener>> {
        self.listener
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    pub(crate) fn ended(&self, client: &Address) {
        if let Some(l) = self.listener() {
            l.ended(client);
        }
    }
}

/// One live window: a session whose attach stream is open (it has a
/// Presence node).
struct Window {
    client: Address,
    session: u64,
    seen_ms: u64,
    tx: tokio::sync::mpsc::Sender<SessionMsg>,
}

/// The live windows of the gateway's owner.
fn windows(shared: &Shared) -> Vec<Window> {
    let owner = shared.config.address.owner().to_owned();
    let sessions = shared.session_senders();
    let tree = shared.replicator.read();
    sessions
        .into_iter()
        .filter(|(client, _, _)| client.owner() == owner && tree.exists(client))
        .map(|(client, session, tx)| {
            let seen_ms = match tree.get(&client, "seen_ms") {
                Some(Value::Time(t)) => *t,
                _ => 0,
            };
            Window {
                client,
                session,
                seen_ms,
                tx,
            }
        })
        .collect()
}

/// `gateway.deliver`: resolves the target and hands the intent to each
/// window's session. Returns how many windows took it.
pub(crate) fn deliver(
    shared: &Shared,
    mut intent: i::Intent,
    target: i::Target,
) -> Result<usize, GatewayError> {
    if intent.id.is_empty() {
        return Err(GatewayError::BadRequest("an intent needs an id".into()));
    }
    if target.caller.is_some() && target.all {
        return Err(GatewayError::BadRequest(
            "a target names a caller or all, not both".into(),
        ));
    }
    if intent.sent_ms == 0 {
        intent.sent_ms = (shared.clock)();
    }
    let live = windows(shared);
    let picked: Vec<Window> = match &target.caller {
        Some(token) => {
            let owner = shared
                .callers
                .resolve(token)
                .ok_or_else(|| GatewayError::CallerGone("no window has this caller".into()))?;
            live.into_iter()
                .filter(|w| w.client == owner.client && w.session == owner.session)
                .collect()
        }
        // A notify with no target goes to every window, as toasts do.
        None if target.all || intent.kind() == i::IntentKind::Notify => live,
        None => live
            .into_iter()
            .max_by(|a, b| {
                (a.seen_ms, a.client.to_string()).cmp(&(b.seen_ms, b.client.to_string()))
            })
            .into_iter()
            .collect(),
    };
    if picked.is_empty() {
        return Err(GatewayError::CallerGone("no window is open".into()));
    }
    let mut sent = 0;
    let mut busy = false;
    for w in picked {
        match w.tx.try_send(SessionMsg::Intent(Box::new(intent.clone()))) {
            Ok(()) => sent += 1,
            Err(TrySendError::Full(_)) => {
                tracing::warn!(client = %w.client, intent = %intent.id, "a window was too busy for an intent");
                busy = true;
            }
            Err(TrySendError::Closed(_)) => {}
        }
    }
    match (sent, busy) {
        (0, true) => Err(GatewayError::Busy {
            retry_after: shared.config.busy_retry,
        }),
        (0, false) => Err(GatewayError::CallerGone("the window closed".into())),
        _ => Ok(sent),
    }
}
