//! The seam between H7 and the agent CLIs it runs (Claude Code today; the
//! Codex CLI and ACP agents later). A driver crate (`h7-claude`, ...)
//! turns its CLI's output into [`Event`]s and takes [`Approval`]s; nothing
//! above the drivers knows a CLI's wire format.
//!
//! This crate depends on no other H7 crate (check-deps R9).

mod event;
pub mod proc;
pub mod tree;
mod types;

pub use event::{Event, Question, QuestionOption};
pub use types::{Approval, Image};
