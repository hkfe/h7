//! Shapes used inside replies.

use serde::{Deserialize, Serialize};

/// The agent CLI a chat or thread runs on, when it is not Claude Code
/// (protocol 8).
#[cfg_attr(test, derive(ts_rs::TS))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackendTag {
    /// Its id, as in `backends.list`: `codex`.
    pub id: String,
    /// The name to show: `Codex CLI`.
    pub name: String,
}

/// A chat in the chat list: one of Claude Code's sessions, or a thread of
/// another agent that H7 keeps.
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
    /// Protocol 8: the agent it runs on; none for Claude Code.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub backend: Option<BackendTag>,
}

/// A session the server holds. The server owns it: every change goes out
/// whole, as a `session_updated` event with a higher `rev`, and a client
/// keeps the one with the highest `rev` and draws from it.
#[cfg_attr(test, derive(ts_rs::TS))]
#[cfg_attr(test, ts(optional_fields))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct SessionInfo {
    /// The server's id for the session (not Claude's).
    pub session_id: String,
    /// Goes up with every change.
    #[serde(default)]
    pub rev: u64,
    /// Claude's session id, once known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chat_id: Option<String>,
    /// Ids the chat had before, if Claude gave it a new one on resume.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[cfg_attr(test, ts(as = "Option<Vec<String>>", optional))]
    pub aliases: Vec<String>,
    /// The chat's title, one line: its H7 name, else Claude's title, else
    /// its first message; empty before the first message.
    #[serde(default)]
    pub title: String,
    /// The name given in H7, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default)]
    pub pinned: bool,
    pub cwd: String,
    /// Protocol 8: the agent it runs on; none for Claude Code. It changes
    /// when another agent takes over the thread.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub backend: Option<BackendTag>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    pub mode: String,
    /// Protocol 8: whether the thread may run without approvals though
    /// `mode` does not say so. True while no mode was chosen for it and
    /// Claude has not said which it is in (`mode` is `default` until then),
    /// if Claude's own settings start it in `bypassPermissions`, or are not
    /// read yet: they are by the time `session.open` answers. A server that
    /// knows the field always sends it; an older one cannot tell.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub may_bypass: Option<bool>,
    /// How hard Claude thinks (`--effort`), if H7 set it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    pub busy: bool,
    /// An approval or question waits for an answer.
    #[serde(default)]
    pub waiting: bool,
    /// When it last became busy, waiting or idle: Unix time in
    /// milliseconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub since_ms: Option<u64>,
    /// What the turn does now, from its latest tool call's view
    /// (`Run cargo test`, `Edit src/lib.rs`); none between turns.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub action: Option<String>,
    /// What it waits on, one line of at most 80 characters, while an
    /// approval or question is open (its own or a subagent's): the oldest
    /// one's tool view summary (`Run gh pr create`), or a question's first
    /// text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub asks: Option<String>,
    pub attached_clients: u32,
    /// Set for a session a plugin started in the background
    /// (`h7.agents.start`): the agents dashboard lists it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub background: Option<Background>,
    /// Dormant: idle for a while with no window, its `claude` stopped
    /// (or not started since the server restarted). It is still listed;
    /// the next message resumes it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[cfg_attr(test, ts(as = "Option<bool>"))]
    pub dormant: bool,
    /// Protocol 7: held again after the server stopped mid-turn, and no
    /// turn ran since. Sending `continue` goes on with it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[cfg_attr(test, ts(as = "Option<bool>"))]
    pub interrupted: bool,
    /// Protocol 7: the messages waiting for the running turn to end,
    /// first to go first. The server keeps them across a restart. A list
    /// of records too large for one line (thousands of full queues) may
    /// leave a queue out, so absent does not always mean empty there: the
    /// thread's own record (`session_updated`, `session.open`) always has
    /// it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[cfg_attr(test, ts(as = "Option<Vec<Queued>>", optional))]
    pub queued: Vec<Queued>,
}

/// A queued message (`SessionInfo.queued`).
#[cfg_attr(test, derive(ts_rs::TS))]
#[cfg_attr(test, ts(optional_fields))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Queued {
    /// Unique in its thread, across restarts.
    pub id: String,
    /// Goes up with each edit: a `session.queue` names the rev it saw.
    pub rev: u64,
    /// Its text; only its start if `cut`.
    pub text: String,
    /// How many images go with it.
    #[serde(default, skip_serializing_if = "is_zero")]
    #[cfg_attr(test, ts(as = "Option<u32>", optional))]
    pub images: u32,
    /// The text is too long for the record: `text` is only its start. A
    /// window reads the item whole with `get` before it edits it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[cfg_attr(test, ts(as = "Option<bool>", optional))]
    pub cut: bool,
    /// The queue waits (kept across a restart, or Claude stopped or
    /// could not take a message): no turn's end sends this one until a
    /// `send_now` (of any item) lets the queue go on.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[cfg_attr(test, ts(as = "Option<bool>", optional))]
    pub waits: bool,
}

fn is_zero(n: &u32) -> bool {
    *n == 0
}

/// What a background session is and does now.
#[cfg_attr(test, derive(ts_rs::TS))]
#[cfg_attr(test, ts(optional_fields))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct Background {
    /// The plugin that started it.
    pub by: String,
    /// What it is, for the dashboard: `dispatch #42 crash on resize`.
    pub name: String,
    /// Unix time in milliseconds.
    pub started_at: u64,
    /// What it does now or last did: `Run cargo test`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub action: Option<String>,
    /// Its tool calls so far.
    #[serde(default)]
    pub tools: u32,
    /// Its `claude` process ended (the session goes on with the next
    /// message).
    #[serde(default)]
    pub ended: bool,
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
    /// With `commands.claude`: a `claude:` name the server gave a Claude
    /// command H7's side shadows, and the name Claude gets for it. When
    /// that `claude:` name is a real command's, the row keeps its name,
    /// `runs` is false and `sends` is the same name: picked, a client
    /// sends it to Claude as typed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sends: Option<String>,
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

/// One of Claude's subagents (its `Task` tool), as the server follows it.
#[cfg_attr(test, derive(ts_rs::TS))]
#[cfg_attr(test, ts(optional_fields))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Agent {
    /// The id of the tool call that started it.
    pub id: String,
    /// 1 for the session's first subagent, and so on.
    pub n: u32,
    /// The task's description, else its agent type.
    pub name: String,
    /// The agent type, e.g. `general-purpose`; empty if not given.
    pub kind: String,
    pub state: AgentState,
    /// What it does now (or last did), e.g. `Run cargo test`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub action: Option<String>,
    /// Unix time in milliseconds.
    pub started_at: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended_at: Option<u64>,
    /// Tool calls so far.
    pub tools: u32,
    /// Output tokens so far.
    pub tokens: u64,
    pub todos: Vec<Todo>,
    /// The first line of its result, once it ended.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<String>,
    /// The `content` of the main todo that was in progress when it started
    /// (the first, if several were); none if none was.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub todo: Option<String>,
    /// Protocol 8: the id of the subagent that started it; none for one
    /// the main agent started.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<String>,
}

#[cfg_attr(test, derive(ts_rs::TS))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentState {
    Running,
    /// One of its approvals or questions waits for an answer.
    Waiting,
    Done,
    Failed,
}

/// One item of a `TodoWrite` list.
#[cfg_attr(test, derive(ts_rs::TS))]
#[cfg_attr(test, ts(optional_fields))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Todo {
    pub content: String,
    /// `pending`, `in_progress` or `completed`.
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_form: Option<String>,
}
