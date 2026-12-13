//! Shapes used inside replies.

use serde::{Deserialize, Serialize};

/// A chat in the chat list: one of Claude Code's sessions.
#[cfg_attr(test, derive(ts_rs::TS))]
#[cfg_attr(test, ts(optional_fields))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Chat {
    /// Claude's session id.
    pub id: String,
    /// The H7 name if it has one, else the first user message.
    pub title: String,
    /// The folder it ran in; empty if unknown.
    pub cwd: String,
    /// Unix time in milliseconds of the last change.
    pub updated_at: u64,
    pub pinned: bool,
    /// The name given in H7, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

/// A session the server holds.
#[cfg_attr(test, derive(ts_rs::TS))]
#[cfg_attr(test, ts(optional_fields))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionInfo {
    /// The server's id for the session (not Claude's).
    pub session_id: String,
    /// Claude's session id, once known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chat_id: Option<String>,
    pub cwd: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    pub mode: String,
    pub busy: bool,
    pub attached_clients: u32,
}

/// A `/` command.
#[cfg_attr(test, derive(ts_rs::TS))]
#[cfg_attr(test, ts(optional_fields))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Command {
    /// Without the slash.
    pub name: String,
    pub description: String,
    pub source: Source,
    /// More about where it comes from, e.g. the script file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    /// False when another command of the same name runs instead.
    pub runs: bool,
}

#[cfg_attr(test, derive(ts_rs::TS))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Source {
    H7,
    Claude,
    User,
    Project,
    Skill,
    Plugin,
    Script,
}
