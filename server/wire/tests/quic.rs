#![allow(clippy::unwrap_used, clippy::expect_used)]

use bytes::Bytes;
use h7_identity::{KeyKind, Keypair};
use h7_kernel::{Address, Envelope, Kind};
use h7_wire::Transport;
use h7_wire::transport::quic::QuicTransport;
use h7_wire::transport::split_endpoint;

fn env(payload: Vec<u8>) -> Envelope {
    let a: Address = "h7://o/a/thread/1".parse().unwrap();
    let b: Address = "h7://o/b/thread/1".parse().unwrap();
    Envelope::new(Kind::Event, a, b, Bytes::from(payload))
}

#[tokio::test]
async fn round_trips_and_reports_tls_peer_keys() {
    let ka = Keypair::generate(KeyKind::Node).unwrap();
    let kb = Keypair::generate(KeyKind::Node).unwrap();
    let ta = QuicTransport::new(&ka, 4 << 20).unwrap();
    let tb = QuicTransport::new(&kb, 4 << 20).unwrap();
    let mut listener = tb.listen("127.0.0.1:0").await.unwrap();
    let local = listener.local_endpoint();
    let (scheme, target) = split_endpoint(&local).unwrap();
    assert_eq!(scheme, "quic");
    let target = target.to_owned();
    let first = env(b"hello".to_vec());
    let dial = async {
        let mut c = ta.dial(&target).await.unwrap();
        c.tx.send(first.clone()).await.unwrap();
        c
    };
    let (mut d, accepted) = tokio::join!(dial, listener.accept());
    let mut a = accepted.unwrap();
    assert_eq!(a.rx.recv().await.unwrap(), Some(first));
    assert_eq!(a.info.tls_peer_key, Some(ka.public().to_bytes()));
    assert_eq!(d.info.tls_peer_key, Some(kb.public().to_bytes()));
    assert!(a.info.channel_binding.is_some());
    assert_eq!(
        a.info.channel_binding, d.info.channel_binding,
        "both ends export the same value"
    );
    let big = env(vec![5; 1 << 20]);
    a.tx.send(big.clone()).await.unwrap();
    assert_eq!(d.rx.recv().await.unwrap(), Some(big));
    d.tx.close().await.unwrap();
    assert_eq!(a.rx.recv().await.unwrap(), None);
}

#[tokio::test]
async fn several_dialers_share_one_listener() {
    let kl = Keypair::generate(KeyKind::Node).unwrap();
    let tl = QuicTransport::new(&kl, 1 << 20).unwrap();
    let mut listener = tl.listen("127.0.0.1:0").await.unwrap();
    let local = listener.local_endpoint();
    let target = split_endpoint(&local).unwrap().1.to_owned();
    for n in 0..3u8 {
        let k = Keypair::generate(KeyKind::Node).unwrap();
        let t = QuicTransport::new(&k, 1 << 20).unwrap();
        let mut d = t.dial(&target).await.unwrap();
        d.tx.send(env(vec![n])).await.unwrap();
        let mut a = listener.accept().await.unwrap();
        assert_eq!(
            a.rx.recv().await.unwrap().unwrap().payload,
            Bytes::from(vec![n])
        );
        assert_eq!(a.info.tls_peer_key, Some(k.public().to_bytes()));
    }
}

#[tokio::test]
async fn the_last_frame_before_close_is_not_lost() {
    let ka = Keypair::generate(KeyKind::Node).unwrap();
    let kb = Keypair::generate(KeyKind::Node).unwrap();
    let ta = QuicTransport::new(&ka, 1 << 20).unwrap();
    let tb = QuicTransport::new(&kb, 1 << 20).unwrap();
    let mut listener = tb.listen("127.0.0.1:0").await.unwrap();
    let target = split_endpoint(&listener.local_endpoint())
        .unwrap()
        .1
        .to_owned();
    let dial = async {
        let mut c = ta.dial(&target).await.unwrap();
        c.tx.send(env(b"hello".to_vec())).await.unwrap();
        c
    };
    let (mut d, accepted) = tokio::join!(dial, listener.accept());
    let mut a = accepted.unwrap();
    a.rx.recv().await.unwrap().unwrap();
    // A refusal is written and the connection dropped at once: it must still arrive.
    let last = env(b"refusal".to_vec());
    let want = last.clone();
    let closer = tokio::spawn(async move {
        a.tx.send(last).await.unwrap();
        a.tx.close().await.unwrap();
    });
    assert_eq!(d.rx.recv().await.unwrap(), Some(want));
    assert_eq!(d.rx.recv().await.unwrap(), None);
    drop(d);
    closer.await.unwrap();
}

/// Addresses that cannot work are refused with a code: not an address
/// (listen and dial), and port 0, which quinn refuses before sending.
#[tokio::test]
async fn bad_addresses_are_coded_errors() {
    let k = Keypair::generate(KeyKind::Node).unwrap();
    let t = QuicTransport::new(&k, 1 << 20).unwrap();
    let listen = t.listen("not-an-address").await.err().unwrap();
    assert_eq!(listen.code(), "h7/wire_endpoint", "{listen:?}");
    for (target, code) in [
        ("not-an-address", "h7/wire_endpoint"),
        ("127.0.0.1:0", "h7/wire_quic"),
    ] {
        let err = t.dial(target).await.err().expect(target);
        assert_eq!(err.code(), code, "dial {target}: {err:?}");
    }
}

#[tokio::test]
async fn a_dial_the_server_refuses_is_a_quic_error() {
    let key = Keypair::generate(KeyKind::Node).unwrap();
    let server = h7_wire::tls::server_config(&key).unwrap();
    let ep = quinn::Endpoint::server(server, "127.0.0.1:0".parse().unwrap()).unwrap();
    let addr = ep.local_addr().unwrap();
    let refuser = tokio::spawn(async move {
        let incoming = ep.accept().await.expect("one connection attempt");
        incoming.refuse();
        ep
    });
    let k = Keypair::generate(KeyKind::Node).unwrap();
    let t = QuicTransport::new(&k, 1 << 20).unwrap();
    let err = t.dial(&addr.to_string()).await.err().unwrap();
    assert_eq!(err.code(), "h7/wire_quic", "{err:?}");
    drop(refuser.await.unwrap());
}

#[tokio::test]
async fn a_peer_that_goes_away_ends_the_stream() {
    let ka = Keypair::generate(KeyKind::Node).unwrap();
    let kb = Keypair::generate(KeyKind::Node).unwrap();
    let ta = QuicTransport::new(&ka, 1 << 20).unwrap();
    let tb = QuicTransport::new(&kb, 1 << 20).unwrap();
    let mut listener = tb.listen("127.0.0.1:0").await.unwrap();
    let target = split_endpoint(&listener.local_endpoint())
        .unwrap()
        .1
        .to_owned();
    let dial = async {
        let mut c = ta.dial(&target).await.unwrap();
        c.tx.send(env(b"hello".to_vec())).await.unwrap();
        c
    };
    let (d, accepted) = tokio::join!(dial, listener.accept());
    let mut a = accepted.unwrap();
    a.rx.recv().await.unwrap().unwrap();
    // No close: the dialer just drops every handle (a crash looks the same).
    drop(d);
    assert_eq!(a.rx.recv().await.unwrap(), None);
}

#[tokio::test]
async fn a_frame_over_quinns_default_window_sends_before_the_peer_reads() {
    let ka = Keypair::generate(KeyKind::Node).unwrap();
    let kb = Keypair::generate(KeyKind::Node).unwrap();
    let ta = QuicTransport::new(&ka, 8 << 20).unwrap();
    let tb = QuicTransport::new(&kb, 8 << 20).unwrap();
    let mut listener = tb.listen("127.0.0.1:0").await.unwrap();
    let target = split_endpoint(&listener.local_endpoint())
        .unwrap()
        .1
        .to_owned();
    let mut d = ta.dial(&target).await.unwrap();
    // Nobody accepts or reads yet: a 3 MiB frame must still fit the window.
    let big = env(vec![7; 3 << 20]);
    d.tx.send(big.clone()).await.unwrap();
    let mut a = listener.accept().await.unwrap();
    assert_eq!(a.rx.recv().await.unwrap(), Some(big));
}
