//! H7's backend for any Agent Client Protocol agent (ACP v1 as documented;
//! the fixtures are synthetic, see `tests/fixtures/acp-v1/README.md`).
//! [`AcpDriver`] runs it as a backend runtime session (Plan 6B).
//! `backend.toml` declares it to the contract ([`AcpBackend`]).

mod backend;
mod catalog;
pub mod driver;
pub mod map;
mod parse;

pub use backend::{AcpBackend, GEMINI, MANIFEST, OPENCODE, gemini_flag};
pub use driver::{AcpDriver, mcp_server, takes_http_mcp};
pub use parse::AcpParser;
