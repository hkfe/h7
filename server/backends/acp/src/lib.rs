//! H7's backend for any Agent Client Protocol agent (ACP v1 as documented;
//! the fixtures are synthetic, see `tests/fixtures/acp-v1/README.md`).
//! Pure: Plan 6B starts the agent and answers its permission requests.
//! `backend.toml` declares it to the contract ([`AcpBackend`]).

mod backend;
mod catalog;
pub mod map;
mod parse;

pub use backend::{AcpBackend, MANIFEST};
pub use parse::AcpParser;
