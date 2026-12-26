//! H7's Claude Code backend (spec 11): its stream-json output as
//! normalized backend events, its history import and its backend.toml.
//! Pure: Plan 6B starts the CLI.

pub mod history;
pub mod keyed;
pub mod limits;
mod parse;
pub mod wire;

pub use keyed::AgentKeys;
pub use limits::RateLimits;
pub use parse::{Parser, content_text};
pub use wire::HookEvent;

/// Claude Code's question tool: a question waits under it while the user
/// answers. An allow rule never answers it.
pub const QUESTION_TOOL: &str = "AskUserQuestion";

/// The efforts Claude Code takes (`--effort`).
pub const EFFORTS: [&str; 5] = ["low", "medium", "high", "xhigh", "max"];
