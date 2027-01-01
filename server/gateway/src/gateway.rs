//! The gateway (spec 9.3, 15): the only part of the server that speaks to
//! clients. Sessions under a supervisor, the prompt desk, delivery, and
//! intents to windows (`deliver.rs`).

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use bytes::Bytes;
use h7_errors::codes;
use h7_kernel::{Address, Envelope, Kind, MsgId};
use h7_services_api::{pb, registry};
use h7_statetree::replicator::{NoticeSink, Replicator, supervise};
use h7_statetree::schema::NodeTypes;
use h7_statetree::source::EntrySource;
use h7_warden::{Checked, Warden};
use tokio::sync::mpsc::{self, error::TrySendError};
use tokio::task::JoinHandle;

use crate::GatewayError;
use crate::callers::{self, Callers, Owner};
use crate::codec::{GatewayClassify, server_only_kinds};
use crate::config::GatewayConfig;
use crate::deliver::{self, Delivery, IntentListener};
use crate::desk::{self, Desk};
use crate::grants::ClientGrants;
use crate::link::{ClientLink, Outbound, ServerLink};
use crate::logsub::LogFilter;
use crate::remotes::{RemoteServices, remote_id, to_client};
use crate::session::{Session, SessionMsg};

/// A gateway stream as `h7 debug` names it (contract spec 8.5): what a
/// client opened and on what, so a chunk read mid-stream still says which
/// subscription it is part of.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OpenStream {
    /// `attach`, `tree`, `summary` or `log`.
    pub kind: &'static str,
    /// What it follows: the pattern of a tree or summary, the thread of a
    /// log, the window's name for attach.
    pub target: String,
    /// The version the client named in its attach; attach only.
    pub client_version: Option<String>,
}

/// The gateway streams open now, by client and open id. Opens and closes
/// are rare, so one lock is enough.
#[derive(Debug, Default)]
pub struct StreamBook(Mutex<HashMap<(Address, MsgId), OpenStream>>);

impl StreamBook {
    /// The stream `client` opened with `open`, while it is open.
    pub fn get(&self, client: &Address, open: MsgId) -> Option<OpenStream> {
        lock(&self.0).get(&(client.clone(), open)).cloned()
    }

    /// The version `client` named when it attached, while its attach
    /// stream is open.
    pub fn client_version(&self, client: &Address) -> Option<String> {
        lock(&self.0)
            .iter()
            .find(|((c, _), s)| c == client && s.kind == "attach")
            .and_then(|(_, s)| s.client_version.clone())
    }

    /// A session opened a stream. Only the gateway's sessions write the
    /// book; tests fill one by hand.
    pub fn open(&self, client: &Address, open: MsgId, stream: OpenStream) {
        lock(&self.0).insert((client.clone(), open), stream);
    }

    /// The stream closed.
    pub fn close(&self, client: &Address, open: MsgId) {
        lock(&self.0).remove(&(client.clone(), open));
    }
}

/// Unix milliseconds: grant expiry and prompt deadlines.
pub type Clock = Arc<dyn Fn() -> u64 + Send + Sync>;

/// What the server binary gives the gateway.
pub struct GatewayDeps {
    pub config: GatewayConfig,
    pub replicator: Replicator,
    pub source: Arc<dyn EntrySource>,
    /// The server's one Warden, shared with the router gate and the wire adapter.
    pub warden: Arc<Warden>,
    pub clients: Arc<dyn ClientLink>,
    pub server: Arc<dyn ServerLink>,
    /// Client grants (Task 19: one template per paired client).
    pub grants: Arc<ClientGrants>,
    /// The gateway's own node-minted grant (`gateway_limits`: prompt:reply only), review I13.
    pub own_grant: Arc<ClientGrants>,
    /// Who answers each service's remotes (generated `dispatch_remote`).
    pub services: RemoteServices,
    /// Coded notices for failures (spec 7.4).
    pub notices: Arc<dyn NoticeSink>,
    pub clock: Clock,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GatewayStats {
    pub sessions: usize,
    pub started: u64,
    pub ended: u64,
    pub failed: u64,
    pub open_prompts: usize,
    pub last_failure: Option<String>,
    /// Intents windows declined (`intents.decline`).
    pub declined: u64,
}

struct Handle {
    id: u64,
    tx: mpsc::Sender<SessionMsg>,
}

pub(crate) struct Shared {
    pub(crate) config: GatewayConfig,
    pub(crate) replicator: Replicator,
    pub(crate) source: Arc<dyn EntrySource>,
    pub(crate) outbound: Outbound,
    pub(crate) clients: Arc<dyn ClientLink>,
    pub(crate) server: Arc<dyn ServerLink>,
    pub(crate) grants: Arc<ClientGrants>,
    pub(crate) own_grant: Arc<ClientGrants>,
    pub(crate) services: RemoteServices,
    pub(crate) notices: Arc<dyn NoticeSink>,
    pub(crate) types: NodeTypes,
    pub(crate) filter: Arc<LogFilter>,
    pub(crate) clock: Clock,
    pub(crate) desk: Desk,
    pub(crate) callers: Callers,
    pub(crate) delivery: Delivery,
    pub(crate) streams: Arc<StreamBook>,
    sessions: Mutex<HashMap<Address, Handle>>,
    stats: Mutex<GatewayStats>,
    next_id: AtomicU64,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Shared {
    /// Counts a failure, keeps it, and raises it as a coded notice (spec 7.4).
    /// `what` starts with its code, `h7/...: `.
    pub(crate) fn note_failure(&self, what: String) {
        {
            let mut s = lock(&self.stats);
            s.failed += 1;
            s.last_failure = Some(what.clone());
        }
        let code = GatewayError::CODES
            .iter()
            .copied()
            .find(|c| what.starts_with(c))
            .unwrap_or(codes::GATEWAY_SESSION_FAILED.as_str());
        self.notices.notice(code, what);
    }

    /// Every session: its client, its id and its mailbox.
    pub(crate) fn session_senders(&self) -> Vec<(Address, u64, mpsc::Sender<SessionMsg>)> {
        lock(&self.sessions)
            .iter()
            .map(|(c, h)| (c.clone(), h.id, h.tx.clone()))
            .collect()
    }

    pub(crate) fn count_decline(&self) {
        lock(&self.stats).declined += 1;
    }
}

/// The client address an envelope is for: the address itself or the
/// nearest ancestor whose kind is `client`.
fn client_of(addr: &Address) -> Option<Address> {
    let mut cur = Some(addr.clone());
    while let Some(a) = cur {
        if a.kind() == Some("client") {
            return Some(a);
        }
        cur = a.parent();
    }
    None
}

#[derive(Clone)]
pub struct Gateway {
    shared: Arc<Shared>,
}

impl Gateway {
    pub fn new(deps: GatewayDeps) -> Result<Gateway, GatewayError> {
        let decided_cap = deps.config.decided_cap;
        let server_only = server_only_kinds();
        let types = deps.replicator.read().types().clone();
        Ok(Gateway {
            shared: Arc::new(Shared {
                config: deps.config,
                replicator: deps.replicator,
                source: deps.source,
                outbound: Outbound::new(deps.warden),
                clients: deps.clients,
                server: deps.server,
                grants: deps.grants,
                own_grant: deps.own_grant,
                services: deps.services,
                notices: deps.notices,
                types,
                filter: Arc::new(LogFilter::new(&server_only)),
                clock: deps.clock,
                desk: Desk::new(decided_cap),
                callers: Callers::new(),
                delivery: Delivery::default(),
                streams: Arc::default(),
                sessions: Mutex::new(HashMap::new()),
                stats: Mutex::new(GatewayStats::default()),
                next_id: AtomicU64::new(1),
            }),
        })
    }

    /// For the wire adapter's Warden check of client envelopes.
    pub fn classify(&self) -> GatewayClassify {
        GatewayClassify::new(self.shared.config.address.clone())
    }

    /// The prompt desk, restarted with a coded notice if it ever panics (review I7).
    pub fn spawn(&self) -> JoinHandle<()> {
        let shared = self.shared.clone();
        supervise(
            "gateway prompt desk",
            codes::GATEWAY_SESSION_FAILED.as_str(),
            self.shared.notices.clone(),
            move || desk::run(shared.clone()),
        )
    }

    /// Client to gateway, after the Warden. `Busy` when the client's
    /// session mailbox is full. A call or stream open starts a session.
    pub fn deliver(&self, checked: Checked<Bytes>) -> Result<(), GatewayError> {
        let env = checked.envelope();
        if !env.to.is_within(&self.shared.config.address) {
            return Err(GatewayError::BadRequest(format!(
                "{} is not the gateway",
                env.to
            )));
        }
        let client = env.from.clone();
        if client.kind() != Some("client") {
            return Err(GatewayError::BadRequest(format!(
                "{client} is not a client"
            )));
        }
        let create = matches!(env.kind, Kind::StreamOpen | Kind::Call);
        self.send_to(&client, SessionMsg::FromClient(Box::new(checked)), create)
    }

    /// What the router (after its Warden gate) routes to a client address.
    pub fn to_client(&self, env: Envelope) -> Result<(), GatewayError> {
        let client = client_of(&env.to).ok_or_else(|| {
            GatewayError::BadRequest(format!("{} is not a client address", env.to))
        })?;
        self.send_to(&client, SessionMsg::ToClient(Box::new(env)), false)
    }

    fn send_to(&self, client: &Address, msg: SessionMsg, create: bool) -> Result<(), GatewayError> {
        let tx = {
            let mut map = lock(&self.shared.sessions);
            match map.get(client) {
                Some(h) => h.tx.clone(),
                None if create => self.start(client, &mut map),
                None => return Err(GatewayError::ClientGone(client.to_string())),
            }
        };
        tx.try_send(msg).map_err(|e| match e {
            TrySendError::Full(_) => GatewayError::Busy {
                retry_after: self.shared.config.busy_retry,
            },
            TrySendError::Closed(_) => GatewayError::ClientGone(client.to_string()),
        })
    }

    /// Starts a session and its supervisor. Called with the map locked.
    fn start(
        &self,
        client: &Address,
        map: &mut HashMap<Address, Handle>,
    ) -> mpsc::Sender<SessionMsg> {
        let (tx, rx) = mpsc::channel(self.shared.config.mailbox.max(1));
        let id = self.shared.next_id.fetch_add(1, Ordering::Relaxed);
        map.insert(client.clone(), Handle { id, tx: tx.clone() });
        lock(&self.shared.stats).started += 1;
        let task = tokio::spawn(Session::new(self.shared.clone(), client.clone(), rx).run());
        let shared = self.shared.clone();
        let client = client.clone();
        tokio::spawn(async move {
            let ended = task.await;
            // A newer session for this client (a quick reconnect) owns the
            // presence and the grant now: leave them alone (review I10).
            let newer = {
                let mut map = lock(&shared.sessions);
                match map.get(&client) {
                    Some(h) if h.id == id => {
                        map.remove(&client);
                        false
                    }
                    Some(_) => true,
                    None => false,
                }
            };
            // Its tokens die with it. The map no longer names this
            // session, so no new token is minted for it after this.
            shared.callers.end(id);
            if !newer {
                let _ = shared.replicator.remove_ephemeral(&client);
                shared.grants.forget(&client);
                shared.delivery.ended(&client);
            }
            lock(&shared.stats).ended += 1;
            if let Err(e) = ended {
                shared.note_failure(format!("{}: {client}: {e}", codes::GATEWAY_SESSION_FAILED));
            }
        });
        tx
    }

    /// Fills the caller of a client's call on its way to the router
    /// (contract spec 5.3): `commands.run`, `plugin.command`, `plugin.key`,
    /// `plugin.ui_event`, `plugin.ask_page` and `plugin.complete` get the
    /// window's caller, with a token of its live session. A caller the
    /// client sent is replaced; with no live session it is cleared. Every
    /// other envelope goes on as it came.
    pub fn stamp_caller(&self, env: Envelope) -> Envelope {
        callers::stamp_with(env, |client| {
            // Only the stamped calls get here. Minted under the map
            // lock, so a session that just ended gets none.
            let map = lock(&self.shared.sessions);
            let session = map.get(client)?.id;
            self.shared.callers.mint(session, client)
        })
    }

    /// The live session a caller token belongs to.
    pub fn resolve_caller(&self, token: &str) -> Option<Owner> {
        self.shared.callers.resolve(token)
    }

    /// How many caller tokens the client's live session holds.
    pub fn caller_tokens(&self, client: &Address) -> usize {
        let id = lock(&self.shared.sessions).get(client).map(|h| h.id);
        id.map_or(0, |id| self.shared.callers.live(id))
    }

    /// The client's connection is gone. Dropping the session's only sender
    /// ends it; its queued output goes with it (the client resumes from
    /// its marks).
    pub fn client_gone(&self, client: &Address) {
        lock(&self.shared.sessions).remove(client);
    }

    /// Sends a server-to-client remote (`event` from the generated
    /// `send_<remote>`) to one client, or to every client. Returns how
    /// many sessions took it.
    pub fn fire(
        &self,
        client: Option<&Address>,
        service: &str,
        event: pb::common::Event,
    ) -> Result<usize, GatewayError> {
        let name = match &event.name {
            Some(pb::common::event::Name::Remote(r)) => {
                r.rsplit('.').next().unwrap_or(r.as_str()).to_owned()
            }
            _ => {
                return Err(GatewayError::BadRequest(
                    "fire takes a remote event from send_<remote>".into(),
                ));
            }
        };
        let info = registry::remote(service, &name)
            .ok_or_else(|| GatewayError::UnknownRemote(format!("{service}.{name}")))?;
        if !to_client(info) {
            return Err(GatewayError::WrongDirection(remote_id(info)));
        }
        let targets: Vec<mpsc::Sender<SessionMsg>> = {
            let map = lock(&self.shared.sessions);
            match client {
                Some(c) => map.get(c).map(|h| h.tx.clone()).into_iter().collect(),
                None => map.values().map(|h| h.tx.clone()).collect(),
            }
        };
        let mut sent = 0;
        for tx in targets {
            let msg = SessionMsg::Fire {
                info,
                body: event.body.clone(),
            };
            if tx.try_send(msg).is_ok() {
                sent += 1;
            }
        }
        Ok(sent)
    }

    /// `gateway.deliver` (spec contract 5.5): sends an intent to the
    /// windows its target names. Server-only: the plugin host and the
    /// commands service call it; no grant reaches it. Returns how many
    /// windows took it; none fails `h7/intent_caller_gone`.
    pub fn deliver_intent(
        &self,
        intent: pb::intents::Intent,
        target: pb::intents::Target,
    ) -> Result<usize, GatewayError> {
        deliver::deliver(&self.shared, intent, target)
    }

    /// Who hears declines, closed views and ended sessions (the plugin host).
    pub fn set_intent_listener(&self, listener: Arc<dyn IntentListener>) {
        self.shared.delivery.set_listener(listener);
    }

    pub fn sessions(&self) -> usize {
        lock(&self.shared.sessions).len()
    }

    /// The streams clients have open now, for `h7 debug`.
    pub fn streams(&self) -> Arc<StreamBook> {
        self.shared.streams.clone()
    }

    pub fn open_prompts(&self) -> usize {
        self.shared.desk.open_count()
    }

    pub fn stats(&self) -> GatewayStats {
        let mut s = lock(&self.shared.stats).clone();
        s.sessions = self.sessions();
        s.open_prompts = self.open_prompts();
        s
    }

    /// Panics that client's session (the supervision test).
    #[cfg(feature = "testing")]
    pub fn crash_session(&self, client: &Address) -> Result<(), GatewayError> {
        self.send_to(client, SessionMsg::Crash, false)
    }
}
