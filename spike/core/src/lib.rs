//! Shared types for the 0.6.0 spike: addresses, the ProtoWire envelope and
//! log entry (generated from proto/protowire.proto), and the runtime and
//! log store traits every spike crate builds against.

mod address;
mod traits;

/// Generated ProtoWire messages: `Envelope`, `Kind`, `LogEntry`.
#[allow(clippy::all, missing_docs)]
pub mod pb {
    include!(concat!(env!("OUT_DIR"), "/h7.protowire.rs"));
}

pub use address::*;
pub use traits::*;

/// A blake3 hash.
pub type Hash = [u8; 32];

/// A boxed, sendable future, so the traits stay object safe.
pub type BoxFut<'a, T> = std::pin::Pin<Box<dyn std::future::Future<Output = T> + Send + 'a>>;
