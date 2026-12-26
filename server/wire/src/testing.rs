//! Test support shared by this crate's tests and other crates' tests (only
//! with feature `testing`): a fake bounded mailbox, numbered envelopes,
//! lane checks, peers and the QUIC mesh harness (`Mesh`, nightly tests).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::missing_panics_doc)]

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use bytes::Bytes;
use h7_identity::{KeyKind, Keypair};
use h7_kernel::{Address, Envelope, Kind, MsgId, PROTOWIRE_VERSION};
use tokio::sync::Notify;

use crate::handshake::{FEATURES, Peer, PeerKind};
use crate::inbox::{Deliver, Refused};
use crate::link::LinkCtx;
use crate::node::{NodeConfig, WireNode};
use crate::transport::quic::QuicTransport;
use crate::{WireConfig, WireError};

type RefusePred = Box<dyn Fn(&Envelope) -> bool + Send + Sync>;

pub struct Collect {
    inner: Mutex<Inner>,
    notify: Notify,
    cap: usize,
    refuse_once: Option<RefusePred>,
    refuse_all: bool,
}

#[derive(Default)]
struct Inner {
    got: Vec<Envelope>,
    refused_ids: HashSet<MsgId>,
    refusals: u64,
}

const RETRY_AFTER: Duration = Duration::from_millis(10);

impl Collect {
    fn build(cap: usize, refuse_once: Option<RefusePred>, refuse_all: bool) -> Arc<Collect> {
        Arc::new(Collect {
            inner: Mutex::default(),
            notify: Notify::new(),
            cap,
            refuse_once,
            refuse_all,
        })
    }

    pub fn new() -> Arc<Collect> {
        Collect::build(usize::MAX, None, false)
    }

    pub fn with_cap(cap: usize) -> Arc<Collect> {
        Collect::build(cap, None, false)
    }

    pub fn refusing_once(pred: impl Fn(&Envelope) -> bool + Send + Sync + 'static) -> Arc<Collect> {
        Collect::build(usize::MAX, Some(Box::new(pred)), false)
    }

    pub fn refusing_all() -> Arc<Collect> {
        Collect::build(usize::MAX, None, true)
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn len(&self) -> usize {
        self.lock().got.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn snapshot(&self) -> Vec<Envelope> {
        self.lock().got.clone()
    }

    pub fn take(&self) -> Vec<Envelope> {
        std::mem::take(&mut self.lock().got)
    }

    pub fn refusals(&self) -> u64 {
        self.lock().refusals
    }

    pub async fn wait_for(&self, n: usize, within: Duration) -> Result<Vec<Envelope>, WireError> {
        let deadline = tokio::time::Instant::now() + within;
        loop {
            let notified = self.notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if self.len() >= n {
                return Ok(self.snapshot());
            }
            if tokio::time::timeout_at(deadline, notified).await.is_err() {
                return Err(WireError::Timeout {
                    after: within,
                    during: "waiting for deliveries",
                });
            }
        }
    }

    /// Waits, with no deadline, until at least `n` envelopes are held;
    /// returns a snapshot. A hang shows as the test job's timeout.
    pub async fn wait_until(&self, n: usize) -> Vec<Envelope> {
        loop {
            let notified = self.notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if self.len() >= n {
                return self.snapshot();
            }
            notified.await;
        }
    }

    /// Waits, with no deadline, until at least `n` deliveries were refused.
    pub async fn wait_refused(&self, n: u64) {
        loop {
            let notified = self.notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if self.refusals() >= n {
                return;
            }
            notified.await;
        }
    }
}

impl Deliver for Collect {
    fn try_deliver(&self, env: Envelope) -> Result<(), Refused> {
        let mut inner = self.lock();
        let refuse = self.refuse_all
            || inner.got.len() >= self.cap
            || (self.refuse_once.as_ref().is_some_and(|p| p(&env))
                && inner.refused_ids.insert(env.id));
        if refuse {
            inner.refusals += 1;
            drop(inner);
            self.notify.notify_waiters();
            return Err(Refused {
                env,
                retry_after: RETRY_AFTER,
            });
        }
        inner.got.push(env);
        drop(inner);
        self.notify.notify_waiters();
        Ok(())
    }
}

pub fn numbered(from: &Address, to: &Address, seq: u32) -> Envelope {
    Envelope::new(
        Kind::Event,
        from.clone(),
        to.clone(),
        Bytes::copy_from_slice(&seq.to_be_bytes()),
    )
}

pub fn seq_of(env: &Envelope) -> u32 {
    let mut b = [0u8; 4];
    let n = env.payload.len().min(4);
    b[..n].copy_from_slice(&env.payload[..n]);
    u32::from_be_bytes(b)
}

pub fn check_lanes(got: &[Envelope]) -> usize {
    let mut next: HashMap<(Address, Address), u32> = HashMap::new();
    let mut ids = HashSet::new();
    for env in got {
        assert!(ids.insert(env.id), "duplicate delivery of {}", env.id);
        let want = next.entry((env.from.clone(), env.to.clone())).or_insert(0);
        assert_eq!(
            seq_of(env),
            *want,
            "lane {} -> {} out of order",
            env.from,
            env.to
        );
        *want += 1;
    }
    got.len()
}

pub fn node_peer(addr: &Address) -> Peer {
    Peer {
        kind: PeerKind::Node,
        addr: addr.clone(),
        node: addr.node_address(),
        key: Keypair::generate(KeyKind::Node)
            .expect("a test key")
            .public(),
        ver: PROTOWIRE_VERSION,
        features: FEATURES.iter().map(|f| (*f).to_owned()).collect(),
        offered: FEATURES.iter().map(|f| (*f).to_owned()).collect(),
    }
}

pub fn node_ctx(local: &str, peer: &str) -> LinkCtx {
    LinkCtx::new(
        local.parse().expect("a test address"),
        node_peer(&peer.parse().expect("a test address")),
    )
}

/// One node of a `Mesh`.
pub struct MeshNode {
    pub wire: WireNode,
    /// `h7://mesh/n<i>`.
    pub addr: Address,
    /// The bound `quic:127.0.0.1:<port>`.
    pub endpoint: String,
    pub inbox: Arc<Collect>,
    pub key: Arc<Keypair>,
}

/// The test mesh (spec 18): nodes on one box over loopback QUIC, full mesh.
pub struct Mesh {
    pub nodes: Vec<MeshNode>,
}

impl Mesh {
    /// `n` nodes `h7://mesh/n0..`, each listening on QUIC 127.0.0.1:0, node
    /// i dialing every j > i. Returns once every node lists the n - 1 others.
    pub async fn start(n: usize) -> Result<Mesh, WireError> {
        Mesh::start_with(n, WireConfig::default(), |_| Collect::new()).await
    }

    /// `start` with this wire config, and `inbox(i)` as node i's mailbox.
    pub async fn start_with(
        n: usize,
        wire: WireConfig,
        inbox: impl Fn(usize) -> Arc<Collect>,
    ) -> Result<Mesh, WireError> {
        let mut nodes = Vec::with_capacity(n);
        for i in 0..n {
            let key = Arc::new(Keypair::generate(KeyKind::Node).map_err(|_| WireError::BadKey)?);
            let addr =
                Address::new("mesh", &format!("n{i}")).map_err(|_| WireError::BadEndpoint {
                    endpoint: format!("h7://mesh/n{i}"),
                })?;
            let mut cfg = NodeConfig::new(addr.clone(), key.clone(), Arc::new(|_: &Peer| true));
            cfg.wire = wire.clone();
            let inbox = inbox(i);
            let node = WireNode::new(cfg, inbox.clone());
            node.add_transport(Arc::new(QuicTransport::new(&key, wire.max_frame)?));
            let endpoint = node.listen("quic:127.0.0.1:0").await?;
            nodes.push(MeshNode {
                wire: node,
                addr,
                endpoint,
                inbox,
                key,
            });
        }
        let endpoints: Vec<String> = nodes.iter().map(|m| m.endpoint.clone()).collect();
        for (i, m) in nodes.iter().enumerate() {
            for ep in &endpoints[i + 1..] {
                m.wire.connect(ep).await?;
            }
        }
        // The accepting side attaches its link after `connect` returns on the
        // dialer. WireNode has no peer-change signal and real QUIC cannot run
        // on a paused clock, so poll; no deadline (a hang is the job timeout).
        let want = n.saturating_sub(1);
        while nodes.iter().any(|m| m.wire.peers().len() < want) {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        Ok(Mesh { nodes })
    }

    pub async fn shutdown(self) {
        for m in &self.nodes {
            m.wire.shutdown().await;
        }
    }
}

/// Sends `env`, waiting out `WireError::Busy` (its `retry_after`) and trying
/// again; any other result is returned.
pub async fn send_retrying(node: &WireNode, env: Envelope) -> Result<(), WireError> {
    loop {
        match node.send(env.clone()) {
            Err(WireError::Busy { retry_after }) => tokio::time::sleep(retry_after).await,
            other => return other,
        }
    }
}
