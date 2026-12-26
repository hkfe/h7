//! Every `WireError` variant that merged code can raise, triggered through
//! the public API (never built by hand), with its variant, its stable code,
//! and the miette view of both. Variants raised only by the handshake, link
//! driver, node, TLS and QUIC (still stubs) are listed at the end.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::io::{self, Read, Write};
use std::time::Duration;

use bytes::{Bytes, BytesMut};
use h7_kernel::{Address, Envelope, Kind};
use h7_wire::codec::{ack_for, busy_for, busy_retry_after, decode, encode};
use h7_wire::frame::{FrameCodec, peek_varint, read_frame, write_frame};
use h7_wire::json::{dump, undump};
use h7_wire::transport::mem::MemTransport;
use h7_wire::transport::split_endpoint;
use h7_wire::transport::ws::{UPGRADE_TIMEOUT, WsTransport};
use h7_wire::{Conn, Transport, WireError};
use tokio_util::codec::{Decoder, Encoder};

/// Checks the code, and that miette shows the same code and the next step.
fn coded(err: &WireError, code: &str) {
    assert_eq!(err.code(), code, "{err:?}");
    let shown = miette::Diagnostic::code(err).expect("every wire error has a code");
    assert_eq!(shown.to_string(), code);
    let help = miette::Diagnostic::help(err).expect("every wire error has a next step");
    assert_eq!(help.to_string(), err.next_step());
    assert!(!err.next_step().is_empty());
    assert!(!err.to_string().is_empty());
}

fn env(payload: &[u8]) -> Envelope {
    let a: Address = "h7://o/a/thread/1".parse().unwrap();
    let b: Address = "h7://o/b/thread/2".parse().unwrap();
    Envelope::new(Kind::Event, a, b, Bytes::copy_from_slice(payload))
}

/// `Conn` is not `Debug`, so `unwrap_err` does not apply to dial results.
fn dial_err(r: Result<Conn, WireError>) -> WireError {
    match r {
        Ok(_) => panic!("expected the dial to fail"),
        Err(e) => e,
    }
}

// ---- framing and codec ----

#[test]
fn frame_too_large_from_the_codec_both_ways_and_from_read_frame() {
    let mut codec = FrameCodec::new(4);
    let mut buf = BytesMut::from(&[9u8, 0, 0][..]);
    let err = codec.decode(&mut buf).unwrap_err();
    assert!(matches!(err, WireError::FrameTooLarge { len: 9, max: 4 }));
    coded(&err, "h7/wire_frame_too_large");

    let err = codec
        .encode(Bytes::from_static(b"12345"), &mut BytesMut::new())
        .unwrap_err();
    assert!(matches!(err, WireError::FrameTooLarge { len: 5, max: 4 }));
    coded(&err, "h7/wire_frame_too_large");

    let err = read_frame(&mut &[200u8, 1][..], 64).unwrap_err();
    assert!(matches!(
        err,
        WireError::FrameTooLarge { len: 200, max: 64 }
    ));
    coded(&err, "h7/wire_frame_too_large");
}

#[test]
fn a_bad_varint_is_a_bad_frame_in_every_reader() {
    let err = peek_varint(&[0xff; 10]).unwrap_err();
    assert!(matches!(err, WireError::BadVarint));
    coded(&err, "h7/wire_bad_frame");

    let mut codec = FrameCodec::new(1 << 20);
    let mut buf = BytesMut::from(&[0xffu8; 12][..]);
    let err = codec.decode(&mut buf).unwrap_err();
    assert!(matches!(err, WireError::BadVarint));

    let err = read_frame(&mut &[0xffu8; 10][..], 1 << 20).unwrap_err();
    assert!(matches!(err, WireError::BadVarint));
    coded(&err, "h7/wire_bad_frame");
}

#[test]
fn bad_protobuf_is_decode_and_a_bad_field_is_envelope() {
    let err = decode(&[0xff, 0xff, 0xff]).unwrap_err();
    assert!(matches!(err, WireError::Decode(_)));
    coded(&err, "h7/wire_bad_frame");
    assert!(std::error::Error::source(&err).is_some());

    let mut bytes = encode(&env(b"x")).to_vec();
    bytes.extend_from_slice(&[0x10, 0x63]); // kind = 99
    let err = decode(&bytes).unwrap_err();
    assert!(matches!(
        err,
        WireError::Envelope(h7_kernel::DecodeError::Kind(99))
    ));
    coded(&err, "h7/wire_bad_envelope");
    assert!(std::error::Error::source(&err).is_some());
}

#[test]
fn reading_a_non_busy_as_busy_is_a_protocol_error() {
    let err = busy_retry_after(&ack_for(&env(b"x"))).unwrap_err();
    let WireError::Protocol { what } = &err else {
        panic!("wanted Protocol, got {err:?}");
    };
    assert!(what.contains("Ack"), "{what}");
    coded(&err, "h7/wire_protocol");

    let err = busy_retry_after(&env(b"x")).unwrap_err();
    assert!(matches!(err, WireError::Protocol { .. }));

    let mut bad = busy_for(&env(b"x"), Duration::from_millis(5));
    bad.payload = Bytes::from_static(&[0xff, 0xff, 0xff]);
    let err = busy_retry_after(&bad).unwrap_err();
    assert!(matches!(err, WireError::Decode(_)));
    coded(&err, "h7/wire_bad_frame");
}

#[test]
fn a_huge_retry_after_saturates_instead_of_wrapping() {
    let busy = busy_for(&env(b"x"), Duration::MAX);
    assert_eq!(
        busy_retry_after(&busy).unwrap(),
        Duration::from_millis(u64::MAX)
    );
}

#[test]
fn endpoints_without_a_scheme_or_address_are_bad_endpoints() {
    for bad in ["nocolon", ":4433", "quic:", ""] {
        let err = split_endpoint(bad).unwrap_err();
        let WireError::BadEndpoint { endpoint } = &err else {
            panic!("wanted BadEndpoint, got {err:?}");
        };
        assert_eq!(endpoint, bad);
        coded(&err, "h7/wire_endpoint");
    }
}

// ---- dump and undump ----

/// A reader that fails with a non-retryable error.
struct Broken;

impl Read for Broken {
    fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
        Err(io::Error::other("disk gone"))
    }
}

/// A writer that refuses everything.
struct Full;

impl Write for Full {
    fn write(&mut self, _: &[u8]) -> io::Result<usize> {
        Err(io::Error::new(io::ErrorKind::StorageFull, "full"))
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[test]
fn dump_and_undump_io_failures_are_io_errors() {
    let err = dump(Broken, Vec::new(), 1 << 20).unwrap_err();
    assert!(matches!(&err, WireError::Io(e) if e.kind() == io::ErrorKind::Other));
    coded(&err, "h7/wire_io");

    let mut frames = Vec::new();
    write_frame(&mut frames, &encode(&env(b"x"))).unwrap();
    let err = dump(&frames[..], Full, 1 << 20).unwrap_err();
    assert!(matches!(&err, WireError::Io(e) if e.kind() == io::ErrorKind::StorageFull));

    let line = format!("{}\n", env(b"x").to_canonical_json());
    let err = undump(line.as_bytes(), Full).unwrap_err();
    assert!(matches!(err, WireError::Io(_)));

    // Non-UTF-8 input is I/O, not a bad envelope (module contract).
    let err = undump(&b"\xff\xfe\n"[..], Vec::new()).unwrap_err();
    assert!(matches!(&err, WireError::Io(e) if e.kind() == io::ErrorKind::InvalidData));
    coded(&err, "h7/wire_io");

    // A frame cut short: I/O (unexpected end), as the plan's frame test says.
    let err = read_frame(&mut &[5u8, 1, 2][..], 64).unwrap_err();
    assert!(matches!(&err, WireError::Io(e) if e.kind() == io::ErrorKind::UnexpectedEof));
    coded(&err, "h7/wire_io");
}

#[test]
fn undump_of_a_bad_line_is_a_bad_envelope() {
    let err = undump(&b"not json\n"[..], Vec::new()).unwrap_err();
    assert!(matches!(err, WireError::Envelope(_)), "{err:?}");
    coded(&err, "h7/wire_bad_envelope");
}

// ---- in-process transport ----

#[tokio::test]
async fn mem_no_route_names_the_endpoint() {
    let t = MemTransport::new(4);
    let err = dial_err(t.dial("nobody").await);
    let WireError::NoRoute { to } = &err else {
        panic!("wanted NoRoute, got {err:?}");
    };
    assert_eq!(to, "mem:nobody");
    coded(&err, "h7/wire_no_route");
}

#[tokio::test]
async fn mem_bad_endpoints_empty_and_in_use() {
    let t = MemTransport::new(4);
    let err = t.listen("").await.err().unwrap();
    assert!(matches!(&err, WireError::BadEndpoint { endpoint } if endpoint == "mem:"));
    coded(&err, "h7/wire_endpoint");
    let err = dial_err(t.dial("").await);
    assert!(matches!(&err, WireError::BadEndpoint { endpoint } if endpoint == "mem:"));

    let _held = t.listen("taken").await.unwrap();
    let err = t.listen("taken").await.err().unwrap();
    assert!(
        matches!(&err, WireError::BadEndpoint { endpoint } if endpoint == "mem:taken (in use)")
    );
    coded(&err, "h7/wire_endpoint");
}

#[tokio::test]
async fn in_process_sends_after_close_or_peer_drop_are_closed() {
    let (mut a, b) = Conn::pair(1);
    a.tx.close().await.unwrap();
    let err = a.tx.send(env(b"late")).await.unwrap_err();
    assert!(matches!(err, WireError::Closed));
    coded(&err, "h7/wire_closed");

    let (mut c, d) = Conn::pair(1);
    drop(d);
    let err = c.tx.send(env(b"nobody")).await.unwrap_err();
    assert!(matches!(err, WireError::Closed));
    drop(b);
}

// ---- local pipe ----

#[cfg(unix)]
#[tokio::test]
async fn pipe_empty_endpoint_is_an_io_error() {
    use h7_wire::transport::pipe::PipeTransport;
    let t = PipeTransport::new(1 << 20);
    let err = dial_err(t.dial("").await);
    assert!(matches!(&err, WireError::Io(e) if e.kind() == io::ErrorKind::InvalidInput));
    coded(&err, "h7/wire_io");
    let err = t.listen("").await.err().unwrap();
    assert!(matches!(&err, WireError::Io(e) if e.kind() == io::ErrorKind::InvalidInput));
}

// ---- WebSocket ----

async fn ws_listener(t: &WsTransport) -> (Box<dyn h7_wire::Listener>, String) {
    let listener = t.listen("127.0.0.1:0").await.unwrap();
    let addr = split_endpoint(&listener.local_endpoint())
        .unwrap()
        .1
        .to_owned();
    (listener, addr)
}

#[tokio::test]
async fn ws_text_frame_variant() {
    use futures_util::SinkExt;
    use tokio_tungstenite::tungstenite::Message;
    let t = WsTransport::new(1 << 20);
    let (mut listener, addr) = ws_listener(&t).await;
    let raw = async {
        let (mut ws, _) = tokio_tungstenite::connect_async(format!("ws://{addr}/h7"))
            .await
            .unwrap();
        // Pings and pongs are skipped; the text after them is refused.
        ws.send(Message::Ping(vec![1u8].into())).await.unwrap();
        ws.send(Message::Pong(vec![2u8].into())).await.unwrap();
        ws.send(Message::text("{}")).await.unwrap();
        ws
    };
    let (_ws, accepted) = tokio::join!(raw, listener.accept());
    let mut a = accepted.unwrap();
    let err = a.rx.recv().await.unwrap_err();
    assert!(matches!(err, WireError::TextFrame));
    coded(&err, "h7/wire_text_frame");
}

#[tokio::test]
async fn ws_public_listen_and_dial_are_refused_before_any_io() {
    let t = WsTransport::new(1 << 20);
    for at in ["0.0.0.0:0", "192.0.2.1:7457", "[2001:db8::1]:7457"] {
        let err = t.listen(at).await.err().unwrap();
        let WireError::PublicListen { endpoint } = &err else {
            panic!("wanted PublicListen, got {err:?}");
        };
        assert_eq!(endpoint, &format!("ws:{at}"));
        coded(&err, "h7/wire_public_listen");
        let err = dial_err(t.dial(at).await);
        assert!(matches!(err, WireError::PublicListen { .. }));
    }
    let err = t.listen("localhost:0").await.err().unwrap();
    assert!(matches!(&err, WireError::BadEndpoint { endpoint } if endpoint == "ws:localhost:0"));
    coded(&err, "h7/wire_endpoint");
}

#[tokio::test]
async fn ws_dial_to_a_closed_port_is_a_ws_error() {
    let port = {
        let probe = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        probe.local_addr().unwrap().port()
    };
    let t = WsTransport::new(1 << 20);
    let err = dial_err(t.dial(&format!("127.0.0.1:{port}")).await);
    assert!(matches!(err, WireError::Ws(_)), "{err:?}");
    coded(&err, "h7/wire_ws");
    assert!(std::error::Error::source(&err).is_some());
}

#[tokio::test]
async fn ws_accept_of_a_client_that_is_not_websocket_is_a_ws_error() {
    use tokio::io::AsyncWriteExt;
    let t = WsTransport::new(1 << 20);
    let (mut listener, addr) = ws_listener(&t).await;
    let client = async {
        let mut tcp = tokio::net::TcpStream::connect(&addr).await.unwrap();
        tcp.write_all(b"GET /h7 HTTP/1.1\r\nHost: x\r\n\r\n")
            .await
            .unwrap();
        tcp
    };
    let (_tcp, accepted) = tokio::join!(client, listener.accept());
    let err = match accepted {
        Ok(_) => panic!("a plain HTTP request must not upgrade"),
        Err(e) => e,
    };
    assert!(matches!(err, WireError::Ws(_)), "{err:?}");
    coded(&err, "h7/wire_ws");
}

#[tokio::test]
async fn ws_a_broken_frame_after_the_upgrade_is_a_ws_error() {
    use tokio::io::AsyncWriteExt;
    use tokio_tungstenite::MaybeTlsStream;
    let t = WsTransport::new(1 << 20);
    let (mut listener, addr) = ws_listener(&t).await;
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
    let err = tokio::time::timeout(Duration::from_secs(10), a.rx.recv())
        .await
        .expect("the bad frame arrives")
        .unwrap_err();
    assert!(matches!(err, WireError::Ws(_)), "{err:?}");
    coded(&err, "h7/wire_ws");
}

#[tokio::test(start_paused = true)]
async fn ws_upgrade_timeout_names_its_phase() {
    let t = WsTransport::new(1 << 20);
    let (mut listener, addr) = ws_listener(&t).await;
    let (tcp, accepted) = tokio::join!(tokio::net::TcpStream::connect(addr), listener.accept());
    let _tcp = tcp.unwrap();
    let err = match accepted {
        Ok(_) => panic!("a silent client must time out"),
        Err(e) => e,
    };
    assert!(matches!(
        err,
        WireError::Timeout { after, during: "websocket upgrade" } if after == UPGRADE_TIMEOUT
    ));
    coded(&err, "h7/wire_timeout");
}

#[tokio::test]
async fn ws_frame_too_large_on_send_carries_both_sizes() {
    let t = WsTransport::new(1024);
    let (mut listener, addr) = ws_listener(&t).await;
    let (dialed, accepted) = tokio::join!(t.dial(&addr), listener.accept());
    let (mut d, _a) = (dialed.unwrap(), accepted.unwrap());
    let err = d.tx.send(env(&[7u8; 4096])).await.unwrap_err();
    assert!(matches!(err, WireError::FrameTooLarge { len, max: 1024 } if len > 4096));
    coded(&err, "h7/wire_frame_too_large");
}

// ---- QUIC ----

fn quic() -> h7_wire::transport::quic::QuicTransport {
    let key = h7_identity::Keypair::generate(h7_identity::KeyKind::Node).unwrap();
    h7_wire::transport::quic::QuicTransport::new(&key, 1 << 20).unwrap()
}

#[tokio::test]
async fn quic_dial_of_a_bad_address_is_a_bad_endpoint() {
    let t = quic();
    assert_eq!(t.scheme(), "quic");
    let err = dial_err(t.dial("not-an-address").await);
    assert!(
        matches!(&err, WireError::BadEndpoint { endpoint } if endpoint == "quic:not-an-address")
    );
    coded(&err, "h7/wire_endpoint");
}

#[tokio::test]
async fn quic_dial_to_port_zero_is_a_connect_error() {
    // quinn refuses port 0 before sending anything.
    let err = dial_err(quic().dial("127.0.0.1:0").await);
    assert!(matches!(err, WireError::QuicConnect(_)), "{err:?}");
    coded(&err, "h7/wire_quic");
    assert!(std::error::Error::source(&err).is_some());
}

#[tokio::test]
async fn quic_dial_to_a_server_that_refuses_is_a_connection_error() {
    let key = h7_identity::Keypair::generate(h7_identity::KeyKind::Node).unwrap();
    let server = h7_wire::tls::server_config(&key).unwrap();
    let ep = quinn::Endpoint::server(server, "127.0.0.1:0".parse().unwrap()).unwrap();
    let addr = ep.local_addr().unwrap();
    let refuser = tokio::spawn(async move {
        let incoming = ep.accept().await.expect("one connection attempt");
        incoming.refuse();
        ep
    });
    let t = quic();
    let err = tokio::time::timeout(Duration::from_secs(20), t.dial(&addr.to_string()))
        .await
        .expect("a refusal arrives well before the idle timeout");
    let err = dial_err(err);
    assert!(matches!(err, WireError::QuicConnection(_)), "{err:?}");
    coded(&err, "h7/wire_quic");
    drop(refuser.await.unwrap());
}

// Raised only by stub modules (handshake.rs, link.rs, node.rs), so not
// triggered here and not built by hand: Version, MissingFeature, Refused,
// BadProof, PeerKeyMismatch, Unexpected (h7/wire_handshake), Busy,
// NotAdmitted, Entropy, Spoofed, CreditExceeded, DuplicateLink, PeerDown.
// The receiver-side signal behind CreditExceeded, `inbox::Outcome::Overrun`,
// is covered in tests/inbox.rs. tls.rs raises BadKey, Tls and QuicCrypto
// only when encoding a valid in-memory key or building a fixed rustls
// config fails, which no input can cause.
