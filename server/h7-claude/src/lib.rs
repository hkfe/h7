//! Drives the `claude` CLI in stream-json mode and turns its output into
//! [`Event`]s. Nothing else in H7 knows the CLI's line format.

mod backend;
pub mod complete;
pub mod json;
mod parse;
mod process;
mod wire;

pub use backend::{ClaudeBackend, catalog};
pub use complete::Completion;
pub use h7_backend::{Approval, Event, Image, Question, QuestionOption};
pub use parse::{Parser, QUESTION_TOOL, content_text};
pub use process::{Claude, Launch, STALL, STDIN_QUEUE, help_has};
