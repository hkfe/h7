//! Wire types and framing for the H7 client/server protocol.

pub mod rpc;

pub const PROTOCOL_VERSION: u32 = 1;
pub mod codec;
pub mod event;
pub mod methods;
