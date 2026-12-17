//! Drives the `claude` CLI in stream-json mode and turns its output into
//! [`Event`]s. Nothing else in H7 knows the CLI's line format.

mod event;
mod parse;
mod process;
mod wire;

pub use event::{Event, Question, QuestionOption};
pub use parse::{Parser, QUESTION_TOOL, content_text};
pub use process::{Claude, Launch};
pub use wire::{Approval, Image};
