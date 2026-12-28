//! Experimental H7 driver for `codex app-server` over stdio.
//!
//! Opt in with default_backend = "codex" and [backends.codex] enabled = true.
//! The wire format follows the
//! app-server schemas from codex-cli 0.178.0. [`Mapper`] translates the
//! agent's messages without I/O. [`CodexDriver`] handles the conversation
//! over an [`h7_backend::rpc::Peer`].

mod backend;
mod driver;
mod launch;
mod limits;
mod map;
mod models;
mod usage;

pub use backend::CodexBackend;
pub use driver::CodexDriver;
pub use launch::MCP_GATED;
pub use map::Mapper;
