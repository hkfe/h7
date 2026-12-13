//! Wire types and framing for the H7 client/server protocol.

pub mod codec;
pub mod command;
pub mod devtools;
pub mod event;
pub mod input;
pub mod methods;
pub mod net;
pub mod os;
pub mod paths;
pub mod plugin;
pub mod rpc;
#[doc(hidden)]
pub mod test_support;
pub mod transport;
pub mod tunnel;
pub mod ui;
pub mod version;

pub const PROTOCOL_VERSION: u32 = 1;
