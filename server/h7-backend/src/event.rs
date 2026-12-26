//! What H7 sees of a running agent CLI: what every driver emits.

use serde::Serialize;
use serde_json::Value;

/// One thing that happened in an agent session (Claude Code today).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Event {
    /// The CLI started (or switched to) a session.
    Started {
        session_id: String,
        model: String,
        cwd: String,
        permission_mode: String,
        tools: Vec<String>,
        mcp_servers: Vec<String>,
        slash_commands: Vec<String>,
    },
    /// A message the user sent.
    UserMessage {
        text: String,
        /// The tag it was sent with (see `Session::deliver`), if any.
        #[serde(skip_serializing_if = "Option::is_none")]
        send_id: Option<String>,
    },
    /// A piece of assistant text while it streams.
    TextDelta {
        text: String,
    },
    /// A piece of thinking while it streams (often empty: the CLI only says
    /// that the model is thinking).
    ThinkingDelta {
        text: String,
    },
    /// The model started a thinking block (it may stay redacted: no text).
    ThinkingStarted,
    /// A finished thinking block; `text` is empty when it is redacted.
    Thinking {
        text: String,
    },
    /// Output tokens of one finished model message.
    Usage {
        output_tokens: u64,
    },
    /// Output of a running tool, if the CLI reports any (`tool_progress`):
    /// what it adds to the output before it, which may end mid-line.
    ToolOutput {
        id: String,
        text: String,
    },
    /// A finished block of assistant text.
    Text {
        text: String,
    },
    ToolCall {
        id: String,
        name: String,
        input: Value,
    },
    ToolResult {
        id: String,
        output: String,
        is_error: bool,
    },
    /// Claude asks whether it may run a tool.
    ApprovalNeeded {
        request_id: String,
        tool: String,
        input: Value,
        /// The tool call it is about, when the CLI says (a subagent's call
        /// tells which subagent asks).
        tool_use_id: Option<String>,
    },
    /// Claude asks the user questions (its AskUserQuestion tool).
    Question {
        request_id: String,
        questions: Vec<Question>,
        input: Value,
        tool_use_id: Option<String>,
    },
    /// Claude withdrew an approval or question (e.g. after an interrupt).
    ApprovalCancelled {
        request_id: String,
    },
    /// An approval or question was answered (from any window). H7 makes
    /// this one, not the CLI.
    ApprovalResolved {
        request_id: String,
    },
    /// A background task finished: the CLI's `task_notification`, e.g.
    /// for a subagent started with `run_in_background`. `tool_use_id` is
    /// the call that started it, when the CLI says.
    TaskEnded {
        task_id: String,
        tool_use_id: Option<String>,
        /// `completed`, `failed` or `stopped`.
        status: String,
        summary: String,
    },
    /// The chat's goal (Claude Code's `/goal`) changed: `state` is `set`
    /// (it works toward `condition`), `unmet` (a check at the end of a
    /// turn found it not met yet, `reason` says why; it goes on), `met`
    /// (it ended with the goal met) or `cleared` (the user cleared it).
    Goal {
        condition: String,
        state: String,
        reason: Option<String>,
    },
    /// The plan's usage limits changed (Claude's `rate_limit_event`). It
    /// carries all that is known, so the last one is the state.
    Limits(Limits),
    /// The conversation was compacted.
    Compacted {
        pre_tokens: u64,
        post_tokens: u64,
    },
    ModelChanged {
        model: String,
    },
    ModeChanged {
        mode: String,
    },
    /// H7 set how hard Claude thinks (`default`: no `--effort`); it
    /// applies from the next message.
    EffortChanged {
        effort: String,
    },
    /// Something worth telling the user that is not part of the chat,
    /// with how much it matters (see [`Event::notice`], [`Event::warn`],
    /// [`Event::error`]).
    Notice {
        text: String,
        level: Level,
    },
    /// What became of a message given to a running turn
    /// ([`crate::Driver::steer`]), by the id it was given with. `taken`:
    /// the agent reads it now, in the running turn or in one of its own if
    /// no turn runs. Else the agent does not have it, and never will: it is
    /// H7's to send again. For the session only: no client sees it.
    Steered {
        id: String,
        taken: bool,
    },
    /// A turn finished.
    TurnEnded {
        /// The CLI's `usage` object of the turn, as is.
        usage: Value,
        context_tokens: u64,
        context_window: u64,
        cost_usd: f64,
        duration_ms: u64,
        is_error: bool,
    },
    /// The `claude` process exited.
    Ended {
        reason: String,
    },
    /// The CLI ran one of the hooks H7 registers (`[hooks] enabled`):
    /// `event` is its name as the CLI spells it (`PreToolUse`, ...) and
    /// `input` what the CLI passed. H7 has answered it already, with no
    /// change: this only tells what happened.
    Hook {
        event: String,
        input: Value,
        tool_use_id: Option<String>,
    },
    /// Something a subagent did: `parent` is the id of the `Task` (or
    /// `Agent`) tool call that started it. `event` is a finished `Text`,
    /// `Thinking`, `ToolCall`, `ToolResult` or `ToolOutput`, or the
    /// `Usage` of one of its messages.
    Nested {
        parent: String,
        event: Box<Event>,
    },
}

/// How much a [`Event::Notice`] matters: the windows show a warning or
/// an error so (`info`, `warn`, `error` on the wire, as the protocol's).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Level {
    /// News: the default.
    #[default]
    Info,
    /// Something went other than asked, and H7 went on.
    Warn,
    /// Something failed.
    Error,
}

impl Event {
    /// An [`Event::Notice`] at [`Level::Info`].
    pub fn notice(text: String) -> Event {
        Event::Notice {
            text,
            level: Level::Info,
        }
    }

    /// An [`Event::Notice`] at [`Level::Warn`].
    pub fn warn(text: String) -> Event {
        Event::Notice {
            text,
            level: Level::Warn,
        }
    }

    /// An [`Event::Notice`] at [`Level::Error`].
    pub fn error(text: String) -> Event {
        Event::Notice {
            text,
            level: Level::Error,
        }
    }
}

/// The plan usage limits a backend reported. A window it has not reported
/// yet is `None`.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Limits {
    /// How much of the 5-hour window is used, 0 to 1.
    pub session: Option<f64>,
    /// How much of the weekly window is used, 0 to 1.
    pub weekly: Option<f64>,
    /// When the limit that was hit resets, Unix ms; set only while
    /// `limited`.
    pub resets_at_ms: Option<u64>,
    /// The backend refuses turns until the reset.
    pub limited: bool,
}

/// One question of an AskUserQuestion call.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Question {
    pub question: String,
    pub header: String,
    pub multi_select: bool,
    pub options: Vec<QuestionOption>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct QuestionOption {
    pub label: String,
    pub description: String,
}
