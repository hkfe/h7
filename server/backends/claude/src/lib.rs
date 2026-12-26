//! H7's Claude Code backend (spec 11): its stream-json output as
//! normalized backend events, its history import and its backend.toml.
//! Pure: Plan 6B starts the CLI.

mod backend;
pub mod history;
pub mod limits;
pub mod wire;

pub use backend::{ClaudeBackend, MANIFEST};
pub use limits::RateLimits;
pub use wire::HookEvent;
