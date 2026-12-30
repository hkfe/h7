//! The gateway's links (Plan 8 decision 8): client envelopes from the wire
//! go to the gateway or the router, each through the Warden exactly once;
//! whatever is routed to a client address goes back through the gateway.

use std::collections::BTreeSet;
use std::sync::{Arc, OnceLock, PoisonError, RwLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use bytes::Bytes;
use h7_gateway::GatewayError;
use h7_gateway::codec::GatewayClassify;
use h7_gateway::codec::{close, encode, reply};
use h7_gateway::gateway::Gateway;
use h7_gateway::grants::ClientGrants;
use h7_gateway::link::{ClientLink, LinkError, ServerLink};
use h7_kernel::store::BoxFuture;
use h7_kernel::{
    ActorFault, Address, Behaviour, Body, Ctx, Envelope, Factory, Kind, Letter, Router, SendError,
};
use h7_services_api::pb::common::{Call, Event, Reply, StreamClose};
use h7_warden::{Origin, Warden};
use h7_wire::inbox::{Deliver, Refused};
use h7_wire::{Peer, PeerKind, WireError, WireNode};
use prost::Message;

use crate::error::ServerError;

/// The time in unix milliseconds (grant expiry and Warden checks).
pub type Clock = Arc<dyn Fn() -> u64 + Send + Sync>;

/// The wall clock. A clock before 1970 reads 0.
pub fn system_clock() -> Clock {
    Arc::new(|| {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
            .unwrap_or(0)
    })
}

/// How long the wire waits before redelivering when the gateway is not set yet.
const NOT_READY: Duration = Duration::from_millis(5);
/// How many busy answers a client's forward actor waits through before it
/// drops one envelope.
const BUSY_TRIES: u32 = 50;

/// Where a client envelope goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Route {
    /// To the gateway itself (or below it): checked here, then `Gateway::deliver`.
    Gateway,
    /// Anywhere else: the router, whose gate is the Warden.
    Router,
}

/// `Route::Gateway` when `env.to` is the gateway's address or below it.
pub fn route(gateway: &Address, env: &Envelope) -> Route {
    if env.to.is_within(gateway) {
        Route::Gateway
    } else {
        Route::Router
    }
}

/// The coded answer to a refused `call` or `stream_open` (spec 10.2: never
/// silence). It is the Warden's or the gateway's own verdict, so it goes to
/// the client link directly.
pub fn refusal(env: &Envelope, err: &GatewayError) -> Option<Envelope> {
    let (kind, payload) = match env.kind {
        Kind::Call => (Kind::Reply, encode(&reply(Err(err)))),
        Kind::StreamOpen => (Kind::StreamClose, encode(&close(Some(err)))),
        _ => return None,
    };
    Some(Envelope::new(kind, env.to.clone(), env.from.clone(), payload).caused_by(env.id))
}

fn send_error(err: SendError) -> GatewayError {
    match err {
        SendError::Refused { code, message } => GatewayError::Refused { code, message },
        SendError::NoRoute { to } => GatewayError::NoHandler(to.to_string()),
        SendError::Busy { retry_after, .. } => GatewayError::Busy { retry_after },
        SendError::Stopped => GatewayError::NoHandler("the server is stopping".into()),
    }
}

/// Client envelopes from the wire: stamp the client's grant, then hand them to
/// the gateway (Warden check here) or the router (Warden check at its gate).
/// A refusal is answered with its code, never dropped.
pub struct ToGateway {
    gw: RwLock<Option<(Gateway, GatewayClassify, Address)>>,
    warden: Arc<Warden>,
    grants: Arc<ClientGrants>,
    router: Router,
    clients: Arc<ToClients>,
    clock: Clock,
}

impl ToGateway {
    /// `warden` must be the same `Arc<Warden>` the router's `WardenGate` and
    /// `GatewayDeps.warden` hold: `check_envelope` keeps the open-call table
    /// that later reply, chunk and event checks consult.
    pub fn new(
        warden: Arc<Warden>,
        grants: Arc<ClientGrants>,
        router: Router,
        clients: Arc<ToClients>,
        clock: Clock,
    ) -> ToGateway {
        ToGateway {
            gw: RwLock::new(None),
            warden,
            grants,
            router,
            clients,
            clock,
        }
    }

    /// `address`: the gateway's own (`GatewayConfig::address`). The first
    /// gateway set wins; `false` if one was already set.
    pub fn set_gateway(&self, gw: Gateway, address: Address) -> bool {
        let mut slot = self.gw.write().unwrap_or_else(PoisonError::into_inner);
        if slot.is_some() {
            return false;
        }
        let classify = gw.classify();
        *slot = Some((gw, classify, address));
        true
    }

    /// Drops the gateway (at shutdown): it holds the client link, which
    /// holds the wire node, which holds this, so without it none is freed.
    /// Envelopes delivered after this wait as if the gateway were not set.
    pub fn detach(&self) {
        let gone = self
            .gw
            .write()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        drop(gone);
    }

    fn refuse(&self, env: &Envelope, err: &GatewayError) {
        if let Some(answer) = refusal(env, err)
            && self.clients.send(answer).is_err()
        {
            tracing::warn!(code = err.code(), to = %env.from, "a refusal could not reach its client");
        }
    }
}

impl Deliver for ToGateway {
    fn try_deliver(&self, env: Envelope) -> Result<(), Refused> {
        let slot = self.gw.read().unwrap_or_else(PoisonError::into_inner);
        let Some((gw, classify, address)) = slot.as_ref() else {
            return Err(Refused {
                env,
                retry_after: NOT_READY,
            });
        };
        let now = (self.clock)();
        let keep = env.clone();
        let stamped = match self.grants.stamp(env, now) {
            Ok(e) => e,
            Err(e) => {
                self.refuse(&keep, &e);
                return Ok(());
            }
        };
        match route(address, &stamped) {
            Route::Gateway => {
                let checked =
                    match self
                        .warden
                        .check_envelope(stamped, Origin::Local, classify, now)
                    {
                        Ok(c) => c,
                        Err(r) => {
                            self.refuse(
                                &keep,
                                &GatewayError::Refused {
                                    code: r.code(),
                                    message: r.to_string(),
                                },
                            );
                            return Ok(());
                        }
                    };
                match gw.deliver(checked) {
                    Err(GatewayError::Busy { retry_after }) => Err(Refused {
                        env: keep,
                        retry_after,
                    }),
                    Err(e) => {
                        self.refuse(&keep, &e);
                        Ok(())
                    }
                    Ok(()) => Ok(()),
                }
            }
            // The gateway fills the caller of a window's command, key or
            // UI event (contract spec 5.3); the client's own is dropped.
            Route::Router => match self
                .router
                .send(gw.stamp_caller(stamped).map_payload(Body::wire))
            {
                Ok(()) => Ok(()),
                Err(SendError::Busy { retry_after, .. }) => Err(Refused {
                    env: keep,
                    retry_after,
                }),
                Err(e) => {
                    self.refuse(&keep, &send_error(e));
                    Ok(())
                }
            },
        }
    }
}

/// The gateway's `ClientLink` over the wire node. Down until `set_node`
/// and after `detach`.
#[derive(Default)]
pub struct ToClients {
    node: RwLock<Option<WireNode>>,
}

impl ToClients {
    /// A link with no node yet: every send is `LinkError::Down`.
    pub fn new() -> ToClients {
        ToClients::default()
    }

    /// Sets the node once; `false` if one was already set.
    pub fn set_node(&self, node: WireNode) -> bool {
        let mut slot = self.node.write().unwrap_or_else(PoisonError::into_inner);
        if slot.is_some() {
            return false;
        }
        *slot = Some(node);
        true
    }

    /// Drops the wire node (at shutdown), which breaks the cycle wire node
    /// -> `ToGateway` -> this. Every later send is `LinkError::Down`.
    pub fn detach(&self) {
        let gone = self
            .node
            .write()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        drop(gone);
    }
}

impl ClientLink for ToClients {
    fn send(&self, env: Envelope) -> Result<(), LinkError> {
        let slot = self.node.read().unwrap_or_else(PoisonError::into_inner);
        let Some(node) = slot.as_ref() else {
            return Err(LinkError::Down);
        };
        node.send(env).map_err(|e| match e {
            WireError::Busy { retry_after } => LinkError::Busy(retry_after),
            _ => LinkError::Down,
        })
    }
}

/// The gateway's `ServerLink`: the router (its gate is the Warden).
pub struct RouterLink {
    router: Router,
}

impl RouterLink {
    /// Sends through `router`.
    pub fn new(router: Router) -> RouterLink {
        RouterLink { router }
    }
}

impl ServerLink for RouterLink {
    fn send(&self, env: Envelope) -> Result<(), LinkError> {
        self.router
            .send(env.map_payload(Body::wire))
            .map_err(|e| match e {
                SendError::Busy { retry_after, .. } => LinkError::Busy(retry_after),
                _ => LinkError::Down,
            })
    }
}

/// Wire bytes as they are; the `h7.svc.common` framing values an actor may
/// send as `Body::Local` (Plan 7 decision 3 sends wire bytes) encoded.
pub fn encode_body(body: &Body) -> Result<Bytes, ServerError> {
    if let Some(b) = body.as_wire() {
        return Ok(b.clone());
    }
    if let Some(m) = body.get::<Reply>() {
        return Ok(Bytes::from(m.encode_to_vec()));
    }
    if let Some(m) = body.get::<StreamClose>() {
        return Ok(Bytes::from(m.encode_to_vec()));
    }
    if let Some(m) = body.get::<Event>() {
        return Ok(Bytes::from(m.encode_to_vec()));
    }
    if let Some(m) = body.get::<Call>() {
        return Ok(Bytes::from(m.encode_to_vec()));
    }
    if let Some(m) = body.get::<Bytes>() {
        return Ok(m.clone());
    }
    if let Some(m) = body.get::<Vec<u8>>() {
        return Ok(Bytes::from(m.clone()));
    }
    Err(ServerError::Unencodable)
}

/// The kernel route for `client/**`: what actors send a client goes
/// through `Gateway::to_client`, one actor per client so its order is kept.
pub struct ClientForward {
    gw: Arc<OnceLock<Gateway>>,
}

impl ClientForward {
    /// `gw` is set once the gateway starts; letters before that are logged and dropped.
    pub fn new(gw: Arc<OnceLock<Gateway>>) -> ClientForward {
        ClientForward { gw }
    }
}

impl Factory for ClientForward {
    fn make(&self, _addr: &Address) -> Box<dyn Behaviour> {
        Box::new(Forward {
            gw: self.gw.clone(),
        })
    }
}

struct Forward {
    gw: Arc<OnceLock<Gateway>>,
}

impl Behaviour for Forward {
    fn start<'a>(&'a mut self, _ctx: &'a Ctx) -> BoxFuture<'a, Result<(), ActorFault>> {
        Box::pin(async { Ok(()) })
    }

    fn handle<'a>(
        &'a mut self,
        _ctx: &'a Ctx,
        letter: Letter,
    ) -> BoxFuture<'a, Result<(), ActorFault>> {
        Box::pin(async move {
            let Some(gw) = self.gw.get() else {
                tracing::warn!(to = %letter.to, "a letter for a client arrived before the gateway");
                return Ok(());
            };
            let bytes = match encode_body(&letter.payload) {
                Ok(b) => b,
                Err(e) => {
                    tracing::warn!(code = %h7_errors::Coded::code(&e), to = %letter.to, from = %letter.from, "{e}");
                    return Ok(());
                }
            };
            let env = letter.map_payload(|_| bytes);
            for _ in 0..BUSY_TRIES {
                match gw.to_client(env.clone()) {
                    Err(GatewayError::Busy { retry_after }) => {
                        tokio::time::sleep(retry_after).await
                    }
                    Err(e) => {
                        tracing::debug!(code = e.code(), to = %env.to, "dropped for a client: {e}");
                        return Ok(());
                    }
                    Ok(()) => return Ok(()),
                }
            }
            tracing::warn!(to = %env.to, "a client stayed busy; one envelope dropped");
            Ok(())
        })
    }
}

/// Client addresses in `seen` that no longer have a link, removed from
/// `seen`; client peers now linked are added.
pub fn gone(seen: &mut BTreeSet<Address>, peers: &[Peer]) -> Vec<Address> {
    let now: BTreeSet<Address> = peers
        .iter()
        .filter(|p| p.kind == PeerKind::Client)
        .map(|p| p.addr.clone())
        .collect();
    let left: Vec<Address> = seen.difference(&now).cloned().collect();
    *seen = now;
    left
}
