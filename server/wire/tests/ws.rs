//! WebSocket-only rules: loopback policy, text and broken frames, the
//! upgrade timeouts. What every ws conn does (round trips, close, drop,
//! frame limits, dialing nothing) is the transport contract, in
//! tests/transport_contract.rs.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::time::Duration;

use futures_util::SinkExt;
use h7_wire::transport::split_endpoint;
use h7_wire::transport::ws::{UPGRADE_TIMEOUT, WsTransport};
use h7_wire::{Listener, Transport, WireError};
use tokio::io::AsyncWriteExt;
use tokio_tungstenite::MaybeTlsStream;
use tokio_tungstenite::tungstenite::Message;

/// A listener on 127.0.0.1 and the address to reach it.
async fn listener(t: &WsTransport) -> (Box<dyn Listener>, String) {
    let l = t.listen("127.0.0.1:0").await.unwrap();
    let addr = split_endpoint(&l.local_endpoint()).unwrap().1.to_owned();
    (l, addr)
}

fn assert_timeout(err: &WireError) {
    assert!(
        matches!(
            err,
            WireError::Timeout { after, during: "websocket upgrade" } if *after == UPGRADE_TIMEOUT
        ),
        "{err:?}"
    );
    assert_eq!(err.code(), "h7/wire_timeout");
}

#[tokio::test]
async fn text_messages_are_refused_with_a_code() {
    let t = WsTransport::new(1 << 20);
    let (mut listener, addr) = listener(&t).await;
    let raw = async {
        let (mut ws, _) = tokio_tungstenite::connect_async(format!("ws://{addr}/h7"))
            .await
            .unwrap();
        // Pings and pongs are skipped; the text after them is refused.
        ws.send(Message::Ping(vec![1u8].into())).await.unwrap();
        ws.send(Message::Pong(vec![2u8].into())).await.unwrap();
        ws.send(Message::text("{\"ver\":1}")).await.unwrap();
        ws
    };
    let (_ws, accepted) = tokio::join!(raw, listener.accept());
    let mut a = accepted.unwrap();
    assert_eq!(a.rx.recv().await.unwrap_err().code(), "h7/wire_text_frame");
}

/// Plain ws:// would carry grant tokens in clear, so listen and dial take
/// loopback IP literals only, refused before any I/O.
#[tokio::test]
async fn only_loopback_listens_and_dials() {
    let t = WsTransport::new(1 << 20);
    for (at, code) in [
        ("0.0.0.0:0", "h7/wire_public_listen"),
        ("192.0.2.1:7457", "h7/wire_public_listen"),
        ("[2001:db8::1]:7457", "h7/wire_public_listen"),
        ("localhost:0", "h7/wire_endpoint"),
        ("host.example:7457", "h7/wire_endpoint"),
        ("127.0.0.1:1/x?", "h7/wire_endpoint"),
    ] {
        let listen = t.listen(at).await.err().expect(at);
        assert_eq!(listen.code(), code, "listen {at}: {listen:?}");
        let dial = t.dial(at).await.err().expect(at);
        assert_eq!(dial.code(), code, "dial {at}: {dial:?}");
    }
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
    let (mut listener, addr) = listener(&t).await;
    let (tcp, accepted) = tokio::join!(tokio::net::TcpStream::connect(addr), listener.accept());
    let _tcp = tcp.unwrap();
    assert_timeout(&accepted.err().unwrap());
}

/// A listener whose accept loop is gone (its socket still open) never
/// answers the upgrade, and the dial ends with its timeout. One deadline
/// covers connect and upgrade, so under the paused clock it may fire
/// before the TCP connect completes; without the deadline the dial hangs.
#[tokio::test(start_paused = true)]
async fn a_ws_dial_to_a_listener_that_never_upgrades_times_out() {
    let silent = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = silent.local_addr().unwrap().to_string();
    let t = WsTransport::new(1 << 20);
    assert_timeout(&t.dial(&addr).await.err().unwrap());
    drop(silent);
}

#[tokio::test]
async fn accepting_a_client_that_is_not_websocket_is_a_ws_error() {
    let t = WsTransport::new(1 << 20);
    let (mut listener, addr) = listener(&t).await;
    let client = async {
        let mut tcp = tokio::net::TcpStream::connect(&addr).await.unwrap();
        tcp.write_all(b"GET /h7 HTTP/1.1\r\nHost: x\r\n\r\n")
            .await
            .unwrap();
        tcp
    };
    let (_tcp, accepted) = tokio::join!(client, listener.accept());
    let err = accepted
        .err()
        .expect("a plain HTTP request must not upgrade");
    assert_eq!(err.code(), "h7/wire_ws", "{err:?}");
}

#[tokio::test]
async fn a_broken_frame_after_the_upgrade_is_a_ws_error() {
    let t = WsTransport::new(1 << 20);
    let (mut listener, addr) = listener(&t).await;
    let raw = async {
        let (ws, _) = tokio_tungstenite::connect_async(format!("ws://{addr}/h7"))
            .await
            .unwrap();
        ws
    };
    let (mut ws, accepted) = tokio::join!(raw, listener.accept());
    let mut a = accepted.unwrap();
    // A client frame must be masked; this binary frame is not.
    let MaybeTlsStream::Plain(tcp) = ws.get_mut() else {
        panic!("plain ws:// is a plain TCP stream");
    };
    tcp.write_all(&[0x82, 0x01, 0x41]).await.unwrap();
    tcp.flush().await.unwrap();
    let err = a.rx.recv().await.unwrap_err();
    assert_eq!(err.code(), "h7/wire_ws", "{err:?}");
}

/// A reset (RST, not FIN) reads as the end, like a clean close.
#[tokio::test]
async fn a_peer_that_resets_reads_as_end_of_stream() {
    let t = WsTransport::new(1 << 20);
    let (mut listener, addr) = listener(&t).await;
    let raw = async {
        let (ws, _) = tokio_tungstenite::connect_async(format!("ws://{addr}/h7"))
            .await
            .unwrap();
        ws
    };
    let (mut ws, accepted) = tokio::join!(raw, listener.accept());
    let mut a = accepted.unwrap();
    let MaybeTlsStream::Plain(tcp) = ws.get_mut() else {
        panic!("plain ws:// is a plain TCP stream");
    };
    // A zero linger makes the close an RST instead of a FIN.
    #[allow(deprecated)]
    tcp.set_linger(Some(Duration::ZERO)).unwrap();
    drop(ws);
    assert_eq!(a.rx.recv().await.unwrap(), None);
}
