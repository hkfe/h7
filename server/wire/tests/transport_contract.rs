//! The transport contract (h7_wire::testing::contract), run against every
//! transport and the fake: in-process pair, frames over an in-memory duplex,
//! mem (the fake), local pipe (Windows named pipe, Unix socket) and
//! WebSocket on loopback. QUIC keeps its own tests (tests/quic.rs): its
//! acceptor sees a connection only after the first frame, and its close
//! lingers for the peer, so it does not fit this rig shape.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::atomic::{AtomicU32, Ordering};

use futures_util::StreamExt;
use h7_wire::frame::FrameCodec;
use h7_wire::testing::contract::{Caps, TransportRig};
use h7_wire::transport::byte_conn;
use h7_wire::transport::mem::MemTransport;
use h7_wire::transport::pipe::PipeTransport;
use h7_wire::transport::ws::WsTransport;
use h7_wire::{BoxFut, Conn, ConnInfo, Transport};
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
            has_frame_limit: false,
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
            has_frame_limit: true,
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
            has_frame_limit: false,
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
            has_frame_limit: true,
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
            has_frame_limit: true,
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

h7_wire::transport_contract!(pair, PairRig);
h7_wire::transport_contract!(duplex, DuplexRig);
h7_wire::transport_contract!(mem, MemRig);
h7_wire::transport_contract!(pipe, PipeRig);
h7_wire::transport_contract!(ws, WsRig);
