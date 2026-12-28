//! What happens in a session, as clients see it.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{Agent, ApproveScope, SessionInfo, Todo};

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
    /// A message the user sent, as Claude got it.
    User {
        text: String,
        /// The `send_id` it was sent with, if any: the window that sent it
        /// knows it reached Claude. Scripts never see it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        send_id: Option<String>,
        /// The sources of the context chips that went with it, in order:
        /// `text` starts with their `<context source="...">` blocks, each
        /// ending `\n</context>\n\n`. Absent when none went.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        #[cfg_attr(test, ts(as = "Option<Vec<String>>", optional))]
        context: Vec<String>,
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
    /// A finished thinking block. `id` (`t1`, `t2`, ...) names it for
    /// `label` pieces; `text` is empty when the thinking was redacted;
    /// `duration_ms` is how long it took, when the server saw it start.
    Thinking {
        id: String,
        text: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        duration_ms: Option<u64>,
    },
    /// Output tokens of the running turn so far.
    Usage {
        output_tokens: u64,
    },
    /// Output of a running tool, when the CLI reports it: what it adds to
    /// the output before it, which may end mid-line. A client without
    /// [`crate::caps::OUTPUT_DELTA`] gets whole lines instead.
    ToolOutput {
        id: String,
        text: String,
    },
    ToolCall {
        id: String,
        name: String,
        #[cfg_attr(test, ts(type = "unknown"))]
        input: Value,
        /// Protocol 8 (H7 0.5.0): what the call does, said the same way for every
        /// backend. Absent from an older server.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        view: Option<ToolView>,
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
        /// Protocol 8 (H7 0.5.0): what the tool would do, as a `tool_call`'s `view`.
        /// Absent from an older server.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        view: Option<ToolView>,
        /// What "Yes, and don't ask again this session" would allow, e.g.
        /// `cargo test`, `psql` or `Edit`; absent when it is not offered.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        always: Option<String>,
        /// Where `always` may keep its rule; absent: this session only.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        always_scopes: Option<Vec<ApproveScope>>,
        /// The subagent that asks, if not the main agent.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        agent_id: Option<String>,
        /// The tool call it is about (its `tool_call` id), when the CLI says.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tool_use_id: Option<String>,
        /// The input was too large to send whole and was cut: it can be
        /// allowed (Claude gets the whole input) or denied, not edited.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        #[cfg_attr(test, ts(as = "Option<bool>"))]
        cut: bool,
    },
    /// Claude's AskUserQuestion; answered with `session.answer`.
    Question {
        request_id: String,
        questions: Vec<Question>,
        /// The subagent that asks, if not the main agent.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        agent_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tool_use_id: Option<String>,
        /// The questions were too large to send whole and were cut: they
        /// can be answered with an option or skipped, not typed into. The
        /// server answers Claude with its own question texts.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        #[cfg_attr(test, ts(as = "Option<bool>"))]
        cut: bool,
    },
    /// Claude withdrew an approval or a question (e.g. after an interrupt).
    ApprovalCancelled {
        request_id: String,
    },
    /// An approval or a question was answered, from this window or
    /// another: every window drops it.
    ApprovalResolved {
        request_id: String,
    },
    /// The session's record changed (its title, name, pin, model, mode,
    /// ...): the whole new one. Not part of the transcript; the attach
    /// reply has the current one.
    SessionUpdated {
        session: Box<SessionInfo>,
    },
    TurnEnded {
        /// The CLI's `usage` object of the turn, as it reported it.
        #[cfg_attr(test, ts(type = "unknown"))]
        usage: Value,
        cost_usd: f64,
        duration_ms: u64,
        context_used: u64,
        context_window: u64,
        /// The turn failed (the CLI's result said `is_error`): a notice
        /// says why.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        #[cfg_attr(test, ts(as = "Option<bool>"))]
        is_error: bool,
    },
    /// Model, permission mode or busy changed.
    Status {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        model: Option<String>,
        mode: String,
        /// How hard Claude thinks (`--effort`), if H7 set it. A change
        /// applies from the next message.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        effort: Option<String>,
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
    /// A subagent's new state.
    Agent {
        agent: Agent,
    },
    /// One event of a subagent's own stream. `index` counts from 0 per
    /// agent; `session.agent` returns them all.
    AgentEvent {
        agent_id: String,
        index: u64,
        event: Box<Event>,
    },
    /// The main agent's todo list (its latest `TodoWrite`).
    Todos {
        todos: Vec<Todo>,
    },
    /// Protocol 7: the chat's goal (Claude Code's `/goal`) changed.
    /// `reason` says why a check found it `unmet`.
    Goal {
        condition: String,
        state: GoalState,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
    },
}

/// Protocol 8 (H7 0.5.0): one tool call in a few words, the same for every backend
/// (`Run cargo test`, `Read src/lib.rs`). Clients show this, not the
/// backend's own tool names.
#[cfg_attr(test, derive(ts_rs::TS))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolView {
    pub kind: ToolKind,
    /// `Run`, `Read`, `Edit`, `Task`, `git:status`, ...
    pub verb: String,
    /// What it works on: a command's first line, a path relative to the
    /// chat's folder, a URL. May be empty.
    pub target: String,
    /// The verb and the target on one line, at most 120 characters.
    pub summary: String,
}

/// What a tool does; clients colour it by this.
#[cfg_attr(test, derive(ts_rs::TS))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolKind {
    Run,
    Look,
    Edit,
    Create,
    Web,
    Agent,
    Plan,
    Mcp,
    /// Any other tool, or a kind this build does not know.
    #[serde(other)]
    Other,
}

/// Where a chat's goal is.
#[cfg_attr(test, derive(ts_rs::TS))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GoalState {
    /// Set: Claude works toward it.
    Set,
    /// A check at the end of a turn found it not met yet; Claude goes on.
    Unmet,
    /// A turn ended with it met; it is off now.
    Met,
    /// The user cleared it.
    Cleared,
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
