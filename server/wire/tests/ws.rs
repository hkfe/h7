#![allow(clippy::unwrap_used, clippy::expect_used)]

use bytes::Bytes;
use futures_util::SinkExt;
use h7_kernel::{Address, Envelope, Kind};
use h7_wire::transport::split_endpoint;
use h7_wire::transport::ws::WsTransport;
use h7_wire::{Conn, Transport};
use tokio_tungstenite::tungstenite::Message;

fn env(payload: Vec<u8>) -> Envelope {
    let a: Address = "h7://o/a/client/web-1".parse().unwrap();
    let b: Address = "h7://o/b/gateway/0".parse().unwrap();
    Envelope::new(Kind::Event, a, b, Bytes::from(payload))
}

async fn connected(t: &WsTransport) -> (Conn, Conn) {
    let mut listener = t.listen("127.0.0.1:0").await.unwrap();
    let local = listener.local_endpoint();
    let target = split_endpoint(&local).unwrap().1.to_owned();
    let (dialed, accepted) = tokio::join!(t.dial(&target), listener.accept());
    (dialed.unwrap(), accepted.unwrap())
}

#[tokio::test]
async fn round_trips_binary_envelopes() {
    let t = WsTransport::new(1 << 20);
    let mut listener = t.listen("127.0.0.1:0").await.unwrap();
    let local = listener.local_endpoint();
    let (scheme, target) = split_endpoint(&local).unwrap();
    assert_eq!(scheme, "ws");
    let target = target.to_owned();
    let (dialed, accepted) = tokio::join!(t.dial(&target), listener.accept());
    let (mut d, mut a) = (dialed.unwrap(), accepted.unwrap());
    let e = env(b"hi".to_vec());
    d.tx.send(e.clone()).await.unwrap();
    assert_eq!(a.rx.recv().await.unwrap(), Some(e));
    let big = env(vec![3; 200_000]);
    a.tx.send(big.clone()).await.unwrap();
    assert_eq!(d.rx.recv().await.unwrap(), Some(big));
    d.tx.close().await.unwrap();
    assert_eq!(a.rx.recv().await.unwrap(), None);
}

#[tokio::test]
async fn text_messages_are_refused_with_a_code() {
    let t = WsTransport::new(1 << 20);
    let mut listener = t.listen("127.0.0.1:0").await.unwrap();
    let local = listener.local_endpoint();
    let url = format!("ws://{}/h7", split_endpoint(&local).unwrap().1);
    let raw = async {
        let (mut ws, _) = tokio_tungstenite::connect_async(url).await.unwrap();
        ws.send(Message::text("{\"ver\":1}")).await.unwrap();
        ws
    };
    let (_ws, accepted) = tokio::join!(raw, listener.accept());
    let mut a = accepted.unwrap();
    assert_eq!(a.rx.recv().await.unwrap_err().code(), "h7/wire_text_frame");
}

#[tokio::test]
async fn only_loopback_listens() {
    let t = WsTransport::new(1 << 20);
    assert_eq!(
        t.listen("0.0.0.0:0").await.err().unwrap().code(),
        "h7/wire_public_listen"
    );
    assert_eq!(
        t.listen("192.0.2.1:0").await.err().unwrap().code(),
        "h7/wire_public_listen"
    );
    assert_eq!(
        t.listen("localhost:0").await.err().unwrap().code(),
        "h7/wire_endpoint"
    );
}

#[tokio::test]
async fn a_peer_gone_without_closing_reads_as_end_of_stream() {
    let t = WsTransport::new(1 << 20);
    let (d, mut a) = connected(&t).await;
    drop(d);
    assert_eq!(a.rx.recv().await.unwrap(), None);
}

#[tokio::test]
async fn sending_after_the_peer_closed_gives_closed() {
    let t = WsTransport::new(1 << 20);
    let (mut d, mut a) = connected(&t).await;
    d.tx.close().await.unwrap();
    // The acceptor reads the Close frame, which makes tungstenite reply and
    // finish the closing handshake on its side.
    assert_eq!(a.rx.recv().await.unwrap(), None);
    let err = a.tx.send(env(b"late".to_vec())).await.unwrap_err();
    assert_eq!(err.code(), "h7/wire_closed");
}

#[tokio::test]
async fn an_oversized_envelope_is_refused_on_send_and_the_link_lives_on() {
    let t = WsTransport::new(1024);
    let (mut d, mut a) = connected(&t).await;
    let err = d.tx.send(env(vec![7; 4096])).await.unwrap_err();
    assert_eq!(err.code(), "h7/wire_frame_too_large");
    let small = env(b"still here".to_vec());
    d.tx.send(small.clone()).await.unwrap();
    assert_eq!(a.rx.recv().await.unwrap(), Some(small));
}

#[tokio::test]
async fn an_oversized_message_received_gives_frame_too_large() {
    let t = WsTransport::new(1024);
    let mut listener = t.listen("127.0.0.1:0").await.unwrap();
    let local = listener.local_endpoint();
    let url = format!("ws://{}/h7", split_endpoint(&local).unwrap().1);
    // A raw client with tungstenite's default (much larger) limits.
    let raw = async {
        let (mut ws, _) = tokio_tungstenite::connect_async(url).await.unwrap();
        ws.send(Message::binary(vec![1u8; 4096])).await.unwrap();
        ws
    };
    let (_ws, accepted) = tokio::join!(raw, listener.accept());
    let mut a = accepted.unwrap();
    assert_eq!(
        a.rx.recv().await.unwrap_err().code(),
        "h7/wire_frame_too_large"
    );
}

#[tokio::test]
async fn only_loopback_dials() {
    let t = WsTransport::new(1 << 20);
    assert_eq!(
        t.dial("192.0.2.1:7457").await.err().unwrap().code(),
        "h7/wire_public_listen"
    );
    assert_eq!(
        t.dial("host.example:7457").await.err().unwrap().code(),
        "h7/wire_endpoint"
    );
    assert_eq!(
        t.dial("127.0.0.1:1/x?").await.err().unwrap().code(),
        "h7/wire_endpoint"
    );
}

#[tokio::test]
async fn ipv6_loopback_is_not_refused() {
    let t = WsTransport::new(1 << 20);
    // A box without IPv6 fails to bind (h7/wire_io); the policy must not refuse it.
    if let Err(e) = t.listen("[::1]:0").await {
        assert_eq!(e.code(), "h7/wire_io");
    }
}

#[tokio::test(start_paused = true)]
async fn a_silent_client_times_out_the_upgrade() {
    let t = WsTransport::new(1 << 20);
    let mut listener = t.listen("127.0.0.1:0").await.unwrap();
    let local = listener.local_endpoint();
    let addr = split_endpoint(&local).unwrap().1.to_owned();
    let (tcp, accepted) = tokio::join!(tokio::net::TcpStream::connect(addr), listener.accept());
    let _tcp = tcp.unwrap();
    assert_eq!(accepted.err().unwrap().code(), "h7/wire_timeout");
}
