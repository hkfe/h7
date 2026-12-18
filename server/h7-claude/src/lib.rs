//! Drives the `claude` CLI in stream-json mode and turns its output into
//! [`Event`]s. Nothing else in H7 knows the CLI's line format.

use std::sync::OnceLock;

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
pub use wire::{HookEvent, initialize};

static LOG: OnceLock<fn(&str)> = OnceLock::new();

/// Sends process diagnostics to the server's log instead of stderr.
pub fn set_log(write: fn(&str)) {
    let _ = LOG.set(write);
}

fn log(text: &str) {
    if let Some(write) = LOG.get() {
        write(text);
    } else {
        eprintln!("{text}");
    }
}
