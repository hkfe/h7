//! Test helpers and the mesh harness, feature `testing` only (Plan 3 Tasks 10 and 13).
//!
//! - [`fake_transport`]: the in-process transport other crates use in place
//!   of a real one. It passes the same [`transport_contract!`] suite as the
//!   real transports (server/wire/tests/transport_contract.rs).
//! - [`fake_mailbox`]: a [`Deliver`] that records what it got and refuses
//!   past a fixed capacity.
//! - [`Collect`]: a recording mailbox for link tests, numbered envelopes,
//!   lane checks and peers.
//! - [`Mesh`] and [`send_retrying`]: the QUIC test mesh (spec 18), nodes on
//!   loopback QUIC in a full mesh, for the nightly tests in tests/mesh.rs.
//! - [`contract`] and [`transport_contract!`]: the transport contract suite.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::missing_panics_doc,
    clippy::panic
)]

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
use crate::transport::mem::MemTransport;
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

/// The fake transport: named in-process endpoints, envelopes moved as
/// values. Clone it to give several nodes one registry.
pub fn fake_transport() -> MemTransport {
    MemTransport::new(64)
}

/// How long a full [`FakeMailbox`] tells the sender to wait.
pub const FAKE_MAILBOX_RETRY_AFTER: Duration = Duration::from_millis(50);

/// A mailbox that holds up to `cap` envelopes; see [`fake_mailbox`].
pub struct FakeMailbox {
    cap: usize,
    got: Mutex<Vec<Envelope>>,
}

/// A [`Deliver`] that records every delivery and refuses once it holds
/// `cap` envelopes, with [`FAKE_MAILBOX_RETRY_AFTER`]. [`FakeMailbox::take`]
/// empties it, which makes room again.
pub fn fake_mailbox(cap: usize) -> FakeMailbox {
    FakeMailbox {
        cap,
        got: Mutex::new(Vec::new()),
    }
}

impl FakeMailbox {
    /// What it holds, oldest first.
    pub fn delivered(&self) -> Vec<Envelope> {
        self.got
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// What it holds, oldest first, leaving it empty.
    pub fn take(&self) -> Vec<Envelope> {
        std::mem::take(&mut *self.got.lock().unwrap_or_else(PoisonError::into_inner))
    }
}

impl Deliver for FakeMailbox {
    fn try_deliver(&self, env: Envelope) -> Result<(), Refused> {
        let mut got = self.got.lock().unwrap_or_else(PoisonError::into_inner);
        if got.len() >= self.cap {
            return Err(Refused {
                env,
                retry_after: FAKE_MAILBOX_RETRY_AFTER,
            });
        }
        got.push(env);
        Ok(())
    }
}

/// The transport contract: what every `Conn` promises, whichever transport
/// made it. [`transport_contract!`] runs each behaviour as its own test
/// against a [`TransportRig`]. Behaviours come in groups, and a rig gets
/// tests only for the groups it lists, so every generated test checks
/// something and the list says what a rig is exempt from.
pub mod contract {
    use std::future::Future;

    use bytes::Bytes;
    use h7_errors::codes;
    use h7_kernel::{Address, Envelope, Kind};

    use crate::transport::{Conn, EnvelopeRx, EnvelopeTx, Listener, Transport, split_endpoint};
    use crate::{BoxFut, WireError};

    /// The frame limit rigs are built with unless a behaviour needs another.
    pub const MAX_FRAME: usize = 1 << 20;
    /// The small frame limit the oversized-frame behaviours use.
    pub const SMALL_FRAME: usize = 1024;

    /// What a rig's transport does, where transports differ.
    #[derive(Clone, Copy, Debug)]
    pub struct Caps {
        /// The exact scheme of the rig's transport (`Transport::scheme`, the
        /// `local_endpoint` prefix, `ConnInfo::transport`). Endpoints are
        /// routed by it. Required by the `scheme` group.
        pub scheme: Option<&'static str>,
        /// The code a dial to an endpoint nobody listens on fails with.
        /// Required by the `dial` group.
        pub dial_nothing_code: Option<&'static str>,
        /// `close` ends both directions (a WebSocket closing handshake);
        /// otherwise it is a half-close and the peer can still send back.
        pub full_close: bool,
    }

    /// One transport under test. `connect` is all a rig must give; rigs
    /// with a real [`Transport`] give it too, and then the default
    /// `connect` listens and dials through it.
    pub trait TransportRig: Sized + Send + Sync + 'static {
        /// A rig whose conns refuse frames over `max_frame` (ignored by
        /// rigs without a frame limit).
        fn new(max_frame: usize) -> Self;

        fn caps() -> Caps;

        /// The transport, for rigs that have one.
        fn transport(&self) -> Option<&dyn Transport> {
            None
        }

        /// A listen address (`at`, without the scheme) nobody uses yet.
        fn fresh_endpoint(&self) -> String {
            String::new()
        }

        /// What to dial to reach a listener at `local_endpoint`.
        fn dial_target(&self, local_endpoint: &str) -> String {
            split_endpoint(local_endpoint).unwrap().1.to_owned()
        }

        /// What to dial where nobody listens.
        fn nothing_target(&self) -> String {
            self.fresh_endpoint()
        }

        /// Dials `target` through `dial` while `listener` accepts, giving
        /// `(dialed, accepted)`. A rig whose acceptor sees a conn only
        /// after the dialer speaks (QUIC) overrides this to send a first
        /// frame and take it off the accepted end.
        fn pair_up<'a>(
            &'a self,
            dial: &'a dyn Transport,
            target: &'a str,
            listener: &'a mut dyn Listener,
        ) -> BoxFut<'a, (Conn, Conn)> {
            Box::pin(async move {
                let (dialed, accepted) = tokio::join!(dial.dial(target), listener.accept());
                match (dialed, accepted) {
                    (Ok(d), Ok(a)) => (d, a),
                    (d, a) => panic!("connect failed: dial {:?}, accept {:?}", d.err(), a.err()),
                }
            })
        }

        /// A connected `(dialed, accepted)` pair: `dialer` dials a listener
        /// of `self`, so each end has its own rig's frame limit.
        fn connect<'a>(&'a self, dialer: &'a Self) -> BoxFut<'a, (Conn, Conn)> {
            Box::pin(async move {
                let listen = self
                    .transport()
                    .expect("a rig without a transport overrides connect");
                let dial = dialer
                    .transport()
                    .expect("a rig without a transport overrides connect");
                let mut listener = listen.listen(&self.fresh_endpoint()).await.unwrap();
                let target = self.dial_target(&listener.local_endpoint());
                self.pair_up(dial, &target, listener.as_mut()).await
            })
        }
    }

    /// Runs one behaviour on a fresh current-thread runtime (the macro's
    /// tests are plain `#[test]`s, so callers need no tokio macros).
    pub fn block_on(f: impl Future<Output = ()>) {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(f);
    }

    /// The envelope the suite sends: an event from `a` to `b`.
    pub fn envelope(payload: Vec<u8>) -> Envelope {
        let a: Address = "h7://o/a/thread/1".parse().unwrap();
        let b: Address = "h7://o/b/thread/1".parse().unwrap();
        Envelope::new(Kind::Event, a, b, Bytes::from(payload))
    }

    fn env(payload: Vec<u8>) -> Envelope {
        envelope(payload)
    }

    async fn connected<R: TransportRig>() -> (R, (Conn, Conn)) {
        let rig = R::new(MAX_FRAME);
        let conns = rig.connect(&rig).await;
        (rig, conns)
    }

    /// Sends `payloads` from `tx` while `rx` reads them; checks order and content.
    async fn one_way(tx: &mut dyn EnvelopeTx, rx: &mut dyn EnvelopeRx, payloads: &[Vec<u8>]) {
        let sent: Vec<Envelope> = payloads.iter().map(|p| env(p.clone())).collect();
        let send = async {
            for e in &sent {
                tx.send(e.clone()).await.unwrap();
            }
        };
        let recv = async {
            for e in &sent {
                assert_eq!(rx.recv().await.unwrap().as_ref(), Some(e));
            }
        };
        tokio::join!(send, recv);
    }

    async fn both_ways(d: &mut Conn, a: &mut Conn, payloads: &[Vec<u8>]) {
        one_way(d.tx.as_mut(), a.rx.as_mut(), payloads).await;
        one_way(a.tx.as_mut(), d.rx.as_mut(), payloads).await;
    }

    /// A small envelope, then one larger than any socket buffer (it only
    /// finishes sending while the peer reads), then 1000 in order, each
    /// way, with both directions running at once for the 1000.
    pub async fn round_trips_both_ways<R: TransportRig>() {
        let (_rig, (mut d, mut a)) = connected::<R>().await;
        both_ways(&mut d, &mut a, &[b"hello".to_vec()]).await;
        both_ways(&mut d, &mut a, &[vec![7; 100_000]]).await;
        let many: Vec<Vec<u8>> = (0..1000u32).map(|i| i.to_be_bytes().to_vec()).collect();
        let Conn {
            tx: dtx, rx: drx, ..
        } = &mut d;
        let Conn {
            tx: atx, rx: arx, ..
        } = &mut a;
        tokio::join!(
            one_way(&mut **dtx, &mut **arx, &many),
            one_way(&mut **atx, &mut **drx, &many),
        );
    }

    /// After the peer's close, `recv` gives what was sent before it, then
    /// `Ok(None)`, and `Ok(None)` again after that.
    pub async fn a_peer_close_reads_as_the_end_and_stays_ended<R: TransportRig>() {
        let (_rig, (mut d, mut a)) = connected::<R>().await;
        let last = env(b"last".to_vec());
        d.tx.send(last.clone()).await.unwrap();
        d.tx.close().await.unwrap();
        assert_eq!(a.rx.recv().await.unwrap(), Some(last));
        assert_eq!(a.rx.recv().await.unwrap(), None);
        assert_eq!(a.rx.recv().await.unwrap(), None);
    }

    pub async fn send_after_own_close_is_closed<R: TransportRig>() {
        let (_rig, (mut d, _a)) = connected::<R>().await;
        d.tx.close().await.unwrap();
        let err = d.tx.send(env(b"late".to_vec())).await.unwrap_err();
        assert_eq!(err.code(), codes::WIRE_CLOSED, "{err:?}");
    }

    /// A second `close` is not an error.
    pub async fn closing_twice_is_fine<R: TransportRig>() {
        let (_rig, (mut d, _a)) = connected::<R>().await;
        d.tx.close().await.unwrap();
        d.tx.close().await.unwrap();
    }

    pub async fn dropping_a_conn_ends_the_peers_recv<R: TransportRig>() {
        let (_rig, (d, mut a)) = connected::<R>().await;
        drop(d);
        assert_eq!(a.rx.recv().await.unwrap(), None);
    }

    /// A close from either end reads as the end at the other, while both
    /// ends keep their `Conn`. On a full-close transport it also ends the
    /// closer's own `recv` and the peer's sends; on a half-close one the
    /// peer can still send back.
    pub async fn a_close_from_either_end_reads_as_the_end<R: TransportRig>() {
        for closer_is_dialer in [true, false] {
            let (_rig, (mut d, mut a)) = connected::<R>().await;
            let (closer, other) = if closer_is_dialer {
                (&mut d, &mut a)
            } else {
                (&mut a, &mut d)
            };
            closer.tx.close().await.unwrap();
            assert_eq!(
                other.rx.recv().await.unwrap(),
                None,
                "closer is dialer: {closer_is_dialer}"
            );
            let back = env(b"back".to_vec());
            if R::caps().full_close {
                assert_eq!(
                    closer.rx.recv().await.unwrap(),
                    None,
                    "closer is dialer: {closer_is_dialer}"
                );
                let err = other.tx.send(back).await.unwrap_err();
                assert_eq!(err.code(), codes::WIRE_CLOSED, "{err:?}");
            } else {
                other.tx.send(back.clone()).await.unwrap();
                assert_eq!(closer.rx.recv().await.unwrap(), Some(back));
            }
        }
    }

    /// Both ends close at once while both read, so the closes cross (on a
    /// WebSocket, both Close frames are in flight). Both closes succeed
    /// and both reads end.
    pub async fn closing_both_ends_at_once_ends_both<R: TransportRig>() {
        let (_rig, (mut d, mut a)) = connected::<R>().await;
        let (d_closed, a_closed, d_end, a_end) =
            tokio::join!(d.tx.close(), a.tx.close(), d.rx.recv(), a.rx.recv());
        d_closed.unwrap();
        a_closed.unwrap();
        assert_eq!(d_end.unwrap(), None, "dialer");
        assert_eq!(a_end.unwrap(), None, "acceptor");
    }

    /// An end that already read the peer's close can still close its own
    /// side without an error, and then the peer's read ends too.
    pub async fn closing_after_the_peers_close_is_fine<R: TransportRig>() {
        for first_is_dialer in [true, false] {
            let (_rig, (mut d, mut a)) = connected::<R>().await;
            let (first, second) = if first_is_dialer {
                (&mut d, &mut a)
            } else {
                (&mut a, &mut d)
            };
            first.tx.close().await.unwrap();
            assert_eq!(
                second.rx.recv().await.unwrap(),
                None,
                "first is dialer: {first_is_dialer}"
            );
            second
                .tx
                .close()
                .await
                .unwrap_or_else(|e| panic!("first is dialer: {first_is_dialer}: {e:?}"));
            assert_eq!(
                first.rx.recv().await.unwrap(),
                None,
                "first is dialer: {first_is_dialer}"
            );
        }
    }

    pub async fn dialing_nothing_gives_the_transports_code<R: TransportRig>() {
        let code = R::caps()
            .dial_nothing_code
            .expect("a rig in the dial group names its code");
        let rig = R::new(MAX_FRAME);
        let t = rig
            .transport()
            .expect("a rig in the dial group has a transport");
        let err = t
            .dial(&rig.nothing_target())
            .await
            .err()
            .expect("nobody listens");
        assert_eq!(err.code(), code, "{err:?}");
    }

    fn assert_too_large(err: &WireError, payload: usize) {
        match err {
            WireError::FrameTooLarge { len, max } => {
                assert_eq!(*max, SMALL_FRAME);
                assert!(*len > payload as u64, "{len} <= {payload}");
            }
            other => panic!("wanted h7/wire_frame_too_large, got {other:?}"),
        }
        assert_eq!(err.code(), codes::WIRE_FRAME_TOO_LARGE);
    }

    /// An envelope over the sender's own limit is refused on send, with
    /// both sizes, and the link stays usable.
    pub async fn an_oversized_frame_is_refused_on_send_and_the_link_lives_on<R: TransportRig>() {
        let rig = R::new(SMALL_FRAME);
        let (mut d, mut a) = rig.connect(&rig).await;
        let payload = 4 * SMALL_FRAME;
        let err = d.tx.send(env(vec![1; payload])).await.unwrap_err();
        assert_too_large(&err, payload);
        one_way(d.tx.as_mut(), a.rx.as_mut(), &[b"still here".to_vec()]).await;
    }

    /// An envelope over the receiver's limit, from a sender with a larger
    /// one, fails the receiver's `recv` with both sizes.
    pub async fn an_oversized_frame_received_is_refused<R: TransportRig>() {
        let (small, big) = (R::new(SMALL_FRAME), R::new(MAX_FRAME));
        let (mut d, mut a) = small.connect(&big).await;
        let payload = 4 * SMALL_FRAME;
        let send = d.tx.send(env(vec![1; payload]));
        let (sent, got) = tokio::join!(send, a.rx.recv());
        // The sender may see its write fail once the receiver gives up.
        let _ = sent;
        assert_too_large(&got.unwrap_err(), payload);
    }

    /// The rig's exact scheme is `scheme()`, the prefix of
    /// `local_endpoint()` and the `ConnInfo::transport` of both ends.
    pub async fn the_scheme_names_endpoints_and_conns<R: TransportRig>() {
        let scheme = R::caps()
            .scheme
            .expect("a rig in the scheme group names its scheme");
        let rig = R::new(MAX_FRAME);
        let t = rig
            .transport()
            .expect("a rig in the scheme group has a transport");
        assert_eq!(t.scheme(), scheme);
        let mut listener = t.listen(&rig.fresh_endpoint()).await.unwrap();
        let local = listener.local_endpoint();
        assert_eq!(split_endpoint(&local).unwrap().0, scheme, "{local}");
        let target = rig.dial_target(&local);
        let (d, a) = rig.pair_up(t, &target, listener.as_mut()).await;
        assert_eq!(d.info.transport, scheme);
        assert_eq!(a.info.transport, scheme);
    }
}

/// Generates the transport contract tests for a rig, in a module, for the
/// groups the rig has:
/// `h7_wire::transport_contract!(pipe, PipeRig; dial, scheme, frame_limit);`
/// makes `pipe::round_trips_both_ways` and the rest. The rig type is named
/// from inside the module (it does `use super::*`).
///
/// Groups. The core behaviours are always generated. The others:
/// - `dial`: dialing where nobody listens fails with `Caps::dial_nothing_code`.
/// - `scheme`: `Caps::scheme` is the transport's scheme, its endpoints'
///   prefix and its conns' `ConnInfo::transport`.
/// - `frame_limit`: oversized frames are refused on send and on receive.
#[macro_export]
macro_rules! transport_contract {
    (@group core, $rig:ty) => {
        $crate::transport_contract!(@tests $rig;
            round_trips_both_ways,
            a_peer_close_reads_as_the_end_and_stays_ended,
            send_after_own_close_is_closed,
            closing_twice_is_fine,
            dropping_a_conn_ends_the_peers_recv,
            a_close_from_either_end_reads_as_the_end,
            closing_both_ends_at_once_ends_both,
            closing_after_the_peers_close_is_fine
        );
    };
    (@group dial, $rig:ty) => {
        $crate::transport_contract!(@tests $rig; dialing_nothing_gives_the_transports_code);
    };
    (@group scheme, $rig:ty) => {
        $crate::transport_contract!(@tests $rig; the_scheme_names_endpoints_and_conns);
    };
    (@group frame_limit, $rig:ty) => {
        $crate::transport_contract!(@tests $rig;
            an_oversized_frame_is_refused_on_send_and_the_link_lives_on,
            an_oversized_frame_received_is_refused
        );
    };
    (@tests $rig:ty; $($name:ident),*) => {
        $(
            #[test]
            fn $name() {
                $crate::testing::contract::block_on(
                    $crate::testing::contract::$name::<$rig>(),
                );
            }
        )*
    };
    ($module:ident, $rig:ty $(; $($group:ident),+)?) => {
        mod $module {
            #[allow(unused_imports)]
            use super::*;
            $crate::transport_contract!(@group core, $rig);
            $($($crate::transport_contract!(@group $group, $rig);)+)?
        }
    };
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
    /// On an error, the nodes already started are shut down first.
    pub async fn start_with(
        n: usize,
        wire: WireConfig,
        inbox: impl Fn(usize) -> Arc<Collect>,
    ) -> Result<Mesh, WireError> {
        let mut nodes = Vec::with_capacity(n);
        if let Err(e) = Mesh::bring_up(&mut nodes, n, &wire, &inbox).await {
            for m in &nodes {
                m.wire.shutdown().await;
            }
            return Err(e);
        }
        Ok(Mesh { nodes })
    }

    /// Starts `n` nodes into `nodes` and links them; on an error, `nodes`
    /// holds every node started so far.
    async fn bring_up(
        nodes: &mut Vec<MeshNode>,
        n: usize,
        wire: &WireConfig,
        inbox: &impl Fn(usize) -> Arc<Collect>,
    ) -> Result<(), WireError> {
        for i in 0..n {
            let key = Arc::new(Keypair::generate(KeyKind::Node).map_err(|_| WireError::BadKey)?);
            let addr =
                Address::new("mesh", &format!("n{i}")).map_err(|_| WireError::BadEndpoint {
                    endpoint: format!("h7://mesh/n{i}"),
                })?;
            let quic = Arc::new(QuicTransport::new(&key, wire.max_frame)?);
            let mut cfg = NodeConfig::new(addr.clone(), key.clone(), Arc::new(|_: &Peer| true));
            cfg.wire = wire.clone();
            let inbox = inbox(i);
            let node = WireNode::new(cfg, inbox.clone());
            node.add_transport(quic);
            let endpoint = match node.listen("quic:127.0.0.1:0").await {
                Ok(endpoint) => endpoint,
                Err(e) => {
                    node.shutdown().await;
                    return Err(e);
                }
            };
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
            // test-rules: allow(sleep): WireNode has no peer-change signal and real QUIC cannot run on a paused clock
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        Ok(())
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
    send_counting_busy(node, env).await.map(|_| ())
}

/// `send_retrying`, returning how many times `send` answered `Busy` before
/// it took `env`.
pub async fn send_counting_busy(node: &WireNode, env: Envelope) -> Result<u32, WireError> {
    let mut busy = 0u32;
    loop {
        match node.send(env.clone()) {
            Err(WireError::Busy { retry_after }) => {
                busy = busy.saturating_add(1);
                // test-rules: allow(sleep): honours the sender's Busy.retry_after, as callers must
                tokio::time::sleep(retry_after).await;
            }
            Err(e) => return Err(e),
            Ok(()) => return Ok(busy),
        }
    }
}

#[cfg(test)]
mod tests {
    use bytes::Bytes;
    use h7_kernel::{Address, Envelope, Kind};

    use super::*;

    fn env(n: u8) -> Envelope {
        let a: Address = "h7://o/a/thread/1".parse().unwrap();
        let b: Address = "h7://o/b/thread/1".parse().unwrap();
        Envelope::new(Kind::Event, a, b, Bytes::from(vec![n]))
    }

    #[test]
    fn the_fake_mailbox_refuses_past_its_cap_until_taken() {
        let mb = fake_mailbox(1);
        let (first, second) = (env(1), env(2));
        mb.try_deliver(first.clone()).unwrap();
        let refused = mb.try_deliver(second.clone()).unwrap_err();
        assert_eq!(refused.env, second);
        assert_eq!(refused.retry_after, FAKE_MAILBOX_RETRY_AFTER);
        assert_eq!(mb.delivered(), vec![first.clone()]);
        assert_eq!(mb.take(), vec![first]);
        mb.try_deliver(second.clone()).unwrap();
        assert_eq!(mb.delivered(), vec![second]);
    }
}
