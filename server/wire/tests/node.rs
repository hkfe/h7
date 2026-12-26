#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::Arc;
use std::time::Duration;

use h7_identity::{KeyKind, Keypair};
use h7_kernel::{Address, Envelope};
use h7_wire::handshake::{LocalHello, dial_handshake};
use h7_wire::inbox::Deliver;
use h7_wire::link::{LinkCtx, LinkState, run_link};
use h7_wire::testing::{Collect, check_lanes, numbered};
use h7_wire::transport::mem::MemTransport;
use h7_wire::{NodeConfig, Peer, PeerKind, Transport, WireConfig, WireError, WireNode};
use tokio::sync::mpsc;

fn a(s: &str) -> Address {
    s.parse().unwrap()
}

fn node(
    name: &str,
    mem: &Arc<MemTransport>,
    deliver: Arc<dyn Deliver>,
    tune: impl FnOnce(&mut NodeConfig),
) -> WireNode {
    let key = Arc::new(Keypair::generate(KeyKind::Node).unwrap());
    let mut cfg = NodeConfig::new(a(&format!("h7://o/{name}")), key, Arc::new(|_: &Peer| true));
    cfg.wire = WireConfig {
        redial_initial: Duration::from_millis(20),
        ..cfg.wire
    };
    tune(&mut cfg);
    let n = WireNode::new(cfg, deliver);
    n.add_transport(mem.clone());
    n
}

/// Sends, waiting out `busy` (and a not-yet-attached route on the accepting side).
async fn send_until_ok(n: &WireNode, env: Envelope) {
    for _ in 0..2000 {
        match n.send(env.clone()) {
            Ok(()) => return,
            Err(WireError::Busy { retry_after }) => tokio::time::sleep(retry_after).await,
            Err(WireError::NoRoute { .. }) => tokio::time::sleep(Duration::from_millis(5)).await,
            Err(e) => panic!("{e}"),
        }
    }
    panic!("never accepted");
}

#[tokio::test]
async fn two_nodes_talk_both_ways_over_one_link() {
    let mem = Arc::new(MemTransport::new(64));
    let (got_a, got_b) = (Collect::new(), Collect::new());
    let na = node("a", &mem, got_a.clone(), |_| {});
    let nb = node("b", &mem, got_b.clone(), |_| {});
    let ep = nb.listen("mem:b").await.unwrap();
    assert_eq!(ep, "mem:b");
    let peer = na.connect(&ep).await.unwrap();
    assert_eq!(
        (peer.kind, peer.addr.clone()),
        (PeerKind::Node, a("h7://o/b"))
    );
    na.send(numbered(
        &a("h7://o/a/thread/1"),
        &a("h7://o/b/thread/2"),
        0,
    ))
    .unwrap();
    got_b.wait_for(1, Duration::from_secs(10)).await.unwrap();
    // B learned A from the handshake and can answer over the same link.
    send_until_ok(
        &nb,
        numbered(&a("h7://o/b/thread/2"), &a("h7://o/a/thread/1"), 0),
    )
    .await;
    got_a.wait_for(1, Duration::from_secs(10)).await.unwrap();
    na.shutdown().await;
    nb.shutdown().await;
}

#[tokio::test]
async fn sending_to_an_unknown_node_is_no_route() {
    let mem = Arc::new(MemTransport::new(64));
    let na = node("a", &mem, Collect::new(), |_| {});
    let err = na
        .send(numbered(
            &a("h7://o/a/thread/1"),
            &a("h7://o/zzz/thread/1"),
            0,
        ))
        .unwrap_err();
    assert_eq!(err.code(), "h7/wire_no_route");
}

#[tokio::test]
async fn admission_refuses_unknown_peers() {
    let mem = Arc::new(MemTransport::new(64));
    let na = node("a", &mem, Collect::new(), |_| {});
    let nb = node("b", &mem, Collect::new(), |c| {
        c.admit = Arc::new(|_: &Peer| false)
    });
    let ep = nb.listen("mem:b").await.unwrap();
    assert_eq!(
        na.connect(&ep).await.unwrap_err().code(),
        "h7/wire_not_admitted"
    );
    assert!(nb.peers().is_empty());
}

#[tokio::test]
async fn a_severed_link_reconnects_without_loss_or_duplicates() {
    let mem = Arc::new(MemTransport::new(64));
    let got = Collect::new();
    let na = node("a", &mem, Collect::new(), |_| {});
    let nb = node("b", &mem, got.clone(), |_| {});
    let ep = nb.listen("mem:b").await.unwrap();
    na.connect(&ep).await.unwrap();
    let (from, to) = (a("h7://o/a/thread/1"), a("h7://o/b/thread/2"));
    let feeder = {
        let na = na.clone();
        let (from, to) = (from.clone(), to.clone());
        tokio::spawn(async move {
            for seq in 0..400 {
                send_until_ok(&na, numbered(&from, &to, seq)).await;
            }
        })
    };
    got.wait_for(100, Duration::from_secs(30)).await.unwrap();
    assert!(na.sever(&a("h7://o/b")));
    feeder.await.unwrap();
    got.wait_for(400, Duration::from_secs(30)).await.unwrap();
    assert_eq!(check_lanes(&got.snapshot()), 400);
}

#[tokio::test]
async fn a_full_queue_answers_busy_instead_of_growing() {
    let mem = Arc::new(MemTransport::new(64));
    let na = node("a", &mem, Collect::new(), |c| {
        c.wire.submit_buffer = 4;
        c.wire.lane_window = 2;
    });
    let nb = node("b", &mem, Collect::refusing_all(), |_| {});
    let ep = nb.listen("mem:b").await.unwrap();
    na.connect(&ep).await.unwrap();
    let mut busy = None;
    for seq in 0..100 {
        match na.send(numbered(
            &a("h7://o/a/thread/1"),
            &a("h7://o/b/thread/2"),
            seq,
        )) {
            Ok(()) => tokio::task::yield_now().await,
            Err(e) => {
                busy = Some(e);
                break;
            }
        }
    }
    assert_eq!(
        busy.expect("send must answer busy once the queue is full")
            .code(),
        "h7/wire_busy"
    );
}

#[tokio::test]
async fn simultaneous_dials_settle_on_one_link() {
    let mem = Arc::new(MemTransport::new(64));
    let (got_a, got_b) = (Collect::new(), Collect::new());
    let na = node("a", &mem, got_a.clone(), |_| {});
    let nb = node("b", &mem, got_b.clone(), |_| {});
    let (ea, eb) = (
        na.listen("mem:a").await.unwrap(),
        nb.listen("mem:b").await.unwrap(),
    );
    let (ra, rb) = tokio::join!(na.connect(&eb), nb.connect(&ea));
    ra.unwrap();
    rb.unwrap();
    let (x, y) = (a("h7://o/a/thread/1"), a("h7://o/b/thread/1"));
    for seq in 0..200 {
        send_until_ok(&na, numbered(&x, &y, seq)).await;
        send_until_ok(&nb, numbered(&y, &x, seq)).await;
    }
    assert_eq!(
        check_lanes(&got_b.wait_for(200, Duration::from_secs(30)).await.unwrap()),
        200
    );
    assert_eq!(
        check_lanes(&got_a.wait_for(200, Duration::from_secs(30)).await.unwrap()),
        200
    );
    assert_eq!((na.peers().len(), nb.peers().len()), (1, 1));
    na.shutdown().await;
    nb.shutdown().await;
}

#[tokio::test]
async fn a_client_links_with_its_own_key_and_gets_replies_by_address() {
    let mem = Arc::new(MemTransport::new(64));
    let got_server = Collect::new();
    let server = node("desk", &mem, got_server.clone(), |_| {});
    server.listen("mem:desk").await.unwrap();
    // The client side: dial, handshake as a client, drive the link directly.
    let me = a("h7://o/desk/client/tui-1");
    let key = Arc::new(Keypair::generate(KeyKind::Client).unwrap());
    let mut conn = mem.dial("desk").await.unwrap();
    let peer = dial_handshake(
        &mut conn,
        &LocalHello::client(me.clone(), key),
        Duration::from_secs(5),
    )
    .await
    .unwrap();
    assert_eq!(peer.addr, a("h7://o/desk"));
    let got_client = Collect::new();
    let (to_server, mut submit) = mpsc::channel(8);
    let link = {
        let (got, ctx) = (got_client.clone(), LinkCtx::new(me.clone(), peer));
        tokio::spawn(async move {
            let cfg = WireConfig::default();
            let mut state = LinkState::new(&cfg);
            run_link(&mut conn, &mut state, &mut submit, &*got, &cfg, &ctx).await
        })
    };
    to_server
        .send(numbered(&me, &a("h7://o/desk/svc/files"), 0))
        .await
        .unwrap();
    got_server
        .wait_for(1, Duration::from_secs(10))
        .await
        .unwrap();
    assert!(
        server
            .peers()
            .iter()
            .any(|p| p.kind == PeerKind::Client && p.addr == me)
    );
    // The server routes by the client's address and anything below it.
    server
        .send(numbered(
            &a("h7://o/desk/svc/files"),
            &a("h7://o/desk/client/tui-1/view/2"),
            0,
        ))
        .unwrap();
    got_client
        .wait_for(1, Duration::from_secs(10))
        .await
        .unwrap();
    // Other local addresses do not route to the client.
    let err = server
        .send(numbered(
            &a("h7://o/desk/svc/files"),
            &a("h7://o/desk/thread/1"),
            0,
        ))
        .unwrap_err();
    assert_eq!(err.code(), "h7/wire_no_route");
    link.abort();
    server.shutdown().await;
}
