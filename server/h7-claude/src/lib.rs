//! Drives the `claude` CLI in stream-json mode and turns its output into
//! [`Event`]s. Nothing else in H7 knows the CLI's line format.

pub mod complete;
mod event;
pub mod json;
mod parse;
mod process;
mod tree;
mod wire;

pub use complete::Completion;
pub use event::{Event, Question, QuestionOption};
pub use parse::{Parser, QUESTION_TOOL, content_text};
pub use process::{Claude, Launch, STALL, STDIN_QUEUE, help_has};
pub use wire::{Approval, Image};
