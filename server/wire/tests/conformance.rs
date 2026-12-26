//! One transport contract, run over all four transports: the in-process
//! fake, the local pipe, the WebSocket bridge and QUIC. Each run does the
//! real handshake, then runs a link both ways and checks per-lane order,
//! dedupe, busy, a 1 MiB envelope and a clean end.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use bytes::{BufMut, BytesMut};
use h7_identity::{KeyKind, Keypair};
use h7_kernel::{Address, Envelope, Kind};
use h7_wire::handshake::{LocalHello, Peer, accept_handshake, dial_handshake};
use h7_wire::link::{LinkCtx, LinkEnd, LinkState, run_link};
use h7_wire::testing::{Collect, check_lanes, fake_transport, numbered, seq_of};
use h7_wire::transport::pipe::PipeTransport;
use h7_wire::transport::quic::QuicTransport;
use h7_wire::transport::split_endpoint;
use h7_wire::transport::ws::WsTransport;
use h7_wire::{Conn, Transport, WireConfig, WireError};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

const T: Duration = Duration::from_secs(10);
const PER_LANE: u32 = 300;
const BIG: usize = 1 << 20;
const MAX_FRAME: usize = 4 << 20;

fn a(s: &str) -> Address {
    s.parse().unwrap()
}

fn key() -> Arc<Keypair> {
    Arc::new(Keypair::generate(KeyKind::Node).unwrap())
}

fn cfg() -> WireConfig {
    WireConfig {
        lane_window: 16,
        max_frame: MAX_FRAME,
        ..WireConfig::default()
    }
}

/// A 1 MiB envelope that is seq 0 of its own lane.
fn big(from: &Address, to: &Address) -> Envelope {
    let mut b = BytesMut::with_capacity(BIG + 4);
    b.put_u32(0);
    b.put_bytes(9, BIG);
    Envelope::new(Kind::Event, from.clone(), to.clone(), b.freeze())
}

async fn connect(
    dial_t: Arc<dyn Transport>,
    listen_t: Arc<dyn Transport>,
    at: &str,
    hd: LocalHello,
    ha: LocalHello,
) -> ((Conn, Peer), (Conn, Peer)) {
    let mut listener = listen_t.listen(at).await.unwrap();
    let local = listener.local_endpoint();
    let target = split_endpoint(&local).unwrap().1.to_owned();
    let dialer = tokio::spawn(async move {
        let mut c = dial_t.dial(&target).await.unwrap();
        let p = dial_handshake(&mut c, &hd, T).await.unwrap();
        (c, p)
    });
    let mut ca = listener.accept().await.unwrap();
    let allow = |_: &Peer| true;
    let pa = accept_handshake(&mut ca, &ha, T, &allow).await.unwrap();
    (dialer.await.unwrap(), (ca, pa))
}

fn spawn_link(
    mut conn: Conn,
    deliver: Arc<Collect>,
    ctx: LinkCtx,
) -> (mpsc::Sender<Envelope>, JoinHandle<LinkEnd>) {
    let (tx, mut rx) = mpsc::channel(256);
    let task = tokio::spawn(async move {
        let c = cfg();
        let mut state = LinkState::new(&c);
        run_link(&mut conn, &mut state, &mut rx, &*deliver, &c, &ctx).await
    });
    (tx, task)
}

fn ended_clean(end: &LinkEnd) -> bool {
    matches!(end, LinkEnd::Drained | LinkEnd::PeerClosed)
}

/// The contract: handshake, link both ways, per-lane order with no
/// duplicates, busy keeps order, a 1 MiB envelope arrives whole, and both
/// links end clean when their senders drop.
///
/// Private to this test today: no other crate implements `Transport`. The
/// first external transport moves this fn into `testing.rs` (feature
/// `testing`) as a `pub` contract fn instead of copying it.
async fn exercise(
    dial_t: Arc<dyn Transport>,
    listen_t: Arc<dyn Transport>,
    at: &str,
    kd: Arc<Keypair>,
    ka: Arc<Keypair>,
) {
    let hd = LocalHello::new(a("h7://o/dialer"), kd.clone());
    let ha = LocalHello::new(a("h7://o/acceptor"), ka.clone());
    let ((cd, pd), (ca, pa)) = connect(dial_t, listen_t, at, hd, ha).await;
    assert_eq!(pd.key, ka.public(), "the dialer sees the acceptor's key");
    assert_eq!(pa.key, kd.public(), "the acceptor sees the dialer's key");

    let at_acceptor = Collect::refusing_once(|e| seq_of(e) % 7 == 3);
    let at_dialer = Collect::new();
    let (to_acceptor, d_task) =
        spawn_link(cd, at_dialer.clone(), LinkCtx::new(a("h7://o/dialer"), pd));
    let (to_dialer, a_task) = spawn_link(
        ca,
        at_acceptor.clone(),
        LinkCtx::new(a("h7://o/acceptor"), pa),
    );

    let d_lanes: Vec<(Address, Address)> = (1..=3)
        .map(|i| {
            (
                a(&format!("h7://o/dialer/thread/{i}")),
                a("h7://o/acceptor/svc/files"),
            )
        })
        .collect();
    let a_lanes: Vec<(Address, Address)> = (1..=2)
        .map(|i| {
            (
                a(&format!("h7://o/acceptor/thread/{i}")),
                a("h7://o/dialer/client/c1"),
            )
        })
        .collect();
    let big_lane = (
        a("h7://o/dialer/thread/big"),
        a("h7://o/acceptor/svc/blobs"),
    );
    to_acceptor
        .send(big(&big_lane.0, &big_lane.1))
        .await
        .unwrap();
    for seq in 0..PER_LANE {
        for (f, t) in &d_lanes {
            to_acceptor.send(numbered(f, t, seq)).await.unwrap();
        }
        for (f, t) in &a_lanes {
            to_dialer.send(numbered(f, t, seq)).await.unwrap();
        }
    }

    let want_a = 3 * PER_LANE as usize + 1;
    let want_d = 2 * PER_LANE as usize;
    let got_a = at_acceptor
        .wait_for(want_a, Duration::from_secs(60))
        .await
        .unwrap();
    let got_d = at_dialer
        .wait_for(want_d, Duration::from_secs(60))
        .await
        .unwrap();
    assert_eq!(check_lanes(&got_a), want_a);
    assert_eq!(check_lanes(&got_d), want_d);
    let big_got: Vec<&Envelope> = got_a.iter().filter(|e| e.from == big_lane.0).collect();
    assert_eq!(big_got.len(), 1, "the 1 MiB envelope arrived once");
    let body = &big_got[0].payload;
    assert_eq!(body.len(), BIG + 4, "the 1 MiB envelope arrived whole");
    assert_eq!(seq_of(big_got[0]), 0);
    assert!(
        body[4..].iter().all(|b| *b == 9),
        "the 1 MiB envelope body is not corrupt"
    );
    assert!(at_acceptor.refusals() > 0, "the acceptor answered busy");

    drop(to_acceptor);
    drop(to_dialer);
    let d_end = d_task.await.unwrap();
    let a_end = a_task.await.unwrap();
    assert!(ended_clean(&d_end), "dialer link ended {d_end:?}");
    assert!(ended_clean(&a_end), "acceptor link ended {a_end:?}");
    // No late duplicate (a busy retransmit after the n-th envelope) arrived
    // once both links are done.
    assert_eq!(
        at_acceptor.len(),
        want_a,
        "no late duplicate at the acceptor"
    );
    assert_eq!(at_dialer.len(), want_d, "no late duplicate at the dialer");
    assert_eq!(check_lanes(&at_acceptor.snapshot()), want_a);
    assert_eq!(check_lanes(&at_dialer.snapshot()), want_d);
}

/// A bare name: a named pipe on Windows, a socket in a private run
/// directory on Unix (reclaimed when the listener drops).
fn pipe_name() -> String {
    static N: AtomicU32 = AtomicU32::new(0);
    format!(
        "h7-wire-conf-{}-{}",
        std::process::id(),
        N.fetch_add(1, Ordering::Relaxed)
    )
}

#[tokio::test(start_paused = true)]
async fn the_fake_transport_meets_the_contract() {
    let t: Arc<dyn Transport> = Arc::new(fake_transport());
    exercise(t.clone(), t, "conf", key(), key()).await;
}

#[tokio::test]
async fn the_pipe_transport_meets_the_contract() {
    let t: Arc<dyn Transport> = Arc::new(PipeTransport::new(MAX_FRAME));
    exercise(t.clone(), t, &pipe_name(), key(), key()).await;
}

#[tokio::test]
async fn the_websocket_transport_meets_the_contract() {
    let t: Arc<dyn Transport> = Arc::new(WsTransport::new(MAX_FRAME));
    exercise(t.clone(), t, "127.0.0.1:0", key(), key()).await;
}

#[tokio::test]
async fn the_quic_transport_meets_the_contract() {
    let (kd, ka) = (key(), key());
    let dial_t: Arc<dyn Transport> = Arc::new(QuicTransport::new(&kd, MAX_FRAME).unwrap());
    let listen_t: Arc<dyn Transport> = Arc::new(QuicTransport::new(&ka, MAX_FRAME).unwrap());
    exercise(dial_t, listen_t, "127.0.0.1:0", kd, ka).await;
}

#[tokio::test]
async fn quic_refuses_a_handshake_key_that_is_not_the_tls_key() {
    let (tls_key, other, ka) = (key(), key(), key());
    let dial_t = QuicTransport::new(&tls_key, 1 << 20).unwrap();
    let listen_t = QuicTransport::new(&ka, 1 << 20).unwrap();
    let mut listener = listen_t.listen("127.0.0.1:0").await.unwrap();
    let local = listener.local_endpoint();
    let target = split_endpoint(&local).unwrap().1.to_owned();
    let hd = LocalHello::new(a("h7://o/dialer"), other);
    let ha = LocalHello::new(a("h7://o/acceptor"), ka);
    let dialer = tokio::spawn(async move {
        let mut c = dial_t.dial(&target).await.unwrap();
        dial_handshake(&mut c, &hd, T).await
    });
    let mut ca = listener.accept().await.unwrap();
    let allow = |_: &Peer| true;
    let err = accept_handshake(&mut ca, &ha, T, &allow).await.unwrap_err();
    assert_eq!(err.code(), "h7/wire_peer_key");
    // The refusal reaches the dialer over real QUIC with its code, not as a
    // timeout or a bare close.
    match dialer.await.unwrap() {
        Err(WireError::Refused { code, .. }) => assert_eq!(code, "h7/wire_peer_key"),
        other => panic!("the dialer must see the peer-key refusal, got {other:?}"),
    }
}
