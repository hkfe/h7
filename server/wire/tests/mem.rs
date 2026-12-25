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
    assert!(t.dial("x").await.is_err());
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
