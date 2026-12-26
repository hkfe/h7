//! Test support shared by this crate's tests and other crates' tests (only
//! with feature `testing`): a fake bounded mailbox, numbered envelopes,
//! lane checks, peers and the fake transport. Task 13 adds the QUIC mesh
//! harness here.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::missing_panics_doc)]

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use bytes::Bytes;
use h7_identity::{KeyKind, Keypair};
use h7_kernel::{Address, Envelope, Kind, MsgId, PROTOWIRE_VERSION};
use tokio::sync::Notify;

use crate::WireError;
use crate::handshake::{FEATURES, Peer, PeerKind};
use crate::inbox::{Deliver, Refused};
use crate::link::LinkCtx;
use crate::transport::mem::MemTransport;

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

/// The in-memory transport under its fake name (docs/contributing/testing.md).
/// `tests/conformance.rs` runs the same contract over it and the real ones.
pub fn fake_transport() -> MemTransport {
    MemTransport::new(256)
}
