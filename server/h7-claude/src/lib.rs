//! Drives the `claude` CLI in stream-json mode and turns its output into
//! [`Event`]s. Nothing else in H7 knows the CLI's line format.

use std::sync::OnceLock;

mod backend;
pub mod complete;
pub mod json;
pub mod launch;
mod parse;
mod process;
pub mod steer;
mod usage;
mod wire;
mod workflow;

pub use backend::{ClaudeBackend, ClaudeOnly, catalog, program_on};
pub use complete::Completion;
pub use h7_backend::QUESTION_TOOL;
pub use h7_backend::{Approval, Event, Image, Limits, Question, QuestionOption};
pub use parse::{Parser, content_text};
pub use process::{
    Claude, ClaudeLine, Direction, Launch, STALL, STDIN_QUEUE, help_answer, help_has, help_has_in,
    help_has_later,
};
pub use wire::{HookEvent, initialize};

static LOG: OnceLock<fn(&str)> = OnceLock::new();
static TAP: OnceLock<fn(&ClaudeLine<'_>)> = OnceLock::new();

/// Shows every line to and from each `claude` process to `tap` (the
/// server's debug tap). Set once; `tap` must be cheap when nobody looks.
pub fn set_line_tap(tap: fn(&ClaudeLine<'_>)) {
    let _ = TAP.set(tap);
}

fn tap_line(direction: Direction, pid: u32, line: &str) {
    if let Some(tap) = TAP.get() {
        tap(&ClaudeLine {
            direction,
            pid,
            line,
        });
    }
}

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
