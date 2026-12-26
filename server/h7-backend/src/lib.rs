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
mod factory;
#[cfg(any(test, feature = "fake"))]
pub mod fake;
pub mod live;
pub mod proc;
pub mod rpc;
mod tool_view;
pub mod tree;
mod types;

pub use backend::{Backend, Driver, Launch, McpServer, Probe, Written, message_id, without_suffix};
pub use caps::{AskKind, Caps, Effort, Gate, QUESTION_TOOL, Subagents, Thinking};
pub use catalog::{Catalog, H7Mode, ModeInfo, ModelInfo};
pub use event::{Event, Level, Limits, Question, QuestionOption};
pub use factory::BackendFactory;
pub use tool_view::{ToolKind, ToolView};
pub use types::{Approval, Completion, Image};
