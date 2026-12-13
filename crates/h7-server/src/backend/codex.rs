//! The `codex` backend: the OpenAI Codex CLI run as `codex app-server`, which
//! speaks a JSON-RPC-shaped protocol over stdio (one JSON object per line in
//! both directions, without a `"jsonrpc"` member). H7 starts one process per
//! session, opens one thread in it and sends one `turn/start` per user
//! message.
//!
//! The adapter maps what Codex writes to
//! `AgentEvent`s. A line is classified by its members: `method` and `id` is a
//! request from Codex, `id` alone a response to one of H7's requests, `method`
//! alone a notification (requests and responses: see "What H7 writes").
//!
//! # Tool kinds
//!
//! `commandExecution` items are always `Shell`, whatever Codex's own
//! classification (`commandActions`) says: a command Codex labels a read can
//! still be `cat x; rm -rf y`, so it is never downgraded to `Read` or
//! `Search`. The tool name is `commandExecution`. `fileChange`
//! is `Edit`, `webSearch` `Web`, `imageView` `Read`, an `mcpToolCall` to H7's
//! own server (`H7_MCP_SERVER`) `Plugin` and to any other server `Other`
//! (named `<server>.<tool>`), `dynamicToolCall` `Other`. Messages, plans and
//! the rest are not tool uses and pass through as `Raw`; reasoning maps to
//! `Reasoning` (see below).
//!
//! # What Codex emits
//!
//! Recorded (`tests/fixtures/codex`): `thread/started`, `thread/status/changed`,
//! `turn/started`, `item/started` and `item/completed` for user messages,
//! reasoning, agent messages, command executions and MCP tool calls,
//! `item/agentMessage/delta` and other deltas, `thread/tokenUsage/updated`,
//! `turn/completed` (`completed` and `interrupted`),
//! `mcpServer/startupStatus/updated` (`starting`, `ready`), `account/updated`,
//! `account/rateLimits/updated`, `remoteControl/status/changed`, and, in the
//! approval recording, a command approval request and `serverRequest/resolved`.
//! From the protocol schema only, never recorded: `fileChange`, `webSearch`
//! and `imageView` items, `error`, `warning`, `guardianWarning`,
//! `configWarning`, `deprecationNotice`, failed MCP server starts and failed
//! turns.
//!
//! - Agent message deltas are partial `AssistantText`; the completed message
//!   is the final one. A message interrupted mid-stream never gets its
//!   `item/completed`: the deltas are completed into a final text when the
//!   turn ends.
//! - A tool use is a `ToolCall` at `item/started` and a `ToolResult` at
//!   `item/completed` (a completion with no start gets its call first). A
//!   command is an error when its status is not `completed` or its exit code is
//!   not 0 (recorded: `failed` with -1, `declined`).
//! - Codex reports cumulative thread usage after every model call and no
//!   cost; H7 emits one `Usage` per turn, at its end, holding the growth since
//!   the previous turn.
//! - `turn/completed` ends the turn in flight: `is_error` unless its status is
//!   `completed`; the result is the last agent message, or the failure message.
//!
//! # Live output and reasoning (unverified)
//!
//! Mapped from the app-server protocol schema only; no recording has these
//! notifications yet (the recorded reasoning items were empty), and Codex is
//! never run from tests. The live ones go on the session's live channel,
//! never recorded (see `crate::live`):
//!
//! - `item/commandExecution/outputDelta { itemId, delta }`: `ToolProgress {
//!   id: itemId, chunk: delta, stream: stdout }`. The schema types `delta` as
//!   a plain string; if a recording shows it base64-encoded, decode it here.
//! - `item/fileChange/outputDelta { itemId, delta }`: `ToolProgress { stream:
//!   text }`.
//! - `item/mcpToolCall/progress { itemId, message }`: `ToolProgress { chunk:
//!   message + "\n", stream: text }`.
//! - `item/reasoning/summaryTextDelta { itemId, delta, summaryIndex }` and
//!   `item/reasoning/textDelta { itemId, delta, contentIndex }`: `Reasoning {
//!   id: itemId, partial: true }`, `summary` true for the first. A delta of a
//!   new part (another index of the same item) starts with a blank line, as
//!   the recorded text joins its parts.
//! - `item/completed` of a `reasoning` item (`summary: [string]`, `content:
//!   [string]`) is a recorded `Reasoning { partial: false }`: the content
//!   parts joined by blank lines if there are any (`summary: false`), else
//!   the summary parts (`summary: true`). One with neither stays `Raw`.
//!
//! Agent message deltas stay recorded partial `AssistantText`, as before:
//! older clients stream from them.
//!
//! # Notices
//!
//! What the user should see although the agent did not say it becomes a
//! `Notice` (and is also kept as `Raw`): `warning`, `guardianWarning` and
//! `configWarning` (warn), `deprecationNotice` and a retried `error` (info),
//! and an MCP server that failed to start (warn: the agent will lack its
//! tools). An `error` that is not retried ends the turn with its message, or
//! is a `BackendError` when no turn is in flight.
//!
//! # Sensitive notifications
//!
//! Recorded `account/*` and `remoteControl/*` notifications carry the plan
//! type, the credit balance, the host name and an installation id. Events are
//! written to the session log and sent to every subscriber, so these are
//! reported by method name only: `{"method": .., "redacted": true}`.
//!
//! # Fixtures
//!
//! `tests/fixtures/codex/{multi,approval}.jsonl` are the stdout of a real
//! `codex app-server` (0.162.1) driven by a script, and the `.transcript.jsonl`
//! twins both directions (`{"t", "dir", "line"}`). `multi` is three turns in
//! one thread (`thread/start` with the `read-only` sandbox and `never`
//! approvals, ephemeral): `Reply with exactly: pong`, then `Read note.txt and
//! reply with its contents only.` (a shell read that failed on the Windows
//! sandbox, then an MCP tool call), then a long answer interrupted with
//! `turn/interrupt` after its first delta; stdin was closed afterwards. `approval`
//! is one turn (`read-only` sandbox, `untrusted` approvals) asking to create
//! `approved.txt` with a shell command, the approval answered `decline`. Both
//! ran in a scratch directory holding only `note.txt` (`h7 fixture`).
//!
//! Sanitised: paths under the user's home, `codexHome` and every `cwd`
//! replaced with `REDACTED_PATH`; `serverName`, `installationId`, `planType`,
//! credit `balance` and `serviceTier` values with `REDACTED`; UUIDs with
//! sequential placeholders; `msg_`/`rs_` ids with `msg_REDACTED_N` and
//! `rs_REDACTED_N`; the MCP servers `blender`, `cua_repl` and `codex_apps`
//! renamed `mcp_a`, `mcp_b` and `mcp_c` (`node_repl` stays: its call is under
//! test). Lines are re-serialised compactly, key order kept. A test checks
//! that nothing personal is left.
//!
//! # Models and modes
//!
//! Modes ([`MODES`]) map onto the approval policy and sandbox Codex takes:
//!
//! | mode          | `approvalPolicy` | sandbox (`SandboxPolicy` type) |
//! |---------------|------------------|--------------------------------|
//! | `default`     | `on-request`     | `workspace-write` (`workspaceWrite`) |
//! | `read-only`   | `untrusted`      | `read-only` (`readOnly`) |
//! | `full-access` | `never`          | `danger-full-access` (`dangerFullAccess`) |
//!
//! Only a session that names `full-access` (as its permission mode, or with
//! `/mode full-access`) runs without a sandbox or approvals; nothing else
//! ever widens it, and the Claude mode names are accepted at session creation
//! only (see [`policy_for`]), not as switch targets. Only the user can name
//! it, or `default`: plugins get only [`ASKING_MODES`] from the core actions
//! (`plugins::refuse_unasked_mode`), for a switch and for a new session.
//!
//! Models come from Codex's `model/list` (visible models, by `id`), asked
//! after a thread opens while the backend has no list yet, and cached for the
//! life of the server. H7 guesses no model name: until Codex answers (or if
//! it never does) the list is empty and `/model` says Codex cannot switch
//! models; a failed `model/list` is asked again when the next thread opens.
//! Sessions read the list live from the backend, so the first session can
//! switch as soon as its thread's `model/list` has answered.
//!
//! # What H7 writes
//!
//! - `start`: `initialize` (client name `h7`). Its response is checked for the
//!   version (older than `MIN_CODEX_VERSION` ends the session with a
//!   `BackendError`; an unreadable one is a notice); then `initialized` and
//!   `thread/start` (cwd, sandbox, approval policy, `ephemeral`), or
//!   `thread/resume` for a session that comes back (see "Resume"), never
//!   pipelined before the `initialize` response.
//! - A user message is one `turn/start`, written once the thread is open and no
//!   turn is in flight; later messages wait and are started when the turn
//!   ends (`turn/completed`, or a failed `turn/start`).
//! - Interrupt: first `{"decision":"cancel"}` for every approval still pending
//!   (the session has already cancelled them, so no event), then
//!   `turn/interrupt`; when the turn's id is not known yet, the line is written
//!   once it is. A message that was never sent is dropped with an errored
//!   `TurnCompleted`.
//! - Approval answers: `accept` or `decline` (`decline` denies and lets the turn
//!   go on), with the request id in the type Codex used (number or string).
//! - An `mcpServer/elicitation/request` from H7's own server (`H7_MCP_SERVER`)
//!   is Codex asking before it calls a plugin tool (its `_meta` names
//!   `codex_approval_kind: "mcp_tool_call"`, `tool_title`, `tool_params`).
//!   It is accepted at once (`{"action": "accept", "content": null}`) and kept
//!   as `Raw`: the call then reaches the bridge, where H7 asks for approval
//!   itself (see "Plugin tools"), so the user is asked once, by H7, whether
//!   or not Codex asks first.
//! - A request H7 does not support (permissions, user input, any other
//!   elicitation, dynamic tools, the legacy approvals, unknown methods) gets
//!   an error reply (code -32601) and a notice, so the turn never waits for
//!   H7.
//! - `model/list`, once after the `thread/start` response when the backend's
//!   model cache is empty (see "Models and modes"); the response only fills
//!   the cache.
//! - `set_model` / `set_mode` write nothing. The choice is added to every
//!   later `turn/start` (`model`; `approvalPolicy` and `sandboxPolicy`), which
//!   Codex applies "for this turn and subsequent turns", so a switch needs no
//!   restart and never touches a turn in flight.
//! - Shutdown writes nothing: the driver closes stdin and Codex exits.
//!
//! Unverified against a real Codex: the error reply, file-change approvals
//! (the diff is taken from the `fileChange` item) and failed turns.
//!
//! # Resume
//!
//! Threads are persistent (`ephemeral: false`): Codex keeps the rollout in its
//! own home, as when it is used directly, and the thread id from the
//! `thread/start` response is the session's resume token. `[backends.codex]
//! ephemeral = true` in `config.toml` (read at server start) restores
//! ephemeral threads: no token, and the session is not resumable.
//!
//! A session that comes back after a server restart starts a new
//! `codex app-server` and, after `initialize`/`initialized`, sends
//! `{"method":"thread/resume","params":{"threadId","cwd","approvalPolicy",
//! "sandbox","model"?}}` (the saved model, when there is one) instead of
//! `thread/start`. The response is read like `thread/start`'s (the thread and
//! its model; its past turns are ignored, H7's log is the transcript), and the
//! adapter runs exactly as after a new thread. An error response ends the
//! process; the backend reports it as `ResumeError::Lost` and the session
//! starts a new thread instead, with a recap, so a failed resume leaves the
//! session working as before.
//!
//! **Unverified**: `thread/resume` and its params are taken from the
//! app-server protocol schema and have never been run against a real Codex
//! (`tests/fixtures/codex/resume.jsonl` is still to be recorded).
//!
//! # Plugin tools
//!
//! A session with plugin tools starts Codex with H7's bridge as the MCP
//! server `h7` (`-c mcp_servers.h7.*`, [`codex_args`]): its command, its
//! arguments, its environment (`H7_HOME`, `H7_SESSION` naming the session
//! and `H7_BRIDGE_TOKEN`, the session's bridge token; Codex does not pass its
//! own environment on) and a tool timeout
//! long enough for an approval and the tool's own budget
//! ([`H7_TOOL_TIMEOUT_SECS`]). Codex runs MCP tool calls outside its sandbox
//! and asks before one only when its approval policy and the tool's
//! annotations say so, so H7 does not rely on Codex asking:
//! [`CodexBackend::describe`] sets `gate_tools`, and the server asks for an
//! approval of kind `plugin` in the session before it runs any `tool.call`
//! from this bridge, in every approval policy and sandbox (`full-access`
//! included). A denied call does not run; Codex gets an error result.

use std::collections::{HashMap, VecDeque};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::time::Duration;

use h7_protocol::event::{AgentEvent, NoticeLevel, OutputStream, ToolKind};
use serde_json::{Value, json};

use super::process::{CodecOutput, LineCodec, ProcessSpec, spawn_json_lines, unparseable_line};
use super::{
    Backend, BackendHandle, BackendInfo, H7_MCP_SERVER, PluginTools, ResumeError, SessionConfig,
    probe_resume,
};

const BACKEND: &str = "codex";

/// The mode names a session can switch to; see "Models and modes".
pub const MODES: &[&str] = &["default", "read-only", "full-access"];

/// The model names learned from Codex's `model/list`, shared by the sessions
/// of one backend. Set once; the names live as long as the program (one
/// small leak per backend, because `BackendInfo` holds `'static` slices).
#[derive(Debug, Clone, Default)]
pub struct ModelCache(std::sync::Arc<std::sync::OnceLock<&'static [&'static str]>>);

impl ModelCache {
    pub fn get(&self) -> Option<&'static [&'static str]> {
        self.0.get().copied()
    }

    fn learn(&self, names: Vec<String>) {
        self.0.get_or_init(|| {
            let leaked: Vec<&'static str> = names
                .into_iter()
                .map(|n| &*Box::leak(n.into_boxed_str()))
                .collect();
            Box::leak(leaked.into_boxed_slice())
        });
    }
}

/// The `sandboxPolicy` object `turn/start` takes for a sandbox name.
fn sandbox_policy(sandbox: &str) -> Value {
    let kind = match sandbox {
        "read-only" => "readOnly",
        "danger-full-access" => "dangerFullAccess",
        _ => "workspaceWrite",
    };
    json!({"type": kind})
}

/// The oldest codex-cli this adapter was recorded against.
pub const MIN_CODEX_VERSION: (u64, u64, u64) = (0, 162, 0);

/// What Codex is told about approvals and the sandbox when a thread starts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Policy {
    pub approval_policy: &'static str,
    pub sandbox: &'static str,
}

/// The version in an `initialize` result's `userAgent` ("h7/0.162.1 (Windows
/// ...) ..."): the text between the first '/' and the next whitespace, cut at
/// the first character that is neither a digit nor '.', as three numbers.
pub fn codex_version(user_agent: &str) -> Option<(u64, u64, u64)> {
    let (_, rest) = user_agent.split_once('/')?;
    let token = rest.split_whitespace().next()?;
    let end = token
        .find(|c: char| !c.is_ascii_digit() && c != '.')
        .unwrap_or(token.len());
    let mut numbers = token[..end].split('.').map(|n| n.parse::<u64>().ok());
    let version = (numbers.next()??, numbers.next()??, numbers.next()??);
    if numbers.next().is_some() {
        return None;
    }
    Some(version)
}

/// What a codec needs to know about its session.
#[derive(Debug, Clone)]
pub struct CodexOptions {
    pub cwd: String,
    pub policy: Policy,
    /// The executable, for error messages only.
    pub program: String,
    /// `developerInstructions` for `thread/start` (H7's session instruction).
    pub instructions: Option<String>,
    /// `thread/start` with `ephemeral: true`: Codex keeps nothing to resume,
    /// and the session reports no resume token.
    pub ephemeral: bool,
    /// Open this thread with `thread/resume` instead of starting one.
    pub resume: Option<String>,
}

/// The kind of a Codex thread item that is a tool use, by its type; `None`
/// for items that are not tool uses (messages, reasoning, plans, ...).
pub fn item_kind(item: &Value) -> Option<ToolKind> {
    match item.get("type").and_then(Value::as_str)? {
        "commandExecution" => Some(ToolKind::Shell),
        "fileChange" => Some(ToolKind::Edit),
        "mcpToolCall" if item.get("server").and_then(Value::as_str) == Some(H7_MCP_SERVER) => {
            let tool = item.get("tool").and_then(Value::as_str).unwrap_or_default();
            Some(if crate::tunnel::tools::is_builtin(tool) {
                ToolKind::Tunnel
            } else {
                ToolKind::Plugin
            })
        }
        "mcpToolCall" | "dynamicToolCall" => Some(ToolKind::Other),
        "webSearch" => Some(ToolKind::Web),
        "imageView" => Some(ToolKind::Read),
        _ => None,
    }
}

/// The agent's own name for a tool use: the item type, or `<server>.<tool>`
/// for an MCP call.
fn tool_name(item: &Value) -> String {
    let ty = item["type"].as_str().unwrap_or_default();
    if ty == "mcpToolCall" {
        let part = |key: &str| item[key].as_str().unwrap_or_default().to_owned();
        format!("{}.{}", part("server"), part("tool"))
    } else {
        ty.to_owned()
    }
}

/// The `ToolCall` for a tool-use item, with its kind; `None` when the item is
/// not a tool use or has no id.
fn tool_call(item: &Value) -> Option<(ToolKind, AgentEvent)> {
    let kind = item_kind(item)?;
    let id = item.get("id")?.as_str()?.to_owned();
    let input = match item["type"].as_str() {
        Some("commandExecution") => json!({
            "command": item["command"],
            "cwd": item["cwd"],
            "commandActions": item["commandActions"],
        }),
        Some("mcpToolCall") => item["arguments"].clone(),
        _ => item.clone(),
    };
    let name = tool_name(item);
    Some((
        kind,
        AgentEvent::ToolCall {
            id,
            name,
            kind,
            input,
        },
    ))
}

/// The recorded `Reasoning` of a completed `reasoning` item: its content, or
/// else its summary; `None` when both are empty.
fn reasoning(item: &Value) -> Option<AgentEvent> {
    let id = item["id"].as_str()?.to_owned();
    let parts = |key: &str| -> Vec<String> {
        item[key]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|part| part.as_str().or_else(|| part["text"].as_str()))
            .filter(|part| !part.is_empty())
            .map(str::to_owned)
            .collect()
    };
    let (text, summary) = match (parts("content"), parts("summary")) {
        (content, _) if !content.is_empty() => (content.join("\n\n"), false),
        (_, summary) if !summary.is_empty() => (summary.join("\n\n"), true),
        _ => return None,
    };
    Some(AgentEvent::Reasoning {
        id,
        text,
        partial: false,
        summary,
    })
}

/// The `ToolResult` for a completed tool-use item.
fn tool_result(item: &Value, id: String) -> AgentEvent {
    let status_ok = item["status"].as_str() == Some("completed");
    let (output, is_error) = match item["type"].as_str() {
        Some("commandExecution") => {
            let output = match &item["aggregatedOutput"] {
                text @ Value::String(_) => text.clone(),
                _ => item.clone(),
            };
            let bad_exit = item["exitCode"].as_i64().is_some_and(|code| code != 0);
            (output, !status_ok || bad_exit)
        }
        Some("mcpToolCall") => {
            let output = if item["result"].is_null() {
                item["error"].clone()
            } else {
                item["result"].clone()
            };
            (output, !status_ok || !item["error"].is_null())
        }
        _ => {
            let failed = item["status"].as_str().is_some_and(|s| s != "completed");
            (item.clone(), failed)
        }
    };
    AgentEvent::ToolResult {
        id,
        output,
        is_error,
    }
}

fn raw(data: Value) -> AgentEvent {
    AgentEvent::Raw {
        backend: BACKEND.into(),
        data,
    }
}

fn notice(level: NoticeLevel, text: String) -> AgentEvent {
    AgentEvent::Notice { level, text }
}

/// Maps Codex's lines to events and H7's commands to Codex's lines, and
/// remembers what it needs between calls.
#[derive(Debug)]
pub struct CodexCodec {
    options: CodexOptions,
    phase: Phase,
    /// Id of the next request H7 sends.
    next_id: u64,
    /// H7's requests still awaiting a response.
    sent: HashMap<u64, Sent>,
    /// User messages not yet sent as `turn/start`.
    waiting: VecDeque<String>,
    /// Requests from Codex that H7 has not answered yet, oldest first.
    approvals: Vec<PendingApproval>,
    /// Item ids of tool uses whose `ToolCall` was emitted, with their kind.
    tools: HashMap<String, ToolKind>,
    /// `fileChange` item ids and their `changes`.
    tool_inputs: HashMap<String, Value>,
    /// The turn in flight.
    turn: Option<Turn>,
    /// The latest cumulative thread usage.
    total: Tokens,
    /// The part index of the last reasoning delta of each item, to separate parts.
    reasoning_parts: HashMap<String, u64>,
    /// What earlier `Usage` events add up to.
    reported: Tokens,
    /// The latest `tokenUsage.last.totalTokens` (how full the context is)
    /// and `modelContextWindow`.
    context: (Option<u64>, Option<u64>),
    /// The model chosen with `set_model`; sent with every later `turn/start`.
    model: Option<String>,
    /// The policy chosen with `set_mode`; sent with every later `turn/start`.
    mode: Option<Policy>,
    /// Where `model/list` is learned into; `None`: it is not asked.
    models: Option<ModelCache>,
}

#[derive(Debug)]
enum Phase {
    Initializing,
    StartingThread,
    Ready { thread_id: String },
    Failed { reason: String },
}

#[derive(Debug, Clone, Copy)]
enum Sent {
    Initialize,
    ThreadStart,
    ThreadResume,
    TurnStart,
    TurnInterrupt,
    ModelList,
}

#[derive(Debug, Default)]
struct Turn {
    /// Unknown until the `turn/start` response or `turn/started`.
    id: Option<String>,
    /// An interrupt arrived before the id.
    interrupt_wanted: bool,
    /// (item id, deltas so far) of the agent message being streamed.
    open_message: Option<(String, String)>,
    /// Text of the last completed agent message.
    last_message: Option<String>,
    /// Message of an `error` that is not retried.
    error: Option<String>,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
struct Tokens {
    input: u64,
    output: u64,
}

#[derive(Debug)]
struct PendingApproval {
    /// The request id as text, as the session knows it.
    id: String,
    /// The request id as Codex wrote it (number or string).
    request_id: Value,
}

/// The reply line for request `id`: `{"decision": verdict}`.
fn decision_line(id: &Value, verdict: &str) -> String {
    json!({"id": id, "result": {"decision": verdict}}).to_string()
}

/// A request id as text: a number in decimal, a string as it is.
fn id_text(id: &Value) -> String {
    match id {
        Value::String(text) => text.clone(),
        other => other.to_string(),
    }
}

impl CodexCodec {
    pub fn new(options: CodexOptions) -> Self {
        Self {
            options,
            phase: Phase::Initializing,
            next_id: 1,
            sent: HashMap::new(),
            waiting: VecDeque::new(),
            approvals: Vec::new(),
            tools: HashMap::new(),
            tool_inputs: HashMap::new(),
            turn: None,
            total: Tokens::default(),
            reasoning_parts: HashMap::new(),
            reported: Tokens::default(),
            context: (None, None),
            model: None,
            mode: None,
            models: None,
        }
    }

    /// Asks Codex for its models once the thread is open and files them in `cache`
    /// (unless it already holds a list).
    pub fn with_model_cache(mut self, cache: ModelCache) -> Self {
        self.models = Some(cache);
        self
    }

    /// A request line; remembers what it was for.
    fn request(&mut self, kind: Sent, method: &str, params: Value) -> String {
        let id = self.next_id;
        self.next_id += 1;
        self.sent.insert(id, kind);
        json!({"id": id, "method": method, "params": params}).to_string()
    }

    /// The `turn/start` for the first waiting message, when the thread is
    /// open and no turn is in flight.
    fn next_turn(&mut self) -> Option<String> {
        if self.turn.is_some() || self.waiting.is_empty() {
            return None;
        }
        let Phase::Ready { thread_id } = &self.phase else {
            return None;
        };
        let thread_id = thread_id.clone();
        let text = self.waiting.pop_front()?;
        self.turn = Some(Turn::default());
        let mut params = json!({"threadId": thread_id, "input": [{"type": "text", "text": text}]});
        if let Some(model) = &self.model {
            params["model"] = json!(model);
        }
        if let Some(policy) = self.mode {
            params["approvalPolicy"] = json!(policy.approval_policy);
            params["sandboxPolicy"] = sandbox_policy(policy.sandbox);
        }
        Some(self.request(Sent::TurnStart, "turn/start", params))
    }

    /// The lines that interrupt the turn in flight: a `cancel` for every
    /// pending approval, then `turn/interrupt`.
    fn interrupt_lines(&mut self, thread_id: &str, turn_id: &str) -> Vec<String> {
        let mut lines: Vec<String> = self
            .approvals
            .drain(..)
            .map(|a| decision_line(&a.request_id, "cancel"))
            .collect();
        lines.push(self.request(
            Sent::TurnInterrupt,
            "turn/interrupt",
            json!({"threadId": thread_id, "turnId": turn_id}),
        ));
        lines
    }

    /// The interrupt that was asked for before the turn's id was known, now
    /// that it is.
    fn pending_interrupt(&mut self) -> Vec<String> {
        let Phase::Ready { thread_id } = &self.phase else {
            return Vec::new();
        };
        let thread_id = thread_id.clone();
        let Some(turn) = self.turn.as_mut() else {
            return Vec::new();
        };
        let Some(turn_id) = turn.id.clone().filter(|_| turn.interrupt_wanted) else {
            return Vec::new();
        };
        turn.interrupt_wanted = false;
        self.interrupt_lines(&thread_id, &turn_id)
    }

    /// Ends the session: the error, then every message that will never run.
    fn fail(&mut self, message: String) -> CodecOutput {
        let mut out = CodecOutput {
            stop: true,
            ..CodecOutput::default()
        };
        out.events.push(AgentEvent::BackendError {
            message: message.clone(),
        });
        let unfinished = usize::from(self.turn.take().is_some()) + self.waiting.len();
        for _ in 0..unfinished {
            out.events.push(failed_turn(&message));
        }
        self.waiting.clear();
        self.approvals.clear();
        self.phase = Phase::Failed { reason: message };
        out
    }

    fn start_failure(message: &str) -> String {
        format!(
            "codex could not start a session: {message}. If you are not signed in, run `codex login`."
        )
    }

    fn response(&mut self, id: &Value, message: Value) -> CodecOutput {
        let Some(kind) = id.as_u64().and_then(|id| self.sent.remove(&id)) else {
            return CodecOutput::event(raw(message));
        };
        let error = message
            .get("error")
            .filter(|e| !e.is_null())
            .map(|e| e["message"].as_str().unwrap_or("unknown error").to_owned());
        match (kind, error) {
            (Sent::Initialize | Sent::ThreadStart, Some(error)) => {
                self.fail(Self::start_failure(&error))
            }
            (Sent::ThreadResume, Some(error)) => self.fail(format!(
                "codex could not resume thread {}: {error}",
                self.options.resume.as_deref().unwrap_or("?")
            )),
            (Sent::Initialize, None) => self.initialized(message),
            (Sent::ThreadStart | Sent::ThreadResume, None) => self.thread_started(message),
            (Sent::TurnStart, Some(error)) => {
                self.turn = None;
                self.approvals.clear();
                let mut out = CodecOutput {
                    events: vec![failed_turn(&error), raw(message)],
                    ..CodecOutput::default()
                };
                out.lines.extend(self.next_turn());
                out
            }
            (Sent::TurnStart, None) => {
                if let Some(turn) = self.turn.as_mut()
                    && turn.id.is_none()
                {
                    turn.id = message["result"]["turn"]["id"].as_str().map(str::to_owned);
                }
                CodecOutput {
                    events: vec![raw(message)],
                    lines: self.pending_interrupt(),
                    ..CodecOutput::default()
                }
            }
            (Sent::TurnInterrupt, _) => CodecOutput::event(raw(message)),
            (Sent::ModelList, error) => {
                if error.is_none()
                    && let Some(cache) = &self.models
                {
                    let names: Vec<String> = message["result"]["data"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter(|m| m["hidden"].as_bool() != Some(true))
                        .filter_map(|m| m["id"].as_str().or_else(|| m["model"].as_str()))
                        .map(str::to_owned)
                        .collect();
                    if !names.is_empty() {
                        cache.learn(names);
                    }
                }
                CodecOutput::event(raw(message))
            }
        }
    }

    /// The response to `initialize`: check the version, open a thread.
    fn initialized(&mut self, message: Value) -> CodecOutput {
        let mut events = Vec::new();
        let agent = message["result"]["userAgent"].as_str().unwrap_or_default();
        match codex_version(agent) {
            Some(found) if found < MIN_CODEX_VERSION => {
                let (a, b, c) = found;
                let (x, y, z) = MIN_CODEX_VERSION;
                return self.fail(format!(
                    "codex-cli {a}.{b}.{c} ({}) is older than {x}.{y}.{z}, the oldest version H7 supports; update Codex or set H7_CODEX_BIN",
                    self.options.program
                ));
            }
            Some(_) => {}
            None => events.push(notice(
                NoticeLevel::Warn,
                "cannot read the codex-cli version from its user agent; continuing".into(),
            )),
        }
        events.push(raw(message));
        self.phase = Phase::StartingThread;
        let thread_start = match self.options.resume.clone() {
            Some(thread_id) => {
                let mut params = json!({
                    "threadId": thread_id,
                    "cwd": self.options.cwd,
                    "approvalPolicy": self.options.policy.approval_policy,
                    "sandbox": self.options.policy.sandbox,
                });
                if let Some(model) = &self.model {
                    params["model"] = json!(model);
                }
                // Taken to be accepted as on `thread/start` (unverified).
                if let Some(instructions) = &self.options.instructions {
                    params["developerInstructions"] = json!(instructions);
                }
                self.request(Sent::ThreadResume, "thread/resume", params)
            }
            None => {
                let mut params = json!({
                    "cwd": self.options.cwd,
                    "sandbox": self.options.policy.sandbox,
                    "approvalPolicy": self.options.policy.approval_policy,
                    "ephemeral": self.options.ephemeral,
                });
                // Checked against the app-server schema of codex-cli 0.162.1
                // (`ThreadStartParams.developerInstructions`, a string).
                if let Some(instructions) = &self.options.instructions {
                    params["developerInstructions"] = json!(instructions);
                }
                self.request(Sent::ThreadStart, "thread/start", params)
            }
        };
        CodecOutput {
            events,
            lines: vec![json!({"method": "initialized"}).to_string(), thread_start],
            stop: false,
        }
    }

    /// The response to `thread/start`: the session exists.
    fn thread_started(&mut self, message: Value) -> CodecOutput {
        let result = &message["result"];
        let Some(thread_id) = result["thread"]["id"].as_str().map(str::to_owned) else {
            return self.fail(Self::start_failure("the response names no thread"));
        };
        let model = result["model"]
            .as_str()
            .or_else(|| result["thread"]["model"].as_str())
            .map(str::to_owned);
        // An ephemeral thread leaves nothing to resume: no token.
        let started = AgentEvent::SessionStarted {
            backend: BACKEND.into(),
            model,
            backend_session_id: (!self.options.ephemeral).then(|| thread_id.clone()),
        };
        self.phase = Phase::Ready { thread_id };
        let mut out = CodecOutput {
            events: vec![started, raw(message)],
            ..CodecOutput::default()
        };
        if self.models.as_ref().is_some_and(|c| c.get().is_none()) {
            let list = self.request(Sent::ModelList, "model/list", json!({}));
            out.lines.push(list);
        }
        out.lines.extend(self.next_turn());
        out
    }

    /// A request from Codex.
    fn server_request(&mut self, method: &str, id: Value, message: Value) -> CodecOutput {
        let params = message["params"].clone();
        if method == "mcpServer/elicitation/request"
            && params["serverName"].as_str() == Some(H7_MCP_SERVER)
        {
            // Codex asking before a plugin tool call: H7 asks itself when the
            // call reaches the bridge, so asking here too would ask twice.
            return CodecOutput {
                events: vec![raw(message)],
                lines: vec![
                    json!({"id": id, "result": {"action": "accept", "content": null}}).to_string(),
                ],
                stop: false,
            };
        }
        let (tool, kind, input) = match method {
            "item/commandExecution/requestApproval" => {
                ("commandExecution".to_owned(), ToolKind::Shell, params)
            }
            "item/fileChange/requestApproval" => {
                let mut input = params;
                let changes = input["itemId"]
                    .as_str()
                    .and_then(|item| self.tool_inputs.get(item))
                    .cloned();
                if let (Some(changes), Some(object)) = (changes, input.as_object_mut()) {
                    object.insert("changes".into(), changes);
                }
                ("fileChange".to_owned(), ToolKind::Edit, input)
            }
            _ => {
                return CodecOutput {
                    events: vec![
                        notice(
                            NoticeLevel::Warn,
                            format!("codex asked for {method}, which H7 does not support; refused"),
                        ),
                        raw(message),
                    ],
                    lines: vec![
                        json!({
                            "id": id,
                            "error": {
                                "code": -32601,
                                "message": format!("h7 does not support {method}"),
                            },
                        })
                        .to_string(),
                    ],
                    stop: false,
                };
            }
        };
        let text = id_text(&id);
        self.approvals.push(PendingApproval {
            id: text.clone(),
            request_id: id,
        });
        CodecOutput::event(AgentEvent::ApprovalRequested {
            id: text,
            tool,
            kind,
            input,
        })
    }

    /// The events for one line from Codex that is not a response or request.
    fn notification_output(&mut self, method: &str, message: Value) -> CodecOutput {
        let ends_turn = method == "turn/completed";
        let mut out = CodecOutput {
            events: self.notification(method, message),
            ..CodecOutput::default()
        };
        // A turn id learned from `turn/started`, or a turn that just ended.
        out.lines.extend(self.pending_interrupt());
        if ends_turn {
            out.lines.extend(self.next_turn());
        }
        out
    }
}

fn failed_turn(reason: &str) -> AgentEvent {
    AgentEvent::TurnCompleted {
        is_error: true,
        result: Some(reason.to_owned()),
        turn: None,
    }
}

impl LineCodec for CodexCodec {
    fn start(&mut self) -> CodecOutput {
        let line = self.request(
            Sent::Initialize,
            "initialize",
            json!({"clientInfo": {"name": "h7", "version": env!("CARGO_PKG_VERSION")}}),
        );
        CodecOutput::line(line)
    }

    fn on_stdout(&mut self, line: &str) -> CodecOutput {
        let message: Value = match serde_json::from_str(line.trim()) {
            Ok(message) => message,
            Err(error) => return CodecOutput::event(unparseable_line(BACKEND, &error, line)),
        };
        let method = message
            .get("method")
            .and_then(Value::as_str)
            .map(str::to_string);
        match (method, message.get("id").cloned()) {
            (Some(method), Some(id)) => self.server_request(&method, id, message),
            (None, Some(id)) => self.response(&id, message),
            (Some(method), None) => self.notification_output(&method, message),
            (None, None) => CodecOutput::event(raw(message)),
        }
    }

    fn user_message(&mut self, text: &str) -> CodecOutput {
        if let Phase::Failed { reason } = &self.phase {
            return CodecOutput::event(failed_turn(reason));
        }
        self.waiting.push_back(text.to_owned());
        CodecOutput {
            lines: self.next_turn().into_iter().collect(),
            ..CodecOutput::default()
        }
    }

    fn interrupt(&mut self) -> Option<CodecOutput> {
        let mut out = CodecOutput::default();
        if let Some(turn) = &self.turn {
            let known = match (&self.phase, &turn.id) {
                (Phase::Ready { thread_id }, Some(turn_id)) => {
                    Some((thread_id.clone(), turn_id.clone()))
                }
                _ => None,
            };
            match known {
                Some((thread_id, turn_id)) => {
                    out.lines = self.interrupt_lines(&thread_id, &turn_id)
                }
                None => {
                    if let Some(turn) = self.turn.as_mut() {
                        turn.interrupt_wanted = true;
                    }
                }
            }
        } else if self.waiting.pop_front().is_some() {
            out.events.push(AgentEvent::TurnCompleted {
                is_error: true,
                result: None,
                turn: None,
            });
        }
        Some(out)
    }

    fn set_model(&mut self, model: &str) -> Option<CodecOutput> {
        self.model = Some(model.to_owned());
        Some(CodecOutput::default())
    }

    fn set_mode(&mut self, mode: &str) -> Option<CodecOutput> {
        let policy = if MODES.contains(&mode) {
            policy_for(Some(mode))
        } else {
            Err(format!(
                "unknown mode `{mode}` for codex: use default, read-only or full-access"
            ))
        };
        Some(match policy {
            Ok(policy) => {
                self.mode = Some(policy);
                CodecOutput::default()
            }
            Err(message) => CodecOutput::event(notice(NoticeLevel::Warn, message)),
        })
    }

    fn approval(&mut self, id: &str, approved: bool) -> CodecOutput {
        let Some(position) = self.approvals.iter().position(|a| a.id == id) else {
            tracing::debug!(id, "no pending codex approval with this id; ignored");
            return CodecOutput::default();
        };
        let pending = self.approvals.remove(position);
        let verdict = if approved { "accept" } else { "decline" };
        CodecOutput::line(decision_line(&pending.request_id, verdict))
    }
}

impl CodexCodec {
    /// The events for a notification; `message` is the whole line.
    fn notification(&mut self, method: &str, message: Value) -> Vec<AgentEvent> {
        let text = |key: &str| message["params"][key].as_str().map(str::to_owned);
        match method {
            "turn/started" => {
                let turn = self.turn.get_or_insert_with(Turn::default);
                if turn.id.is_none() {
                    turn.id = message["params"]["turn"]["id"].as_str().map(str::to_owned);
                }
                vec![raw(message)]
            }
            "item/started" => self.item_started(message),
            "item/completed" => self.item_completed(message),
            "item/agentMessage/delta" => {
                let Some(delta) = text("delta") else {
                    return vec![raw(message)];
                };
                let item_id = text("itemId");
                if let Some((open_id, so_far)) =
                    self.turn.as_mut().and_then(|t| t.open_message.as_mut())
                    && item_id.as_deref() == Some(open_id.as_str())
                {
                    so_far.push_str(&delta);
                }
                vec![AgentEvent::AssistantText {
                    text: delta,
                    partial: true,
                }]
            }
            "item/commandExecution/outputDelta" | "item/fileChange/outputDelta" => {
                let (Some(id), Some(chunk)) = (text("itemId"), text("delta")) else {
                    return vec![raw(message)];
                };
                let stream = if method == "item/commandExecution/outputDelta" {
                    OutputStream::Stdout
                } else {
                    OutputStream::Text
                };
                vec![AgentEvent::ToolProgress {
                    id,
                    chunk,
                    stream,
                    elapsed_ms: None,
                }]
            }
            "item/mcpToolCall/progress" => {
                let (Some(id), Some(line)) = (text("itemId"), text("message")) else {
                    return vec![raw(message)];
                };
                vec![AgentEvent::ToolProgress {
                    id,
                    chunk: format!("{line}\n"),
                    stream: OutputStream::Text,
                    elapsed_ms: None,
                }]
            }
            "item/reasoning/summaryTextDelta" | "item/reasoning/textDelta" => {
                let (Some(id), Some(mut delta)) = (text("itemId"), text("delta")) else {
                    return vec![raw(message)];
                };
                let params = &message["params"];
                let part = params["summaryIndex"]
                    .as_u64()
                    .or_else(|| params["contentIndex"].as_u64())
                    .unwrap_or(0);
                if let Some(last) = self.reasoning_parts.insert(id.clone(), part)
                    && last != part
                {
                    delta.insert_str(0, "\n\n");
                }
                vec![AgentEvent::Reasoning {
                    id,
                    text: delta,
                    partial: true,
                    summary: method == "item/reasoning/summaryTextDelta",
                }]
            }
            "thread/tokenUsage/updated" => {
                let usage = &message["params"]["tokenUsage"];
                let total = &usage["total"];
                self.total = Tokens {
                    input: total["inputTokens"].as_u64().unwrap_or(0),
                    output: total["outputTokens"].as_u64().unwrap_or(0),
                };
                // `last` is the latest model call: its input (cached input
                // included) and output are what the context now holds.
                let last = &usage["last"];
                let last_total = last["totalTokens"].as_u64().or_else(|| {
                    Some(
                        last["inputTokens"]
                            .as_u64()?
                            .saturating_add(last["outputTokens"].as_u64().unwrap_or(0)),
                    )
                });
                self.context = (
                    last_total.or(self.context.0),
                    usage["modelContextWindow"].as_u64().or(self.context.1),
                );
                vec![raw(message)]
            }
            "turn/completed" => self.turn_completed(message),
            "serverRequest/resolved" => {
                let id = id_text(&message["params"]["requestId"]);
                match self.approvals.iter().position(|a| a.id == id) {
                    Some(position) => {
                        self.approvals.remove(position);
                        vec![AgentEvent::ApprovalResolved {
                            id,
                            approved: false,
                        }]
                    }
                    None => vec![raw(message)],
                }
            }
            "error" => {
                let error = message["params"]["error"]["message"]
                    .as_str()
                    .unwrap_or("unknown error")
                    .to_owned();
                if message["params"]["willRetry"].as_bool() == Some(true) {
                    vec![
                        notice(NoticeLevel::Info, format!("codex is retrying: {error}")),
                        raw(message),
                    ]
                } else if let Some(turn) = self.turn.as_mut() {
                    turn.error = Some(error);
                    vec![raw(message)]
                } else {
                    vec![AgentEvent::BackendError { message: error }]
                }
            }
            "warning" | "guardianWarning" => {
                let text = text("message").unwrap_or_default();
                vec![
                    notice(NoticeLevel::Warn, format!("codex: {text}")),
                    raw(message),
                ]
            }
            "configWarning" => {
                let mut line = format!(
                    "codex configuration: {}",
                    text("summary").unwrap_or_default()
                );
                if let Some(details) = text("details") {
                    line.push_str(&format!(" ({details})"));
                }
                vec![notice(NoticeLevel::Warn, line), raw(message)]
            }
            "deprecationNotice" => {
                let summary = text("summary").unwrap_or_default();
                vec![
                    notice(NoticeLevel::Info, format!("codex: {summary}")),
                    raw(message),
                ]
            }
            "mcpServer/startupStatus/updated" if text("status").as_deref() == Some("failed") => {
                let name = text("name").unwrap_or_default();
                let reason = text("error")
                    .or_else(|| text("failureReason"))
                    .unwrap_or_else(|| "no reason given".to_owned());
                vec![
                    notice(
                        NoticeLevel::Warn,
                        format!("codex could not start the MCP server {name}: {reason}"),
                    ),
                    raw(message),
                ]
            }
            m if m.starts_with("account/") || m.starts_with("remoteControl/") => {
                vec![raw(json!({"method": m, "redacted": true}))]
            }
            _ => vec![raw(message)],
        }
    }

    fn item_started(&mut self, message: Value) -> Vec<AgentEvent> {
        let item = &message["params"]["item"];
        if item["type"].as_str() == Some("agentMessage") {
            if let (Some(turn), Some(id)) = (self.turn.as_mut(), item["id"].as_str()) {
                turn.open_message = Some((id.to_owned(), String::new()));
            }
            return vec![raw(message)];
        }
        let Some((kind, call)) = tool_call(item) else {
            return vec![raw(message)];
        };
        if let AgentEvent::ToolCall { id, .. } = &call {
            self.tools.insert(id.clone(), kind);
            if item["type"].as_str() == Some("fileChange") {
                self.tool_inputs.insert(id.clone(), item["changes"].clone());
            }
        }
        vec![call]
    }

    fn item_completed(&mut self, message: Value) -> Vec<AgentEvent> {
        let item = &message["params"]["item"];
        if item["type"].as_str() == Some("reasoning") {
            if let Some(id) = item["id"].as_str() {
                self.reasoning_parts.remove(id);
            }
            return match reasoning(item) {
                Some(event) => vec![event],
                None => vec![raw(message)],
            };
        }
        if item["type"].as_str() == Some("agentMessage") {
            if let Some(turn) = self.turn.as_mut() {
                turn.open_message = None;
            }
            let text = item["text"].as_str().unwrap_or_default();
            if text.is_empty() {
                return vec![raw(message)];
            }
            if let Some(turn) = self.turn.as_mut() {
                turn.last_message = Some(text.to_owned());
            }
            return vec![AgentEvent::AssistantText {
                text: text.to_owned(),
                partial: false,
            }];
        }
        let Some((_, call)) = tool_call(item) else {
            return vec![raw(message)];
        };
        let AgentEvent::ToolCall { id, .. } = &call else {
            return vec![raw(message)];
        };
        let id = id.clone();
        let mut events = Vec::new();
        if !self.tools.contains_key(&id) {
            events.push(call);
        }
        events.push(tool_result(item, id.clone()));
        self.tools.remove(&id);
        self.tool_inputs.remove(&id);
        events
    }

    fn turn_completed(&mut self, message: Value) -> Vec<AgentEvent> {
        let finished = &message["params"]["turn"];
        let id = finished["id"].as_str();
        let Some(turn) = self
            .turn
            .take_if(|turn| turn.id.is_none() || turn.id.as_deref() == id)
        else {
            return vec![raw(message)];
        };
        self.approvals.clear();
        let mut events = Vec::new();
        if let Some((_, deltas)) = turn.open_message
            && !deltas.is_empty()
        {
            events.push(AgentEvent::AssistantText {
                text: deltas,
                partial: false,
            });
        }
        let input = self.total.input.saturating_sub(self.reported.input);
        let output = self.total.output.saturating_sub(self.reported.output);
        if input > 0 || output > 0 {
            events.push(AgentEvent::Usage {
                input_tokens: input,
                output_tokens: output,
                cost_usd: None,
                context_tokens: self.context.0,
                context_window: self.context.1,
            });
        }
        self.reported = self.total;
        let status = finished["status"].as_str().unwrap_or_default();
        let result = match status {
            "completed" => finished["items"]
                .as_array()
                .and_then(|items| {
                    items
                        .iter()
                        .rev()
                        .find(|item| item["type"].as_str() == Some("agentMessage"))
                })
                .and_then(|item| item["text"].as_str().map(str::to_owned))
                .or(turn.last_message),
            "interrupted" => None,
            _ => {
                let mut reason = finished["error"]["message"]
                    .as_str()
                    .map(str::to_owned)
                    .or(turn.error)
                    .unwrap_or_else(|| "turn failed".to_owned());
                if finished["error"]["codexErrorInfo"].as_str() == Some("unauthorized") {
                    reason.push_str(" (run `codex login`)");
                }
                Some(reason)
            }
        };
        events.push(AgentEvent::TurnCompleted {
            is_error: status != "completed",
            result,
            turn: None,
        });
        events
    }
}

/// How long the `codex` process may take to exit after its stdin is closed:
/// it tears down its own children first.
pub const CODEX_SHUTDOWN_GRACE: Duration = Duration::from_secs(10);
/// How long a resumed Codex has to open its thread or fail: it answers
/// `thread/resume` right after `initialize`, so a resume that works ends the
/// wait as soon as the thread is open.
pub const CODEX_RESUME_PROBE: Duration = Duration::from_secs(15);

/// The environment variable that names the `codex` executable to run.
pub const CODEX_BIN_ENV: &str = "H7_CODEX_BIN";

/// The modes in which Codex asks before an edit or a command: only its
/// read-only sandbox (`untrusted` approvals). In `default` (workspace-write,
/// `on-request`) it edits and runs commands in its folder without asking; in
/// `full-access` it never asks.
pub const ASKING_MODES: &[&str] = &["read-only", "plan"];

/// The approval policy and sandbox a permission mode stands for. `plan`,
/// `acceptEdits` and `bypassPermissions` are accepted so that a script
/// written for Claude keeps working; anything else is an error, because a
/// silent fallback to a wider sandbox would be the unsafe choice.
pub fn policy_for(mode: Option<&str>) -> Result<Policy, String> {
    let (approval_policy, sandbox) = match mode {
        None | Some("default" | "acceptEdits") => ("on-request", "workspace-write"),
        Some("read-only" | "plan") => ("untrusted", "read-only"),
        Some("full-access" | "bypassPermissions") => ("never", "danger-full-access"),
        Some(other) => {
            return Err(format!(
                "unknown permission mode `{other}` for codex: use default, read-only or full-access"
            ));
        }
    };
    Ok(Policy {
        approval_policy,
        sandbox,
    })
}

/// An MCP server Codex is told to start, through `-c mcp_servers.*`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpServer {
    pub name: String,
    pub command: PathBuf,
    pub args: Vec<String>,
    /// Environment variables for the server (`mcp_servers.<name>.env.<KEY>`):
    /// Codex does not hand its own environment to an MCP server.
    pub env: Vec<(String, String)>,
    /// How long Codex waits for one tool call (`tool_timeout_sec`); `None`:
    /// Codex's default.
    pub tool_timeout_secs: Option<u64>,
}

/// How long Codex waits for a call to H7's bridge: H7's wait for the
/// approval ([`crate::session::TOOL_APPROVAL_TIMEOUT`], 60 s), the plugin's
/// budget for the call (60 s) and a margin. Codex's default (60 s) would give
/// up on a call while its approval is still pending.
pub const H7_TOOL_TIMEOUT_SECS: u64 = super::BRIDGE_TOOL_TIMEOUT.as_secs();

/// The MCP servers a session's plugin tools ask Codex to start: H7's bridge
/// under the name [`H7_MCP_SERVER`], when the session has a launch for it.
fn bridge_servers(tools: Option<&PluginTools>) -> Vec<McpServer> {
    tools
        .and_then(|tools| tools.launch.as_ref())
        .map(|launch| McpServer {
            name: H7_MCP_SERVER.into(),
            command: launch.command.clone(),
            args: launch.args.clone(),
            env: launch.env.clone(),
            tool_timeout_secs: Some(H7_TOOL_TIMEOUT_SECS),
        })
        .into_iter()
        .collect()
}

/// `text` as a TOML basic string: quoted, with `"` and `\` escaped and
/// control characters as `\uXXXX`.
fn toml_string(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    out.push('"');
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            c if c.is_control() => out.push_str(&format!("\\u{:04X}", u32::from(c))),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// The command line of `codex` for a session (without the program name):
/// `app-server`, then `-c` overrides for each MCP server: its command, its
/// arguments, one per environment variable, and its tool timeout.
pub fn codex_args(servers: &[McpServer]) -> Result<Vec<String>, String> {
    let mut args = vec!["app-server".to_owned()];
    for server in servers {
        let command = server.command.to_str().ok_or_else(|| {
            format!(
                "the MCP server {} has a path that is not valid Unicode",
                server.name
            )
        })?;
        let list: Vec<String> = server.args.iter().map(|a| toml_string(a)).collect();
        args.push("-c".to_owned());
        args.push(format!(
            "mcp_servers.{}.command={}",
            server.name,
            toml_string(command)
        ));
        args.push("-c".to_owned());
        args.push(format!(
            "mcp_servers.{}.args=[{}]",
            server.name,
            list.join(", ")
        ));
        for (key, value) in &server.env {
            if key.is_empty()
                || !key
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
            {
                return Err(format!(
                    "the MCP server {} has an environment variable name that cannot be a TOML key: {key}",
                    server.name
                ));
            }
            args.push("-c".to_owned());
            args.push(format!(
                "mcp_servers.{}.env.{key}={}",
                server.name,
                toml_string(value)
            ));
        }
        if let Some(secs) = server.tool_timeout_secs {
            args.push("-c".to_owned());
            args.push(format!(
                "mcp_servers.{}.tool_timeout_sec={secs}",
                server.name
            ));
        }
    }
    Ok(args)
}

/// The executable to run: `program` if given, else `env` (the value of
/// `H7_CODEX_BIN`) if set and not empty, else `codex` from PATH.
fn resolve(program: Option<&Path>, env: Option<OsString>) -> anyhow::Result<PathBuf> {
    if let Some(program) = program {
        return Ok(program.to_path_buf());
    }
    if let Some(path) = env.filter(|value| !value.is_empty()) {
        let path = PathBuf::from(path);
        anyhow::ensure!(
            path.exists(),
            "{CODEX_BIN_ENV} points at {}, which does not exist",
            path.display()
        );
        return Ok(path);
    }
    which::which("codex").map_err(|_| {
        anyhow::anyhow!("codex CLI not found on PATH (install it, or set {CODEX_BIN_ENV})")
    })
}

/// Runs `codex app-server`, one process per session.
pub struct CodexBackend {
    models: ModelCache,
    program: Option<PathBuf>,
    extra_args: Vec<String>,
    /// `[backends.codex] ephemeral` in `config.toml`: threads Codex does not
    /// keep, so sessions cannot be resumed.
    ephemeral: bool,
}

impl CodexBackend {
    /// Starts `codex` from `H7_CODEX_BIN` or PATH.
    pub fn new() -> Self {
        Self {
            models: ModelCache::default(),
            program: None,
            extra_args: Vec::new(),
            ephemeral: false,
        }
    }

    /// Starts `program` with `extra_args` after `app-server` (for tests
    /// that run a stand-in).
    pub fn with_program(program: PathBuf, extra_args: Vec<String>) -> Self {
        Self {
            models: ModelCache::default(),
            program: Some(program),
            extra_args,
            ephemeral: false,
        }
    }

    /// With `ephemeral`, threads are started ephemeral (Codex keeps no
    /// rollout) and sessions are not resumable.
    pub fn ephemeral(mut self, ephemeral: bool) -> Self {
        self.ephemeral = ephemeral;
        self
    }

    /// Starts `codex app-server` for a session; `resume`: the thread it opens.
    fn start(&self, config: SessionConfig, resume: Option<&str>) -> anyhow::Result<BackendHandle> {
        let program = resolve(self.program.as_deref(), std::env::var_os(CODEX_BIN_ENV))?;
        let policy = policy_for(config.permission_mode.as_deref()).map_err(anyhow::Error::msg)?;
        let cwd = config
            .cwd
            .to_str()
            .ok_or_else(|| {
                anyhow::anyhow!(
                    "the working directory {} is not valid Unicode, which Codex cannot be given",
                    config.cwd.display()
                )
            })?
            .to_owned();
        let mut args =
            codex_args(&bridge_servers(config.tools.as_ref())).map_err(anyhow::Error::msg)?;
        args.extend(self.extra_args.iter().cloned());
        let mut codec = CodexCodec::new(CodexOptions {
            cwd,
            policy,
            program: program.display().to_string(),
            ephemeral: self.ephemeral,
            resume: resume.map(str::to_owned),
            instructions: config.instructions.clone(),
        })
        .with_model_cache(self.models.clone());
        // The saved model of a session that comes back: sent with
        // `thread/resume` and every `turn/start`.
        codec.model = config.model.clone();
        spawn_json_lines(ProcessSpec {
            backend: BACKEND,
            program: program.clone(),
            args,
            env: Vec::new(),
            cwd: config.cwd,
            codec: Box::new(codec),
            shutdown_grace: CODEX_SHUTDOWN_GRACE,
        })
    }
}

impl Default for CodexBackend {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait::async_trait]
impl Backend for CodexBackend {
    fn name(&self) -> &'static str {
        BACKEND
    }

    /// Codex takes plugin tools from H7's bridge, given as `-c mcp_servers.h7.*`
    /// ([`codex_args`]). It may call one without asking (its policy and the
    /// tool's annotations decide), so H7 asks itself before each call runs
    /// (`gate_tools`; see "Plugin tools" in the module docs).
    fn describe(&self) -> BackendInfo {
        BackendInfo {
            name: BACKEND,
            tool_injection: true,
            gate_tools: true,
            models: self.models.get().unwrap_or(&[]),
            modes: MODES,
            asking_modes: ASKING_MODES,
            resumable: !self.ephemeral,
        }
    }

    fn shutdown_grace(&self) -> Duration {
        CODEX_SHUTDOWN_GRACE
    }

    async fn spawn(&self, config: SessionConfig) -> anyhow::Result<BackendHandle> {
        self.start(config, None)
    }

    /// `thread/resume` instead of `thread/start` (see "Resume" in the
    /// module docs). Unverified against a real Codex.
    async fn resume(
        &self,
        config: SessionConfig,
        token: &str,
    ) -> Result<BackendHandle, ResumeError> {
        if self.ephemeral {
            return Err(ResumeError::Unsupported);
        }
        let handle = self.start(config, Some(token))?;
        probe_resume(handle, token, CODEX_RESUME_PROBE).await
    }
}

/// Replays a recorded transcript (`{"t", "dir", "line"}` per entry) through a
/// codec built with `policy`: every `out` line goes to `on_stdout`, every `in`
/// line must be what the codec writes at that point, after the command that
/// the recorded client issued. Panics at the first difference. Returns the
/// events and every line the codec wrote.
#[cfg(test)]
pub(super) fn replay(transcript: &str, policy: Policy) -> (Vec<AgentEvent>, Vec<String>) {
    let mut codec = CodexCodec::new(CodexOptions {
        cwd: "REDACTED_PATH".into(),
        policy,
        program: "codex".into(),
        instructions: None,
        // The recordings were made with ephemeral threads.
        ephemeral: true,
        resume: None,
    });
    let mut events = Vec::new();
    let mut written = Vec::new();
    let mut queue: VecDeque<String> = VecDeque::new();
    let apply = |out: CodecOutput,
                 queue: &mut VecDeque<String>,
                 events: &mut Vec<AgentEvent>,
                 written: &mut Vec<String>| {
        written.extend(out.lines.iter().cloned());
        queue.extend(out.lines);
        events.extend(out.events);
    };
    apply(codec.start(), &mut queue, &mut events, &mut written);
    for entry in transcript.lines() {
        let entry: Value = serde_json::from_str(entry).expect("a transcript entry");
        let line = entry["line"].as_str().expect("a line").to_owned();
        if entry["dir"] == "out" {
            apply(
                codec.on_stdout(&line),
                &mut queue,
                &mut events,
                &mut written,
            );
            continue;
        }
        let sent: Value = serde_json::from_str(&line).expect("a client line");
        let command = if sent["method"] == "turn/start" {
            let text = sent["params"]["input"][0]["text"].as_str().unwrap();
            Some(codec.user_message(text))
        } else if sent["method"] == "turn/interrupt" {
            Some(codec.interrupt().expect("codex can interrupt"))
        } else {
            sent["result"]["decision"]
                .as_str()
                .map(|decision| codec.approval(&id_text(&sent["id"]), decision == "accept"))
        };
        if let Some(out) = command {
            apply(out, &mut queue, &mut events, &mut written);
        }
        let ours = queue
            .pop_front()
            .unwrap_or_else(|| panic!("the codec wrote nothing where the client wrote {line}"));
        let mut ours: Value = serde_json::from_str(&ours).unwrap();
        let mut theirs = sent;
        if theirs["method"] == "initialize" {
            // The recording's client was named `h7-research`.
            assert_eq!(ours["params"]["clientInfo"]["name"], "h7");
            ours["params"] = Value::Null;
            theirs["params"] = Value::Null;
        }
        assert_eq!(ours, theirs, "at {line}");
    }
    assert!(queue.is_empty(), "the codec wrote more: {queue:?}");
    (events, written)
}

#[cfg(test)]
mod tests {
    use super::*;
    use h7_protocol::event::AgentEvent as E;

    const MULTI: &str = include_str!("../../tests/fixtures/codex/multi.jsonl");
    const APPROVAL: &str = include_str!("../../tests/fixtures/codex/approval.jsonl");
    const MULTI_TRANSCRIPT: &str =
        include_str!("../../tests/fixtures/codex/multi.transcript.jsonl");
    const APPROVAL_TRANSCRIPT: &str =
        include_str!("../../tests/fixtures/codex/approval.transcript.jsonl");

    fn options(policy: Policy) -> CodexOptions {
        CodexOptions {
            cwd: "REDACTED_PATH".into(),
            policy,
            program: "codex".into(),
            instructions: None,
            ephemeral: false,
            resume: None,
        }
    }

    const NEVER: Policy = Policy {
        approval_policy: "never",
        sandbox: "read-only",
    };
    const UNTRUSTED: Policy = Policy {
        approval_policy: "untrusted",
        sandbox: "read-only",
    };

    fn codec() -> CodexCodec {
        CodexCodec::new(options(NEVER))
    }

    /// Every event of a fixture through one codec, without `Raw`.
    fn events(fixture: &str) -> Vec<E> {
        let mut codec = codec();
        fixture
            .lines()
            .flat_map(|line| codec.on_stdout(line).events)
            .filter(|e| !matches!(e, E::Raw { .. }))
            .collect()
    }

    fn all_events(fixture: &str) -> Vec<E> {
        let mut codec = codec();
        fixture
            .lines()
            .flat_map(|l| codec.on_stdout(l).events)
            .collect()
    }

    fn json_of(line: &str) -> Value {
        serde_json::from_str(line).unwrap()
    }

    /// The line of a notification, as Codex writes it.
    fn note(method: &str, params: Value) -> String {
        json!({"method": method, "params": params}).to_string()
    }

    fn raw_of(line: &str) -> E {
        E::Raw {
            backend: "codex".into(),
            data: json_of(line),
        }
    }

    fn turn_completed(codec: &mut CodexCodec, id: &str, status: &str, error: Value) -> Vec<E> {
        codec.on_stdout(&note(
            "turn/completed",
            json!({"threadId": "t", "turn": {"id": id, "items": [], "status": status, "error": error}}),
        )).events
    }

    fn started(codec: &mut CodexCodec, id: &str) {
        codec.on_stdout(&note(
            "turn/started",
            json!({"threadId": "t", "turn": {"id": id, "status": "inProgress"}}),
        ));
    }

    // ---- fixtures: nothing personal ----

    fn walk(value: &Value, visit: &mut dyn FnMut(&str, &Value)) {
        match value {
            Value::Object(map) => {
                for (key, inner) in map {
                    visit(key, inner);
                    walk(inner, visit);
                }
            }
            Value::Array(items) => items.iter().for_each(|i| walk(i, visit)),
            _ => {}
        }
    }

    #[test]
    fn fixtures_hold_nothing_personal() {
        let forbidden = [
            "Users",
            "AppData",
            "/home/",
            "@",
            "sk-",
            "blender",
            "cua_repl",
            "codex_apps",
        ];
        let fixtures = [
            ("multi", MULTI, 212),
            ("approval", APPROVAL, 63),
            ("multi.transcript", MULTI_TRANSCRIPT, 219),
            ("approval.transcript", APPROVAL_TRANSCRIPT, 68),
        ];
        for (name, text, count) in fixtures {
            assert_eq!(text.lines().count(), count, "{name}: line count");
            let mut texts = vec![text.to_owned()];
            let mut values = Vec::new();
            for line in text.lines() {
                let value = json_of(line);
                if let Some(inner) = value.get("line").and_then(Value::as_str) {
                    texts.push(inner.to_owned());
                    values.push(json_of(inner));
                } else {
                    values.push(value);
                }
            }
            for text in &texts {
                for word in forbidden {
                    assert!(!text.contains(word), "{name}: contains {word}");
                }
            }
            for value in &values {
                walk(value, &mut |key, inner| match key {
                    "serverName" | "installationId" | "planType" | "balance" | "serviceTier" => {
                        assert_eq!(inner, "REDACTED", "{name}: {key}")
                    }
                    "codexHome" | "cwd" => assert_eq!(inner, "REDACTED_PATH", "{name}: {key}"),
                    _ => {}
                });
            }
        }
    }

    // ---- kinds ----

    #[test]
    fn item_kinds() {
        let cases = [
            (
                json!({"type": "commandExecution", "commandActions": [{"type": "read"}]}),
                Some(ToolKind::Shell),
            ),
            (
                json!({"type": "commandExecution", "commandActions": [{"type": "unknown"}]}),
                Some(ToolKind::Shell),
            ),
            (json!({"type": "commandExecution"}), Some(ToolKind::Shell)),
            (json!({"type": "fileChange"}), Some(ToolKind::Edit)),
            (
                json!({"type": "mcpToolCall", "server": "h7", "tool": "x"}),
                Some(ToolKind::Plugin),
            ),
            (
                json!({"type": "mcpToolCall", "server": "node_repl", "tool": "js"}),
                Some(ToolKind::Other),
            ),
            (json!({"type": "webSearch"}), Some(ToolKind::Web)),
            (json!({"type": "imageView"}), Some(ToolKind::Read)),
            (json!({"type": "dynamicToolCall"}), Some(ToolKind::Other)),
            (json!({"type": "agentMessage"}), None),
            (json!({"type": "reasoning"}), None),
            (json!({"type": "collabAgentToolCall"}), None),
            (json!({"type": "plan"}), None),
            (json!({}), None),
        ];
        for (item, kind) in cases {
            assert_eq!(item_kind(&item), kind, "{item}");
        }
    }

    // ---- the recordings ----

    fn completions(events: &[E]) -> Vec<usize> {
        events
            .iter()
            .enumerate()
            .filter(|(_, e)| matches!(e, E::TurnCompleted { .. }))
            .map(|(i, _)| i)
            .collect()
    }

    #[test]
    fn multi_fixture_is_three_turns() {
        let events = events(MULTI);
        let done = completions(&events);
        assert_eq!(done.len(), 3);
        let expected = [
            (false, Some("pong")),
            (false, Some("h7 fixture")),
            (true, None),
        ];
        for (index, (is_error, result)) in done.iter().zip(expected) {
            assert_eq!(
                events[*index],
                E::TurnCompleted {
                    is_error,
                    result: result.map(str::to_owned),
                    turn: None
                }
            );
        }
        let usages: Vec<(usize, &E)> = events
            .iter()
            .enumerate()
            .filter(|(_, e)| matches!(e, E::Usage { .. }))
            .collect();
        assert_eq!(usages.len(), 2);
        assert_eq!(
            usages[0].1,
            &E::Usage {
                input_tokens: 17711,
                output_tokens: 5,
                cost_usd: None,
                context_tokens: Some(17716),
                context_window: Some(258400),
            }
        );
        assert_eq!(usages[0].0 + 1, done[0]);
        assert_eq!(
            usages[1].1,
            &E::Usage {
                input_tokens: 95321,
                output_tokens: 245,
                cost_usd: None,
                // The turn's last model call, not the sum.
                context_tokens: Some(20140),
                context_window: Some(258400),
            }
        );
        assert_eq!(usages[1].0 + 1, done[1]);
        assert!(!events.iter().any(|e| matches!(e, E::SessionStarted { .. })));
    }

    #[test]
    fn deltas_are_partial_text_and_the_completed_message_is_final() {
        let events = events(MULTI);
        let usage = events
            .iter()
            .position(|e| matches!(e, E::Usage { .. }))
            .unwrap();
        assert_eq!(
            events[usage - 2..usage],
            [
                E::AssistantText {
                    text: "pong".into(),
                    partial: true
                },
                E::AssistantText {
                    text: "pong".into(),
                    partial: false
                },
            ]
        );
        let partials = events
            .iter()
            .filter(|e| matches!(e, E::AssistantText { partial: true, .. }))
            .count();
        assert_eq!(partials, 148);
    }

    #[test]
    fn a_failed_read_is_a_shell_tool_error() {
        let events = events(MULTI);
        let (index, id, input) = events
            .iter()
            .enumerate()
            .find_map(|(i, e)| match e {
                E::ToolCall {
                    id,
                    name,
                    kind: ToolKind::Shell,
                    input,
                } if name == "commandExecution" => Some((i, id.clone(), input.clone())),
                _ => None,
            })
            .expect("a read tool call");
        assert!(input["command"].as_str().unwrap().contains("Get-Content"));
        let mut keys: Vec<&String> = input.as_object().unwrap().keys().collect();
        keys.sort();
        assert_eq!(keys, ["command", "commandActions", "cwd"]);
        let (later, output) = events
            .iter()
            .enumerate()
            .find_map(|(i, e)| match e {
                E::ToolResult {
                    id: rid,
                    output,
                    is_error: true,
                } if *rid == id => Some((i, output)),
                _ => None,
            })
            .expect("its result");
        assert!(later > index);
        assert!(
            output
                .as_str()
                .unwrap()
                .starts_with("Failed to create unified exec process")
        );
    }

    #[test]
    fn an_mcp_call_pairs_with_its_result() {
        let events = events(MULTI);
        let (id, input) = events
            .iter()
            .find_map(|e| match e {
                E::ToolCall {
                    id,
                    name,
                    kind: ToolKind::Other,
                    input,
                } if name == "node_repl.js" => Some((id.clone(), input.clone())),
                _ => None,
            })
            .expect("the mcp call");
        assert_eq!(input["title"], "Reading note.txt");
        let output = events
            .iter()
            .find_map(|e| match e {
                E::ToolResult {
                    id: rid,
                    output,
                    is_error: false,
                } if *rid == id => Some(output),
                _ => None,
            })
            .expect("its result");
        assert!(output.to_string().contains("h7 fixture"));
    }

    #[test]
    fn an_interrupted_message_is_completed_from_its_deltas() {
        let events = events(MULTI);
        let done = completions(&events);
        let partials: String = events[done[1] + 1..done[2]]
            .iter()
            .filter_map(|e| match e {
                E::AssistantText {
                    text,
                    partial: true,
                } => Some(text.as_str()),
                _ => None,
            })
            .collect();
        assert!(!partials.is_empty());
        assert_eq!(
            events[done[2] - 1],
            E::AssistantText {
                text: partials,
                partial: false
            }
        );
    }

    #[test]
    fn approval_fixture_declined_command() {
        let events = events(APPROVAL);
        let id = events
            .iter()
            .find_map(|e| match e {
                E::ToolCall {
                    id,
                    name,
                    kind: ToolKind::Shell,
                    ..
                } if name == "commandExecution" => Some(id),
                _ => None,
            })
            .expect("the shell call");
        assert!(
            events
                .iter()
                .any(|e| matches!(e, E::ToolResult { id: rid, is_error: true, .. } if rid == id))
        );
        let done = completions(&events);
        assert_eq!(done.len(), 1);
        assert_eq!(
            events[done[0] - 1],
            E::Usage {
                input_tokens: 35625,
                output_tokens: 118,
                cost_usd: None,
                context_tokens: Some(17904),
                context_window: Some(258400),
            }
        );
        match &events[done[0]] {
            E::TurnCompleted {
                is_error: false,
                result: Some(text),
                ..
            } => {
                assert!(
                    text.starts_with("The shell command was not allowed"),
                    "{text}"
                )
            }
            other => panic!("{other:?}"),
        }
        let call = events
            .iter()
            .position(|e| {
                matches!(
                    e,
                    E::ToolCall {
                        kind: ToolKind::Shell,
                        ..
                    }
                )
            })
            .unwrap();
        match (&events[call + 1], &events[call + 2]) {
            (
                E::ApprovalRequested {
                    id,
                    tool,
                    kind: ToolKind::Shell,
                    ..
                },
                E::ApprovalResolved {
                    id: resolved,
                    approved: false,
                },
            ) => {
                assert_eq!(
                    (id.as_str(), tool.as_str(), resolved.as_str()),
                    ("0", "commandExecution", "0")
                );
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn every_fixture_line_yields_something() {
        for fixture in [MULTI, APPROVAL] {
            let mut codec = codec();
            for line in fixture.lines() {
                assert!(!codec.on_stdout(line).events.is_empty(), "{line}");
            }
        }
    }

    #[test]
    fn no_notice_in_the_recordings() {
        for fixture in [MULTI, APPROVAL] {
            assert!(
                !events(fixture)
                    .iter()
                    .any(|e| matches!(e, E::Notice { .. }))
            );
        }
    }

    #[test]
    fn sensitive_notifications_are_reported_without_their_payload() {
        let mut seen = 0;
        for fixture in [MULTI, APPROVAL] {
            let mut codec = codec();
            for line in fixture.lines() {
                let method = json_of(line)
                    .get("method")
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                let out = codec.on_stdout(line).events;
                if let Some(method) = method
                    && (method.starts_with("account/") || method.starts_with("remoteControl/"))
                {
                    seen += 1;
                    assert_eq!(
                        out,
                        [E::Raw {
                            backend: "codex".into(),
                            data: json!({"method": method, "redacted": true})
                        }]
                    );
                }
            }
            for event in all_events(fixture) {
                if let E::Raw { data, .. } = event {
                    walk(&data, &mut |key, _| {
                        assert!(
                            !["planType", "balance", "serverName", "installationId"].contains(&key),
                            "{key} in a raw payload"
                        )
                    });
                }
            }
        }
        assert!(seen >= 3);
    }

    // ---- what was not recorded ----

    fn command_item(status: &str, exit: Value, output: Value) -> Value {
        json!({"type": "commandExecution", "id": "c1", "command": "ls", "cwd": "x", "status": status,
               "commandActions": [{"type": "unknown"}], "aggregatedOutput": output, "exitCode": exit})
    }

    fn item_note(method: &str, item: &Value) -> String {
        note(
            method,
            json!({"threadId": "t", "turnId": "u", "item": item}),
        )
    }

    #[test]
    fn a_command_result_is_an_error_by_status_or_exit_code() {
        for (exit, error) in [(json!(0), false), (json!(2), true)] {
            let mut codec = codec();
            let item = command_item("completed", exit, json!("ok"));
            codec.on_stdout(&item_note("item/started", &item));
            let out = codec.on_stdout(&item_note("item/completed", &item)).events;
            assert_eq!(
                out,
                [E::ToolResult {
                    id: "c1".into(),
                    output: json!("ok"),
                    is_error: error
                }]
            );
        }
    }

    /// From the schema, not a recording (see "Live output and reasoning").
    #[test]
    fn output_and_reasoning_deltas_are_live_events() {
        let mut codec = codec();
        let mut one = |method: &str, params: Value| codec.on_stdout(&note(method, params)).events;
        let base = |extra: Value| {
            let mut params = json!({"threadId": "t", "turnId": "u", "itemId": "i1"});
            params
                .as_object_mut()
                .unwrap()
                .extend(extra.as_object().unwrap().clone());
            params
        };
        let progress = |chunk: &str, stream| E::ToolProgress {
            id: "i1".into(),
            chunk: chunk.into(),
            stream,
            elapsed_ms: None,
        };
        assert_eq!(
            one(
                "item/commandExecution/outputDelta",
                base(json!({"delta": "hi\n"}))
            ),
            [progress("hi\n", OutputStream::Stdout)]
        );
        assert_eq!(
            one(
                "item/fileChange/outputDelta",
                base(json!({"delta": "patched"}))
            ),
            [progress("patched", OutputStream::Text)]
        );
        assert_eq!(
            one("item/mcpToolCall/progress", base(json!({"message": "50%"}))),
            [progress("50%\n", OutputStream::Text)]
        );
        assert_eq!(
            one(
                "item/reasoning/summaryTextDelta",
                base(json!({"delta": "Plan", "summaryIndex": 0}))
            ),
            [E::Reasoning {
                id: "i1".into(),
                text: "Plan".into(),
                partial: true,
                summary: true
            }]
        );
        assert_eq!(
            one(
                "item/reasoning/textDelta",
                base(json!({"delta": "so", "contentIndex": 0}))
            ),
            [E::Reasoning {
                id: "i1".into(),
                text: "so".into(),
                partial: true,
                summary: false
            }]
        );
        // A new part of the item starts with a blank line, as the recorded text joins them.
        assert_eq!(
            one(
                "item/reasoning/textDelta",
                base(json!({"delta": "then", "contentIndex": 1}))
            ),
            [E::Reasoning {
                id: "i1".into(),
                text: "\n\nthen".into(),
                partial: true,
                summary: false
            }]
        );
        // A malformed one stays Raw.
        assert!(matches!(
            &one("item/commandExecution/outputDelta", json!({"itemId": "i1"}))[..],
            [E::Raw { .. }]
        ));
    }

    #[test]
    fn a_completed_reasoning_item_is_recorded_reasoning() {
        let mut codec = codec();
        let mut done = |item: Value| codec.on_stdout(&item_note("item/completed", &item)).events;
        assert_eq!(
            done(json!({"type": "reasoning", "id": "r1", "summary": ["a", "b"], "content": []})),
            [E::Reasoning {
                id: "r1".into(),
                text: "a\n\nb".into(),
                partial: false,
                summary: true
            }]
        );
        assert_eq!(
            done(json!({"type": "reasoning", "id": "r2", "summary": ["s"], "content": ["x", "y"]})),
            [E::Reasoning {
                id: "r2".into(),
                text: "x\n\ny".into(),
                partial: false,
                summary: false
            }]
        );
        // The recorded empty items stay Raw.
        assert!(matches!(
            &done(json!({"type": "reasoning", "id": "r3", "summary": [], "content": []}))[..],
            [E::Raw { .. }]
        ));
    }

    #[test]
    fn a_file_change_is_an_edit() {
        let mut codec = codec();
        let item = json!({"type": "fileChange", "id": "f1", "status": "inProgress", "changes": []});
        let out = codec.on_stdout(&item_note("item/started", &item)).events;
        assert_eq!(
            out,
            [E::ToolCall {
                id: "f1".into(),
                name: "fileChange".into(),
                kind: ToolKind::Edit,
                input: item.clone()
            }]
        );
        let done = json!({"type": "fileChange", "id": "f1", "status": "completed", "changes": []});
        assert_eq!(
            codec.on_stdout(&item_note("item/completed", &done)).events,
            [E::ToolResult {
                id: "f1".into(),
                output: done,
                is_error: false
            }]
        );
    }

    #[test]
    fn an_h7_tool_is_a_plugin_call_and_others_are_mapped_by_type() {
        let mut codec = codec();
        let item = json!({"type": "mcpToolCall", "id": "m1", "server": "h7", "tool": "note_add",
                          "arguments": {"text": "x"}, "status": "inProgress", "result": null, "error": null});
        assert_eq!(
            codec.on_stdout(&item_note("item/started", &item)).events,
            [E::ToolCall {
                id: "m1".into(),
                name: "h7.note_add".into(),
                kind: ToolKind::Plugin,
                input: json!({"text": "x"})
            }]
        );
        let done = json!({"type": "mcpToolCall", "id": "m1", "server": "h7", "tool": "note_add",
                          "arguments": {"text": "x"}, "status": "completed",
                          "result": {"content": []}, "error": null});
        assert_eq!(
            codec.on_stdout(&item_note("item/completed", &done)).events,
            [E::ToolResult {
                id: "m1".into(),
                output: json!({"content": []}),
                is_error: false
            }]
        );
        let failed = json!({"type": "mcpToolCall", "id": "m2", "server": "h7", "tool": "t",
                            "status": "failed", "result": null, "error": {"message": "no"}});
        let out = codec
            .on_stdout(&item_note("item/completed", &failed))
            .events;
        assert_eq!(
            out[1],
            E::ToolResult {
                id: "m2".into(),
                output: json!({"message": "no"}),
                is_error: true
            }
        );
        for (kind_name, kind) in [("webSearch", ToolKind::Web), ("imageView", ToolKind::Read)] {
            let item = json!({"type": kind_name, "id": "w"});
            match &codec.on_stdout(&item_note("item/started", &item)).events[0] {
                E::ToolCall {
                    kind: got, name, ..
                } => {
                    assert_eq!(*got, kind);
                    assert_eq!(name, kind_name);
                }
                other => panic!("{other:?}"),
            }
        }
    }

    #[test]
    fn a_completion_without_a_start_gets_its_call_first_and_the_map_forgets() {
        let item = command_item("completed", json!(0), json!("ok"));
        let mut codec = codec();
        let mut conform = crate::backend::conform::Conform::default();
        for _ in 0..2 {
            let out = codec.on_stdout(&item_note("item/completed", &item)).events;
            assert_eq!(out.len(), 2);
            assert!(matches!(out[0], E::ToolCall { .. }));
            assert!(matches!(out[1], E::ToolResult { .. }));
            for event in &out {
                conform.check(event).unwrap();
            }
        }
    }

    #[test]
    fn other_items_are_raw() {
        let mut codec = codec();
        let line = item_note(
            "item/completed",
            &json!({"type": "plan", "id": "p", "text": "x"}),
        );
        assert_eq!(codec.on_stdout(&line).events, [raw_of(&line)]);
        let line = item_note("item/started", &json!({"type": "reasoning", "id": "r"}));
        assert_eq!(codec.on_stdout(&line).events, [raw_of(&line)]);
    }

    #[test]
    fn a_failed_turn_says_why() {
        let mut codec = codec();
        started(&mut codec, "u1");
        let out = turn_completed(
            &mut codec,
            "u1",
            "failed",
            json!({"message": "boom", "codexErrorInfo": "unauthorized"}),
        );
        assert_eq!(
            out,
            [E::TurnCompleted {
                is_error: true,
                result: Some("boom (run `codex login`)".into()),
                turn: None
            }]
        );
        started(&mut codec, "u2");
        let out = turn_completed(&mut codec, "u2", "failed", Value::Null);
        assert_eq!(
            out,
            [E::TurnCompleted {
                is_error: true,
                result: Some("turn failed".into()),
                turn: None
            }]
        );
    }

    #[test]
    fn errors_retry_or_fail_the_turn() {
        let retry = note(
            "error",
            json!({"threadId": "t", "turnId": "u", "willRetry": true, "error": {"message": "overloaded"}}),
        );
        let mut codec = codec();
        assert_eq!(
            codec.on_stdout(&retry).events,
            [
                E::Notice {
                    level: NoticeLevel::Info,
                    text: "codex is retrying: overloaded".into()
                },
                raw_of(&retry)
            ]
        );
        let fatal = note(
            "error",
            json!({"threadId": "t", "turnId": "u", "willRetry": false, "error": {"message": "model unavailable"}}),
        );
        assert_eq!(
            codec.on_stdout(&fatal).events,
            [E::BackendError {
                message: "model unavailable".into()
            }]
        );
        started(&mut codec, "u");
        assert_eq!(codec.on_stdout(&fatal).events, [raw_of(&fatal)]);
        let out = turn_completed(&mut codec, "u", "failed", Value::Null);
        assert_eq!(
            out,
            [E::TurnCompleted {
                is_error: true,
                result: Some("model unavailable".into()),
                turn: None
            }]
        );
    }

    #[test]
    fn warnings_become_notices() {
        let cases = [
            (
                note("warning", json!({"message": "slow"})),
                NoticeLevel::Warn,
                "codex: slow",
            ),
            (
                note("guardianWarning", json!({"message": "careful"})),
                NoticeLevel::Warn,
                "codex: careful",
            ),
            (
                note(
                    "configWarning",
                    json!({"summary": "unknown key x", "details": null}),
                ),
                NoticeLevel::Warn,
                "codex configuration: unknown key x",
            ),
            (
                note(
                    "configWarning",
                    json!({"summary": "unknown key x", "details": "line 3"}),
                ),
                NoticeLevel::Warn,
                "codex configuration: unknown key x (line 3)",
            ),
            (
                note("deprecationNotice", json!({"summary": "old flag"})),
                NoticeLevel::Info,
                "codex: old flag",
            ),
            (
                note(
                    "mcpServer/startupStatus/updated",
                    json!({"name": "a", "status": "failed", "error": "spawn failed", "failureReason": null}),
                ),
                NoticeLevel::Warn,
                "codex could not start the MCP server a: spawn failed",
            ),
            (
                note(
                    "mcpServer/startupStatus/updated",
                    json!({"name": "a", "status": "failed", "error": null, "failureReason": "no binary"}),
                ),
                NoticeLevel::Warn,
                "codex could not start the MCP server a: no binary",
            ),
        ];
        for (line, level, text) in cases {
            let mut codec = codec();
            assert_eq!(
                codec.on_stdout(&line).events,
                [
                    E::Notice {
                        level,
                        text: text.into()
                    },
                    raw_of(&line)
                ],
                "{line}"
            );
        }
        let ready = note(
            "mcpServer/startupStatus/updated",
            json!({"name": "a", "status": "ready", "error": null}),
        );
        assert_eq!(codec().on_stdout(&ready).events, [raw_of(&ready)]);
    }

    #[test]
    fn a_turn_that_is_not_in_flight_is_not_completed() {
        let mut codec = codec();
        let out = turn_completed(&mut codec, "u", "completed", Value::Null);
        assert!(matches!(out.as_slice(), [E::Raw { .. }]));
        started(&mut codec, "u1");
        let out = turn_completed(&mut codec, "other", "completed", Value::Null);
        assert!(matches!(out.as_slice(), [E::Raw { .. }]));
        let out = turn_completed(&mut codec, "u1", "completed", Value::Null);
        assert!(matches!(out.as_slice(), [E::TurnCompleted { .. }]));
    }

    fn usage(codec: &mut CodexCodec, input: u64, output: u64) {
        codec.on_stdout(&note(
            "thread/tokenUsage/updated",
            json!({"tokenUsage": {"total": {"inputTokens": input, "outputTokens": output}}}),
        ));
    }

    #[test]
    fn usage_is_the_growth_and_never_underflows() {
        let mut codec = codec();
        started(&mut codec, "a");
        usage(&mut codec, 100, 10);
        let out = turn_completed(&mut codec, "a", "completed", Value::Null);
        assert_eq!(
            out[0],
            E::Usage {
                input_tokens: 100,
                output_tokens: 10,
                cost_usd: None,
                context_tokens: None,
                context_window: None,
            }
        );
        started(&mut codec, "b");
        usage(&mut codec, 50, 5);
        let out = turn_completed(&mut codec, "b", "completed", Value::Null);
        assert!(matches!(out.as_slice(), [E::TurnCompleted { .. }]));
        started(&mut codec, "c");
        usage(&mut codec, 80, 5);
        let out = turn_completed(&mut codec, "c", "completed", Value::Null);
        assert_eq!(
            out[0],
            E::Usage {
                input_tokens: 30,
                output_tokens: 0,
                cost_usd: None,
                context_tokens: None,
                context_window: None,
            }
        );
    }

    #[test]
    fn a_delta_for_an_unknown_item_is_partial_text_only() {
        let mut codec = codec();
        started(&mut codec, "u");
        let start = item_note(
            "item/started",
            &json!({"type": "agentMessage", "id": "m", "text": ""}),
        );
        assert_eq!(codec.on_stdout(&start).events, [raw_of(&start)]);
        let delta = |id: &str, text: &str| {
            note(
                "item/agentMessage/delta",
                json!({"itemId": id, "delta": text}),
            )
        };
        assert_eq!(
            codec.on_stdout(&delta("zzz", "ignored")).events,
            [E::AssistantText {
                text: "ignored".into(),
                partial: true
            }]
        );
        codec.on_stdout(&delta("m", "abc"));
        let out = turn_completed(&mut codec, "u", "interrupted", Value::Null);
        assert_eq!(
            out,
            [
                E::AssistantText {
                    text: "abc".into(),
                    partial: false
                },
                E::TurnCompleted {
                    is_error: true,
                    result: None,
                    turn: None
                }
            ]
        );
    }

    #[test]
    fn an_empty_final_message_is_raw() {
        let mut codec = codec();
        let line = item_note(
            "item/completed",
            &json!({"type": "agentMessage", "id": "m", "text": ""}),
        );
        assert_eq!(codec.on_stdout(&line).events, [raw_of(&line)]);
    }

    #[test]
    fn odd_lines_pass_through() {
        let mut codec = codec();
        let unknown = note("thread/realtime/foo", json!({"a": 1}));
        assert_eq!(codec.on_stdout(&unknown).events, [raw_of(&unknown)]);
        for line in ["[1,2]", r#"{"x":1}"#] {
            assert_eq!(codec.on_stdout(line).events, [raw_of(line)]);
        }
        let out = codec.on_stdout("not json").events;
        match out.as_slice() {
            [E::BackendError { message }] => {
                assert!(message.starts_with("unparseable codex output"))
            }
            other => panic!("{other:?}"),
        }
    }

    // ---- the codec's side of the conversation ----

    const INITIALIZED: &str =
        r#"{"id":1,"result":{"userAgent":"h7/0.162.1 (x) y","codexHome":"REDACTED_PATH"}}"#;
    const THREAD_STARTED: &str =
        r#"{"id":2,"result":{"thread":{"id":"t1"},"model":"gpt-6-astra"}}"#;

    fn parsed(lines: &[String]) -> Vec<Value> {
        lines.iter().map(|l| json_of(l)).collect()
    }

    fn ready() -> CodexCodec {
        let mut codec = codec();
        codec.start();
        codec.on_stdout(INITIALIZED);
        codec.on_stdout(THREAD_STARTED);
        codec
    }

    /// The `turn/start` params `codec` writes for `text`.
    fn turn_params(codec: &mut CodexCodec, text: &str) -> Value {
        let lines = codec.user_message(text).lines;
        let line = lines
            .iter()
            .find(|l| l.contains("\"turn/start\""))
            .unwrap_or_else(|| panic!("no turn/start in {lines:?}"));
        json_of(line)["params"].clone()
    }

    fn finish_turn(codec: &mut CodexCodec) {
        started(codec, "u1");
        turn_completed(codec, "u1", "completed", Value::Null);
    }

    #[test]
    fn a_set_model_is_sent_with_every_later_turn_only() {
        let mut codec = ready();
        let first = turn_params(&mut codec, "one");
        assert!(first.get("model").is_none(), "{first}");
        finish_turn(&mut codec);
        assert_eq!(
            codec.set_model("gpt-x").unwrap().lines,
            Vec::<String>::new()
        );
        let second = turn_params(&mut codec, "two");
        assert_eq!(second["model"], "gpt-x");
        assert!(second.get("approvalPolicy").is_none(), "{second}");
        finish_turn(&mut codec);
        assert_eq!(turn_params(&mut codec, "three")["model"], "gpt-x");
    }

    #[test]
    fn a_switch_during_a_turn_waits_for_the_next_turn_start() {
        let mut codec = ready();
        let first = turn_params(&mut codec, "one");
        assert!(first.get("model").is_none());
        // The turn is in flight: the switch writes nothing and the queued
        // message starts with it when the turn ends.
        assert!(codec.set_model("gpt-x").unwrap().lines.is_empty());
        assert!(codec.user_message("two").lines.is_empty());
        started(&mut codec, "u1");
        let out = codec.on_stdout(&note(
            "turn/completed",
            json!({"threadId": "t", "turn": {"id": "u1", "items": [], "status": "completed", "error": null}}),
        ));
        let line = out.lines.iter().find(|l| l.contains("turn/start")).unwrap();
        assert_eq!(json_of(line)["params"]["model"], "gpt-x");
    }

    #[test]
    fn a_mode_maps_onto_the_policy_pair() {
        let cases = [
            ("default", "on-request", "workspaceWrite"),
            ("read-only", "untrusted", "readOnly"),
            ("full-access", "never", "dangerFullAccess"),
        ];
        for (mode, approval, sandbox) in cases {
            let mut codec = ready();
            let out = codec.set_mode(mode).unwrap();
            assert!(out.lines.is_empty() && out.events.is_empty(), "{mode}");
            let params = turn_params(&mut codec, "hi");
            assert_eq!(params["approvalPolicy"], approval, "{mode}");
            assert_eq!(params["sandboxPolicy"], json!({"type": sandbox}), "{mode}");
        }
    }

    #[test]
    fn an_unknown_mode_is_refused_and_changes_nothing() {
        let mut codec = ready();
        codec.set_mode("read-only").unwrap();
        for bad in ["bypassPermissions", "plan", "acceptEdits", "nope"] {
            let out = codec.set_mode(bad).unwrap();
            let [E::Notice { level, text }] = &out.events[..] else {
                panic!("{bad}: {:?}", out.events)
            };
            assert_eq!(*level, NoticeLevel::Warn);
            assert!(text.contains("unknown mode"), "{text}");
        }
        let params = turn_params(&mut codec, "hi");
        assert_eq!(params["approvalPolicy"], "untrusted");
        assert_eq!(params["sandboxPolicy"], json!({"type": "readOnly"}));
    }

    #[test]
    fn a_switch_keeps_the_threads_model_in_session_started() {
        let mut codec = codec();
        codec.start();
        codec.on_stdout(INITIALIZED);
        codec.set_model("gpt-x").unwrap();
        let out = codec.on_stdout(THREAD_STARTED);
        assert!(
            matches!(&out.events[0], E::SessionStarted { model: Some(m), .. } if m != "gpt-x"),
            "{:?}",
            out.events
        );
    }

    #[test]
    fn model_list_is_asked_once_and_fills_the_cache() {
        let cache = ModelCache::default();
        let mut codec = codec().with_model_cache(cache.clone());
        codec.start();
        codec.on_stdout(INITIALIZED);
        let out = codec.on_stdout(THREAD_STARTED);
        let list = out
            .lines
            .iter()
            .find(|l| l.contains("model/list"))
            .unwrap_or_else(|| panic!("{:?}", out.lines));
        let id = json_of(list)["id"].clone();
        assert!(cache.get().is_none());
        codec.on_stdout(
            &json!({"id": id, "result": {"data": [
                {"id": "m-1", "hidden": false}, {"id": "m-hidden", "hidden": true}, {"model": "m-2"}
            ]}})
            .to_string(),
        );
        assert_eq!(cache.get(), Some(&["m-1", "m-2"][..]));
        // A second session of the same backend does not ask again.
        let mut again = CodexCodec::new(options(NEVER)).with_model_cache(cache);
        again.start();
        again.on_stdout(INITIALIZED);
        let out = again.on_stdout(THREAD_STARTED);
        assert!(!out.lines.iter().any(|l| l.contains("model/list")));
    }

    #[test]
    fn a_failed_model_list_keeps_the_fallback() {
        let cache = ModelCache::default();
        let mut codec = codec().with_model_cache(cache.clone());
        codec.start();
        codec.on_stdout(INITIALIZED);
        let out = codec.on_stdout(THREAD_STARTED);
        let list = out.lines.iter().find(|l| l.contains("model/list")).unwrap();
        let id = json_of(list)["id"].clone();
        codec.on_stdout(&json!({"id": id, "error": {"code": -1, "message": "no"}}).to_string());
        assert!(cache.get().is_none());
    }

    #[test]
    fn versions_are_read_from_the_user_agent() {
        let cases = [
            (
                "h7-research/0.162.1 (Windows 10.0.22631; x86_64) vscode/1.149.0 (h7-research; 0.0.0)",
                Some((0, 162, 1)),
            ),
            ("h7/0.163.0-alpha.2 (x)", Some((0, 163, 0))),
            ("h7/1.2 (x)", None),
            ("no slash", None),
            ("", None),
        ];
        for (agent, version) in cases {
            assert_eq!(codex_version(agent), version, "{agent}");
        }
    }

    fn replayed(transcript: &str, policy: Policy) -> (Vec<E>, Vec<String>) {
        replay(transcript, policy)
    }

    #[test]
    fn the_codec_writes_what_the_recorded_client_wrote() {
        let (multi, _) = replayed(MULTI_TRANSCRIPT, NEVER);
        let (approval, _) = replayed(APPROVAL_TRANSCRIPT, UNTRUSTED);
        for events in [&multi, &approval] {
            let first = events.iter().find(|e| !matches!(e, E::Raw { .. })).unwrap();
            assert_eq!(
                first,
                &E::SessionStarted {
                    backend: "codex".into(),
                    model: Some("gpt-6-astra".into()),
                    // Recorded with ephemeral threads: nothing to resume.
                    backend_session_id: None,
                }
            );
        }
        let request = approval
            .iter()
            .position(|e| matches!(e, E::ApprovalRequested { .. }))
            .expect("an approval request");
        match &approval[request] {
            E::ApprovalRequested {
                id,
                tool,
                kind: ToolKind::Shell,
                input,
            } => {
                assert_eq!((id.as_str(), tool.as_str()), ("0", "commandExecution"));
                assert!(input["command"].as_str().unwrap().contains("Set-Content"));
            }
            other => panic!("{other:?}"),
        }
        let call = approval
            .iter()
            .position(|e| {
                matches!(
                    e,
                    E::ToolCall {
                        kind: ToolKind::Shell,
                        ..
                    }
                )
            })
            .unwrap();
        let result = approval
            .iter()
            .position(|e| matches!(e, E::ToolResult { .. }))
            .unwrap();
        assert!(call < request && request < result);
        assert!(
            !approval
                .iter()
                .any(|e| matches!(e, E::ApprovalResolved { .. }))
        );
    }

    #[test]
    fn a_message_sent_before_the_handshake_waits_for_the_thread() {
        let mut codec = codec();
        codec.start();
        assert_eq!(codec.user_message("hi"), CodecOutput::default());
        let out = codec.on_stdout(INITIALIZED);
        let lines = parsed(&out.lines);
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0], json!({"method": "initialized"}));
        assert_eq!(lines[1]["id"], 2);
        assert_eq!(lines[1]["method"], "thread/start");
        // Persistent by default, so the session can be resumed.
        assert_eq!(lines[1]["params"]["ephemeral"], false);
        assert!(lines[1]["params"].get("model").is_none());
        let out = codec.on_stdout(THREAD_STARTED);
        assert!(matches!(out.events[0], E::SessionStarted { .. }));
        assert_eq!(
            parsed(&out.lines),
            [json!({"id": 3, "method": "turn/start", "params": {
                "threadId": "t1", "input": [{"type": "text", "text": "hi"}]}})]
        );
    }

    #[test]
    fn the_session_instruction_goes_in_developer_instructions() {
        let mut told = CodexCodec::new(CodexOptions {
            instructions: Some("You are running inside H7".into()),
            ..options(NEVER)
        });
        told.start();
        let lines = parsed(&told.on_stdout(INITIALIZED).lines);
        assert_eq!(
            lines[1]["params"]["developerInstructions"],
            "You are running inside H7"
        );
        let mut plain = codec();
        plain.start();
        let lines = parsed(&plain.on_stdout(INITIALIZED).lines);
        assert!(lines[1]["params"].get("developerInstructions").is_none());
    }

    #[test]
    fn h7_builtin_tools_are_of_kind_tunnel() {
        let call = |tool: &str| json!({"type": "mcpToolCall", "server": "h7", "tool": tool});
        assert_eq!(item_kind(&call("h7_ask")), Some(ToolKind::Tunnel));
        assert_eq!(item_kind(&call("echo")), Some(ToolKind::Plugin));
    }

    #[test]
    fn an_ephemeral_thread_reports_no_token() {
        let mut codec = CodexCodec::new(CodexOptions {
            ephemeral: true,
            ..options(NEVER)
        });
        codec.start();
        let out = codec.on_stdout(INITIALIZED);
        assert_eq!(parsed(&out.lines)[1]["params"]["ephemeral"], true);
        let out = codec.on_stdout(THREAD_STARTED);
        assert!(matches!(
            &out.events[0],
            E::SessionStarted {
                backend_session_id: None,
                ..
            }
        ));
    }

    /// The `thread/resume` line, built from the app-server schema (unrecorded).
    #[test]
    fn a_resumed_session_sends_thread_resume_with_the_saved_model() {
        let mut codec = CodexCodec::new(CodexOptions {
            resume: Some("t1".into()),
            ..options(Policy {
                approval_policy: "on-request",
                sandbox: "workspace-write",
            })
        });
        codec.model = Some("gpt-6-astra".into());
        codec.start();
        assert_eq!(codec.user_message("hi"), CodecOutput::default());
        let out = codec.on_stdout(INITIALIZED);
        let lines = parsed(&out.lines);
        assert_eq!(
            lines[1],
            json!({"id": 2, "method": "thread/resume", "params": {"threadId": "t1",
                "cwd": "REDACTED_PATH", "approvalPolicy": "on-request",
                "sandbox": "workspace-write", "model": "gpt-6-astra"}})
        );
        let out = codec.on_stdout(
            r#"{"id":2,"result":{"thread":{"id":"t1","turns":[{"id":"old"}]},"model":"gpt-6-astra"}}"#,
        );
        assert_eq!(
            out.events[0],
            E::SessionStarted {
                backend: "codex".into(),
                model: Some("gpt-6-astra".into()),
                backend_session_id: Some("t1".into()),
            }
        );
        // From there as after `thread/start`: the waiting message runs.
        let lines = parsed(&out.lines);
        let turn = lines.iter().find(|l| l["method"] == "turn/start").unwrap();
        assert_eq!(turn["params"]["threadId"], "t1");
    }

    #[test]
    fn a_failed_thread_resume_ends_the_process() {
        let mut codec = CodexCodec::new(CodexOptions {
            resume: Some("gone".into()),
            ..options(NEVER)
        });
        codec.start();
        codec.on_stdout(INITIALIZED);
        let out = codec.on_stdout(
            r#"{"id":2,"error":{"code":-32600,"message":"no rollout found for thread id gone"}}"#,
        );
        assert!(out.stop);
        assert!(matches!(
            &out.events[0],
            E::BackendError { message } if message.contains("could not resume thread gone")
        ));
    }

    #[test]
    fn a_second_message_waits_for_the_turn_to_end() {
        let mut codec = ready();
        assert_eq!(codec.user_message("one").lines.len(), 1);
        assert_eq!(codec.user_message("two"), CodecOutput::default());
        started(&mut codec, "u1");
        let line = note(
            "turn/completed",
            json!({"threadId": "t1", "turn": {"id": "u1", "items": [], "status": "completed"}}),
        );
        let out = codec.on_stdout(&line);
        let lines = parsed(&out.lines);
        assert_eq!(lines.len(), 1);
        assert_eq!(lines[0]["params"]["input"][0]["text"], "two");
    }

    #[test]
    fn an_old_codex_is_refused() {
        let mut codec = codec();
        codec.start();
        codec.user_message("waiting");
        let out = codec.on_stdout(r#"{"id":1,"result":{"userAgent":"h7/0.135.0 (x)"}}"#);
        assert!(out.stop);
        assert!(out.lines.is_empty());
        let text = match &out.events[0] {
            E::BackendError { message } => message.clone(),
            other => panic!("{other:?}"),
        };
        assert!(
            text.contains("0.135.0") && text.contains("older than 0.162.0"),
            "{text}"
        );
        let failed = E::TurnCompleted {
            is_error: true,
            result: Some(text.clone()),
            turn: None,
        };
        assert_eq!(out.events[1..], std::slice::from_ref(&failed)[..]);
        let later = codec.user_message("again");
        assert_eq!(later.events, [failed]);
        assert!(later.lines.is_empty());
    }

    #[test]
    fn an_unreadable_version_is_noticed_and_accepted() {
        let mut codec = codec();
        codec.start();
        let out = codec.on_stdout(r#"{"id":1,"result":{"userAgent":"weird"}}"#);
        assert!(matches!(
            out.events[0],
            E::Notice {
                level: NoticeLevel::Warn,
                ..
            }
        ));
        assert!(matches!(out.events[1], E::Raw { .. }));
        assert_eq!(out.lines.len(), 2);
        assert!(!out.stop);
    }

    #[test]
    fn a_failed_thread_start_ends_the_session() {
        let expected = "codex could not start a session: not signed in. If you are not signed in, run `codex login`.";
        let error = |id: u64| {
            format!(r#"{{"id":{id},"error":{{"code":-32000,"message":"not signed in"}}}}"#)
        };
        let mut codec = codec();
        codec.start();
        codec.on_stdout(INITIALIZED);
        let out = codec.on_stdout(&error(2));
        assert_eq!(
            out.events,
            [E::BackendError {
                message: expected.into()
            }]
        );
        assert!(out.stop);
        let mut codec = self::codec();
        codec.start();
        let out = codec.on_stdout(&error(1));
        assert_eq!(
            out.events,
            [E::BackendError {
                message: expected.into()
            }]
        );
        assert!(out.stop && out.lines.is_empty());
    }

    #[test]
    fn a_failed_turn_start_fails_only_that_turn() {
        let mut codec = ready();
        codec.user_message("one");
        codec.user_message("two");
        let line = r#"{"id":3,"error":{"code":-1,"message":"nope"}}"#;
        let out = codec.on_stdout(line);
        assert_eq!(
            out.events,
            [
                E::TurnCompleted {
                    is_error: true,
                    result: Some("nope".into()),
                    turn: None
                },
                raw_of(line)
            ]
        );
        let lines = parsed(&out.lines);
        assert_eq!(lines.len(), 1);
        assert_eq!(lines[0]["params"]["input"][0]["text"], "two");
        assert!(!out.stop);
    }

    #[test]
    fn interrupt_before_the_turn_id_is_known_is_sent_once_it_is() {
        for via_started in [false, true] {
            let mut codec = ready();
            codec.user_message("hi");
            assert_eq!(codec.interrupt(), Some(CodecOutput::default()));
            let out = if via_started {
                codec.on_stdout(&note(
                    "turn/started",
                    json!({"threadId": "t1", "turn": {"id": "u1", "status": "inProgress"}}),
                ))
            } else {
                codec.on_stdout(r#"{"id":3,"result":{"turn":{"id":"u1"}}}"#)
            };
            assert_eq!(
                parsed(&out.lines),
                [json!({"id": 4, "method": "turn/interrupt",
                    "params": {"threadId": "t1", "turnId": "u1"}})]
            );
            // Only once.
            let again = codec.on_stdout(&note("turn/started", json!({"turn": {"id": "u1"}})));
            assert!(again.lines.is_empty());
        }
    }

    fn request(id: Value, method: &str, params: Value) -> String {
        json!({"id": id, "method": method, "params": params}).to_string()
    }

    fn command_request(id: Value) -> String {
        request(
            id,
            "item/commandExecution/requestApproval",
            json!({"command": "x"}),
        )
    }

    #[test]
    fn interrupt_cancels_pending_approvals_first() {
        let mut codec = ready();
        codec.user_message("hi");
        started(&mut codec, "u1");
        codec.on_stdout(&command_request(json!(0)));
        codec.on_stdout(&command_request(json!("b")));
        let out = codec.interrupt().unwrap();
        assert!(out.events.is_empty());
        let lines = parsed(&out.lines);
        assert_eq!(lines[0], json!({"id": 0, "result": {"decision": "cancel"}}));
        assert_eq!(
            lines[1],
            json!({"id": "b", "result": {"decision": "cancel"}})
        );
        assert_eq!(lines[2]["method"], "turn/interrupt");
        assert_eq!(lines.len(), 3);
        assert_eq!(codec.approval("0", true), CodecOutput::default());
        let resolved = note(
            "serverRequest/resolved",
            json!({"threadId": "t1", "requestId": 0}),
        );
        assert_eq!(codec.on_stdout(&resolved).events, [raw_of(&resolved)]);
    }

    #[test]
    fn interrupt_drops_a_message_that_was_never_sent() {
        let mut codec = codec();
        codec.start();
        codec.user_message("hi");
        let out = codec.interrupt().unwrap();
        assert_eq!(
            out.events,
            [E::TurnCompleted {
                is_error: true,
                result: None,
                turn: None
            }]
        );
        codec.on_stdout(INITIALIZED);
        let out = codec.on_stdout(THREAD_STARTED);
        assert!(out.lines.is_empty());
    }

    #[test]
    fn interrupt_with_nothing_running_writes_nothing() {
        assert_eq!(ready().interrupt(), Some(CodecOutput::default()));
    }

    #[test]
    fn approval_answers_keep_the_id_type() {
        let mut codec = ready();
        codec.on_stdout(&command_request(json!(7)));
        codec.on_stdout(&command_request(json!("x-1")));
        let out = codec.approval("7", true);
        assert_eq!(
            parsed(&out.lines),
            [json!({"id": 7, "result": {"decision": "accept"}})]
        );
        let out = codec.approval("x-1", false);
        assert_eq!(
            parsed(&out.lines),
            [json!({"id": "x-1", "result": {"decision": "decline"}})]
        );
        assert_eq!(codec.approval("7", true), CodecOutput::default());
        assert_eq!(codec.approval("x-1", true), CodecOutput::default());
    }

    #[test]
    fn a_command_approval_is_always_shell() {
        let cases = [
            (
                Some(json!([{"type": "read", "name": "a"}])),
                ToolKind::Shell,
            ),
            (Some(json!([{"type": "search"}])), ToolKind::Shell),
            (None, ToolKind::Shell),
        ];
        for (actions, expected) in cases {
            let mut codec = ready();
            let mut params = json!({"command": "x"});
            if let Some(actions) = actions {
                params["commandActions"] = actions;
            }
            let out = codec.on_stdout(&request(
                json!(1),
                "item/commandExecution/requestApproval",
                params.clone(),
            ));
            assert_eq!(
                out.events,
                [E::ApprovalRequested {
                    id: "1".into(),
                    tool: "commandExecution".into(),
                    kind: expected,
                    input: params
                }]
            );
            assert!(out.lines.is_empty());
        }
    }

    #[test]
    fn a_file_change_approval_is_an_edit_with_its_changes() {
        let mut codec = ready();
        let change = json!({"path": "a.txt", "kind": {"type": "add"}, "diff": "hi"});
        codec.on_stdout(&item_note(
            "item/started",
            &json!({"type": "fileChange", "id": "f1", "changes": [change], "status": "inProgress"}),
        ));
        let params = json!({"threadId": "t1", "itemId": "f1", "turnId": "u1"});
        let out = codec.on_stdout(&request(
            json!(4),
            "item/fileChange/requestApproval",
            params.clone(),
        ));
        let mut input = params.clone();
        input["changes"] = json!([change]);
        assert_eq!(
            out.events,
            [E::ApprovalRequested {
                id: "4".into(),
                tool: "fileChange".into(),
                kind: ToolKind::Edit,
                input
            }]
        );
        let unknown = json!({"threadId": "t1", "itemId": "zz"});
        let out = codec.on_stdout(&request(
            json!(5),
            "item/fileChange/requestApproval",
            unknown.clone(),
        ));
        assert!(matches!(&out.events[0], E::ApprovalRequested { input, .. } if *input == unknown));
    }

    #[test]
    fn a_withdrawn_approval_is_resolved_as_denied() {
        let mut codec = ready();
        codec.on_stdout(&command_request(json!(0)));
        let line = note(
            "serverRequest/resolved",
            json!({"threadId": "t1", "requestId": 0}),
        );
        assert_eq!(
            codec.on_stdout(&line).events,
            [E::ApprovalResolved {
                id: "0".into(),
                approved: false
            }]
        );
        assert_eq!(codec.on_stdout(&line).events, [raw_of(&line)]);
    }

    /// An elicitation request from `server`, as Codex words its question
    /// before an MCP tool call (`McpServerElicitationRequestParams`; the
    /// `_meta` keys are those in codex-cli 0.162.1).
    fn elicitation(server: &str) -> String {
        request(
            json!(7),
            "mcpServer/elicitation/request",
            json!({"threadId": "t1", "turnId": "u1", "serverName": server, "mode": "form",
                "message": "Allow the h7 MCP server to run tool \"note_add\"?",
                "requestedSchema": {"type": "object", "properties": {}},
                "_meta": {"codex_approval_kind": "mcp_tool_call", "tool_title": "note_add",
                    "tool_params": {"text": "x"}}}),
        )
    }

    /// Codex asking before a plugin tool call is accepted at once and is no
    /// approval: H7 asks itself when the call reaches the bridge.
    #[test]
    fn an_elicitation_from_h7s_server_is_accepted_without_an_approval() {
        let mut codec = ready();
        let line = elicitation("h7");
        let out = codec.on_stdout(&line);
        assert_eq!(out.events, [raw_of(&line)]);
        assert_eq!(
            parsed(&out.lines),
            [json!({"id": 7, "result": {"action": "accept", "content": null}})]
        );
        // Nothing is left pending: an interrupt cancels nothing.
        codec.user_message("hi");
        started(&mut codec, "u1");
        let lines = parsed(&codec.interrupt().unwrap().lines);
        assert_eq!(lines.len(), 1);
        assert_eq!(lines[0]["method"], "turn/interrupt");
    }

    #[test]
    fn an_elicitation_from_another_server_is_still_refused() {
        let mut codec = ready();
        let out = codec.on_stdout(&elicitation("other"));
        assert!(matches!(&out.events[0], E::Notice { .. }));
        assert_eq!(
            parsed(&out.lines),
            [json!({"id": 7, "error": {"code": -32601,
                "message": "h7 does not support mcpServer/elicitation/request"}})]
        );
    }

    #[test]
    fn an_unsupported_request_gets_an_error_reply_and_a_notice() {
        let methods = [
            "item/permissions/requestApproval",
            "item/tool/requestUserInput",
            "mcpServer/elicitation/request",
            "item/tool/call",
            "execCommandApproval",
            "applyPatchApproval",
            "something/new",
        ];
        for method in methods {
            let mut codec = ready();
            let line = request(json!(9), method, json!({}));
            let out = codec.on_stdout(&line);
            assert_eq!(
                out.events,
                [
                    E::Notice {
                        level: NoticeLevel::Warn,
                        text: format!(
                            "codex asked for {method}, which H7 does not support; refused"
                        )
                    },
                    raw_of(&line)
                ]
            );
            assert_eq!(
                parsed(&out.lines),
                [
                    json!({"id": 9, "error": {"code": -32601, "message": format!("h7 does not support {method}")}})
                ]
            );
        }
    }

    #[test]
    fn responses_to_unknown_ids_are_raw() {
        let mut codec = ready();
        for line in [
            r#"{"id":99,"result":{}}"#,
            r#"{"id":"x","result":{}}"#,
            r#"{"id":98,"error":{"message":"m"}}"#,
        ] {
            let out = codec.on_stdout(line);
            assert_eq!(out.events, [raw_of(line)]);
            assert!(out.lines.is_empty());
        }
    }

    #[test]
    fn an_error_response_to_an_interrupt_is_raw() {
        let mut codec = ready();
        codec.user_message("hi");
        started(&mut codec, "u1");
        let out = codec.interrupt().unwrap();
        assert_eq!(parsed(&out.lines)[0]["id"], 4);
        let line = r#"{"id":4,"error":{"code":-1,"message":"already done"}}"#;
        let out = codec.on_stdout(line);
        assert_eq!(out.events, [raw_of(line)]);
        assert!(!out.stop);
    }

    #[test]
    fn no_line_has_a_jsonrpc_member() {
        let mut lines = replayed(MULTI_TRANSCRIPT, NEVER).1;
        lines.extend(replayed(APPROVAL_TRANSCRIPT, UNTRUSTED).1);
        let mut codec = ready();
        codec.user_message("hi");
        started(&mut codec, "u1");
        codec.on_stdout(&command_request(json!(1)));
        lines.extend(codec.approval("1", true).lines);
        lines.extend(codec.on_stdout(&request(json!(2), "x/y", json!({}))).lines);
        lines.extend(codec.interrupt().unwrap().lines);
        assert!(lines.len() > 10);
        for line in lines {
            let value = json_of(&line);
            assert!(
                value.is_object() && value.get("jsonrpc").is_none(),
                "{line}"
            );
        }
    }
}

#[cfg(test)]
mod backend_tests {
    use std::sync::Arc;
    use std::time::Instant;

    use h7_protocol::event::{AgentEvent as E, NoticeLevel, ToolKind};
    use h7_protocol::test_support::TempHome;
    use serde_json::json;

    use super::*;
    use crate::backend::{AgentCommand, BackendRegistry, testing};
    use crate::session::SessionManager;
    use h7_protocol::methods::SessionCreateParams;

    // ---- policy_for -------------------------------------------------

    #[test]
    fn policy_for_maps_every_mode() {
        let rows: [(Option<&str>, &str, &str); 7] = [
            (None, "on-request", "workspace-write"),
            (Some("default"), "on-request", "workspace-write"),
            (Some("acceptEdits"), "on-request", "workspace-write"),
            (Some("read-only"), "untrusted", "read-only"),
            (Some("plan"), "untrusted", "read-only"),
            (Some("full-access"), "never", "danger-full-access"),
            (Some("bypassPermissions"), "never", "danger-full-access"),
        ];
        for (mode, approval_policy, sandbox) in rows {
            assert_eq!(
                policy_for(mode),
                Ok(Policy {
                    approval_policy,
                    sandbox
                }),
                "{mode:?}"
            );
        }
        assert_eq!(
            policy_for(Some("dontAsk")),
            Err(
                "unknown permission mode `dontAsk` for codex: use default, read-only or full-access"
                    .to_owned()
            )
        );
    }

    // ---- codex_args -------------------------------------------------

    fn server(command: &str, args: &[&str]) -> McpServer {
        McpServer {
            name: "h7".into(),
            command: command.into(),
            args: args.iter().map(|a| (*a).to_owned()).collect(),
            env: Vec::new(),
            tool_timeout_secs: None,
        }
    }

    #[test]
    fn codex_args_writes_the_env_table_one_key_per_override_then_the_timeout() {
        let mut one = server("/bin/h7", &["mcp-bridge"]);
        one.env = vec![
            ("H7_HOME".into(), "C:\\h 7\\home".into()),
            ("H7_SESSION".into(), "s1".into()),
        ];
        one.tool_timeout_secs = Some(130);
        let args = codex_args(&[one]).unwrap();
        assert_eq!(
            &args[5..],
            [
                "-c",
                "mcp_servers.h7.env.H7_HOME=\"C:\\\\h 7\\\\home\"",
                "-c",
                "mcp_servers.h7.env.H7_SESSION=\"s1\"",
                "-c",
                "mcp_servers.h7.tool_timeout_sec=130",
            ]
        );
    }

    #[test]
    fn codex_args_refuses_an_env_key_that_is_not_a_bare_toml_key() {
        let mut one = server("/bin/h7", &[]);
        one.env = vec![("A.B".into(), "x".into())];
        assert_eq!(
            codex_args(&[one]).unwrap_err(),
            "the MCP server h7 has an environment variable name that cannot be a TOML key: A.B"
        );
    }

    #[test]
    fn the_bridge_is_given_to_codex_as_h7s_server_with_its_session() {
        let launch = crate::backend::McpLaunch {
            command: "/bin/h7".into(),
            args: vec!["mcp-bridge".into()],
            env: vec![("H7_HOME".into(), "/home/h".into())],
        }
        .for_session("s1", "k1");
        assert_eq!(bridge_servers(None), []);
        let tools = PluginTools {
            launch: None,
            host: Some(crate::backend::stub_host()),
            builtins: None,
        };
        assert_eq!(bridge_servers(Some(&tools)), []);
        let tools = PluginTools {
            launch: Some(launch),
            host: Some(crate::backend::stub_host()),
            builtins: None,
        };
        let servers = bridge_servers(Some(&tools));
        assert_eq!(
            codex_args(&servers).unwrap(),
            [
                "app-server",
                "-c",
                "mcp_servers.h7.command=\"/bin/h7\"",
                "-c",
                "mcp_servers.h7.args=[\"mcp-bridge\"]",
                "-c",
                "mcp_servers.h7.env.H7_HOME=\"/home/h\"",
                "-c",
                "mcp_servers.h7.env.H7_SESSION=\"s1\"",
                "-c",
                "mcp_servers.h7.env.H7_BRIDGE_TOKEN=\"k1\"",
                "-c",
                "mcp_servers.h7.tool_timeout_sec=1900",
            ]
        );
    }

    #[test]
    fn codex_args_without_servers_is_app_server() {
        assert_eq!(codex_args(&[]).unwrap(), ["app-server"]);
    }

    #[test]
    fn codex_args_writes_toml_strings() {
        let args = codex_args(&[server(
            "/opt/h7 bin/h7",
            &["mcp-bridge", "--session", "s\"1"],
        )])
        .unwrap();
        assert_eq!(
            args,
            [
                "app-server",
                "-c",
                "mcp_servers.h7.command=\"/opt/h7 bin/h7\"",
                "-c",
                "mcp_servers.h7.args=[\"mcp-bridge\", \"--session\", \"s\\\"1\"]",
            ]
        );
    }

    #[test]
    fn codex_args_escapes_backslashes_and_control_characters() {
        let args = codex_args(&[server("C:\\Program Files\\h7.exe", &["a\nb\u{7f}"])]).unwrap();
        assert_eq!(
            args[2],
            "mcp_servers.h7.command=\"C:\\\\Program Files\\\\h7.exe\""
        );
        assert_eq!(args[4], "mcp_servers.h7.args=[\"a\\u000Ab\\u007F\"]");
    }

    #[cfg(unix)]
    #[test]
    fn codex_args_refuses_a_path_that_is_not_unicode() {
        use std::os::unix::ffi::OsStringExt;
        let command = PathBuf::from(OsString::from_vec(vec![b'/', 0xff]));
        let error = codex_args(&[McpServer {
            name: "h7".into(),
            command,
            args: vec![],
            env: vec![],
            tool_timeout_secs: None,
        }])
        .unwrap_err();
        assert_eq!(
            error,
            "the MCP server h7 has a path that is not valid Unicode"
        );
    }

    // ---- resolve ----------------------------------------------------

    #[test]
    fn a_fixed_program_wins() {
        let program = Path::new("/somewhere/codex");
        assert_eq!(
            resolve(Some(program), Some("/elsewhere".into())).unwrap(),
            program
        );
    }

    #[test]
    fn a_missing_env_path_is_an_error() {
        let error = resolve(None, Some("/no/such/codex-binary".into())).unwrap_err();
        assert_eq!(
            error.to_string(),
            format!(
                "{CODEX_BIN_ENV} points at {}, which does not exist",
                Path::new("/no/such/codex-binary").display()
            )
        );
    }

    #[test]
    fn an_existing_env_path_is_used() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("codex");
        std::fs::write(&file, b"").unwrap();
        assert_eq!(resolve(None, Some(file.clone().into())).unwrap(), file);
    }

    #[test]
    fn an_empty_env_value_falls_through_to_path() {
        // Whether `codex` is installed here or not, the answer comes from PATH.
        match resolve(None, Some(OsString::new())) {
            Ok(_) => {}
            Err(error) => assert!(error.to_string().contains("not found on PATH"), "{error}"),
        }
    }

    // ---- the stand-in -----------------------------------------------

    const WAIT: Duration = Duration::from_secs(10);

    fn backend(extra: &[&str]) -> CodexBackend {
        CodexBackend::with_program(
            testing::example("fake_codex"),
            extra.iter().map(|a| (*a).to_owned()).collect(),
        )
    }

    fn config() -> SessionConfig {
        SessionConfig {
            session_id: "test".into(),
            cwd: std::env::temp_dir(),
            permission_mode: None,
            model: None,
            tools: None,
            instructions: None,
        }
    }

    async fn next(handle: &mut BackendHandle) -> Option<E> {
        tokio::time::timeout(WAIT, handle.events.recv())
            .await
            .expect("timed out waiting for an event")
    }

    /// The next event that is not `Raw`.
    async fn next_event(handle: &mut BackendHandle) -> E {
        loop {
            match next(handle).await.expect("the stream ended") {
                E::Raw { .. } => continue,
                event => return event,
            }
        }
    }

    async fn send(handle: &BackendHandle, command: AgentCommand) {
        handle.commands.send(command).await.unwrap();
    }

    async fn say(handle: &BackendHandle, text: &str) {
        send(handle, AgentCommand::UserMessage(text.into())).await;
    }

    /// Events (without `Raw`) up to and including the next `TurnCompleted`.
    async fn turn(handle: &mut BackendHandle) -> Vec<E> {
        let mut events = Vec::new();
        loop {
            let event = next_event(handle).await;
            let done = matches!(event, E::TurnCompleted { .. });
            events.push(event);
            if done {
                return events;
            }
        }
    }

    /// Shuts down and checks that the process exits with code 0.
    async fn shut_down(mut handle: BackendHandle) {
        send(&handle, AgentCommand::Shutdown).await;
        loop {
            match next(&mut handle).await {
                Some(E::SessionExited { code, .. }) => {
                    assert_eq!(code, Some(0));
                    return;
                }
                Some(E::BackendError { message }) => panic!("backend error: {message}"),
                Some(_) => {}
                None => panic!("the stream ended without SessionExited"),
            }
        }
    }

    fn text(text: &str, partial: bool) -> E {
        E::AssistantText {
            text: text.into(),
            partial,
        }
    }

    fn usage() -> E {
        E::Usage {
            input_tokens: 100,
            output_tokens: 10,
            cost_usd: None,
            context_tokens: Some(110),
            context_window: Some(100000),
        }
    }

    fn done(result: Option<&str>) -> E {
        E::TurnCompleted {
            is_error: false,
            result: result.map(str::to_owned),
            turn: None,
        }
    }

    fn interrupted() -> E {
        E::TurnCompleted {
            is_error: true,
            result: None,
            turn: None,
        }
    }

    #[tokio::test]
    async fn a_thread_is_resumed_or_reported_lost() {
        let backend = backend(&[]);
        assert!(backend.describe().resumable);
        let mut handle = backend.resume(config(), "thread-1").await.unwrap();
        assert!(matches!(
            next_event(&mut handle).await,
            E::SessionStarted { backend_session_id: Some(id), .. } if id == "thread-1"
        ));
        say(&handle, "hello").await;
        let events = turn(&mut handle).await;
        assert!(matches!(
            events.last(),
            Some(E::TurnCompleted {
                is_error: false,
                ..
            })
        ));
        shut_down(handle).await;
        assert!(matches!(
            backend.resume(config(), "gone").await,
            Err(ResumeError::Lost(token)) if token == "gone"
        ));
        let ephemeral = self::backend(&[]).ephemeral(true).describe();
        assert!(!ephemeral.resumable);
    }

    #[tokio::test]
    async fn a_prompt_sent_at_once_runs_after_the_handshake() {
        let mut handle = backend(&[]).spawn(config()).await.unwrap();
        say(&handle, "hello").await;
        let mut events = vec![next_event(&mut handle).await];
        events.extend(turn(&mut handle).await);
        // `UserMessage` is the session's to write, not the backend's.
        assert_eq!(
            events,
            [
                E::SessionStarted {
                    backend: "codex".into(),
                    model: Some("fake-codex-1".into()),
                    backend_session_id: Some("thread-1".into()),
                },
                text("ech", true),
                text("o: hello", true),
                text("echo: hello", false),
                usage(),
                done(Some("echo: hello")),
            ]
        );
        shut_down(handle).await;
    }

    #[tokio::test]
    async fn usage_is_per_turn() {
        let mut handle = backend(&[]).spawn(config()).await.unwrap();
        say(&handle, "hello").await;
        next_event(&mut handle).await;
        turn(&mut handle).await;
        say(&handle, "again").await;
        let events = turn(&mut handle).await;
        assert!(events.contains(&usage()), "{events:?}");
        assert!(events.contains(&text("echo: again", false)), "{events:?}");
        shut_down(handle).await;
    }

    #[tokio::test]
    async fn interrupt_ends_the_turn_and_keeps_the_process() {
        let mut handle = backend(&[]).spawn(config()).await.unwrap();
        say(&handle, "slow").await;
        loop {
            if next_event(&mut handle).await == text("working", true) {
                break;
            }
        }
        send(&handle, AgentCommand::Interrupt).await;
        let events = turn(&mut handle).await;
        assert_eq!(events, [text("working", false), interrupted()]);
        say(&handle, "hello").await;
        let events = turn(&mut handle).await;
        assert!(events.contains(&usage()), "{events:?}");
        assert_eq!(events.last(), Some(&done(Some("echo: hello"))));
        shut_down(handle).await;
    }

    /// Runs `approve` (or `edit`) and returns the events up to the approval
    /// request, with the handle.
    async fn until_approval(script: &str) -> (BackendHandle, Vec<E>) {
        let mut handle = backend(&[]).spawn(config()).await.unwrap();
        say(&handle, script).await;
        let mut events = Vec::new();
        loop {
            let event = next_event(&mut handle).await;
            let asked = matches!(event, E::ApprovalRequested { .. });
            events.push(event);
            if asked {
                return (handle, events);
            }
        }
    }

    #[tokio::test]
    async fn an_approval_is_requested_with_its_kind_and_answered() {
        for approved in [true, false] {
            let (mut handle, events) = until_approval("approve").await;
            assert!(
                events.iter().any(
                    |e| matches!(e, E::ToolCall { id, name, kind: ToolKind::Shell, .. }
                    if id == "item-2" && name == "commandExecution")
                ),
                "{events:?}"
            );
            let Some(E::ApprovalRequested {
                id,
                tool,
                kind,
                input,
            }) = events.last()
            else {
                panic!("{events:?}");
            };
            assert_eq!((id.as_str(), tool.as_str()), ("0", "commandExecution"));
            assert_eq!(*kind, ToolKind::Shell);
            assert_eq!(input["command"], "echo hi");
            send(
                &handle,
                AgentCommand::Approval {
                    id: "0".into(),
                    approved,
                },
            )
            .await;
            let events = turn(&mut handle).await;
            assert!(
                !events
                    .iter()
                    .any(|e| matches!(e, E::ApprovalResolved { .. })),
                "{events:?}"
            );
            let result = events
                .iter()
                .find_map(|e| match e {
                    E::ToolResult {
                        id,
                        output,
                        is_error,
                    } => Some((id.clone(), output.clone(), *is_error)),
                    _ => None,
                })
                .expect("a tool result");
            if approved {
                assert_eq!(result, ("item-2".into(), json!("hi\n"), false));
                assert!(events.contains(&text("approved", false)), "{events:?}");
            } else {
                assert_eq!(result.0, "item-2");
                assert!(result.2, "{result:?}");
                assert!(events.contains(&text("denied", false)), "{events:?}");
            }
            shut_down(handle).await;
        }
    }

    #[tokio::test]
    async fn a_file_change_is_an_edit() {
        let (mut handle, events) = until_approval("edit").await;
        assert!(
            events
                .iter()
                .any(|e| matches!(e, E::ToolCall { name, kind: ToolKind::Edit, .. } if name == "fileChange")),
            "{events:?}"
        );
        let Some(E::ApprovalRequested { kind, input, .. }) = events.last() else {
            panic!("{events:?}");
        };
        assert_eq!(*kind, ToolKind::Edit);
        assert_eq!(input["changes"][0]["path"], "note.txt");
        send(
            &handle,
            AgentCommand::Approval {
                id: "0".into(),
                approved: true,
            },
        )
        .await;
        let events = turn(&mut handle).await;
        assert!(
            events.iter().any(|e| matches!(
                e,
                E::ToolResult {
                    is_error: false,
                    ..
                }
            )),
            "{events:?}"
        );
        assert!(events.contains(&text("approved", false)), "{events:?}");
        shut_down(handle).await;
    }

    #[tokio::test]
    async fn kinds_reach_the_session() {
        let mut handle = backend(&[]).spawn(config()).await.unwrap();
        let mut seen = Vec::new();
        for script in ["read", "plugin", "web", "late"] {
            say(&handle, script).await;
            let events = turn(&mut handle).await;
            let call = events
                .iter()
                .position(|e| matches!(e, E::ToolCall { .. }))
                .unwrap_or_else(|| panic!("{script}: {events:?}"));
            let result = events
                .iter()
                .position(|e| matches!(e, E::ToolResult { .. }))
                .unwrap_or_else(|| panic!("{script}: {events:?}"));
            assert!(call < result, "{script}: {events:?}");
            let (
                E::ToolCall {
                    id: call_id,
                    name,
                    kind,
                    ..
                },
                E::ToolResult { id: result_id, .. },
            ) = (&events[call], &events[result])
            else {
                unreachable!()
            };
            assert_eq!(call_id, result_id, "{script}");
            seen.push((script, name.clone(), *kind));
        }
        assert_eq!(seen[0].2, ToolKind::Shell);
        assert_eq!(
            (seen[1].1.as_str(), seen[1].2),
            ("h7.note_add", ToolKind::Plugin)
        );
        assert_eq!(seen[2].2, ToolKind::Web);
        shut_down(handle).await;
    }

    #[tokio::test]
    async fn codex_warnings_are_notices() {
        let mut handle = backend(&[]).spawn(config()).await.unwrap();
        say(&handle, "warn").await;
        let events = turn(&mut handle).await;
        let notices: Vec<&E> = events
            .iter()
            .filter(|e| matches!(e, E::Notice { .. }))
            .collect();
        let notice = |level, text: &str| E::Notice {
            level,
            text: text.into(),
        };
        assert_eq!(
            notices,
            [
                &notice(NoticeLevel::Warn, "codex: slow network"),
                &notice(NoticeLevel::Warn, "codex configuration: unknown key x"),
                &notice(
                    NoticeLevel::Warn,
                    "codex could not start the MCP server mcp_a: spawn failed"
                ),
                &notice(NoticeLevel::Info, "codex is retrying: overloaded"),
            ]
        );
        assert_eq!(events.last(), Some(&done(Some("warned"))));
        shut_down(handle).await;
    }

    #[tokio::test]
    async fn interrupt_during_an_approval_cancels_it() {
        let (mut handle, _) = until_approval("approve").await;
        send(&handle, AgentCommand::Interrupt).await;
        let events = turn(&mut handle).await;
        assert_eq!(events.last(), Some(&interrupted()), "{events:?}");
        say(&handle, "hello").await;
        let events = turn(&mut handle).await;
        assert_eq!(events.last(), Some(&done(Some("echo: hello"))));
        shut_down(handle).await;
    }

    #[tokio::test]
    async fn a_failed_turn_reports_codex_s_message_once() {
        let mut handle = backend(&[]).spawn(config()).await.unwrap();
        say(&handle, "fail").await;
        let mut events = vec![next_event(&mut handle).await];
        events.extend(turn(&mut handle).await);
        let ends: Vec<&E> = events
            .iter()
            .filter(|e| matches!(e, E::TurnCompleted { .. }))
            .collect();
        assert_eq!(
            ends,
            [&E::TurnCompleted {
                is_error: true,
                result: Some("model unavailable (run `codex login`)".into()),
                turn: None,
            }]
        );
        assert!(
            !events.iter().any(|e| matches!(e, E::BackendError { .. })),
            "{events:?}"
        );
        shut_down(handle).await;
    }

    #[tokio::test]
    async fn an_unsupported_request_does_not_hang_the_turn() {
        let mut handle = backend(&[]).spawn(config()).await.unwrap();
        say(&handle, "elicit").await;
        let events = turn(&mut handle).await;
        assert!(
            events.iter().any(|e| matches!(e, E::Notice { text, .. }
                if text.contains("mcpServer/elicitation/request"))),
            "{events:?}"
        );
        assert!(
            events.contains(&text("elicitation: error", false)),
            "{events:?}"
        );
        shut_down(handle).await;
    }

    /// The `BackendError` of a session that cannot start, then its exit.
    async fn refused(extra: &[&str]) -> String {
        let mut handle = backend(extra).spawn(config()).await.unwrap();
        let mut message = None;
        loop {
            match next(&mut handle).await.expect("the stream ended") {
                E::BackendError { message: m } => message = Some(m),
                E::SessionExited { code, .. } => {
                    assert_eq!(code, Some(0));
                    return message.expect("a BackendError before the exit");
                }
                _ => {}
            }
        }
    }

    #[tokio::test]
    async fn an_old_codex_is_refused() {
        let message = refused(&["--version", "0.135.0"]).await;
        assert!(message.contains("older than 0.162.0"), "{message}");
    }

    #[tokio::test]
    async fn a_refused_thread_ends_the_session() {
        let message = refused(&["--fail", "thread-start"]).await;
        assert!(message.contains("not signed in"), "{message}");
        assert!(message.contains("codex login"), "{message}");
    }

    fn manager(backend: CodexBackend) -> SessionManager {
        let mut registry = BackendRegistry::new();
        registry.register(Arc::new(backend));
        SessionManager::new(registry, crate::bus::EventBus::new())
    }

    fn params(prompt: &str) -> SessionCreateParams {
        SessionCreateParams {
            backend: "codex".into(),
            cwd: std::env::temp_dir(),
            prompt: Some(prompt.into()),
            permission_mode: None,
            model: None,
        }
    }

    /// The session's events so far, polled until `stop` matches one.
    async fn log_until(sessions: &SessionManager, id: &str, stop: fn(&E) -> bool) -> Vec<E> {
        let deadline = Instant::now() + WAIT;
        loop {
            let replay = sessions.subscribe(id, 0).unwrap().replay;
            if replay.iter().any(|(_, e)| stop(e)) || Instant::now() >= deadline {
                return replay.into_iter().map(|(_, e)| e).collect();
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    #[tokio::test]
    async fn a_slow_exit_is_waited_for() {
        let mut handle = backend(&["--exit-delay-ms", "4000"])
            .spawn(config())
            .await
            .unwrap();
        say(&handle, "hello").await;
        turn(&mut handle).await;
        let start = Instant::now();
        send(&handle, AgentCommand::Shutdown).await;
        loop {
            if let E::SessionExited { code, .. } = next(&mut handle).await.expect("the stream") {
                assert_eq!(code, Some(0));
                break;
            }
        }
        assert!(
            start.elapsed() >= Duration::from_millis(3900),
            "{:?}",
            start.elapsed()
        );

        let _home = TempHome::new();
        let sessions = manager(backend(&["--exit-delay-ms", "4000"]));
        let id = sessions.create(params("hello")).await.unwrap().session_id;
        log_until(&sessions, &id, |e| matches!(e, E::TurnCompleted { .. })).await;
        sessions.close(&id).await.unwrap();
    }

    #[tokio::test]
    async fn sensitive_notifications_never_reach_the_session_log() {
        let home = TempHome::new();
        let sessions = manager(backend(&[]));
        let id = sessions.create(params("hello")).await.unwrap().session_id;
        log_until(&sessions, &id, |e| matches!(e, E::TurnCompleted { .. })).await;
        sessions.close(&id).await.unwrap();
        let path = home.path().join("sessions").join(format!("{id}.jsonl"));
        let log = std::fs::read_to_string(path).unwrap();
        for secret in [
            "secret-host",
            "secret-installation",
            "secret-plan",
            "secret-balance",
        ] {
            assert!(!log.contains(secret), "{secret} reached the log: {log}");
        }
        assert!(log.contains("\"redacted\":true"), "{log}");
    }

    #[tokio::test]
    async fn the_session_records_kinds_and_cancels_on_interrupt() {
        let _home = TempHome::new();
        let sessions = manager(backend(&[]));
        let id = sessions.create(params("approve")).await.unwrap().session_id;
        log_until(&sessions, &id, |e| matches!(e, E::ApprovalRequested { .. })).await;
        sessions.interrupt(&id).await.unwrap();
        log_until(&sessions, &id, |e| matches!(e, E::TurnCompleted { .. })).await;
        sessions.close(&id).await.unwrap();
        let events: Vec<E> = sessions
            .subscribe(&id, 0)
            .unwrap()
            .replay
            .into_iter()
            .map(|(_, e)| e)
            .collect();
        let request = events
            .iter()
            .position(|e| {
                matches!(
                    e,
                    E::ApprovalRequested {
                        kind: ToolKind::Shell,
                        ..
                    }
                )
            })
            .unwrap_or_else(|| panic!("{events:#?}"));
        let resolved: Vec<usize> = events
            .iter()
            .enumerate()
            .filter(|(_, e)| matches!(e, E::ApprovalResolved { .. }))
            .map(|(i, _)| i)
            .collect();
        assert_eq!(resolved.len(), 1, "{events:#?}");
        assert_eq!(
            events[resolved[0]],
            E::ApprovalResolved {
                id: "0".into(),
                approved: false
            }
        );
        let end = events
            .iter()
            .position(|e| matches!(e, E::TurnCompleted { is_error: true, .. }))
            .unwrap_or_else(|| panic!("{events:#?}"));
        assert!(request < resolved[0] && resolved[0] < end, "{events:#?}");
        assert!(
            !events.iter().any(|e| matches!(e, E::BackendError { .. })),
            "{events:#?}"
        );
    }

    /// Waits until the session's log holds `n` completed turns.
    async fn turns_done(sessions: &SessionManager, id: &str, n: usize) -> Vec<E> {
        let deadline = Instant::now() + WAIT;
        loop {
            let events: Vec<E> = sessions
                .subscribe(id, 0)
                .unwrap()
                .replay
                .into_iter()
                .map(|(_, e)| e)
                .collect();
            let done = events
                .iter()
                .filter(|e| matches!(e, E::TurnCompleted { .. }))
                .count();
            if done >= n || Instant::now() >= deadline {
                return events;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    /// The result text of the `n`th (from 1) completed turn.
    fn result_of(events: &[E], n: usize) -> String {
        events
            .iter()
            .filter_map(|e| match e {
                E::TurnCompleted { result, .. } => Some(result.clone().unwrap_or_default()),
                _ => None,
            })
            .nth(n - 1)
            .unwrap_or_else(|| panic!("{events:#?}"))
    }

    #[test]
    fn describe_lists_modes_and_no_model_until_codex_answers() {
        let info = CodexBackend::new().describe();
        assert_eq!(info.modes, ["default", "read-only", "full-access"]);
        // No model name is guessed: Codex's own `model/list` is the only source.
        assert!(info.models.is_empty(), "{:?}", info.models);
    }

    #[tokio::test]
    async fn model_list_fills_the_models() {
        let _home = TempHome::new();
        let backend = backend(&[]);
        assert!(backend.describe().models.is_empty());
        let mut handle = backend.spawn(config()).await.unwrap();
        say(&handle, "hello").await;
        turn(&mut handle).await;
        // Hidden models are not offered.
        assert_eq!(backend.describe().models, ["fake-codex-1", "fake-codex-2"]);
        shut_down(handle).await;
    }

    #[tokio::test]
    async fn a_failed_model_list_leaves_no_model_to_switch_to() {
        use crate::commands::run_builtin;
        let _home = TempHome::new();
        let backend = backend(&["--fail", "model-list"]);
        let sessions = manager(backend);
        let id = sessions.create(params("hello")).await.unwrap().session_id;
        turns_done(&sessions, &id, 1).await;
        assert!(sessions.backend_info(&id).unwrap().models.is_empty());
        let error = run_builtin(&sessions, &id, "model", "gpt-5-codex")
            .await
            .unwrap_err();
        assert!(
            format!("{error:?}").contains("cannot switch models"),
            "{error:?}"
        );
        // Modes do not depend on Codex's answer.
        run_builtin(&sessions, &id, "permissions", "read-only")
            .await
            .unwrap();
        sessions.close(&id).await.unwrap();
    }

    #[tokio::test]
    async fn model_and_mode_switch_on_the_next_turn_without_a_restart() {
        use crate::commands::{complete_builtin, run_builtin};
        let _home = TempHome::new();
        let backend = backend(&[]);
        let sessions = manager(backend);
        let first = sessions.create(params("settings")).await.unwrap();
        let id = first.session_id;
        let events = turns_done(&sessions, &id, 1).await;
        assert_eq!(
            result_of(&events, 1),
            "settings: model=- approval=- sandbox=-"
        );
        // The first session sees Codex's list as soon as it answers, not the
        // (empty) list from before its thread opened.
        let info = sessions.backend_info(&id).unwrap();
        assert_eq!(info.models, ["fake-codex-1", "fake-codex-2"]);
        let model = info.models[1];
        run_builtin(&sessions, &id, "model", model).await.unwrap();
        run_builtin(&sessions, &id, "permissions", "read-only")
            .await
            .unwrap();
        sessions.send(&id, "settings".into()).await.unwrap();
        let events = turns_done(&sessions, &id, 2).await;
        assert_eq!(
            result_of(&events, 2),
            format!("settings: model={model} approval=untrusted sandbox=readOnly")
        );
        // The same process served both turns.
        let starts = events
            .iter()
            .filter(|e| matches!(e, E::SessionStarted { .. }))
            .count();
        assert_eq!(starts, 1);
        assert_eq!(sessions.list()[0].model.as_deref(), Some(model));
        assert_eq!(sessions.list()[0].mode.as_deref(), Some("read-only"));
        assert_eq!(
            complete_builtin(&sessions, &id, "permissions", "").unwrap(),
            ["default", "full-access", "read-only"]
        );
        assert_eq!(
            complete_builtin(&sessions, &id, "permissions", "f").unwrap(),
            ["full-access"]
        );
        let models = complete_builtin(&sessions, &id, "model", "").unwrap();
        let mut expected = info.models.to_vec();
        expected.sort_unstable();
        assert_eq!(models, expected);
        sessions.close(&id).await.unwrap();
    }

    #[tokio::test]
    async fn a_later_session_offers_codex_s_own_models() {
        use crate::commands::run_builtin;
        let _home = TempHome::new();
        let sessions = manager(backend(&[]));
        let a = sessions.create(params("hello")).await.unwrap().session_id;
        turns_done(&sessions, &a, 1).await;
        let b = sessions.create(params("hello")).await.unwrap().session_id;
        assert_eq!(
            sessions.backend_info(&b).unwrap().models,
            ["fake-codex-1", "fake-codex-2"]
        );
        run_builtin(&sessions, &b, "model", "fake-codex-2")
            .await
            .unwrap();
        sessions.send(&b, "settings".into()).await.unwrap();
        let events = turns_done(&sessions, &b, 2).await;
        assert_eq!(
            result_of(&events, 2),
            "settings: model=fake-codex-2 approval=- sandbox=-"
        );
        sessions.close(&a).await.unwrap();
        sessions.close(&b).await.unwrap();
    }

    #[tokio::test]
    async fn invalid_names_are_refused_before_the_backend() {
        use crate::commands::run_builtin;
        let _home = TempHome::new();
        let sessions = manager(backend(&[]));
        let id = sessions.create(params("hello")).await.unwrap().session_id;
        // Once Codex has listed its models.
        turns_done(&sessions, &id, 1).await;
        for (cmd, name) in [
            ("model", "no-such-model"),
            ("permissions", "bypassPermissions"),
            ("permissions", "plan"),
            ("permissions", "nope"),
        ] {
            let error = run_builtin(&sessions, &id, cmd, name).await.unwrap_err();
            assert!(
                error.message.contains("must be one of"),
                "{}",
                error.message
            );
        }
        assert!(sessions.list()[0].mode.is_none());
        sessions.send(&id, "settings".into()).await.unwrap();
        let events = turns_done(&sessions, &id, 2).await;
        assert_eq!(
            result_of(&events, 2),
            "settings: model=- approval=- sandbox=-"
        );
        sessions.close(&id).await.unwrap();
    }

    #[tokio::test]
    async fn a_switch_while_a_turn_runs_applies_to_the_next_turn() {
        use crate::commands::run_builtin;
        let _home = TempHome::new();
        let sessions = manager(backend(&[]));
        let id = sessions.create(params("slow")).await.unwrap().session_id;
        log_until(
            &sessions,
            &id,
            |e| matches!(e, E::AssistantText { text, .. } if text == "working"),
        )
        .await;
        run_builtin(&sessions, &id, "permissions", "full-access")
            .await
            .unwrap();
        run_builtin(&sessions, &id, "model", "fake-codex-1")
            .await
            .unwrap();
        // The running turn is untouched.
        sessions.interrupt(&id).await.unwrap();
        let events = turns_done(&sessions, &id, 1).await;
        assert!(
            matches!(
                events.iter().find(|e| matches!(e, E::TurnCompleted { .. })),
                Some(E::TurnCompleted { is_error: true, .. })
            ),
            "{events:#?}"
        );
        sessions.send(&id, "settings".into()).await.unwrap();
        let events = turns_done(&sessions, &id, 2).await;
        assert_eq!(
            result_of(&events, 2),
            "settings: model=fake-codex-1 approval=never sandbox=dangerFullAccess"
        );
        sessions.close(&id).await.unwrap();
    }

    #[tokio::test]
    async fn the_default_session_never_widens_the_sandbox() {
        let _home = TempHome::new();
        let sessions = manager(backend(&[]));
        let id = sessions.create(params("hello")).await.unwrap().session_id;
        turns_done(&sessions, &id, 1).await;
        let log = log_until(&sessions, &id, |e| matches!(e, E::TurnCompleted { .. })).await;
        let text = format!("{log:?}");
        assert!(text.contains("on-request"), "{text}");
        assert!(!text.contains("danger-full-access"), "{text}");
        sessions.close(&id).await.unwrap();
    }
}
