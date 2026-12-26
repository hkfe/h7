//! H7's Codex backend (`codex app-server` over stdio, wire format of
//! codex-cli 0.178.0): its JSON-RPC lines as normalized events. Pure:
//! Plan 6B starts the process and answers its requests.

mod backend;
mod catalog;
mod limits;
mod map;
mod parse;

pub use backend::{CodexBackend, MANIFEST};
pub use limits::read as limits_from_read;
pub use map::{Mapper, Prompt};
pub use parse::CodexParser;
