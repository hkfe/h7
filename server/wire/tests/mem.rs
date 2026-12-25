#![allow(clippy::unwrap_used, clippy::expect_used)]

use bytes::Bytes;
use h7_kernel::{Address, Envelope, Kind};
use h7_wire::Transport;
use h7_wire::transport::mem::MemTransport;

fn env(n: u8) -> Envelope {
    let a: Address = "h7://o/a/thread/1".parse().unwrap();
    let b: Address = "h7://o/b/thread/1".parse().unwrap();
    Envelope::new(Kind::Event, a, b, Bytes::from(vec![n]))
}

#[tokio::test]
async fn dial_reaches_the_listener_both_ways() {
    let t = MemTransport::new(16);
    let mut listener = t.listen("b").await.unwrap();
    assert_eq!(listener.local_endpoint(), "mem:b");
    let mut dialer = t.dial("b").await.unwrap();
    let mut accepted = listener.accept().await.unwrap();
    assert_eq!(dialer.info.transport, "mem");
    let sent = env(1);
    dialer.tx.send(sent.clone()).await.unwrap();
    assert_eq!(accepted.rx.recv().await.unwrap(), Some(sent));
    accepted.tx.send(env(2)).await.unwrap();
    assert_eq!(
        dialer.rx.recv().await.unwrap().unwrap().payload,
        Bytes::from(vec![2])
    );
}

#[tokio::test]
async fn dialing_an_unknown_name_fails_with_a_code() {
    let t = MemTransport::new(16);
    let err = t.dial("nobody").await.err().unwrap();
    assert_eq!(err.code(), "h7/wire_no_route");
}

#[tokio::test]
async fn a_dropped_listener_frees_its_name() {
    let t = MemTransport::new(16);
    let l = t.listen("x").await.unwrap();
    assert_eq!(
        t.listen("x").await.err().unwrap().code(),
        "h7/wire_endpoint"
    );
    drop(l);
    assert_eq!(t.dial("x").await.err().unwrap().code(), "h7/wire_no_route");
    let _again = t.listen("x").await.unwrap();
}

#[tokio::test]
async fn clones_share_one_registry() {
    let t = MemTransport::new(16);
    let t2 = t.clone();
    let mut l = t.listen("shared").await.unwrap();
    let _d = t2.dial("shared").await.unwrap();
    let _a = l.accept().await.unwrap();
}

#[tokio::test]
async fn an_empty_name_is_refused() {
    let t = MemTransport::new(16);
    assert_eq!(t.listen("").await.err().unwrap().code(), "h7/wire_endpoint");
    assert_eq!(t.dial("").await.err().unwrap().code(), "h7/wire_endpoint");
}

#[tokio::test]
async fn conn_info_names_both_ends() {
    let t = MemTransport::new(16);
    let mut l = t.listen("b").await.unwrap();
    let d1 = t.dial("b").await.unwrap();
    let d2 = t.dial("b").await.unwrap();
    let a1 = l.accept().await.unwrap();
    let a2 = l.accept().await.unwrap();
    assert_eq!(d1.info.remote, "mem:b");
    assert_eq!(d2.info.remote, "mem:b");
    assert!(a1.info.remote.starts_with("mem:dialer-"));
    assert!(a2.info.remote.starts_with("mem:dialer-"));
    assert_ne!(a1.info.remote, a2.info.remote);
    for c in [&d1, &d2, &a1, &a2] {
        assert_eq!(c.info.transport, "mem");
        assert!(c.info.tls_peer_key.is_none());
        assert!(c.info.channel_binding.is_none());
    }
}

#[tokio::test]
async fn an_unaccepted_conn_closes_when_its_listener_drops() {
    let t = MemTransport::new(16);
    let l = t.listen("q").await.unwrap();
    let mut d = t.dial("q").await.unwrap();
    drop(l);
    assert_eq!(d.rx.recv().await.unwrap(), None);
    assert_eq!(
        d.tx.send(env(1)).await.err().unwrap().code(),
        "h7/wire_closed"
    );
}

#[tokio::test]
async fn a_dial_on_a_full_backlog_fails_when_the_listener_drops() {
    let t = MemTransport::new(16);
    let l = t.listen("full").await.unwrap();
    let mut held = Vec::new();
    for _ in 0..64 {
        held.push(t.dial("full").await.unwrap());
    }
    let t2 = t.clone();
    let waiting = tokio::spawn(async move { t2.dial("full").await });
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    assert!(!waiting.is_finished(), "dial should wait on a full backlog");
    drop(l);
    let err = waiting.await.unwrap().err().unwrap();
    assert_eq!(err.code(), "h7/wire_no_route");
    let _again = t.listen("full").await.unwrap();
}
