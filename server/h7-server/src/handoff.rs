//! The text that hands a thread's conversation to the agent it was swapped
//! to: built from the thread's transcript, and put by the session before
//! the user's next message. The user never sees it, only a notice of what
//! it leaves out.
//!
//! Everything here is a pure function of the transcript: nothing is read,
//! locked or kept. The rules are in
//! `docs/superpowers/specs/2026-12-21-h7-backend-hotswap-design.md`.

use std::path::Path;
use std::sync::Arc;

use h7_core::swap::HandoffTexts;
use h7_protocol::Event;

/// The most characters (Unicode scalar values) one handoff text has, its
/// frame and separator included. The user's new message is not counted.
pub const MAX_CHARS: usize = 60_000;

/// The line every handoff text starts with, so H7 can tell it from what
/// the user wrote in an agent's own chat file.
pub const OPEN: &str = "<h7-handoff>";
/// The line that ends it, before the user's own message. Never in the
/// conversation inside: it is written differently there.
pub const CLOSE: &str = "</h7-handoff>";

/// What a handoff text leaves out, for the notice.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct LeftOut {
    /// Older turns dropped whole.
    pub turns: usize,
    /// Turns that are there without their tool lines.
    pub without_tools: usize,
    /// Messages of which only the start and the end are there.
    pub cut: usize,
}

/// A handoff text and what it leaves out. `text` is none when there was no
/// conversation to hand over.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Handoff {
    pub text: Option<String>,
    pub left_out: LeftOut,
}

/// What the agent the text is for knows already.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reader {
    /// Nothing: it starts a new chat.
    New,
    /// The first `seen` conversation events: it resumes its earlier chat.
    Returning { seen: u64 },
}

/// The conversation events in `log`: each user message, text, tool call
/// and tool result. Streamed text that has not settled into a `text` yet
/// is not counted.
pub fn conversation(log: &[Arc<Event>]) -> u64 {
    log.iter().filter(|event| is_conversation(event)).count() as u64
}

/// An event that is part of the conversation an agent sees.
fn is_conversation(event: &Event) -> bool {
    matches!(
        event,
        Event::User { .. } | Event::Text { .. } | Event::ToolCall { .. } | Event::ToolResult { .. }
    )
}

/// The handoff of `log` to `reader`, at most [`MAX_CHARS`]; `cwd` is the
/// folder paths are shown relative to.
// STUB: the handoff builder fills it.
pub fn build(log: &[Arc<Event>], reader: Reader, cwd: &Path) -> Handoff {
    let _ = (log, reader, cwd);
    Handoff::default()
}

/// Both texts a pending swap needs, and what the one that is used first
/// leaves out. `seen`: what the target saw in its earlier chat, if it has
/// one to resume.
pub fn texts(log: &[Arc<Event>], seen: Option<u64>, cwd: &Path) -> (HandoffTexts, LeftOut) {
    let whole = build(log, Reader::New, cwd);
    let Some(seen) = seen else {
        let texts = HandoffTexts {
            missed: None,
            whole: whole.text,
        };
        return (texts, whole.left_out);
    };
    let missed = build(log, Reader::Returning { seen }, cwd);
    let texts = HandoffTexts {
        missed: missed.text,
        whole: whole.text,
    };
    (texts, missed.left_out)
}

/// What the user is told in the thread after a swap to the agent named
/// `to`: that it is on it now, whether it goes on in its earlier chat
/// (`returning`), whether it gets the conversation with the next message
/// (`handed`), and what was left out. One notice, plain text.
// STUB: the handoff builder fills it.
pub fn notice(to: &str, returning: bool, handed: bool, left_out: LeftOut) -> String {
    let _ = (returning, handed, left_out);
    format!("This thread is on {to} now.")
}
