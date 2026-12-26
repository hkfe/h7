//! What a backend can do, so clients and plugins hide what it cannot
//! instead of branching on its name.

use serde::{Deserialize, Serialize};

/// The tool name a question waits under while the user answers it (Claude
/// Code's name for its question tool). An allow rule never answers it.
pub const QUESTION_TOOL: &str = "AskUserQuestion";

/// A backend's capabilities. [`crate::Backend::caps`] gives its defaults;
/// a session's effective caps may differ (they vary by model, and an ACP
/// agent says what it supports when it starts).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Caps {
    /// Text streams as it is written.
    pub text_deltas: bool,
    pub thinking: Thinking,
    pub gate: Gate,
    /// An approval can change the tool's input (`Approval::AllowEdited`).
    pub edit_input: bool,
    /// The model sees the reason of a deny.
    pub deny_reason: bool,
    pub questions: bool,
    pub subagents: Subagents,
    pub todos: bool,
    /// The modes offered: H7's names and the CLI's own.
    pub modes: Vec<String>,
    /// The mode can change while the CLI runs.
    pub mode_live: bool,
    /// The model can change while the CLI runs.
    pub model_live: bool,
    pub effort: Effort,
    pub images: bool,
    /// The CLI reports cost. Without it clients show "n/a", never $0.00.
    pub cost: bool,
    /// The CLI reports how full the context is.
    pub context: bool,
    /// A chat can be continued by a new process: without it a thread
    /// never sleeps and is not kept across a restart.
    pub resume: bool,
    /// Past chats can be listed and read.
    pub history: bool,
    pub compaction: bool,
    pub slash_commands: bool,
    /// A message can be added to a running turn, if the CLI's version
    /// takes that: each launch answers for itself ([`crate::Driver::steers`]).
    pub steer: bool,
    /// A chat can be forked.
    pub fork: bool,
    /// A thread can use H7's own MCP server ([`crate::Launch::mcp`]): the
    /// tools plugins register.
    #[serde(default)]
    pub mcp: bool,
    /// The CLI reports the plan's usage limits ([`crate::Limits`]).
    #[serde(default)]
    pub usage_limits: bool,
}

/// How much of the model's thinking the CLI shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Thinking {
    #[default]
    None,
    /// Only that it thinks.
    Started,
    Summary,
    Full,
}

/// Whether the CLI runs subagents and reports what they do.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Subagents {
    #[default]
    None,
    /// Their events arrive as [`crate::Event::Nested`].
    Nested,
}

/// When the reasoning effort can be set.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Effort {
    #[default]
    None,
    /// Only when the CLI starts: a change restarts it.
    AtLaunch,
    PerTurn,
}

/// What the CLI asks H7 about before it acts. Every CLI's gate is partial:
/// Claude Code in its `default` mode reads files without asking. Never
/// call a gate "sandboxed" unless the backend reports an isolation it
/// applied.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Gate {
    pub asks: Vec<AskKind>,
    /// The isolation the CLI applies to what it does not ask about, as it
    /// reports it (for example `workspace-write`).
    pub isolation: Option<String>,
}

/// A kind of action a CLI asks about.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AskKind {
    Commands,
    Edits,
    Reads,
    Web,
    Mcp,
    Permissions,
}
