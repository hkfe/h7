//! H7's Codex backend (`codex app-server` over stdio, wire format of
//! codex-cli 0.178.0): its JSON-RPC lines as normalized events.
//! [`CodexDriver`] runs it as a backend runtime session (Plan 6B).

mod backend;
mod catalog;
pub mod driver;
mod limits;
mod map;
mod parse;

pub use backend::{CodexBackend, MANIFEST};
pub use driver::{CodexDriver, mcp_config, policy};
pub use limits::read as limits_from_read;
pub use map::{Mapper, Prompt};
pub use parse::CodexParser;
