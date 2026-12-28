//! H7 ProtoWire (spec section 5): the codec for `h7-kernel` envelopes,
//! the transports (in-process, local pipe, QUIC, WebSocket bridge), the
//! handshake, and at-least-once delivery with dedupe, credit-based flow
//! control, busy and per-lane ordering.

pub mod codec;
pub mod config;
pub mod dedupe;
pub mod error;
pub mod frame;
pub mod handshake;
pub mod inbox;
pub mod json;
pub mod link;
pub mod node;
pub mod outbox;
#[cfg(feature = "testing")]
#[doc(hidden)]
pub mod testing;
pub mod tls;
pub mod transport;

/// Generated link-layer messages (`h7.wire.v1`).
#[allow(clippy::all, clippy::pedantic, missing_docs)]
pub mod pb {
    include!(concat!(env!("OUT_DIR"), "/h7.wire.v1.rs"));
}

pub use config::WireConfig;
pub use error::{Side, WireError};
pub use handshake::{Peer, PeerKind};
pub use node::{AdmitFn, LinkDownFn, LinkUpFn, NodeConfig, PeerTap, WireNode};
pub use transport::{Conn, ConnInfo, EnvelopeRx, EnvelopeTx, Listener, Transport};

/// A boxed, sendable future, so the transport traits stay object safe.
pub type BoxFut<'a, T> = std::pin::Pin<Box<dyn std::future::Future<Output = T> + Send + 'a>>;
