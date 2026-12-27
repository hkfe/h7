//! The transport contract (h7_wire::testing::contract), run against every
//! transport and the fake: in-process pair, frames over an in-memory duplex,
//! mem (the fake), local pipe (Windows named pipe, Unix socket), WebSocket
//! on loopback and QUIC on loopback.
//!
//! Each rig lists the groups it has; what it leaves out it is exempt from:
//! - pair: no transport (no `dial`, no `scheme`) and no frame limit.
//! - duplex: no transport (no `dial`, no `scheme`).
//! - mem (the fake): no frame limit; envelopes move as values.
//! - QUIC: no `dial`. UDP has no refusal, so a dial to nothing waits out
//!   the 30 s idle timeout; tests/quic.rs covers its coded dial errors.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use futures_util::StreamExt;
use h7_identity::{KeyKind, Keypair};
use h7_wire::frame::FrameCodec;
use h7_wire::testing::contract::{Caps, TransportRig, envelope};
use h7_wire::transport::byte_conn;
use h7_wire::transport::mem::MemTransport;
use h7_wire::transport::pipe::PipeTransport;
use h7_wire::transport::quic::QuicTransport;
use h7_wire::transport::ws::WsTransport;
use h7_wire::{BoxFut, Conn, ConnInfo, Listener, Transport};
use tokio_util::codec::Framed;

/// A name no other test in this process uses.
fn unique(tag: &str) -> String {
    static N: AtomicU32 = AtomicU32::new(0);
    format!(
        "h7-wire-contract-{tag}-{}-{}",
        std::process::id(),
        N.fetch_add(1, Ordering::Relaxed)
    )
}

/// `Conn::pair`: envelopes moved as values, no transport.
struct PairRig;

impl TransportRig for PairRig {
    fn new(_max_frame: usize) -> Self {
        PairRig
    }

    fn caps() -> Caps {
        Caps {
            scheme: None,
            dial_nothing_code: None,
            full_close: false,
        }
    }

    fn connect<'a>(&'a self, _dialer: &'a Self) -> BoxFut<'a, (Conn, Conn)> {
        Box::pin(async { Conn::pair(16) })
    }
}

/// `byte_conn` over `tokio::io::duplex` with the frame codec: the byte
/// path of every framed transport, with no OS socket.
struct DuplexRig {
    max_frame: usize,
}

fn framed_end(io: tokio::io::DuplexStream, max_frame: usize, remote: &str) -> Conn {
    let (sink, stream) = Framed::new(io, FrameCodec::new(max_frame)).split();
    let info = ConnInfo {
        transport: "duplex",
        remote: remote.to_owned(),
        tls_peer_key: None,
        channel_binding: None,
    };
    byte_conn(sink, stream, info)
}

impl TransportRig for DuplexRig {
    fn new(max_frame: usize) -> Self {
        DuplexRig { max_frame }
    }

    fn caps() -> Caps {
        Caps {
            scheme: None,
            dial_nothing_code: None,
            full_close: false,
        }
    }

    fn connect<'a>(&'a self, dialer: &'a Self) -> BoxFut<'a, (Conn, Conn)> {
        Box::pin(async move {
            // Smaller than the large frames the suite sends.
            let (d, a) = tokio::io::duplex(16 * 1024);
            (
                framed_end(d, dialer.max_frame, "duplex:a"),
                framed_end(a, self.max_frame, "duplex:d"),
            )
        })
    }
}

/// The fake transport (`h7_wire::testing::fake_transport`).
struct MemRig(MemTransport);

impl TransportRig for MemRig {
    fn new(_max_frame: usize) -> Self {
        MemRig(h7_wire::testing::fake_transport())
    }

    fn caps() -> Caps {
        Caps {
            scheme: Some("mem"),
            dial_nothing_code: Some("h7/wire_no_route"),
            full_close: false,
        }
    }

    fn transport(&self) -> Option<&dyn Transport> {
        Some(&self.0)
    }

    fn fresh_endpoint(&self) -> String {
        unique("mem")
    }
}

/// A Windows named pipe, or a Unix socket in this user's private run dir.
struct PipeRig(PipeTransport);

impl TransportRig for PipeRig {
    fn new(max_frame: usize) -> Self {
        PipeRig(PipeTransport::new(max_frame))
    }

    fn caps() -> Caps {
        Caps {
            scheme: Some("pipe"),
            dial_nothing_code: Some("h7/wire_io"),
            full_close: false,
        }
    }

    fn transport(&self) -> Option<&dyn Transport> {
        Some(&self.0)
    }

    fn fresh_endpoint(&self) -> String {
        unique("pipe")
    }
}

/// WebSocket on 127.0.0.1, port 0.
struct WsRig(WsTransport);

impl TransportRig for WsRig {
    fn new(max_frame: usize) -> Self {
        WsRig(WsTransport::new(max_frame))
    }

    fn caps() -> Caps {
        Caps {
            scheme: Some("ws"),
            dial_nothing_code: Some("h7/wire_ws"),
            full_close: true,
        }
    }

    fn transport(&self) -> Option<&dyn Transport> {
        Some(&self.0)
    }

    fn fresh_endpoint(&self) -> String {
        "127.0.0.1:0".to_owned()
    }

    /// A loopback port that was just free: bound, then released.
    fn nothing_target(&self) -> String {
        let probe = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        probe.local_addr().unwrap().to_string()
    }
}

/// QUIC on 127.0.0.1, port 0, each rig with its own node key. Close does
/// not linger: the suite holds both conns to the end, so nothing unsent is
/// dropped (tests/quic.rs covers the linger itself).
struct QuicRig(QuicTransport);

impl TransportRig for QuicRig {
    fn new(max_frame: usize) -> Self {
        let key = Keypair::generate(KeyKind::Node).unwrap();
        let t = QuicTransport::new(&key, max_frame).unwrap();
        QuicRig(t.with_close_linger(Duration::ZERO))
    }

    fn caps() -> Caps {
        Caps {
            scheme: Some("quic"),
            dial_nothing_code: None,
            full_close: false,
        }
    }

    fn transport(&self) -> Option<&dyn Transport> {
        Some(&self.0)
    }

    fn fresh_endpoint(&self) -> String {
        "127.0.0.1:0".to_owned()
    }

    /// The acceptor sees a conn only once the dialer writes (in real use
    /// the dialer speaks first): send a first frame and take it off the
    /// accepted end.
    fn pair_up<'a>(
        &'a self,
        dial: &'a dyn Transport,
        target: &'a str,
        listener: &'a mut dyn Listener,
    ) -> BoxFut<'a, (Conn, Conn)> {
        Box::pin(async move {
            let hello = envelope(b"hello".to_vec());
            let dialed = async {
                let mut d = dial.dial(target).await.unwrap();
                d.tx.send(hello.clone()).await.unwrap();
                d
            };
            let (d, accepted) = tokio::join!(dialed, listener.accept());
            let mut a = accepted.unwrap();
            assert_eq!(a.rx.recv().await.unwrap(), Some(hello));
            (d, a)
        })
    }
}

h7_wire::transport_contract!(pair, PairRig);
h7_wire::transport_contract!(duplex, DuplexRig; frame_limit);
h7_wire::transport_contract!(mem, MemRig; dial, scheme);
h7_wire::transport_contract!(pipe, PipeRig; dial, scheme, frame_limit);
h7_wire::transport_contract!(ws, WsRig; dial, scheme, frame_limit);
h7_wire::transport_contract!(quic, QuicRig; scheme, frame_limit);
