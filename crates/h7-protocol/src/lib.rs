//! Wire types and framing for the H7 client/server protocol.

pub mod codec;
pub mod command;
pub mod event;
pub mod methods;
pub mod paths;
pub mod plugin;
pub mod rpc;
#[doc(hidden)]
pub mod test_support;
pub mod transport;
pub mod ui;

pub const PROTOCOL_VERSION: u32 = 1;
