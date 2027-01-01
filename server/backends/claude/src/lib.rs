//! H7's Claude Code backend (spec 11): its stream-json output as
//! normalized backend events, its history import and its backend.toml,
//! and the session file trial (`seedfile`, routes spec 7.8).
//! Pure: Plan 6B starts the CLI.

mod backend;
mod catalog;
pub mod cost;
mod driver;
pub mod helper;
pub mod history;
pub mod keyed;
pub mod limits;
mod parse;
pub mod seedfile;
pub mod wire;

pub use backend::{ClaudeBackend, MANIFEST};
pub use cost::TurnCosts;
pub use driver::{ClaudeDriver, ClaudeTaint, mcp_config};
pub use keyed::AgentKeys;
pub use limits::RateLimits;
pub use parse::{Parser, content_text};
pub use wire::HookEvent;

/// Claude Code's question tool: a question waits under it while the user
/// answers. An allow rule never answers it.
pub const QUESTION_TOOL: &str = "AskUserQuestion";
