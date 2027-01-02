//! The thread's own commands: `/rename <name>`, `/pin`, `/unpin` and
//! `/fork [name]`. They were the `chats` and `fork` plugins; H7 builds
//! them in so they work with no plugin (#2098). Each calls the thread
//! service at the thread the calling window shows, with the caller's
//! grant, so the Warden checks `thread:edit` (rename, pin) or
//! `thread:fork` for the person who typed it. The thread's own refusals
//! (`h7/thread_cannot_fork`, an empty title) come back as they are.

use h7_services_api::errors::CommandsError;
use h7_services_api::pb::commands::{Action, RunReply};
use h7_services_api::pb::intents::{View, ViewKind};
use h7_services_api::pb::thread::{ForkReply, ForkRequest, PinRequest, RenameRequest};
use prost::Message;

use crate::builtin;
use crate::service::Caller;

pub const RENAME_USAGE: &str = "/rename <name>";
pub const PIN_USAGE: &str = "/pin";
pub const UNPIN_USAGE: &str = "/unpin";
pub const FORK_USAGE: &str = "/fork [name]";

/// A thread command, parsed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ThreadLine {
    /// `/rename <name>`: the name, one line, trimmed, never empty.
    Rename(String),
    /// `/pin` (true) or `/unpin` (false).
    Pin(bool),
    /// `/fork [name]`: the new thread's name, if one was typed.
    Fork(Option<String>),
}

impl ThreadLine {
    pub fn usage(&self) -> &'static str {
        match self {
            ThreadLine::Rename(_) => RENAME_USAGE,
            ThreadLine::Pin(true) => PIN_USAGE,
            ThreadLine::Pin(false) => UNPIN_USAGE,
            ThreadLine::Fork(_) => FORK_USAGE,
        }
    }
}

/// The first line of `typed`, trimmed: a name is one line.
pub fn clean(typed: &str) -> String {
    typed.lines().next().unwrap_or("").trim().to_string()
}

/// The words after `name` (lowercase), as typed, as a thread command;
/// `None` when `name` is not one.
// h7-lint: allow(plain-error) the error is the usage line; parse() wraps it in ParseError::Usage -> h7/command_usage
pub fn parse_words(name: &str, typed: &str) -> Option<Result<ThreadLine, &'static str>> {
    let words = clean(typed);
    Some(match name {
        "rename" if words.is_empty() => Err(RENAME_USAGE),
        "rename" => Ok(ThreadLine::Rename(words)),
        "pin" if words.is_empty() => Ok(ThreadLine::Pin(true)),
        "pin" => Err(PIN_USAGE),
        "unpin" if words.is_empty() => Ok(ThreadLine::Pin(false)),
        "unpin" => Err(UNPIN_USAGE),
        "fork" => Ok(ThreadLine::Fork((!words.is_empty()).then_some(words))),
        _ => return None,
    })
}

/// Runs a thread command on `thread`, the one the window shows.
pub async fn run<C: Caller + ?Sized>(
    line: ThreadLine,
    thread: Option<&str>,
    caller: &C,
) -> Result<RunReply, CommandsError> {
    let Some(thread) = thread.filter(|t| !t.is_empty()) else {
        return Err(CommandsError::CommandUsage {
            usage: format!("{}, in an open chat", line.usage()),
        });
    };
    match line {
        ThreadLine::Rename(title) => {
            let req = RenameRequest {
                title: title.clone(),
            };
            caller
                .call_thread(thread, "rename", req.encode_to_vec())
                .await
                .map_err(CommandsError::Other)?;
            Ok(builtin::show(format!("Renamed to {title}")))
        }
        ThreadLine::Pin(pinned) => {
            let req = PinRequest { pinned };
            caller
                .call_thread(thread, "pin", req.encode_to_vec())
                .await
                .map_err(CommandsError::Other)?;
            Ok(builtin::show(
                if pinned { "Pinned" } else { "Unpinned" }.to_string(),
            ))
        }
        ThreadLine::Fork(title) => {
            let req = ForkRequest {
                at_seq: None,
                title,
            };
            let bytes = caller
                .call_thread(thread, "fork", req.encode_to_vec())
                .await
                .map_err(CommandsError::Other)?;
            let made = ForkReply::decode(bytes.as_slice())
                .ok()
                .filter(|r| !r.thread.is_empty())
                .ok_or_else(|| CommandsError::CommandFailed {
                    what: "thread.fork".to_string(),
                })?;
            // The new thread opens in the window that forked; this one
            // stays in the thread list as it was.
            let view = View {
                thread: Some(made.thread),
                ..builtin::view(ViewKind::Thread)
            };
            let text = "Forked into a new thread".to_string();
            Ok(builtin::handled(
                text.clone(),
                Action::Show,
                vec![builtin::open(view), builtin::reply_intent(text)],
            ))
        }
    }
}
