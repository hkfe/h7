//! A node's wire: transports, listeners, the handshake, and one peer task
//! per remote node, client or agent that owns its delivery state across
//! reconnects (Decisions 9, 14 and 15).

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, RwLock};
use std::time::Duration;

use h7_identity::Keypair;
use h7_kernel::{Address, Envelope, Grant};
use tokio::sync::{Notify, Semaphore, mpsc, mpsc::error::TrySendError};
use tokio_util::sync::CancellationToken;
use tokio_util::task::TaskTracker;

use crate::handshake::{FEATURES, LocalHello, Peer, PeerKind, accept_handshake, dial_handshake};
use crate::inbox::Deliver;
use crate::link::{LinkCtx, LinkEnd, LinkState, Tap, TapDir, run_link};
use crate::transport::split_endpoint;
use crate::{Conn, Transport, WireConfig, WireError};

/// Decides which peers may link (Plan 4's keyring plugs in here).
pub type AdmitFn = Arc<dyn Fn(&Peer) -> bool + Send + Sync>;

/// Told when a peer's connection ends: closed by the peer, failed,
/// severed, or replaced by a newer connection. The peer may link again,
/// and its delivery state is kept. It runs on the peer's task before the
/// next connection delivers anything, so keep it short. The server ends a
/// client's gateway session here (`Gateway::client_gone`).
pub type LinkDownFn = Arc<dyn Fn(&Peer) + Send + Sync>;

/// Told when a connection to a peer starts running (the first one and each
/// reconnect), before it delivers anything. Keep it short, like [`LinkDownFn`].
pub type LinkUpFn = Arc<dyn Fn(&Peer) + Send + Sync>;

/// Sees every envelope each peer's link reads or writes, acks included
/// (the server's `h7 debug` tap). It runs on the link's own task for each
/// envelope: return at once, and do nothing costly while nobody watches.
pub type PeerTap = Arc<dyn Fn(&Peer, TapDir, &Envelope) + Send + Sync>;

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
    /// See [`LinkDownFn`]. `None`: nobody is told.
    pub on_link_down: Option<LinkDownFn>,
    /// See [`LinkUpFn`]. `None`: nobody is told.
    pub on_link_up: Option<LinkUpFn>,
    /// See [`PeerTap`]. `None`: no link is tapped.
    pub tap: Option<PeerTap>,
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
            on_link_down: None,
            on_link_up: None,
            tap: None,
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

/// Closes `conn`, giving up after `wait` or at shutdown: a byte transport
/// flushes before it closes, and a peer that stopped reading would hold
/// that flush (and `shutdown`) forever.
async fn close_bounded(mut conn: Conn, wait: Duration, shutdown: &CancellationToken) {
    tokio::select! {
        _ = tokio::time::timeout(wait, conn.tx.close()) => {}
        () = shutdown.cancelled() => {}
    }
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
    /// `Closed` after `shutdown`.
    pub async fn listen(&self, endpoint: &str) -> Result<String, WireError> {
        self.check_open()?;
        let (scheme, at) = split_endpoint(endpoint)?;
        let mut listener = self.transport(scheme)?.listen(at).await?;
        let local = listener.local_endpoint();
        let me = self.clone();
        let handshakes = Arc::new(Semaphore::new(self.0.cfg.wire.max_handshakes.max(1)));
        self.0.tasks.spawn(async move {
            let stop = me.0.shutdown.clone();
            loop {
                tokio::select! {
                    got = listener.accept() => match got {
                        Ok(conn) => {
                            // Dropping the conn refuses it: the dialer sees the
                            // connection close before any handshake.
                            let Ok(permit) = handshakes.clone().try_acquire_owned() else {
                                tracing::warn!(remote = %conn.info.remote, "too many handshakes in flight; connection dropped");
                                continue;
                            };
                            let me2 = me.clone();
                            let stop = stop.clone();
                            me.0.tasks.spawn(async move {
                                let _permit = permit;
                                tokio::select! {
                                    () = me2.accept_conn(conn) => {}
                                    () = stop.cancelled() => {}
                                }
                            });
                        }
                        Err(WireError::Closed) => return,
                        Err(e) => {
                            tracing::warn!(code = %e.code(), "accept failed: {e}");
                            tokio::select! {
                                () = tokio::time::sleep(me.0.cfg.wire.redial_initial) => {}
                                () = stop.cancelled() => return,
                            }
                        }
                    },
                    () = stop.cancelled() => return,
                }
            }
        });
        Ok(local)
    }

    fn check_open(&self) -> Result<(), WireError> {
        if self.0.shutdown.is_cancelled() {
            return Err(WireError::Closed);
        }
        Ok(())
    }

    async fn close_now(&self, conn: Conn) {
        close_bounded(conn, self.0.cfg.wire.handshake_timeout, &self.0.shutdown).await;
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
                Err(e) => tracing::warn!(code = %e.code(), "incoming link refused: {e}"),
            },
            Err(e) => {
                tracing::warn!(code = %e.code(), remote = %conn.info.remote, "handshake failed: {e}");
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
            self.close_now(conn).await;
            return Err(WireError::PeerKeyMismatch);
        }
        if !(self.0.cfg.admit)(&peer) {
            self.close_now(conn).await;
            return Err(WireError::NotAdmitted {
                node: peer.addr.to_string(),
            });
        }
        Ok((conn, peer))
    }

    /// Dials, handshakes, admits and keeps the link up (redials with backoff).
    /// `Closed` after `shutdown`.
    pub async fn connect(&self, endpoint: &str) -> Result<Peer, WireError> {
        self.check_open()?;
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
    /// close can wait for the peer, and must not stall the caller. The
    /// close is bounded (`close_bounded`), so these tasks never pile up.
    fn close_later(&self, conn: Conn) {
        let wait = self.0.cfg.wire.handshake_timeout;
        let stop = self.0.shutdown.clone();
        self.0
            .tasks
            .spawn(async move { close_bounded(conn, wait, &stop).await });
    }

    fn attach(
        &self,
        peer: Peer,
        conn: Conn,
        dir: Dir,
        redial: Option<String>,
    ) -> Result<(), WireError> {
        let mut peers = self.peers_lock();
        if self.0.shutdown.is_cancelled() {
            drop(peers);
            self.close_later(conn);
            return Err(WireError::Closed);
        }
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
        let mut ctx = LinkCtx::new(self.0.cfg.node.clone(), peer.clone());
        if let Some(tap) = self.0.cfg.tap.clone() {
            let who = peer.clone();
            let tap: Tap = Arc::new(move |dir, env| tap(&who, dir, env));
            ctx.tap = Some(tap);
        }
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
            if let Some(f) = &self.0.cfg.on_link_up {
                f(&peer);
            }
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
                    tracing::warn!(peer = %peer.addr, code = %e.code(), "link failed: {e}");
                }
                Switch::To(newer) => {
                    self.close_later(conn);
                    self.link_down(&peer);
                    next = Some(newer);
                    continue;
                }
                Switch::Severed => {
                    tracing::info!(peer = %peer.addr, "link severed");
                    self.close_later(conn);
                }
            }
            *lock(&live) = None;
            self.link_down(&peer);
        }
    }

    fn link_down(&self, peer: &Peer) {
        if let Some(f) = &self.0.cfg.on_link_down {
            f(peer);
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
                    Err(e) => tracing::debug!(peer = %peer.addr, code = %e.code(), "redial failed: {e}"),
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

    /// The peers whose link is up now ([`WireNode::peers`] also keeps the
    /// ones waiting to reconnect).
    pub fn linked(&self) -> Vec<Peer> {
        self.peers_lock()
            .values()
            .filter(|s| lock(&s.live).is_some())
            .map(|s| s.peer.clone())
            .collect()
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

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use bytes::Bytes;
    use h7_identity::KeyKind;
    use h7_kernel::Kind;

    use super::*;
    use crate::inbox::Refused;
    use crate::transport::mem::MemTransport;
    use crate::{BoxFut, ConnInfo, EnvelopeRx, EnvelopeTx};

    fn a(s: &str) -> Address {
        s.parse().unwrap()
    }

    /// Hands every delivery to a channel.
    struct Sink(mpsc::UnboundedSender<Envelope>);

    impl Deliver for Sink {
        fn try_deliver(&self, env: Envelope) -> Result<(), Refused> {
            let _ = self.0.send(env);
            Ok(())
        }
    }

    fn sink() -> (Arc<dyn Deliver>, mpsc::UnboundedReceiver<Envelope>) {
        let (tx, rx) = mpsc::unbounded_channel();
        (Arc::new(Sink(tx)), rx)
    }

    fn node_with(
        name: &str,
        key: Keypair,
        mem: &MemTransport,
        deliver: Arc<dyn Deliver>,
        tune: impl FnOnce(&mut WireConfig),
    ) -> WireNode {
        let mut cfg = NodeConfig::new(
            a(&format!("h7://o/{name}")),
            Arc::new(key),
            Arc::new(|_: &Peer| true),
        );
        cfg.wire.redial_initial = Duration::from_millis(20);
        tune(&mut cfg.wire);
        let n = WireNode::new(cfg, deliver);
        n.add_transport(Arc::new(mem.clone()));
        n
    }

    impl WireNode {
        fn live_dir(&self, addr: &Address) -> Option<Dir> {
            self.peers_lock().get(addr).and_then(|s| *lock(&s.live))
        }
    }

    /// A peer that is alive but never reads: its close (a flush) never ends.
    struct StuckTx;
    struct IdleRx;

    impl EnvelopeTx for StuckTx {
        fn send(&mut self, _env: Envelope) -> BoxFut<'_, Result<(), WireError>> {
            Box::pin(std::future::pending())
        }
        fn close(&mut self) -> BoxFut<'_, Result<(), WireError>> {
            Box::pin(std::future::pending())
        }
    }

    impl EnvelopeRx for IdleRx {
        fn recv(&mut self) -> BoxFut<'_, Result<Option<Envelope>, WireError>> {
            Box::pin(std::future::pending())
        }
    }

    fn stuck_conn() -> Conn {
        Conn {
            tx: Box::new(StuckTx),
            rx: Box::new(IdleRx),
            info: ConnInfo {
                transport: "mem",
                remote: "mem:stuck".into(),
                tls_peer_key: None,
                channel_binding: None,
            },
            guard: None,
        }
    }

    fn peer_with(addr: &Address, key: &Keypair) -> Peer {
        let features: std::collections::BTreeSet<String> =
            FEATURES.iter().map(|f| (*f).to_owned()).collect();
        Peer {
            kind: PeerKind::Node,
            addr: addr.clone(),
            node: addr.node_address(),
            key: key.public(),
            ver: h7_kernel::PROTOWIRE_VERSION,
            features: features.clone(),
            offered: features,
        }
    }

    #[tokio::test]
    async fn shutdown_returns_while_a_severed_stalled_connection_closes() {
        let mem = MemTransport::new(8);
        let (deliver, _rx) = sink();
        let n = node_with(
            "a",
            Keypair::generate(KeyKind::Node).unwrap(),
            &mem,
            deliver,
            // Long enough that only shutdown can end the close.
            |w| w.handshake_timeout = Duration::from_secs(600),
        );
        let b = a("h7://o/b");
        let peer = peer_with(&b, &Keypair::generate(KeyKind::Node).unwrap());
        n.attach(peer, stuck_conn(), Dir::Accepted, None).unwrap();
        assert!(n.sever(&b));
        // The severed connection's close is now stuck in a tracked task.
        tokio::time::timeout(Duration::from_secs(10), async {
            while n.live_dir(&b).is_some() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap();
        tokio::time::timeout(Duration::from_secs(10), n.shutdown())
            .await
            .expect("shutdown must not wait on a stalled close");
    }

    #[tokio::test]
    async fn stalled_closes_give_up_instead_of_piling_up() {
        let mem = MemTransport::new(8);
        let (deliver, _rx) = sink();
        let n = node_with(
            "a",
            Keypair::generate(KeyKind::Node).unwrap(),
            &mem,
            deliver,
            |w| w.handshake_timeout = Duration::from_millis(50),
        );
        for _ in 0..5 {
            n.close_later(stuck_conn());
        }
        assert_eq!(n.0.tasks.len(), 5);
        tokio::time::timeout(Duration::from_secs(10), async {
            while !n.0.tasks.is_empty() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("every bounded close ends");
    }

    /// Two node keys, the lower one first (Decision 15 byte order).
    fn ordered_keys() -> (Keypair, Keypair) {
        let x = Keypair::generate(KeyKind::Node).unwrap();
        let y = Keypair::generate(KeyKind::Node).unwrap();
        if x.public().to_bytes() < y.public().to_bytes() {
            (x, y)
        } else {
            (y, x)
        }
    }

    async fn wait_settled(lo: &WireNode, hi: &WireNode) {
        let (lo_addr, hi_addr) = (lo.node().clone(), hi.node().clone());
        let want = (Some(Dir::Dialed), Some(Dir::Accepted));
        tokio::time::timeout(Duration::from_secs(10), async {
            let mut stable = 0;
            while stable < 20 {
                tokio::time::sleep(Duration::from_millis(10)).await;
                if (lo.live_dir(&hi_addr), hi.live_dir(&lo_addr)) == want {
                    stable += 1;
                } else {
                    stable = 0;
                }
            }
        })
        .await
        .unwrap_or_else(|_| {
            panic!(
                "never settled on the lower key's connection: lo {:?}, hi {:?}",
                lo.live_dir(&hi_addr),
                hi.live_dir(&lo_addr)
            )
        });
    }

    fn both_ways(lo: &WireNode, hi: &WireNode, n: u8) {
        let (lo_thread, hi_thread) = (
            a(&format!("{}/thread/1", lo.node())),
            a(&format!("{}/thread/1", hi.node())),
        );
        for (from, to, sender) in [(&lo_thread, &hi_thread, lo), (&hi_thread, &lo_thread, hi)] {
            let env = Envelope::new(Kind::Event, from.clone(), to.clone(), Bytes::from(vec![n]));
            sender.send(env).unwrap();
        }
    }

    async fn tie_break_case(lower_dials_first: bool) {
        let mem = MemTransport::new(64);
        let (lo_key, hi_key) = ordered_keys();
        let ((d_lo, mut got_lo), (d_hi, mut got_hi)) = (sink(), sink());
        let lo = node_with("lo", lo_key, &mem, d_lo, |_| {});
        let hi = node_with("hi", hi_key, &mem, d_hi, |_| {});
        let (e_lo, e_hi) = (
            lo.listen("mem:lo").await.unwrap(),
            hi.listen("mem:hi").await.unwrap(),
        );
        let (first, first_to, second, second_to) = if lower_dials_first {
            (&lo, &e_hi, &hi, &e_lo)
        } else {
            (&hi, &e_lo, &lo, &e_hi)
        };
        first.connect(first_to).await.unwrap();
        // Let the first link run on both sides before the reverse dial.
        tokio::time::timeout(Duration::from_secs(10), async {
            while lo.live_dir(hi.node()).is_none() || hi.live_dir(lo.node()).is_none() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap();
        second.connect(second_to).await.unwrap();
        wait_settled(&lo, &hi).await;
        both_ways(&lo, &hi, 1);
        let within = Duration::from_secs(10);
        assert_eq!(
            tokio::time::timeout(within, got_hi.recv())
                .await
                .unwrap()
                .unwrap()
                .payload[..],
            [1]
        );
        assert_eq!(
            tokio::time::timeout(within, got_lo.recv())
                .await
                .unwrap()
                .unwrap()
                .payload[..],
            [1]
        );
        lo.shutdown().await;
        hi.shutdown().await;
    }

    #[tokio::test]
    async fn a_reverse_dial_from_the_higher_key_is_dropped() {
        // lo -> hi runs; hi -> lo arrives and loses on both sides.
        tie_break_case(true).await;
    }

    #[tokio::test]
    async fn a_reverse_dial_from_the_lower_key_takes_over() {
        // hi -> lo runs; lo -> hi arrives and replaces it on both sides.
        tie_break_case(false).await;
    }

    #[tokio::test]
    async fn a_same_direction_reconnect_replaces_the_running_connection() {
        let mem = MemTransport::new(64);
        let (deliver, _rx) = sink();
        let n = node_with(
            "n",
            Keypair::generate(KeyKind::Node).unwrap(),
            &mem,
            deliver,
            |_| {},
        );
        n.listen("mem:n").await.unwrap();
        let x = a("h7://o/x");
        let hello = LocalHello::new(
            x.clone(),
            Arc::new(Keypair::generate(KeyKind::Node).unwrap()),
        );
        let mut first = mem.dial("n").await.unwrap();
        dial_handshake(&mut first, &hello, Duration::from_secs(5))
            .await
            .unwrap();
        tokio::time::timeout(Duration::from_secs(10), async {
            while n.live_dir(&x).is_none() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap();
        let mut second = mem.dial("n").await.unwrap();
        dial_handshake(&mut second, &hello, Duration::from_secs(5))
            .await
            .unwrap();
        // The node closes the first connection, whatever the key order...
        tokio::time::timeout(Duration::from_secs(10), async {
            while first.rx.recv().await.unwrap().is_some() {}
        })
        .await
        .expect("the replaced connection is closed");
        // ...and keeps running the second one.
        let still_open = tokio::time::timeout(Duration::from_millis(300), async {
            while second.rx.recv().await.unwrap().is_some() {}
        })
        .await
        .is_err();
        assert!(still_open, "the newer connection must stay up");
        assert_eq!(n.live_dir(&x), Some(Dir::Accepted));
        n.shutdown().await;
    }
}
