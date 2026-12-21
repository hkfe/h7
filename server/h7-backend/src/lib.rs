//! The seam between H7 and the agent CLIs it runs (Claude Code today; the
//! Codex CLI and ACP agents later). A driver crate (`h7-claude`, ...)
//! turns its CLI's output into [`Event`]s and takes [`Approval`]s; nothing
//! above the drivers knows a CLI's wire format.
//!
//! This crate depends on no other H7 crate (check-deps R9).

mod backend;
mod caps;
mod catalog;
mod event;
#[cfg(any(test, feature = "fake"))]
pub mod fake;
pub mod limit;
pub mod proc;
pub mod rpc;
pub mod tree;
mod types;

pub use backend::{Backend, Driver, Launch, Probe};
pub use caps::{AskKind, Caps, Effort, Gate, Subagents, Thinking};
pub use catalog::{Catalog, H7Mode, ModeInfo, ModelInfo};
pub use event::{Event, Question, QuestionOption};
pub use limit::{LimitState, UsageCheck, UsageLimit};
pub use types::{Approval, Image};
