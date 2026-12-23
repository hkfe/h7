//! Experimental H7 driver for `codex app-server` over stdio.
//!
//! Nothing in H7 starts this backend yet. The wire format follows the
//! app-server schemas from codex-cli 0.178.0. [`Mapper`] translates the
//! agent's messages without I/O. [`CodexDriver`] handles the conversation
//! over an [`h7_backend::rpc::Peer`].

mod backend;
mod driver;
mod launch;
mod map;

pub use backend::CodexBackend;
pub use driver::CodexDriver;
pub use launch::MCP_GATED;
pub use map::Mapper;
