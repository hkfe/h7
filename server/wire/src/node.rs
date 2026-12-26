//! A node's wire: transports, listeners, the handshake, and one peer task
//! per remote node, client or agent that owns its delivery state across
//! reconnects (Decisions 9, 14 and 15).

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, RwLock};

use h7_identity::Keypair;
use h7_kernel::{Address, Envelope, Grant};
use tokio::sync::{Notify, mpsc, mpsc::error::TrySendError};
use tokio_util::sync::CancellationToken;
use tokio_util::task::TaskTracker;

use crate::handshake::{FEATURES, LocalHello, Peer, PeerKind, accept_handshake, dial_handshake};
use crate::inbox::Deliver;
use crate::link::{LinkCtx, LinkEnd, LinkState, run_link};
use crate::transport::split_endpoint;
use crate::{Conn, Transport, WireConfig, WireError};

/// Decides which peers may link (Plan 4's keyring plugs in here).
pub type AdmitFn = Arc<dyn Fn(&Peer) -> bool + Send + Sync>;

#[derive(Clone)]
pub struct NodeConfig {
    /// This node's address, `h7://owner/node`.
    pub node: Address,
    pub key: Arc<Keypair>,
    pub wire: WireConfig,
    pub features: Vec<String>,
    pub required: Vec<String>,
    /// Decides which peers may link, for example
    /// `move |p| keyring.admits(&p.key, p.kind)`.
    pub admit: AdmitFn,
}

impl NodeConfig {
    /// `FEATURES`, no required features. `admit` is required: no node runs
    /// admit-all by default.
    pub fn new(node: Address, key: Arc<Keypair>, admit: AdmitFn) -> NodeConfig {
        NodeConfig {
            node,
            key,
            wire: WireConfig::default(),
            features: FEATURES.iter().map(|f| (*f).to_owned()).collect(),
            required: Vec::new(),
            admit,
        }
    }
}

/// Which side opened a connection.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Dir {
    Dialed,
    Accepted,
}

type Incoming = (Conn, Dir);

struct Slot {
    peer: Peer,
    submit: mpsc::Sender<Envelope>,
    conns: mpsc::Sender<Incoming>,
    sever: Arc<Notify>,
    redial: Arc<Mutex<Option<String>>>,
    /// The direction of the connection the peer task runs or is about to
    /// run; `None` while it has none.
    live: Arc<Mutex<Option<Dir>>>,
}

struct Inner {
    cfg: NodeConfig,
    deliver: Arc<dyn Deliver>,
    transports: RwLock<HashMap<String, Arc<dyn Transport>>>,
    peers: Mutex<HashMap<Address, Slot>>,
    shutdown: CancellationToken,
    tasks: TaskTracker,
}

/// Why the peer task left a running connection.
enum Switch {
    Ended(LinkEnd),
    To(Incoming),
    Severed,
}

#[derive(Clone)]
pub struct WireNode(Arc<Inner>);

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

impl WireNode {
    pub fn new(cfg: NodeConfig, deliver: Arc<dyn Deliver>) -> WireNode {
        WireNode(Arc::new(Inner {
            cfg,
            deliver,
            transports: RwLock::new(HashMap::new()),
            peers: Mutex::new(HashMap::new()),
            shutdown: CancellationToken::new(),
            tasks: TaskTracker::new(),
        }))
    }

    pub fn node(&self) -> &Address {
        &self.0.cfg.node
    }

    /// Adds a transport, keyed by its scheme; adding the same scheme again replaces it.
    pub fn add_transport(&self, transport: Arc<dyn Transport>) {
        self.0
            .transports
            .write()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(transport.scheme().to_owned(), transport);
    }

    fn transport(&self, scheme: &str) -> Result<Arc<dyn Transport>, WireError> {
        self.0
            .transports
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .get(scheme)
            .cloned()
            .ok_or_else(|| WireError::BadEndpoint {
                endpoint: format!("{scheme}: (no such transport)"),
            })
    }

    fn hello(&self) -> LocalHello {
        let c = &self.0.cfg;
        LocalHello {
            features: c.features.clone(),
            required: c.required.clone(),
            ..LocalHello::new(c.node.clone(), c.key.clone())
        }
    }

    fn peers_lock(&self) -> MutexGuard<'_, HashMap<Address, Slot>> {
        lock(&self.0.peers)
    }

    /// Listens on `scheme:addr`; returns the bound endpoint (the real port for port 0).
    pub async fn listen(&self, endpoint: &str) -> Result<String, WireError> {
        let (scheme, at) = split_endpoint(endpoint)?;
        let mut listener = self.transport(scheme)?.listen(at).await?;
        let local = listener.local_endpoint();
        let me = self.clone();
        self.0.tasks.spawn(async move {
            loop {
                tokio::select! {
                    got = listener.accept() => match got {
                        Ok(conn) => {
                            let me2 = me.clone();
                            let stop = me.0.shutdown.clone();
                            me.0.tasks.spawn(async move {
                                tokio::select! {
                                    () = me2.accept_conn(conn) => {}
                                    () = stop.cancelled() => {}
                                }
                            });
                        }
                        Err(WireError::Closed) => return,
                        Err(e) => {
                            tracing::warn!(code = e.code(), "accept failed: {e}");
                            tokio::time::sleep(me.0.cfg.wire.redial_initial).await;
                        }
                    },
                    () = me.0.shutdown.cancelled() => return,
                }
            }
        });
        Ok(local)
    }

    async fn accept_conn(&self, mut conn: Conn) {
        let cfg = &self.0.cfg;
        match accept_handshake(
            &mut conn,
            &self.hello(),
            cfg.wire.handshake_timeout,
            &*cfg.admit,
        )
        .await
        {
            Ok(peer) => match self.attach(peer, conn, Dir::Accepted, None) {
                Ok(()) => {}
                Err(WireError::DuplicateLink) => {
                    tracing::debug!("kept the connection dialed by the lower key");
                }
                Err(e) => tracing::warn!(code = e.code(), "incoming link refused: {e}"),
            },
            Err(e) => {
                tracing::warn!(code = e.code(), remote = %conn.info.remote, "handshake failed: {e}");
            }
        }
    }

    async fn dial_peer(
        &self,
        endpoint: &str,
        expect: Option<&Peer>,
    ) -> Result<(Conn, Peer), WireError> {
        let (scheme, target) = split_endpoint(endpoint)?;
        let mut conn = self.transport(scheme)?.dial(target).await?;
        let peer =
            dial_handshake(&mut conn, &self.hello(), self.0.cfg.wire.handshake_timeout).await?;
        if expect.is_some_and(|want| want.key != peer.key) {
            let _ = conn.tx.close().await;
            return Err(WireError::PeerKeyMismatch);
        }
        if !(self.0.cfg.admit)(&peer) {
            let _ = conn.tx.close().await;
            return Err(WireError::NotAdmitted {
                node: peer.addr.to_string(),
            });
        }
        Ok((conn, peer))
    }

    /// Dials, handshakes, admits and keeps the link up (redials with backoff).
    pub async fn connect(&self, endpoint: &str) -> Result<Peer, WireError> {
        let (conn, peer) = self.dial_peer(endpoint, None).await?;
        match self.attach(peer.clone(), conn, Dir::Dialed, Some(endpoint.to_owned())) {
            // A duplicate lost the tie-break: the link already runs on the other connection.
            Ok(()) | Err(WireError::DuplicateLink) => Ok(peer),
            Err(e) => Err(e),
        }
    }

    /// Decision 15: both sides keep the connection dialed by the lower key.
    fn preferred(&self, peer: &Peer) -> Dir {
        if self.0.cfg.key.public().to_bytes() < peer.key.to_bytes() {
            Dir::Dialed
        } else {
            Dir::Accepted
        }
    }

    /// Closes a connection we will not run, in a tracked task: a QUIC
    /// close can wait for the peer, and must not stall the caller.
    fn close_later(&self, mut conn: Conn) {
        self.0.tasks.spawn(async move {
            let _ = conn.tx.close().await;
        });
    }

    fn attach(
        &self,
        peer: Peer,
        conn: Conn,
        dir: Dir,
        redial: Option<String>,
    ) -> Result<(), WireError> {
        let mut peers = self.peers_lock();
        if let Some(slot) = peers.get(&peer.addr) {
            if slot.peer.key != peer.key {
                drop(peers);
                self.close_later(conn);
                return Err(WireError::PeerKeyMismatch);
            }
            if redial.is_some() {
                *lock(&slot.redial) = redial;
            }
            // An early answer for the logs; the peer task decides against
            // the connection it really runs.
            let live = *lock(&slot.live);
            if live.is_some_and(|cur| cur != dir) && dir != self.preferred(&peer) {
                drop(peers);
                self.close_later(conn);
                return Err(WireError::DuplicateLink);
            }
            return match slot.conns.try_send((conn, dir)) {
                Ok(()) => Ok(()),
                Err(TrySendError::Full((conn, _)) | TrySendError::Closed((conn, _))) => {
                    drop(peers);
                    self.close_later(conn);
                    Err(WireError::Busy {
                        retry_after: self.0.cfg.wire.redial_initial,
                    })
                }
            };
        }
        let (submit, submit_rx) = mpsc::channel(self.0.cfg.wire.submit_buffer.max(1));
        let (conns, conns_rx) = mpsc::channel(4);
        let sever = Arc::new(Notify::new());
        let redial = Arc::new(Mutex::new(redial));
        // Set now, not when the peer task starts, so `send` and a second
        // connection see a link from the moment one is handed over.
        let live = Arc::new(Mutex::new(Some(dir)));
        peers.insert(
            peer.addr.clone(),
            Slot {
                peer: peer.clone(),
                submit,
                conns,
                sever: sever.clone(),
                redial: redial.clone(),
                live: live.clone(),
            },
        );
        drop(peers);
        let me = self.clone();
        self.0.tasks.spawn(me.peer_task(
            peer,
            (conn, dir),
            conns_rx,
            submit_rx,
            sever,
            redial,
            live,
        ));
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    async fn peer_task(
        self,
        peer: Peer,
        first: Incoming,
        mut conns: mpsc::Receiver<Incoming>,
        mut submit: mpsc::Receiver<Envelope>,
        sever: Arc<Notify>,
        redial: Arc<Mutex<Option<String>>>,
        live: Arc<Mutex<Option<Dir>>>,
    ) {
        let deliver = self.0.deliver.clone();
        let wire = self.0.cfg.wire.clone();
        let ctx = LinkCtx::new(self.0.cfg.node.clone(), peer.clone());
        let preferred = self.preferred(&peer);
        let mut state = LinkState::new(&wire);
        let mut next = Some(first);
        loop {
            let (mut conn, dir) = match next.take() {
                Some(c) => c,
                None => match self.reconnect(&peer, &mut conns, &redial).await {
                    Some(c) => c,
                    None => return,
                },
            };
            *lock(&live) = Some(dir);
            // `run_link` must never run the same `Conn` twice, so a newer
            // connection is judged while the current one keeps running.
            let switch = {
                let run = run_link(&mut conn, &mut state, &mut submit, &*deliver, &wire, &ctx);
                tokio::pin!(run);
                loop {
                    tokio::select! {
                        end = &mut run => break Switch::Ended(end),
                        Some((c, d)) = conns.recv() => {
                            if d == dir || d == preferred {
                                break Switch::To((c, d));
                            }
                            tracing::debug!(peer = %peer.addr, "kept the connection dialed by the lower key");
                            self.close_later(c);
                        }
                        () = sever.notified() => break Switch::Severed,
                        () = self.0.shutdown.cancelled() => return,
                    }
                }
            };
            match switch {
                Switch::Ended(LinkEnd::Drained) => return,
                Switch::Ended(LinkEnd::PeerClosed) => {
                    tracing::info!(peer = %peer.addr, "link closed by the peer");
                }
                Switch::Ended(LinkEnd::Failed(e)) => {
                    tracing::warn!(peer = %peer.addr, code = e.code(), "link failed: {e}");
                }
                Switch::To(newer) => {
                    self.close_later(conn);
                    next = Some(newer);
                    continue;
                }
                Switch::Severed => {
                    tracing::info!(peer = %peer.addr, "link severed");
                    self.close_later(conn);
                }
            }
            *lock(&live) = None;
        }
    }

    async fn reconnect(
        &self,
        peer: &Peer,
        conns: &mut mpsc::Receiver<Incoming>,
        redial: &Mutex<Option<String>>,
    ) -> Option<Incoming> {
        let wire = &self.0.cfg.wire;
        let mut delay = wire.redial_initial;
        loop {
            let endpoint = lock(redial).clone();
            let attempt = async {
                match &endpoint {
                    Some(ep) => self.dial_peer(ep, Some(peer)).await,
                    None => std::future::pending().await,
                }
            };
            tokio::select! {
                c = conns.recv() => return c,
                r = attempt => match r {
                    Ok((conn, _)) => return Some((conn, Dir::Dialed)),
                    Err(e) => tracing::debug!(peer = %peer.addr, code = e.code(), "redial failed: {e}"),
                },
                () = self.0.shutdown.cancelled() => return None,
            }
            tokio::select! {
                () = tokio::time::sleep(delay) => {}
                c = conns.recv() => return c,
                () = self.0.shutdown.cancelled() => return None,
            }
            delay = delay.saturating_mul(2).min(wire.redial_max);
        }
    }

    /// Decision 14: a remote node address routes by node; a local address
    /// routes to the client or agent link that owns it or an ancestor.
    fn route<'a>(&self, peers: &'a HashMap<Address, Slot>, to: &Address) -> Option<&'a Slot> {
        let node = to.node_address();
        if node != self.0.cfg.node {
            return peers.get(&node);
        }
        let mut at = Some(to.clone());
        while let Some(addr) = at {
            if let Some(slot) = peers.get(&addr)
                && slot.peer.kind != PeerKind::Node
            {
                return Some(slot);
            }
            at = addr.parent();
        }
        None
    }

    /// Queues `env` for the link that owns `env.to` (Decision 14). Never blocks:
    /// `NoRoute` without a link, `Busy { retry_after }` when that link's queue is
    /// full, `PeerDown` when it is full and the link is down, `Protocol` for a `Grant::Ref`.
    pub fn send(&self, env: Envelope) -> Result<(), WireError> {
        if matches!(env.grant, Grant::Ref(_)) {
            return Err(WireError::Protocol {
                what: "a grant reference only means something on one link; send the token".into(),
            });
        }
        let peers = self.peers_lock();
        let slot = self
            .route(&peers, &env.to)
            .ok_or_else(|| WireError::NoRoute {
                to: env.to.to_string(),
            })?;
        slot.submit.try_send(env).map_err(|e| match e {
            TrySendError::Full(env) if lock(&slot.live).is_none() => WireError::PeerDown {
                to: env.to.to_string(),
            },
            TrySendError::Full(_) => WireError::Busy {
                retry_after: self.0.cfg.wire.busy_hint,
            },
            TrySendError::Closed(_) => WireError::Closed,
        })
    }

    pub fn peers(&self) -> Vec<Peer> {
        self.peers_lock().values().map(|s| s.peer.clone()).collect()
    }

    /// Test hook: drops the current connection to `addr` (the link
    /// reconnects). `false` when no link to `addr` runs.
    #[doc(hidden)]
    pub fn sever(&self, addr: &Address) -> bool {
        match self.peers_lock().get(addr) {
            Some(slot) if lock(&slot.live).is_some() => {
                slot.sever.notify_one();
                true
            }
            _ => false,
        }
    }

    /// Stops listeners, in-flight handshakes and every peer task, and waits for them.
    pub async fn shutdown(&self) {
        self.0.shutdown.cancel();
        self.0.tasks.close();
        self.0.tasks.wait().await;
    }
}
