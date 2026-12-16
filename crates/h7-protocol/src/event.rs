//! What happens in a session, as clients see it.

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// One event of a session; sent in `event` messages and in transcripts.
#[cfg_attr(test, derive(ts_rs::TS))]
#[cfg_attr(test, ts(optional_fields))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Event {
    /// The CLI started (or switched to) a session.
    Started {
        session_id: String,
        model: String,
        cwd: String,
        tools: Vec<String>,
        mcp_servers: Vec<String>,
        slash_commands: Vec<String>,
    },
    /// A message the user sent.
    User {
        text: String,
    },
    TextDelta {
        text: String,
    },
    ThinkingDelta {
        text: String,
    },
    /// A finished block of assistant text.
    Text {
        text: String,
    },
    ToolCall {
        id: String,
        name: String,
        #[cfg_attr(test, ts(type = "unknown"))]
        input: Value,
    },
    ToolResult {
        id: String,
        output: String,
        is_error: bool,
    },
    ApprovalNeeded {
        request_id: String,
        tool: String,
        #[cfg_attr(test, ts(type = "unknown"))]
        input: Value,
        /// What "Yes, and don't ask again this session" would allow, e.g.
        /// `cargo test`, `psql` or `Edit`; absent when it is not offered.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        always: Option<String>,
    },
    /// Claude's AskUserQuestion; answered with `session.answer`.
    Question {
        request_id: String,
        questions: Vec<Question>,
    },
    /// Claude withdrew an approval or a question (e.g. after an interrupt).
    ApprovalCancelled {
        request_id: String,
    },
    TurnEnded {
        /// The CLI's `usage` object of the turn, as it reported it.
        #[cfg_attr(test, ts(type = "unknown"))]
        usage: Value,
        cost_usd: f64,
        duration_ms: u64,
        context_used: u64,
        context_window: u64,
    },
    /// Model, permission mode or busy changed.
    Status {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        model: Option<String>,
        mode: String,
        busy: bool,
    },
    /// The `claude` process exited; the next message restarts it.
    Ended {
        reason: String,
    },
    Notice {
        text: String,
        level: Level,
    },
}

/// One question of an AskUserQuestion call.
#[cfg_attr(test, derive(ts_rs::TS))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Question {
    pub question: String,
    pub header: String,
    pub multi_select: bool,
    pub options: Vec<QuestionOption>,
}

#[cfg_attr(test, derive(ts_rs::TS))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct QuestionOption {
    pub label: String,
    pub description: String,
}

#[cfg_attr(test, derive(ts_rs::TS))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Level {
    Info,
    Warn,
    Error,
}
