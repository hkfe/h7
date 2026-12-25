//! H7's Claude Code backend (spec 11): its stream-json output as
//! normalized backend events, its history import and its backend.toml.
//! Pure: Plan 6B starts the CLI.

pub mod history;
pub mod wire;

pub use wire::HookEvent;
