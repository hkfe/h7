//! What H7 sees of a running backend, the same for every backend.
//! Internal to the backend boundary: Plan 6B maps these to the events the
//! schema declares (Plan 5); they are never logged or sent as is.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::catalog::{ProviderCommand, ProviderModel};

/// The backend's own id of a subagent (the id of the call that started
/// it, a child session id), as its backend crate chooses. Plan 6B maps it
/// to a child thread address.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct AgentId(pub String);

impl AgentId {
    pub fn new(id: impl Into<String>) -> AgentId {
        AgentId(id.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// One thing a backend session did. `agent` is `None` for the main agent,
/// else the subagent it belongs to. For `SubagentSpawned`,
/// `SubagentProgress`, `SubagentFinished` and `SubagentUsage`, `agent` is the
/// parent (where the child was started) and the body's `id` is the child.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BackendEvent {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<AgentId>,
    #[serde(flatten)]
    pub body: EventBody,
}

impl BackendEvent {
    pub fn main(body: EventBody) -> BackendEvent {
        BackendEvent { agent: None, body }
    }

    pub fn sub(agent: AgentId, body: EventBody) -> BackendEvent {
        BackendEvent {
            agent: Some(agent),
            body,
        }
    }

    pub fn of(agent: Option<AgentId>, body: EventBody) -> BackendEvent {
        BackendEvent { agent, body }
    }
}

/// The bodies of `events`, in order, without their agents (for tests and
/// for backends with no subagents).
pub fn bodies(events: Vec<BackendEvent>) -> Vec<EventBody> {
    events.into_iter().map(|event| event.body).collect()
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum EventBody {
    /// The backend started (or switched to) a session.
    Started {
        session_id: String,
        model: String,
        cwd: String,
        mode: String,
        tools: Vec<String>,
        mcp_servers: Vec<String>,
        slash_commands: Vec<String>,
        /// Whether it resumed the session `SessionStart.resume` asked for.
        /// Unset when no resume was asked or the driver cannot tell.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        resumed: Option<bool>,
    },
    /// A turn of the agent began. Synthesized by [`crate::TurnGate`]
    /// before the first event of a main-agent turn.
    TurnStarted,
    /// A turn finished.
    TurnEnded {
        status: TurnStatus,
        usage: Usage,
        context_tokens: u64,
        context_window: u64,
        /// What this turn cost (not a running total: a backend that reports
        /// one, as Claude Code does, sends each turn's share). `None` when
        /// the backend reports no cost: show "n/a", never $0.00.
        cost_usd: Option<f64>,
        duration_ms: u64,
    },
    TextDelta {
        text: String,
    },
    /// A finished block of text.
    Text {
        text: String,
    },
    /// A thinking block began (it may stay redacted: no text).
    ThinkingStarted,
    ThinkingDelta {
        text: String,
    },
    /// A finished thinking block; empty when redacted.
    Thinking {
        text: String,
    },
    ToolCall {
        id: String,
        name: String,
        input: Value,
    },
    /// Output of a running tool: what it adds, which may end mid-line.
    ToolOutput {
        id: String,
        text: String,
    },
    ToolResult {
        id: String,
        output: String,
        is_error: bool,
    },
    /// The backend asks whether it may run a tool.
    ApprovalNeeded {
        request_id: String,
        tool: String,
        input: Value,
        /// The tool call it is about, when the backend says.
        tool_use_id: Option<String>,
    },
    /// The backend asks the user questions.
    Question {
        request_id: String,
        questions: Vec<Question>,
        input: Value,
        tool_use_id: Option<String>,
    },
    /// The backend withdrew an approval or question.
    ApprovalCancelled {
        request_id: String,
    },
    /// The backend asks H7's hooks about a tool call before it decides
    /// itself (Claude's `PreToolUse`). Answered with a [`Precheck`]; only
    /// live, never logged.
    ToolPrecheck {
        request_id: String,
        tool: String,
        input: Value,
        tool_use_id: Option<String>,
    },
    /// A background task that is not a mirrored subagent finished (a
    /// background shell, or any task before subagent mirroring knows it).
    TaskEnded {
        task_id: String,
        tool_use_id: Option<String>,
        status: String,
        summary: String,
    },
    /// A subagent started: a child of `agent` (see [`BackendEvent`]).
    SubagentSpawned {
        id: AgentId,
        kind: SubagentKind,
        description: String,
        subagent_type: Option<String>,
        /// It runs outside the main turn; the turn's end does not end it.
        background: bool,
        /// Seen only through its own messages, never through a start call.
        implicit: bool,
    },
    /// What a subagent reported about its progress.
    SubagentProgress {
        id: AgentId,
        summary: String,
    },
    SubagentFinished {
        id: AgentId,
        status: SubagentStatus,
        /// Its answer's first line, cut to 200 bytes; may be empty.
        result: String,
    },
    /// A subagent's totals, when the backend reports them at its end.
    SubagentUsage {
        id: AgentId,
        total_tokens: u64,
        duration_ms: u64,
    },
    /// Output tokens of one finished model message.
    Usage {
        output_tokens: u64,
    },
    /// The plan's usage limits changed.
    Limits(Limits),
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
    /// The models the provider offers, from the provider itself (for
    /// example its startup answer or a model list call), after
    /// [`crate::catalog::tidy`]. Always the WHOLE current list: receivers
    /// replace what they had with it, never merge.
    ModelsOffered {
        models: Vec<ProviderModel>,
    },
    /// The commands the provider offers for this session, after
    /// [`crate::catalog::tidy_commands`]. Always the WHOLE current list:
    /// receivers replace what they had with it, never merge.
    CommandsOffered {
        commands: Vec<ProviderCommand>,
    },
    /// What this session has chosen now, as the provider reports it: the
    /// current model, when the provider says, and the current value of
    /// every option it reports, by option id. Per session, never a
    /// provider default: receivers write it to the thread's selection,
    /// not to the catalog. Always the WHOLE current selection.
    SelectionReported {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        model: Option<String>,
        #[serde(default)]
        options: BTreeMap<String, String>,
    },
    /// The chat's goal changed: `state` is `set`, `unmet`, `met` or `cleared`.
    Goal {
        condition: String,
        state: String,
        reason: Option<String>,
    },
    /// The backend ran a hook H7 registered; H7 answered it already.
    Hook {
        event: String,
        input: Value,
        tool_use_id: Option<String>,
    },
    /// Something to tell the user that is not part of the chat. Warnings
    /// and errors always carry a code (spec 10.2).
    Notice {
        level: Level,
        code: Option<String>,
        text: String,
        /// Why it happened, when known (spec 10.2).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cause: Option<String>,
        /// What the user can do, when the backend knows better than the
        /// error registry's next step for the code.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        next: Option<String>,
    },
}

impl EventBody {
    /// News: an info notice with no code.
    pub fn notice(text: String) -> EventBody {
        EventBody::Notice {
            level: Level::Info,
            code: None,
            text,
            cause: None,
            next: None,
        }
    }

    /// Something went other than asked, and the backend went on.
    pub fn warn(code: &str, text: String) -> EventBody {
        EventBody::Notice {
            level: Level::Warn,
            code: Some(code.to_owned()),
            text,
            cause: None,
            next: None,
        }
    }

    /// Something failed.
    pub fn error(code: &str, text: String) -> EventBody {
        EventBody::Notice {
            level: Level::Error,
            code: Some(code.to_owned()),
            text,
            cause: None,
            next: None,
        }
    }

    /// A notice with its cause; any other body unchanged.
    pub fn with_cause(mut self, why: impl Into<String>) -> EventBody {
        if let EventBody::Notice { cause, .. } = &mut self {
            *cause = Some(why.into());
        }
        self
    }

    /// A notice with its next step; any other body unchanged.
    pub fn with_next(mut self, step: impl Into<String>) -> EventBody {
        if let EventBody::Notice { next, .. } = &mut self {
            *next = Some(step.into());
        }
        self
    }
}

/// Token counts of a turn, the same for every backend; `raw` keeps what
/// the backend sent, as is.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct Usage {
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cache_read_tokens: u64,
    pub cache_write_tokens: u64,
    #[serde(default)]
    pub raw: Value,
}

impl Usage {
    /// An Anthropic `usage` object (as the Messages API and CLIs built on it send it).
    pub fn from_anthropic(usage: &Value) -> Usage {
        let count = |key: &str| usage[key].as_u64().unwrap_or(0);
        Usage {
            input_tokens: count("input_tokens"),
            output_tokens: count("output_tokens"),
            cache_read_tokens: count("cache_read_input_tokens"),
            cache_write_tokens: count("cache_creation_input_tokens"),
            raw: usage.clone(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TurnStatus {
    Completed,
    Failed,
    Interrupted,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SubagentKind {
    /// A delegated task with a context of its own (a task or agent tool).
    Task,
    /// A scripted multi-step run, seen only as launch, progress and end.
    Workflow,
    /// A skill or command run in a context of its own.
    Skill,
    /// A peer agent with a session of its own that its parent talks to.
    Peer,
    /// Seen only through messages that name it.
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SubagentStatus {
    Completed,
    Failed,
    Stopped,
    /// Its turn ended (an error or a stop) before it did.
    Interrupted,
}

impl SubagentStatus {
    /// A CLI task status (`completed`, `failed`, `stopped`, ...). An unknown
    /// one is a completion: the task did end.
    pub fn from_cli(status: &str) -> SubagentStatus {
        match status {
            "failed" => SubagentStatus::Failed,
            "stopped" | "killed" | "cancelled" => SubagentStatus::Stopped,
            _ => SubagentStatus::Completed,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Level {
    #[default]
    Info,
    Warn,
    Error,
}

/// The plan usage limits a backend reported; a window not reported yet is
/// `None`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Limits {
    /// How much of the 5-hour window is used, 0 to 1.
    pub session: Option<f64>,
    /// How much of the weekly window is used, 0 to 1.
    pub weekly: Option<f64>,
    /// When the limit that was hit resets, Unix ms; set only while `limited`.
    pub resets_at_ms: Option<u64>,
    /// The backend refuses turns until the reset.
    pub limited: bool,
    /// The plan's limit is used up and turns go on with paid extra usage.
    /// Never set while `limited`.
    #[serde(default)]
    pub paid_extra: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Question {
    pub question: String,
    pub header: String,
    pub multi_select: bool,
    pub options: Vec<QuestionOption>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct QuestionOption {
    pub label: String,
    pub description: String,
}

/// How the user answered an approval.
#[derive(Debug, Clone, PartialEq)]
pub enum Approval {
    Allow,
    /// Run the tool with this input instead.
    AllowEdited(Value),
    /// Do not run it; the agent sees the reason if its backend passes it on.
    Deny(String),
}

/// H7's answer to a [`EventBody::ToolPrecheck`]: what its hooks said.
#[derive(Debug, Clone, PartialEq)]
pub enum Precheck {
    /// No change: the backend decides as it would have.
    Pass,
    /// The backend asks for approval, which comes to H7's gate.
    Ask,
    /// Do not run it; the agent sees the reason.
    Deny(String),
}

/// An image sent with a message: its media type and its bytes, base64.
/// Its `Debug` shows the data's length, not the data.
#[derive(Clone, PartialEq, Eq)]
pub struct Image {
    pub media_type: String,
    pub data: String,
}

impl std::fmt::Debug for Image {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Image")
            .field("media_type", &self.media_type)
            .field("data_len", &self.data.len())
            .finish()
    }
}
