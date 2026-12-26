#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use h7_kernel::{Address, Envelope, Grant};
use h7_wire::codec::ack_for;
use h7_wire::inbox::Deliver;
use h7_wire::link::{
    GRANT_REF_FEATURE, GRANT_REF_MAX_TOKEN, LinkCtx, LinkEnd, LinkState, run_link,
};
use h7_wire::testing::{Collect, check_lanes, node_ctx, numbered, seq_of};
use h7_wire::{Conn, WireConfig};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

fn a(s: &str) -> Address {
    s.parse().unwrap()
}

fn cfg() -> WireConfig {
    WireConfig {
        lane_window: 8,
        ..WireConfig::default()
    }
}

/// One side of a link: runs each connection it is handed; a newer
/// connection replaces the current one (like WireNode). Ends on Drained or
/// when `conns` closes.
fn side(
    mut conns: mpsc::Receiver<Conn>,
    mut submit: mpsc::Receiver<Envelope>,
    deliver: Arc<dyn Deliver>,
    ctx: LinkCtx,
) -> JoinHandle<(LinkState, Option<LinkEnd>)> {
    tokio::spawn(async move {
        let cfg = cfg();
        let mut state = LinkState::new(&cfg);
        let mut next = conns.recv().await;
        while let Some(mut conn) = next.take() {
            tokio::select! {
                end = run_link(&mut conn, &mut state, &mut submit, &*deliver, &cfg, &ctx) => {
                    if matches!(end, LinkEnd::Drained) {
                        return (state, Some(end));
                    }
                    next = conns.recv().await;
                }
                newer = conns.recv() => next = newer,
            }
        }
        (state, None)
    })
}

fn lanes() -> Vec<(Address, Address)> {
    (1..=3)
        .map(|i| (a(&format!("h7://o/a/thread/{i}")), a("h7://o/b/svc/files")))
        .collect()
}

async fn submit_all(tx: &mpsc::Sender<Envelope>, per_lane: u32) {
    for seq in 0..per_lane {
        for (from, to) in lanes() {
            tx.send(numbered(&from, &to, seq)).await.unwrap();
        }
    }
}

#[tokio::test]
async fn delivers_every_envelope_in_order_per_lane() {
    let (ca, cb) = Conn::pair(64);
    let (a_conns, a_conns_rx) = mpsc::channel(2);
    let (b_conns, b_conns_rx) = mpsc::channel(2);
    let (a_submit, a_submit_rx) = mpsc::channel(64);
    let (_b_submit, b_submit_rx) = mpsc::channel(64);
    let got = Collect::new();
    let a_task = side(
        a_conns_rx,
        a_submit_rx,
        Collect::new(),
        node_ctx("h7://o/a", "h7://o/b"),
    );
    let b_task = side(
        b_conns_rx,
        b_submit_rx,
        got.clone(),
        node_ctx("h7://o/b", "h7://o/a"),
    );
    a_conns.send(ca).await.unwrap();
    b_conns.send(cb).await.unwrap();
    submit_all(&a_submit, 200).await;
    drop(a_submit);
    let (a_state, end) = a_task.await.unwrap();
    assert!(matches!(end, Some(LinkEnd::Drained)));
    assert_eq!(a_state.outbox.pending(), 0);
    assert_eq!(check_lanes(&got.snapshot()), 600);
    drop(b_conns);
    let (b_state, _) = b_task.await.unwrap();
    assert_eq!(b_state.inbox.stats().delivered, 600);
}

#[tokio::test]
async fn busy_refusals_are_retried_and_order_holds() {
    let (ca, cb) = Conn::pair(64);
    let (a_conns, a_conns_rx) = mpsc::channel(2);
    let (b_conns, b_conns_rx) = mpsc::channel(2);
    let (a_submit, a_submit_rx) = mpsc::channel(64);
    let (_b_submit, b_submit_rx) = mpsc::channel(64);
    let got = Collect::refusing_once(|e| seq_of(e).is_multiple_of(5));
    let a_task = side(
        a_conns_rx,
        a_submit_rx,
        Collect::new(),
        node_ctx("h7://o/a", "h7://o/b"),
    );
    let _b_task = side(
        b_conns_rx,
        b_submit_rx,
        got.clone(),
        node_ctx("h7://o/b", "h7://o/a"),
    );
    a_conns.send(ca).await.unwrap();
    b_conns.send(cb).await.unwrap();
    submit_all(&a_submit, 100).await;
    drop(a_submit);
    let (_, end) = a_task.await.unwrap();
    assert!(matches!(end, Some(LinkEnd::Drained)));
    assert_eq!(check_lanes(&got.snapshot()), 300);
    assert!(
        got.refusals() >= 60,
        "every fifth envelope was refused once"
    );
}

#[tokio::test]
async fn a_new_connection_resends_unacked_without_duplicates() {
    let (a_conns, a_conns_rx) = mpsc::channel(2);
    let (b_conns, b_conns_rx) = mpsc::channel(2);
    let (a_submit, a_submit_rx) = mpsc::channel(64);
    let (_b_submit, b_submit_rx) = mpsc::channel(64);
    let got = Collect::new();
    let a_task = side(
        a_conns_rx,
        a_submit_rx,
        Collect::new(),
        node_ctx("h7://o/a", "h7://o/b"),
    );
    let _b_task = side(
        b_conns_rx,
        b_submit_rx,
        got.clone(),
        node_ctx("h7://o/b", "h7://o/a"),
    );
    let (ca, cb) = Conn::pair(64);
    a_conns.send(ca).await.unwrap();
    b_conns.send(cb).await.unwrap();
    let feeder = tokio::spawn({
        let a_submit = a_submit.clone();
        async move { submit_all(&a_submit, 300).await }
    });
    drop(a_submit);
    got.wait_for(150, Duration::from_secs(30)).await.unwrap();
    // Cut over to a fresh connection while traffic is in flight.
    let (ca2, cb2) = Conn::pair(64);
    a_conns.send(ca2).await.unwrap();
    b_conns.send(cb2).await.unwrap();
    feeder.await.unwrap();
    let (_, end) = a_task.await.unwrap();
    assert!(matches!(end, Some(LinkEnd::Drained)));
    assert_eq!(
        check_lanes(&got.snapshot()),
        900,
        "no loss, no duplicate delivered"
    );
}

#[tokio::test]
async fn a_closed_peer_ends_the_link() {
    let (mut ca, cb) = Conn::pair(4);
    drop(cb);
    let c = cfg();
    let mut state = LinkState::new(&c);
    let (_tx, mut rx) = mpsc::channel(4);
    let ctx = node_ctx("h7://o/a", "h7://o/b");
    let end = run_link(&mut ca, &mut state, &mut rx, &*Collect::new(), &c, &ctx).await;
    assert!(matches!(end, LinkEnd::PeerClosed));
}

/// Drives `run_link` for local `b` (peer `a`) against a raw peer end that
/// writes `sends` and never reads; returns how the link ended and what was delivered.
async fn against_raw_peer(
    c: WireConfig,
    deliver: Arc<Collect>,
    sends: Vec<Envelope>,
) -> (LinkEnd, Vec<Envelope>) {
    against_raw_peer_with(node_ctx("h7://o/b", "h7://o/a"), c, deliver, sends).await
}

async fn against_raw_peer_with(
    ctx: LinkCtx,
    c: WireConfig,
    deliver: Arc<Collect>,
    sends: Vec<Envelope>,
) -> (LinkEnd, Vec<Envelope>) {
    let (mut cb, mut ca) = Conn::pair(4096);
    let mut state = LinkState::new(&c);
    let (_tx, mut submit) = mpsc::channel(1);
    let peer = async move {
        for e in sends {
            ca.tx.send(e).await.unwrap();
        }
        ca
    };
    let (end, _ca) = tokio::join!(
        run_link(&mut cb, &mut state, &mut submit, &*deliver, &c, &ctx),
        peer
    );
    (end, deliver.snapshot())
}

#[tokio::test]
async fn an_envelope_the_peer_does_not_speak_for_ends_the_link() {
    let forged_from = numbered(&a("h7://o/c/thread/1"), &a("h7://o/b/svc/files"), 0);
    let wrong_to = numbered(&a("h7://o/a/thread/1"), &a("h7://o/c/svc/files"), 0);
    let to_handshake = numbered(&a("h7://o/a/thread/1"), &a("h7://_/_/wire/handshake"), 0);
    for bad in [forged_from, wrong_to, to_handshake] {
        let (end, got) = against_raw_peer(cfg(), Collect::new(), vec![bad]).await;
        assert!(
            matches!(end, LinkEnd::Failed(ref e) if e.code() == "h7/wire_spoofed"),
            "{end:?}"
        );
        assert!(got.is_empty(), "nothing forged is delivered");
    }
}

#[tokio::test]
async fn an_envelope_of_another_version_ends_the_link() {
    let mut e = numbered(&a("h7://o/a/thread/1"), &a("h7://o/b/svc/files"), 0);
    e.ver = 2;
    let (end, got) = against_raw_peer(cfg(), Collect::new(), vec![e]).await;
    assert!(matches!(end, LinkEnd::Failed(ref e) if e.code() == "h7/wire_protocol"));
    assert!(got.is_empty());
}

#[tokio::test]
async fn a_peer_that_ignores_busy_is_cut_off() {
    let c = WireConfig {
        peer_window_limit: 4,
        ..cfg()
    };
    let sends = (0..10)
        .map(|n| numbered(&a("h7://o/a/thread/1"), &a("h7://o/b/svc/files"), n))
        .collect();
    let (end, _) = against_raw_peer(c, Collect::refusing_all(), sends).await;
    assert!(matches!(end, LinkEnd::Failed(ref e) if e.code() == "h7/wire_credit_exceeded"));
}

#[tokio::test]
async fn references_expand_to_tokens_and_unknown_ones_end_the_link() {
    let token = Grant::Token(Bytes::from_static(b"biscuit"));
    let (from, to) = (a("h7://o/a/thread/1"), a("h7://o/b/svc/files"));
    let sends = vec![
        numbered(&from, &to, 0).with_grant(token.clone()),
        numbered(&from, &to, 1).with_grant(Grant::Ref(0)),
        numbered(&from, &to, 2).with_grant(Grant::Ref(5)),
    ];
    let (end, got) = against_raw_peer(cfg(), Collect::new(), sends).await;
    assert!(matches!(end, LinkEnd::Failed(ref e) if e.code() == "h7/wire_protocol"));
    assert_eq!(got.len(), 2);
    assert!(
        got.iter().all(|e| e.grant == token),
        "the router only ever sees tokens"
    );
}

#[tokio::test]
async fn grant_tokens_cross_once_per_connection_and_again_after_a_reconnect() {
    let c = cfg();
    let ctx = node_ctx("h7://o/a", "h7://o/b");
    let mut state = LinkState::new(&c);
    let sink = Collect::new();
    let (submit_tx, mut submit) = mpsc::channel(8);
    let token = Grant::Token(Bytes::from_static(b"biscuit"));
    let (from, to) = (a("h7://o/a/thread/1"), a("h7://o/b/svc/files"));
    let e1 = numbered(&from, &to, 0).with_grant(token.clone());
    let e2 = numbered(&from, &to, 1).with_grant(token.clone());
    let (id1, id2) = (e1.id, e2.id);
    submit_tx.send(e1).await.unwrap();
    submit_tx.send(e2).await.unwrap();

    // First connection: the token crosses once, then as reference 0. Only e1 is acked.
    let (mut ca, mut cb) = Conn::pair(8);
    let whole = token.clone();
    let peer = async move {
        let w1 = cb.rx.recv().await.unwrap().unwrap();
        let w2 = cb.rx.recv().await.unwrap().unwrap();
        assert_eq!((w1.id, w1.grant.clone()), (id1, whole));
        assert_eq!((w2.id, w2.grant.clone()), (id2, Grant::Ref(0)));
        cb.tx.send(ack_for(&w1)).await.unwrap();
        cb.tx.close().await.unwrap();
        cb
    };
    let (end, _cb) = tokio::join!(
        run_link(&mut ca, &mut state, &mut submit, &*sink, &c, &ctx),
        peer
    );
    assert!(matches!(end, LinkEnd::PeerClosed), "{end:?}");
    assert_eq!(state.outbox.pending(), 1, "e2 was never acked");

    // Second connection: a new table, so the resent e2 carries the token again.
    drop(submit_tx);
    let (mut ca2, mut cb2) = Conn::pair(8);
    let peer = async move {
        let w = cb2.rx.recv().await.unwrap().unwrap();
        assert_eq!((w.id, w.grant.clone()), (id2, token));
        cb2.tx.send(ack_for(&w)).await.unwrap();
        cb2
    };
    let (end, _cb2) = tokio::join!(
        run_link(&mut ca2, &mut state, &mut submit, &*sink, &c, &ctx),
        peer
    );
    assert!(matches!(end, LinkEnd::Drained), "{end:?}");
}

#[tokio::test]
async fn a_reference_from_a_peer_without_grant_refs_ends_the_link() {
    let mut ctx = node_ctx("h7://o/b", "h7://o/a");
    ctx.peer.features.remove(GRANT_REF_FEATURE);
    let token = Grant::Token(Bytes::from_static(b"biscuit"));
    let (from, to) = (a("h7://o/a/thread/1"), a("h7://o/b/svc/files"));
    let sends = vec![
        numbered(&from, &to, 0).with_grant(token),
        numbered(&from, &to, 1).with_grant(Grant::Ref(0)),
    ];
    let (end, got) = against_raw_peer_with(ctx, cfg(), Collect::new(), sends).await;
    assert!(
        matches!(end, LinkEnd::Failed(ref e) if e.code() == "h7/wire_protocol"),
        "{end:?}"
    );
    assert_eq!(
        got.len(),
        1,
        "only the envelope before the reference is delivered"
    );
}

#[tokio::test]
async fn a_peer_without_grant_refs_gets_whole_tokens() {
    let c = cfg();
    let mut ctx = node_ctx("h7://o/a", "h7://o/b");
    ctx.peer.features.remove(GRANT_REF_FEATURE);
    let mut state = LinkState::new(&c);
    let sink = Collect::new();
    let (submit_tx, mut submit) = mpsc::channel(8);
    let token = Grant::Token(Bytes::from_static(b"biscuit"));
    let (from, to) = (a("h7://o/a/thread/1"), a("h7://o/b/svc/files"));
    for seq in 0..2 {
        submit_tx
            .send(numbered(&from, &to, seq).with_grant(token.clone()))
            .await
            .unwrap();
    }
    drop(submit_tx);
    let (mut ca, mut cb) = Conn::pair(8);
    let peer = async move {
        for _ in 0..2 {
            let w = cb.rx.recv().await.unwrap().unwrap();
            assert_eq!(w.grant, token);
            cb.tx.send(ack_for(&w)).await.unwrap();
        }
        cb
    };
    let (end, _cb) = tokio::join!(
        run_link(&mut ca, &mut state, &mut submit, &*sink, &c, &ctx),
        peer
    );
    assert!(matches!(end, LinkEnd::Drained), "{end:?}");
}

#[tokio::test]
async fn large_tokens_always_travel_whole() {
    let c = cfg();
    let ctx = node_ctx("h7://o/a", "h7://o/b");
    let mut state = LinkState::new(&c);
    let sink = Collect::new();
    let (submit_tx, mut submit) = mpsc::channel(8);
    let big = Grant::Token(Bytes::from(vec![7u8; GRANT_REF_MAX_TOKEN + 1]));
    let small = Grant::Token(Bytes::from_static(b"biscuit"));
    let (from, to) = (a("h7://o/a/thread/1"), a("h7://o/b/svc/files"));
    let grants = [big.clone(), big.clone(), small.clone(), small];
    for (seq, g) in (0..).zip(grants) {
        submit_tx
            .send(numbered(&from, &to, seq).with_grant(g))
            .await
            .unwrap();
    }
    drop(submit_tx);
    let (mut ca, mut cb) = Conn::pair(8);
    let peer = async move {
        let mut seen = Vec::new();
        for _ in 0..4 {
            let w = cb.rx.recv().await.unwrap().unwrap();
            seen.push(w.grant.clone());
            cb.tx.send(ack_for(&w)).await.unwrap();
        }
        (seen, cb)
    };
    let (end, (seen, _cb)) = tokio::join!(
        run_link(&mut ca, &mut state, &mut submit, &*sink, &c, &ctx),
        peer
    );
    assert!(matches!(end, LinkEnd::Drained), "{end:?}");
    // The big token takes no index, so the small one is reference 0.
    assert_eq!(seen[0], big);
    assert_eq!(seen[1], big);
    assert_eq!(seen[2], Grant::Token(Bytes::from_static(b"biscuit")));
    assert_eq!(seen[3], Grant::Ref(0));
}

#[tokio::test]
async fn the_reader_never_indexes_large_tokens() {
    let big = Grant::Token(Bytes::from(vec![7u8; GRANT_REF_MAX_TOKEN + 1]));
    let small = Grant::Token(Bytes::from_static(b"biscuit"));
    let (from, to) = (a("h7://o/a/thread/1"), a("h7://o/b/svc/files"));
    let sends = vec![
        numbered(&from, &to, 0).with_grant(big),
        numbered(&from, &to, 1).with_grant(small.clone()),
        numbered(&from, &to, 2).with_grant(Grant::Ref(0)),
        numbered(&from, &to, 3).with_grant(Grant::Ref(1)),
    ];
    let (end, got) = against_raw_peer(cfg(), Collect::new(), sends).await;
    assert!(
        matches!(end, LinkEnd::Failed(ref e) if e.code() == "h7/wire_protocol"),
        "{end:?}"
    );
    assert_eq!(got.len(), 3);
    assert_eq!(got[2].grant, small, "reference 0 is the first small token");
}
