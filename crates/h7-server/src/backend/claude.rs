//! Claude Code adapter: drives the `claude` CLI in headless streaming-JSON mode
//! (`claude -p --output-format stream-json --input-format stream-json --verbose`)
//! through the generic driver in [`super::process`]. This module knows the
//! flags, the stdout line format and the stdin line format; nothing about
//! process plumbing.
//!
//! # What the CLI emits (observed with Claude Code 2.1.337)
//!
//! One JSON object per stdout line, each with a `type`:
//!
//! - `system` / `subtype: "hook_started" | "hook_response"`: hook progress,
//!   before `init`. Mapped to `Raw`.
//! - `system` / `subtype: "init"`: `session_id`, `model`, `cwd`, `tools`,
//!   `permissionMode` and a large inventory. Mapped to `SessionStarted`. In
//!   streaming-input mode it is emitted again at the start of every turn, with
//!   the same `session_id`; the process driver forwards the later ones as
//!   `Raw`.
//! - `assistant`: `message.content` is a list of blocks: `{"type":"text",
//!   "text"}` (mapped to a final `AssistantText`) and `{"type":"tool_use",
//!   "id","name","input"}` (mapped to `ToolCall`, with its `kind` from
//!   [`tool_kind`]).
//! - `user`: tool results come back as `message.content` blocks
//!   `{"type":"tool_result","tool_use_id","content","is_error"?}` (mapped to
//!   `ToolResult`). After an interrupt the CLI emits a `user` line whose only
//!   block is the text `[Request interrupted by user]` (mapped to `Raw`).
//! - `rate_limit_event`: account rate-limit status. Mapped to `Raw`.
//! - `result`: ends a turn. `subtype` is `success` or e.g.
//!   `error_during_execution` (after an interrupt), with `is_error`, `result`
//!   (the final text, or null), `total_cost_usd` and `usage` (`input_tokens`,
//!   `cache_creation_input_tokens`, `cache_read_input_tokens`,
//!   `output_tokens`). Mapped to `Usage` then `TurnCompleted`.
//! - `control_response`: the answer to a control request such as an interrupt.
//!   Mapped to `Raw`.
//! - `control_request` / `request.subtype: "can_use_tool"` (observed with
//!   2.1.346, only with `--permission-prompt-tool stdio`): the CLI asks
//!   whether it may run a tool, right after the `assistant` line holding the
//!   `tool_use`, and waits for the answer on stdin. `request_id`,
//!   `request.tool_name` and `request.input` are mapped to
//!   `ApprovalRequested { id, tool, kind, input }` (kind from [`tool_kind`]);
//!   the presentation hints beside
//!   them (`display_name`, `description`, `permission_suggestions`,
//!   `tool_use_id`) are not kept. Any other control request is `Raw`.
//! - `control_cancel_request` (`request_id`): the CLI withdraws a control
//!   request, e.g. its open permission request when the turn is interrupted
//!   (it then rejects the tool use itself and ends the turn). If the id names
//!   a permission request this adapter still holds unanswered (see "What the
//!   CLI accepts on stdin"), it is mapped to `ApprovalResolved { id,
//!   approved: false }`; the line always follows as `Raw`, since the id may
//!   name another kind of control request. Resolving a request that is not
//!   open would break the event contract the session checks.
//! - `system` / `subtype: "thinking_tokens"`: thinking progress. Mapped to
//!   `Raw`.
//!
//! In an `assistant` line a `{"type":"thinking","thinking","signature"}`
//! block is a recorded `Reasoning { partial: false }` (the signature is not
//! kept; its id is `<message id>:<block index>`), and `redacted_thinking`
//! is one with the text `[redacted by the model provider]`. In an
//! `assistant` or `user` line any other block (images, user text, ...) is not
//! mapped on its own: if a line has at least one such block, one `Raw`
//! carrying the whole line follows the mapped events, so nothing is lost.
//!
//! # Live events (`--include-partial-messages`)
//!
//! [`claude_args`] passes `--include-partial-messages`. Recorded with 2.1.346
//! (`tests/fixtures/claude/partial_thinking_tool.jsonl`: a thinking block, a
//! `Bash` call and a text block), the CLI then also sends
//! `{"type":"stream_event","event":{..},"parent_tool_use_id","session_id","api_message_id"}`
//! lines wrapping the Messages API stream, and in that mode every
//! `assistant` line holds one block, sent before that block's
//! `content_block_stop`. They map to live events (see `crate::live`; never
//! recorded):
//!
//! - `content_block_start` of a `thinking` block opens a reasoning block
//!   `<message id>:<index>` (the message id from `api_message_id`, or the
//!   preceding `message_start`);
//! - `content_block_delta` with `thinking_delta` is `Reasoning { partial:
//!   true }` (an empty delta is dropped: the recorded CLI sent only empty
//!   ones, with `thinking_display: "updates"`, so the recorded reasoning
//!   text is empty too), with `text_delta` it is `AssistantText { partial:
//!   true }`, live only for Claude ([`ClaudeBackend::live_text`]);
//! - `signature_delta`, `input_json_delta`, `message_start`,
//!   `message_delta`, `message_stop`, `content_block_stop` and `ping` are
//!   dropped, not even `Raw` (volume); so is a subagent's stream
//!   (`parent_tool_use_id` set), whose final messages map as before.
//!
//! **Tool output is not streamed**: the recording has no line between the
//! `Bash` call and its `tool_result`, which arrives whole. A
//! `{"type":"tool_progress","tool_use_id","elapsed_time_seconds"}` line (the
//! Agent SDK documents one; the recording has none) maps to `ToolProgress {
//! chunk: "", elapsed_ms }`. Clients time an open tool row from the
//! `ToolCall` themselves.
//!
//! Any other type is passed through as `Raw`; a line that is not JSON becomes
//! `BackendError`.
//!
//! # What the CLI accepts on stdin
//!
//! One JSON object per line. A user message is
//! `{"type":"user","message":{"role":"user","content":"<text>"}}`: each one
//! runs a turn that ends with a `result` line while the process stays alive
//! for the next message; closing stdin makes the process exit (code 0 after a
//! successful turn). An interrupt is the control request
//! `{"type":"control_request","request_id":"<id>","request":{"subtype":"interrupt"}}`:
//! the CLI answers with a `control_response` (`subtype: "success"`, same
//! `request_id`), ends the running turn with an `error_during_execution`
//! result and stays alive.
//!
//! A permission request is answered with
//! `{"type":"control_response","response":{"subtype":"success","request_id":"<id>","response":{"behavior":"allow"}}}`
//! or, to deny, `"response":{"behavior":"deny","message":"<reason>"}`; the
//! CLI shows the reason to the model as the tool's error result. Claude Code
//! 2.1.346 needs no `updatedInput` to allow (it runs the tool with the input
//! it asked about), but the SDK's permission result carries one and other
//! versions may insist on it, so an allow echoes the request's own input as
//! `updatedInput`. The adapter keeps each request's tool and input from the
//! `can_use_tool` line until the request is answered or cancelled.
//!
//! # Questions
//!
//! `AskUserQuestion` ([`QUESTION_TOOL`]) arrives as a `can_use_tool` request
//! like any tool, in every mode that asks at all, and maps to the same
//! `ApprovalRequested`. A client answers it with `session.answer`
//! (`AgentCommand::Answer`): the allow then carries the request's input plus
//! `"answers": {"<question text>": "<label>"}` (several labels joined with
//! ", ", or the user's own text) as `updatedInput`, which is how the Claude
//! Agent SDK's `canUseTool` answers the tool. Verified against Claude Code
//! 2.1.346: after such an answer the CLI's `tool_result` reads `Your
//! questions have been answered: "Which colour?"="Blue". ...` and the model
//! used the answer. A deny says the user dismissed the questions.
//!
//! # Permission prompts
//!
//! `--permission-prompt-tool stdio` is what makes the CLI send its
//! permission requests over stdout as above (`--help` does not list it, but
//! documents `--permission-prompts host`, the default, as "the SDK host or
//! --permission-prompt-tool"; the recorded runs used it, and what the CLI
//! does without it was not recorded). Since Milestone 5 [`claude_args`] always
//! passes it, because a session may switch modes; the CLI simply never asks
//! in `bypassPermissions` or `dontAsk`.
//!
//! # Model and mode
//!
//! [`set_model_line`] and [`set_mode_line`] build `control_request` lines
//! (`set_model`, `set_permission_mode`) with ids `h7-set-model-<n>` and
//! `h7-set-mode-<n>`. The CLI's `control_response` is recorded as `Raw`
//! (the unchanged parse path).
//!
//! Verified against Claude Code 2.1.346 (`tests/fixtures/claude/control_responses.jsonl`,
//! recorded answers to H7-style requests, ids shortened to `p<n>`/`m<n>`):
//!
//! - `set_model` answers `{"subtype":"success","request_id","response":{"model":"<full id>"}}`
//!   (e.g. `claude-haiku-5-5` for `haiku`).
//! - `set_permission_mode` answers `{"subtype":"success","request_id","response":{"mode"}}`.
//!   The mode in the answer is the one the CLI took, and it can differ from
//!   the one asked: `auto` is answered with success and `"mode":"default"`
//!   when auto mode is not available. The codec takes the mode from the
//!   answer, with a `Notice` (warn) when it is not the one asked.
//! - A refusal is `{"subtype":"error","request_id","error","error_code"}`
//!   (the field is `error_code`; `code` is still read for other versions).
//!   Recorded: `bypass_not_launched` for bypass without the launch flag. The
//!   CLI's own description of its control protocol also lists
//!   `invalid_mode`, `bypass_restricted`, `bypass_disabled` and, for `auto`,
//!   `auto_mode_*` (not recorded). H7 passes
//!   `--allow-dangerously-skip-permissions` so `/permissions bypass` works.
//! - Answers can come out of order (the `auto` answer arrived after the
//!   answers to two later requests), so each is matched to its request by
//!   `request_id`, and the last answer to arrive sets the mode.
//!
//! The session records a mode switch when it sends it. The agent may also
//! change mode itself (approving `ExitPlanMode` leaves plan mode), and every
//! turn's `init` line reports `permissionMode`. So the codec follows the
//! CLI's mode (started in, taken, reported) and, when the session holds
//! another one and no switch is on its way, emits `ModeChanged` with the
//! CLI's: after a refusal or a different mode taken with a `Notice` (warn)
//! that says so, after a change the CLI made with one (info).
//!
//! # Resume
//!
//! A session comes back after a server restart with `claude -p --resume
//! <session_id> ...` (the `session_id` of its `init` line is the resume
//! token), `--resume` right after `-p`, and `--model <m>` when the session had
//! one; every other flag is as for a new session. Recorded with 2.1.346
//! (`tests/fixtures/claude/resume.jsonl`, a turn after `--resume`): the `init`
//! line keeps the same `session_id`, and the model remembers the earlier
//! turns. Should a later CLI fork on resume, its new `session_id` simply
//! becomes the token (the session records every `SessionStarted`'s id).
//!
//! In streaming-input mode the CLI says nothing until its first message, so
//! a failed resume shows only as the process exiting at startup. That form
//! (an unknown or deleted conversation) has not been recorded: H7 takes an
//! exit within [`RESUME_PROBE`] of the start, before any `init`, to mean the
//! conversation is gone (`ResumeError::Lost`), and silence for that long to
//! mean it was found.
//!
//! # Fixtures
//!
//! `tests/fixtures/claude/{text,tool}.jsonl` are real output of
//! `claude -p "Reply with exactly: pong" --output-format stream-json --verbose`
//! and `claude -p "Read note.txt and reply with its contents only." ...`, run
//! in a scratch directory holding only `note.txt` (`h7 fixture`), then
//! sanitised: absolute paths replaced with `REDACTED_PATH` (emails would be
//! `REDACTED_EMAIL`, ids and keys `REDACTED`, though none were present), the
//! credential expiry and messaging socket path replaced with `REDACTED`, the
//! init line's inventories (tools, MCP servers, slash commands, agents,
//! skills, plugins, capabilities) reduced to at most two generic entries, and
//! the `hook_started`/`hook_response` lines dropped.
//!
//! `tests/fixtures/claude/approval_{allow,deny,interrupt}.jsonl` are real
//! stdout of Claude Code 2.1.346 run as
//! `claude -p --output-format stream-json --input-format stream-json --verbose
//! --permission-prompt-tool stdio --model haiku`, each in a fresh empty
//! scratch directory, with the user message "create a file named probe.txt
//! containing hi". The `can_use_tool` request was answered with the allow
//! line, with the deny line (message `denied by user`), or not at all: an
//! interrupt (`{"type":"control_request","request_id":"h7-interrupt-1",
//! "request":{"subtype":"interrupt"}}`) was sent instead. Sanitised as above,
//! and in addition: the scratch directory and every other path under the
//! user's home replaced with `REDACTED_PATH` (inside strings, so
//! `REDACTED_PATH\probe.txt` remains), `apiKeySource` set to `none`, the
//! PowerShell path replaced with `REDACTED_PATH`, and thinking signatures
//! replaced with `REDACTED`.

//!
//! # Plugin tools
//!
//! When the session has plugin tools with a launch, `--mcp-config` follows
//! `-p` with the config inline (no file to write or clean up). It comes right
//! after `-p` because `--mcp-config` takes several values: the next flag
//! (`--output-format`) closes it. Nothing is pre-allowed, so each call
//! arrives as a `can_use_tool` request for `mcp__h7__<name>` (kind `plugin`,
//! mapped by [`tool_kind`]).
//!
//! Checked by hand against the real CLI (a manual run on 2026-12-12, never
//! in tests): it accepts the inline JSON, starts `h7 mcp-bridge` from it and
//! lists the tool (the agent used `mcp__h7__note_add`, after a `ToolSearch`
//! step); the call arrived as a `can_use_tool` request of kind `plugin`, ran
//! only once approved, and the agent saw the tool's text. The
//! `protocolVersion` it asked for in `initialize` was not captured (a known
//! gap): the bridge echoes any known version and answers the newest to any
//! other or to none, so the handshake does not depend on it.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use std::collections::BTreeMap;

use h7_protocol::event::{AgentEvent, NoticeLevel, OutputStream, QUESTION_TOOL, ToolKind};
use serde_json::{Value, json};

use super::process::{
    CodecOutput, DEFAULT_SHUTDOWN_GRACE, LineCodec, ProcessSpec, spawn_json_lines, unparseable_line,
};
use super::{
    Backend, BackendHandle, BackendInfo, RESUME_PROBE, ResumeError, SessionConfig, probe_resume,
};

const BACKEND: &str = "claude";
/// The model aliases a session can switch to.
pub const MODELS: &[&str] = &["sonnet", "opus", "haiku"];
/// The permission modes a session can switch to.
///
/// `auto` lets the CLI decide when to ask. It is not in [`ASKING_MODES`]:
/// nothing here shows that it sends every unapproved action to H7 rather than
/// deciding itself, so a plugin may not deliver into a session in it.
pub const MODES: &[&str] = &[
    "default",
    "acceptEdits",
    "plan",
    "auto",
    "bypassPermissions",
];
/// The modes in which Claude Code asks before an edit or a command:
/// `acceptEdits` makes edits in its folder without asking, `bypassPermissions`
/// and `dontAsk` never ask.
pub const ASKING_MODES: &[&str] = &["default", "plan"];
/// The reason given to the CLI (and so to the model) for a denied tool.
const DENIED: &str = "denied by user";
/// The reason given for questions the user closed without answering.
const DISMISSED: &str = "The user dismissed the questions.";

/// The prefix of the tools H7 serves to the CLI over MCP (plugin tools,
/// Milestone 4): `mcp__<server>__<tool>`, with H7's server named `h7`.
const PLUGIN_TOOL_PREFIX: &str = "mcp__h7__";

/// The kind of a Claude Code tool, by its name. Tools not listed (`Task`,
/// `TodoWrite`, other MCP servers' tools, ...) are `Other`.
pub fn tool_kind(name: &str) -> ToolKind {
    match name {
        "Read" | "Glob" | "LS" => ToolKind::Read,
        "Edit" | "Write" | "MultiEdit" | "NotebookEdit" => ToolKind::Edit,
        "Bash" => ToolKind::Shell,
        "Grep" => ToolKind::Search,
        "WebFetch" | "WebSearch" => ToolKind::Web,
        name if name.starts_with(PLUGIN_TOOL_PREFIX) => {
            if crate::tunnel::tools::is_builtin(&name[PLUGIN_TOOL_PREFIX.len()..]) {
                ToolKind::Tunnel
            } else {
                ToolKind::Plugin
            }
        }
        _ => ToolKind::Other,
    }
}

/// One session's translation state: the permission requests asked about and
/// not answered or cancelled yet, with their inputs, by request id (the CLI's
/// ids are UUIDs). Owned by the session's stdout reader and driver, so it ends
/// with the session and a busy server cannot push a live request out: a
/// cancel is recognised for exactly as long as its request is open.
///
/// It also follows the CLI's permission mode (see "Model and mode" in the
/// module docs), to tell the session when it is not the one H7 recorded.
#[derive(Clone, Default)]
pub struct ClaudeCodec {
    open: Arc<Mutex<HashMap<String, Asked>>>,
    modes: Arc<Mutex<Modes>>,
    stream: Arc<Mutex<Stream>>,
}

/// Where the partial-message stream is: the message being streamed and its
/// open thinking block.
#[derive(Debug, Default)]
struct Stream {
    /// The id of the last `message_start`.
    message: Option<String>,
    /// The reasoning id of the thinking block being streamed.
    thinking: Option<String>,
}

/// What `redacted_thinking` is recorded as.
const REDACTED_THINKING: &str = "[redacted by the model provider]";

/// An open permission request: its tool and input.
#[derive(Debug, Clone)]
struct Asked {
    tool: String,
    input: Value,
}

/// The permission mode as the CLI has it and as the session has it.
#[derive(Debug)]
struct Modes {
    /// The CLI's mode: what it started in, accepted or reported.
    current: String,
    /// The session's: what the session recorded on a switch, or what this
    /// codec last told it with `ModeChanged`.
    told: String,
    /// `set_permission_mode` requests sent and not answered: mode by id.
    asked: HashMap<String, String>,
}

impl Default for Modes {
    fn default() -> Self {
        Modes::new(None)
    }
}

impl Modes {
    /// The CLI starts in `mode`, or in `default` without one.
    fn new(mode: Option<&str>) -> Self {
        let mode = mode.unwrap_or("default").to_owned();
        Modes {
            current: mode.clone(),
            told: mode,
            asked: HashMap::new(),
        }
    }

    /// `ModeChanged` for the CLI's mode if the session has another one and
    /// no switch is still on its way (its answer settles it).
    fn settle(&mut self) -> Option<AgentEvent> {
        if !self.asked.is_empty() || self.told == self.current {
            return None;
        }
        self.told.clone_from(&self.current);
        Some(AgentEvent::ModeChanged {
            mode: self.current.clone(),
        })
    }
}

impl ClaudeCodec {
    /// The codec of a session started in permission mode `mode` (the CLI's
    /// `default` without one).
    pub fn with_mode(mode: Option<&str>) -> Self {
        ClaudeCodec {
            modes: Arc::new(Mutex::new(Modes::new(mode))),
            ..ClaudeCodec::default()
        }
    }

    fn modes(&self) -> std::sync::MutexGuard<'_, Modes> {
        self.modes.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The events for the mode an `init` line reports: the CLI changed mode
    /// itself (or started in another than H7 asked for).
    fn reported_mode(&self, mode: &str) -> Vec<AgentEvent> {
        let mut modes = self.modes();
        if !modes.asked.is_empty() || modes.current == mode {
            return Vec::new();
        }
        mode.clone_into(&mut modes.current);
        match modes.settle() {
            Some(event) => vec![
                AgentEvent::Notice {
                    level: NoticeLevel::Info,
                    text: format!("permissions: {mode} (Claude changed them)"),
                },
                event,
            ],
            None => Vec::new(),
        }
    }

    /// The events for the CLI's answer to one of H7's
    /// `set_permission_mode` requests; none for any other answer.
    fn mode_answer(&self, response: &Value) -> Vec<AgentEvent> {
        let Some(id) = response["request_id"].as_str() else {
            return Vec::new();
        };
        let mut modes = self.modes();
        let Some(mode) = modes.asked.remove(id) else {
            return Vec::new();
        };
        if response["subtype"] == "success" {
            // The CLI says which mode it took: 2.1.346 answers `auto` with
            // success and `"mode": "default"` when auto is not available.
            let took = response["response"]["mode"]
                .as_str()
                .map_or_else(|| mode.clone(), str::to_owned);
            let mut events = Vec::new();
            if took != mode {
                events.push(AgentEvent::Notice {
                    level: NoticeLevel::Warn,
                    text: format!("Claude took permissions {took} instead of {mode}"),
                });
            }
            modes.current = took;
            events.extend(modes.settle());
            return events;
        }
        // 2.1.346 names the field `error_code`; `code` is kept for older CLIs.
        let code = response["error_code"]
            .as_str()
            .or_else(|| response["code"].as_str());
        let why = match (code, response["error"].as_str()) {
            (Some(code), Some(error)) => format!(" ({code}): {error}"),
            (None, Some(error)) => format!(": {error}"),
            (Some(code), None) => format!(" ({code})"),
            (None, None) => String::new(),
        };
        let mut events = vec![AgentEvent::Notice {
            level: NoticeLevel::Warn,
            text: format!(
                "Claude refused permissions {mode}{why}; still {}",
                modes.current
            ),
        }];
        events.extend(modes.settle());
        events
    }

    /// Keeps the tool and input of permission request `id` for its answer.
    fn keep_input(&self, id: &str, tool: &str, input: &Value) {
        // A panic elsewhere while holding the lock leaves the map usable.
        let mut open = self.open.lock().unwrap_or_else(PoisonError::into_inner);
        let asked = Asked {
            tool: tool.to_owned(),
            input: input.clone(),
        };
        open.insert(id.to_owned(), asked);
    }

    /// Takes back what was kept for open permission request `id`, if any.
    fn take_input(&self, id: &str) -> Option<Asked> {
        let mut open = self.open.lock().unwrap_or_else(PoisonError::into_inner);
        open.remove(id)
    }
}

impl LineCodec for ClaudeCodec {
    fn on_stdout(&mut self, line: &str) -> CodecOutput {
        CodecOutput {
            events: self.parse_line(line),
            ..CodecOutput::default()
        }
    }

    fn user_message(&mut self, text: &str) -> CodecOutput {
        CodecOutput::line(user_message_line(text))
    }

    fn interrupt(&mut self) -> Option<CodecOutput> {
        Some(CodecOutput::line(interrupt_line()))
    }

    fn approval(&mut self, id: &str, approved: bool) -> CodecOutput {
        CodecOutput::line(self.approval_line(id, approved))
    }

    fn answer(&mut self, id: &str, answers: &BTreeMap<String, String>) -> CodecOutput {
        CodecOutput::line(self.answer_line(id, answers))
    }

    fn set_model(&mut self, model: &str) -> Option<CodecOutput> {
        Some(CodecOutput::line(set_model_line(model)))
    }

    fn set_mode(&mut self, mode: &str) -> Option<CodecOutput> {
        let (id, line) = set_mode_request(mode);
        let mut modes = self.modes();
        // The session records the switch as it sends it.
        mode.clone_into(&mut modes.told);
        modes.asked.insert(id, mode.to_owned());
        Some(CodecOutput::line(line))
    }
}

pub struct ClaudeBackend;

#[async_trait::async_trait]
impl Backend for ClaudeBackend {
    fn name(&self) -> &'static str {
        BACKEND
    }

    /// Claude Code takes extra tools from MCP servers (`--mcp-config`). Its
    /// own permission prompt for a plugin tool (`can_use_tool`) is already an
    /// H7 approval of kind `plugin`, so H7 does not ask a second time.
    fn describe(&self) -> BackendInfo {
        BackendInfo {
            name: BACKEND,
            tool_injection: true,
            gate_tools: false,
            models: MODELS,
            modes: MODES,
            asking_modes: ASKING_MODES,
            resumable: true,
        }
    }

    /// Claude's text deltas (`--include-partial-messages`) are live only: the
    /// final text is all a Claude session ever recorded.
    fn live_text(&self) -> bool {
        true
    }

    /// Starts `claude` from PATH. On Windows a `.cmd` shim is run through
    /// `cmd.exe /c` (see [`super::process::spawn_json_lines`]).
    async fn spawn(&self, config: SessionConfig) -> anyhow::Result<BackendHandle> {
        let program =
            which::which("claude").map_err(|_| anyhow::anyhow!("claude CLI not found on PATH"))?;
        let codec = ClaudeCodec::with_mode(config.permission_mode.as_deref());
        spawn_json_lines(ProcessSpec {
            backend: BACKEND,
            program,
            args: claude_args(&config, None),
            env: claude_env(&config),
            cwd: config.cwd,
            codec: Box::new(codec),
            shutdown_grace: DEFAULT_SHUTDOWN_GRACE,
        })
    }

    /// `claude -p --resume <token> ...`, otherwise as `spawn`. See "Resume"
    /// in the module docs.
    async fn resume(
        &self,
        config: SessionConfig,
        token: &str,
    ) -> Result<BackendHandle, ResumeError> {
        let program =
            which::which("claude").map_err(|_| anyhow::anyhow!("claude CLI not found on PATH"))?;
        let codec = ClaudeCodec::with_mode(config.permission_mode.as_deref());
        let handle = spawn_json_lines(ProcessSpec {
            backend: BACKEND,
            program,
            args: claude_args(&config, Some(token)),
            env: claude_env(&config),
            cwd: config.cwd,
            codec: Box::new(codec),
            shutdown_grace: DEFAULT_SHUTDOWN_GRACE,
        })?;
        probe_resume(handle, token, RESUME_PROBE).await
    }
}

/// The `claude` command line for a session (without the program name);
/// with `resume`, one that picks up that conversation.
pub fn claude_args(config: &SessionConfig, resume: Option<&str>) -> Vec<String> {
    let mut args: Vec<String> = [
        "-p",
        "--output-format",
        "stream-json",
        "--input-format",
        "stream-json",
        "--verbose",
        "--include-partial-messages",
    ]
    .map(String::from)
    .to_vec();
    if let Some(launch) = config.tools.as_ref().and_then(|t| t.launch.as_ref()) {
        args.splice(1..1, ["--mcp-config".to_string(), launch.config_json()]);
    }
    // Before `--mcp-config`, whose variadic values the next flag closes.
    if let Some(token) = resume {
        args.splice(1..1, ["--resume".to_string(), token.to_string()]);
    }
    args.extend(["--permission-prompt-tool".to_string(), "stdio".to_string()]);
    // Lets `/permissions bypass` switch a running session to bypass. It does
    // not turn bypass on: the session starts in its configured mode, and only
    // the user's own `/permissions` (never a plugin) can pick bypass.
    args.push("--allow-dangerously-skip-permissions".to_string());
    if let Some(mode) = &config.permission_mode {
        args.extend(["--permission-mode".to_string(), mode.clone()]);
    }
    if let Some(model) = &config.model {
        args.extend(["--model".to_string(), model.clone()]);
    }
    if let Some(instructions) = &config.instructions {
        args.extend(["--append-system-prompt".to_string(), instructions.clone()]);
    }
    args
}

/// The environment `claude` runs with: `MCP_TOOL_TIMEOUT` long enough for an
/// `h7_ask` or `h7_wait` call, when the session has H7's bridge.
pub fn claude_env(config: &SessionConfig) -> Vec<(String, String)> {
    match config.tools.as_ref().and_then(|t| t.launch.as_ref()) {
        Some(_) => vec![(
            "MCP_TOOL_TIMEOUT".to_string(),
            super::BRIDGE_TOOL_TIMEOUT.as_millis().to_string(),
        )],
        None => Vec::new(),
    }
}

impl ClaudeCodec {
    /// Maps one line of `claude` stdout to events.
    pub fn parse_line(&self, line: &str) -> Vec<AgentEvent> {
        let value: Value = match serde_json::from_str(line.trim()) {
            Ok(value) => value,
            Err(error) => return vec![unparseable_line(BACKEND, &error, line)],
        };
        // `complete`: every part of the line is represented by `events`.
        let (mut events, complete) = match value.get("type").and_then(Value::as_str) {
            Some("system") if value["subtype"] == "init" => {
                let mut events = vec![AgentEvent::SessionStarted {
                    backend: BACKEND.into(),
                    model: string(&value["model"]),
                    backend_session_id: string(&value["session_id"]),
                }];
                if let Some(mode) = value["permissionMode"].as_str() {
                    events.extend(self.reported_mode(mode));
                }
                (events, true)
            }
            Some("stream_event") => return self.stream_event(&value),
            // One without a tool id falls through to `Raw` below.
            Some("tool_progress") if string(&value["tool_use_id"]).is_some() => {
                return string(&value["tool_use_id"])
                    .map(|id| AgentEvent::ToolProgress {
                        id,
                        chunk: String::new(),
                        stream: OutputStream::Text,
                        elapsed_ms: value["elapsed_time_seconds"]
                            .as_f64()
                            .filter(|s| s.is_finite() && *s >= 0.0)
                            .map(|s| (s * 1000.0) as u64),
                    })
                    .into_iter()
                    .collect();
            }
            Some("assistant") => {
                let message = string(&value["message"]["id"]).unwrap_or_default();
                let streamed = self.take_thinking(&message);
                let mut index = 0usize;
                map_blocks(&value, |block| {
                    let at = index;
                    index += 1;
                    match block["type"].as_str() {
                        Some("text") => Some(AgentEvent::AssistantText {
                            text: string(&block["text"])?,
                            partial: false,
                        }),
                        Some(kind @ ("thinking" | "redacted_thinking")) => {
                            let text = if kind == "thinking" {
                                string(&block["thinking"]).unwrap_or_default()
                            } else {
                                REDACTED_THINKING.to_owned()
                            };
                            Some(AgentEvent::Reasoning {
                                id: streamed
                                    .clone()
                                    .unwrap_or_else(|| format!("{message}:{at}")),
                                text,
                                partial: false,
                                summary: false,
                            })
                        }
                        Some("tool_use") => {
                            let name = string(&block["name"])?;
                            Some(AgentEvent::ToolCall {
                                id: string(&block["id"])?,
                                kind: tool_kind(&name),
                                name,
                                input: block["input"].clone(),
                            })
                        }
                        _ => None,
                    }
                })
            }
            Some("user") => map_blocks(&value, |block| match block["type"].as_str() {
                Some("tool_result") => Some(AgentEvent::ToolResult {
                    id: string(&block["tool_use_id"])?,
                    output: block["content"].clone(),
                    is_error: block["is_error"].as_bool().unwrap_or(false),
                }),
                _ => None,
            }),
            Some("result") => (result_events(&value), true),
            // Kept whole as `Raw`; an answer to a mode switch says more.
            Some("control_response") => (self.mode_answer(&value["response"]), false),
            Some("control_request") => match self.permission_request(&value) {
                Some(event) => (vec![event], true),
                None => (Vec::new(), false),
            },
            // Only a permission request this adapter asked about and that is
            // still unanswered is resolved. The line is kept either way: the id
            // may name a control request other than a permission prompt.
            Some("control_cancel_request") => (
                string(&value["request_id"])
                    .filter(|id| self.take_input(id).is_some())
                    .map(|id| AgentEvent::ApprovalResolved {
                        id,
                        approved: false,
                    })
                    .into_iter()
                    .collect(),
                false,
            ),
            _ => (Vec::new(), false),
        };
        if events.is_empty() || !complete {
            events.push(AgentEvent::Raw {
                backend: BACKEND.into(),
                data: value,
            });
        }
        events
    }

    /// The live events of a `stream_event` line (see "Live events" in the
    /// module docs); never `Raw`.
    fn stream_event(&self, value: &Value) -> Vec<AgentEvent> {
        if !value["parent_tool_use_id"].is_null() {
            return Vec::new();
        }
        let event = &value["event"];
        let mut stream = self.stream.lock().unwrap_or_else(PoisonError::into_inner);
        match event["type"].as_str() {
            Some("message_start") => {
                stream.message = string(&event["message"]["id"]);
                stream.thinking = None;
                Vec::new()
            }
            Some("content_block_start") => {
                if event["content_block"]["type"] == "thinking" {
                    let message = string(&value["api_message_id"])
                        .or_else(|| stream.message.clone())
                        .unwrap_or_default();
                    let index = event["index"].as_u64().unwrap_or(0);
                    stream.thinking = Some(format!("{message}:{index}"));
                } else {
                    stream.thinking = None;
                }
                Vec::new()
            }
            Some("content_block_delta") => {
                let delta = &event["delta"];
                match delta["type"].as_str() {
                    Some("thinking_delta") => {
                        let text = delta["thinking"].as_str().unwrap_or_default();
                        match (&stream.thinking, text.is_empty()) {
                            (Some(id), false) => vec![AgentEvent::Reasoning {
                                id: id.clone(),
                                text: text.to_owned(),
                                partial: true,
                                summary: false,
                            }],
                            _ => Vec::new(),
                        }
                    }
                    Some("text_delta") => match delta["text"].as_str() {
                        Some(text) if !text.is_empty() => vec![AgentEvent::AssistantText {
                            text: text.to_owned(),
                            partial: true,
                        }],
                        _ => Vec::new(),
                    },
                    _ => Vec::new(),
                }
            }
            _ => Vec::new(),
        }
    }

    /// The id of the thinking block of `message` being streamed, if any; the
    /// block is then complete (its whole text is in this `assistant` line).
    fn take_thinking(&self, message: &str) -> Option<String> {
        let mut stream = self.stream.lock().unwrap_or_else(PoisonError::into_inner);
        let id = stream.thinking.as_ref()?;
        if !id.starts_with(&format!("{message}:")) {
            return None;
        }
        stream.thinking.take()
    }

    /// `ApprovalRequested` for a `can_use_tool` control request, whose input is
    /// kept for the answer; `None` for any other control request, or one missing
    /// its id or tool name.
    fn permission_request(&self, value: &Value) -> Option<AgentEvent> {
        let request = &value["request"];
        if request["subtype"] != "can_use_tool" {
            return None;
        }
        let id = string(&value["request_id"])?;
        let tool = string(&request["tool_name"])?;
        let input = request["input"].clone();
        self.keep_input(&id, &tool, &input);
        Some(AgentEvent::ApprovalRequested {
            kind: tool_kind(&tool),
            id,
            tool,
            input,
        })
    }
}

/// Maps each block of `message.content` with `map`; the flag is false if
/// some block was not mapped.
fn map_blocks(
    value: &Value,
    mut map: impl FnMut(&Value) -> Option<AgentEvent>,
) -> (Vec<AgentEvent>, bool) {
    let mut events = Vec::new();
    let mut complete = true;
    for block in content_blocks(value) {
        match map(block) {
            Some(event) => events.push(event),
            None => complete = false,
        }
    }
    (events, complete)
}

/// `Usage` and `TurnCompleted` for a `result` line. Input tokens include the
/// cached ones, so the figure is what the turn actually consumed. The context
/// is the last model call of the turn (`usage.iterations`, last entry); the
/// window is the model's in `modelUsage` (see [`context_window`]).
fn result_events(value: &Value) -> Vec<AgentEvent> {
    let usage = &value["usage"];
    let tokens = |key: &str| usage[key].as_u64().unwrap_or(0);
    let context_tokens = usage["iterations"]
        .as_array()
        .and_then(|calls| calls.last())
        .map(|last| {
            [
                "input_tokens",
                "cache_creation_input_tokens",
                "cache_read_input_tokens",
                "output_tokens",
            ]
            .iter()
            .map(|key| last[*key].as_u64().unwrap_or(0))
            .fold(0u64, u64::saturating_add)
        });
    vec![
        AgentEvent::Usage {
            input_tokens: tokens("input_tokens")
                + tokens("cache_creation_input_tokens")
                + tokens("cache_read_input_tokens"),
            output_tokens: tokens("output_tokens"),
            cost_usd: value["total_cost_usd"].as_f64(),
            context_tokens,
            context_window: context_window(&value["modelUsage"]),
        },
        AgentEvent::TurnCompleted {
            is_error: value["is_error"].as_bool().unwrap_or(true),
            result: string(&value["result"]),
            turn: None,
        },
    ]
}

/// The context window of the session's model, from `result.modelUsage`
/// (cumulative, by model). Subagents can use other models, so the model is
/// the one that has read the most input; its `contextWindow` is the window.
fn context_window(models: &Value) -> Option<u64> {
    let read = |m: &Value| {
        [
            "inputTokens",
            "cacheReadInputTokens",
            "cacheCreationInputTokens",
        ]
        .iter()
        .map(|key| m[*key].as_u64().unwrap_or(0))
        .fold(0u64, u64::saturating_add)
    };
    models
        .as_object()?
        .values()
        .filter(|m| m["contextWindow"].as_u64().is_some())
        .max_by_key(|m| read(m))?["contextWindow"]
        .as_u64()
}

/// The blocks of `message.content`, if it is a list.
fn content_blocks(value: &Value) -> impl Iterator<Item = &Value> {
    value["message"]["content"].as_array().into_iter().flatten()
}

fn string(value: &Value) -> Option<String> {
    value.as_str().map(str::to_string)
}

/// One stdin line (no trailing newline) that sends `text` as a user message.
pub fn user_message_line(text: &str) -> String {
    json!({"type": "user", "message": {"role": "user", "content": text}}).to_string()
}

impl ClaudeCodec {
    /// One stdin line (no trailing newline) that answers permission request `id`.
    /// An allow echoes the request's input as `updatedInput` when it is still
    /// kept (see the module docs); either answer forgets it.
    pub fn approval_line(&self, id: &str, approved: bool) -> String {
        let asked = self.take_input(id);
        let decision = match (approved, asked) {
            (true, Some(asked)) => json!({"behavior": "allow", "updatedInput": asked.input}),
            (true, None) => json!({"behavior": "allow"}),
            (false, Some(asked)) if asked.tool == QUESTION_TOOL => {
                json!({"behavior": "deny", "message": DISMISSED})
            }
            (false, _) => json!({"behavior": "deny", "message": DENIED}),
        };
        control_response(id, decision)
    }

    /// One stdin line (no trailing newline) that allows question request
    /// `id` with `answers` (by question text) added to its input as
    /// `updatedInput` (see "Questions" in the module docs).
    pub fn answer_line(&self, id: &str, answers: &BTreeMap<String, String>) -> String {
        let mut input = self
            .take_input(id)
            .map_or_else(|| json!({}), |asked| asked.input);
        if !input.is_object() {
            input = json!({});
        }
        input["answers"] = json!(answers);
        control_response(id, json!({"behavior": "allow", "updatedInput": input}))
    }
}

/// A `control_response` line answering control request `id` with `decision`.
fn control_response(id: &str, decision: Value) -> String {
    json!({
        "type": "control_response",
        "response": {"subtype": "success", "request_id": id, "response": decision},
    })
    .to_string()
}

static NEXT_CONTROL: AtomicU64 = AtomicU64::new(1);

fn control_request(prefix: &str, request: Value) -> String {
    control_request_with_id(prefix, request).1
}

/// A control request line and its id.
fn control_request_with_id(prefix: &str, request: Value) -> (String, String) {
    let id = format!(
        "h7-{prefix}-{}",
        NEXT_CONTROL.fetch_add(1, Ordering::Relaxed)
    );
    let line = json!({"type": "control_request", "request_id": id, "request": request}).to_string();
    (id, line)
}

/// One stdin line (no trailing newline) that interrupts the running turn.
pub fn interrupt_line() -> String {
    control_request("interrupt", json!({"subtype": "interrupt"}))
}

/// One stdin line (no trailing newline) that switches the model.
pub fn set_model_line(model: &str) -> String {
    control_request("set-model", json!({"subtype": "set_model", "model": model}))
}

/// One stdin line (no trailing newline) that switches the permission mode.
pub fn set_mode_line(mode: &str) -> String {
    set_mode_request(mode).1
}

/// [`set_mode_line`] with its request id.
fn set_mode_request(mode: &str) -> (String, String) {
    control_request_with_id(
        "set-mode",
        json!({"subtype": "set_permission_mode", "mode": mode}),
    )
}

#[cfg(test)]
mod tests {
    use serde_json::Value;

    use super::*;

    #[test]
    fn the_plugin_prefix_names_h7_s_server() {
        assert_eq!(PLUGIN_TOOL_PREFIX, format!("mcp__{H7_MCP_SERVER}__"));
    }
    use crate::backend::{H7_MCP_SERVER, McpLaunch, PluginTools, stub_host};

    thread_local! {
        /// The codec of the running test (each test runs on its own thread,
        /// so tests never share open requests).
        static CODEC: ClaudeCodec = ClaudeCodec::default();
    }

    fn parse_line(line: &str) -> Vec<AgentEvent> {
        CODEC.with(|codec| codec.parse_line(line))
    }

    fn approval_line(id: &str, approved: bool) -> String {
        CODEC.with(|codec| codec.approval_line(id, approved))
    }

    const TEXT: &str = include_str!("../../tests/fixtures/claude/text.jsonl");
    const TOOL: &str = include_str!("../../tests/fixtures/claude/tool.jsonl");

    /// Every event of a fixture, in order, without `Raw`.
    fn parse_fixture(fixture: &str) -> Vec<AgentEvent> {
        fixture
            .lines()
            .flat_map(parse_line)
            .filter(|e| !matches!(e, AgentEvent::Raw { .. }))
            .collect()
    }

    fn position(events: &[AgentEvent], what: &str, pred: impl Fn(&AgentEvent) -> bool) -> usize {
        events
            .iter()
            .position(pred)
            .unwrap_or_else(|| panic!("no {what} in {events:#?}"))
    }

    /// Checks the events every recorded turn produces, in order; returns them.
    fn assert_turn(fixture: &str, reply: &str) -> Vec<AgentEvent> {
        let events = parse_fixture(fixture);
        let started: Vec<_> = events
            .iter()
            .filter(|e| matches!(e, AgentEvent::SessionStarted { .. }))
            .collect();
        assert_eq!(started.len(), 1, "{events:#?}");
        let AgentEvent::SessionStarted {
            backend,
            model,
            backend_session_id,
        } = started[0]
        else {
            unreachable!()
        };
        assert_eq!(backend, "claude");
        assert!(model.as_deref().is_some_and(|m| !m.is_empty()), "{model:?}");
        assert!(
            backend_session_id.as_deref().is_some_and(|s| !s.is_empty()),
            "{backend_session_id:?}"
        );

        let start = position(&events, "SessionStarted", |e| {
            matches!(e, AgentEvent::SessionStarted { .. })
        });
        let text = position(
            &events,
            "final AssistantText",
            |e| matches!(e, AgentEvent::AssistantText { text, partial: false } if text.contains(reply)),
        );
        let usage = position(&events, "Usage", |e| matches!(e, AgentEvent::Usage { .. }));
        let done = position(&events, "TurnCompleted", |e| {
            matches!(
                e,
                AgentEvent::TurnCompleted {
                    is_error: false,
                    ..
                }
            )
        });
        assert!(start < text && text < usage && usage < done, "{events:#?}");
        assert_eq!(
            events
                .iter()
                .filter(|e| matches!(e, AgentEvent::Usage { .. }))
                .count(),
            1
        );
        assert_eq!(done, events.len() - 1, "TurnCompleted must come last");
        events
    }

    #[test]
    fn text_fixture_is_one_plain_turn() {
        let events = assert_turn(TEXT, "pong");
        assert_eq!(
            events.last(),
            Some(&AgentEvent::TurnCompleted {
                is_error: false,
                result: Some("pong".into()),
                turn: None,
            })
        );
        let usage = events
            .iter()
            .find(|e| matches!(e, AgentEvent::Usage { .. }))
            .unwrap();
        let AgentEvent::Usage {
            input_tokens,
            output_tokens,
            cost_usd,
            context_tokens,
            context_window,
        } = usage
        else {
            unreachable!()
        };
        assert!(*input_tokens > 0 && *output_tokens > 0, "{usage:?}");
        assert!(cost_usd.is_some_and(|c| c > 0.0), "{usage:?}");
        // The last call: 2 input + 23561 cache creation + 18079 cache read + 4 output.
        assert_eq!(*context_tokens, Some(41_646));
        assert_eq!(*context_window, Some(1_000_000));
    }

    #[test]
    fn the_context_is_the_last_call_and_the_window_the_main_model() {
        let line = json!({
            "type": "result", "is_error": false, "result": "ok",
            "usage": {"input_tokens": 9, "output_tokens": 50, "iterations": [
                {"input_tokens": 3, "cache_read_input_tokens": 1000, "output_tokens": 20},
                {"input_tokens": 1, "cache_read_input_tokens": 1200, "cache_creation_input_tokens": 30, "output_tokens": 30},
            ]},
            "modelUsage": {
                "claude-haiku-x": {"inputTokens": 500, "contextWindow": 200_000},
                "claude-opus-x": {"inputTokens": 4, "cacheReadInputTokens": 2200, "contextWindow": 1_000_000},
            },
        });
        let events = result_events(&line);
        assert!(
            matches!(
                events[0],
                AgentEvent::Usage {
                    context_tokens: Some(1261),
                    context_window: Some(1_000_000),
                    ..
                }
            ),
            "{:?}",
            events[0]
        );
        // An older CLI without these fields: nothing is guessed.
        let events = result_events(&json!({"type": "result", "usage": {"input_tokens": 1}}));
        assert!(matches!(
            events[0],
            AgentEvent::Usage {
                context_tokens: None,
                context_window: None,
                ..
            }
        ));
    }

    #[test]
    fn tool_fixture_pairs_a_call_with_its_result() {
        let events = assert_turn(TOOL, "h7 fixture");
        let call = position(&events, "ToolCall", |e| {
            matches!(e, AgentEvent::ToolCall { .. })
        });
        let AgentEvent::ToolCall {
            id, name, input, ..
        } = &events[call]
        else {
            unreachable!()
        };
        assert_eq!(name, "Read");
        assert!(
            matches!(
                &events[call],
                AgentEvent::ToolCall {
                    kind: ToolKind::Read,
                    ..
                }
            ),
            "{events:#?}"
        );
        assert!(input.get("file_path").is_some(), "{input}");
        let result = position(
            &events,
            "ToolResult",
            |e| matches!(e, AgentEvent::ToolResult { id: r, .. } if r == id),
        );
        assert!(call < result, "{events:#?}");
        let AgentEvent::ToolResult {
            output, is_error, ..
        } = &events[result]
        else {
            unreachable!()
        };
        assert!(!is_error);
        assert!(output.to_string().contains("h7 fixture"), "{output}");
    }

    #[test]
    fn every_fixture_line_yields_something() {
        for line in TEXT.lines().chain(TOOL.lines()) {
            assert!(!parse_line(line).is_empty(), "{line}");
        }
    }

    /// The whole line must not be echoed: escaped as JSON, a long line of
    /// control bytes could outgrow a protocol frame.
    #[test]
    fn a_long_unparseable_line_is_echoed_only_in_part() {
        // Two-byte characters at an odd offset: the cut cannot land mid-character.
        let line = format!("x{}", "\u{e9}".repeat(1024 * 1024));
        let events = parse_line(&line);
        assert_eq!(events.len(), 1, "{} events", events.len());
        let AgentEvent::BackendError { message } = &events[0] else {
            panic!("not a backend error");
        };
        assert!(message.len() < 2048, "{} bytes echoed", message.len());
        assert!(message.contains("x\u{e9}\u{e9}"), "the start is gone");
        assert!(
            message.contains(&format!("{} bytes", line.len())),
            "the full length is not reported"
        );
    }

    #[test]
    fn non_json_is_a_backend_error() {
        let events = parse_line("this is not json");
        assert_eq!(events.len(), 1, "{events:?}");
        assert!(
            matches!(&events[0], AgentEvent::BackendError { message } if message.contains("this is not json")),
            "{events:?}"
        );
    }

    #[test]
    fn unknown_type_is_raw_with_the_whole_line() {
        let line = r#"{"type":"something_new","x":[1,2],"nested":{"a":"b"}}"#;
        let events = parse_line(line);
        assert_eq!(
            events,
            vec![AgentEvent::Raw {
                backend: "claude".into(),
                data: serde_json::from_str(line).unwrap(),
            }]
        );
    }

    #[test]
    fn unmapped_blocks_beside_mapped_ones_add_one_raw_with_the_whole_line() {
        let line = r#"{"type":"assistant","message":{"content":[{"type":"image","source":{}},{"type":"text","text":"hi"}]}}"#;
        assert_eq!(
            parse_line(line),
            vec![
                AgentEvent::AssistantText {
                    text: "hi".into(),
                    partial: false
                },
                AgentEvent::Raw {
                    backend: "claude".into(),
                    data: serde_json::from_str(line).unwrap(),
                },
            ]
        );
    }

    #[test]
    fn user_text_beside_a_tool_result_adds_one_raw() {
        let line = r#"{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"t1","content":"ok"},{"type":"text","text":"note"}]}}"#;
        assert_eq!(
            parse_line(line),
            vec![
                AgentEvent::ToolResult {
                    id: "t1".into(),
                    output: Value::from("ok"),
                    is_error: false,
                },
                AgentEvent::Raw {
                    backend: "claude".into(),
                    data: serde_json::from_str(line).unwrap(),
                },
            ]
        );
    }

    #[test]
    fn fully_mapped_lines_add_no_raw() {
        let line = r#"{"type":"assistant","message":{"content":[{"type":"text","text":"hi"}]}}"#;
        assert_eq!(
            parse_line(line),
            vec![AgentEvent::AssistantText {
                text: "hi".into(),
                partial: false
            }]
        );
    }

    #[test]
    fn recorded_interrupt_result_is_an_error_turn() {
        // The `result` line recorded after an interrupt (trimmed to the fields
        // the parser reads).
        let line = r#"{"type":"result","subtype":"error_during_execution","is_error":true,"result":null,"total_cost_usd":0.25,"usage":{"input_tokens":0,"output_tokens":0}}"#;
        let events = parse_line(line);
        assert_eq!(
            events.last(),
            Some(&AgentEvent::TurnCompleted {
                is_error: true,
                result: None,
                turn: None,
            })
        );
    }

    #[test]
    fn user_message_line_is_one_json_line() {
        let line = user_message_line("hi\nthere");
        assert!(!line.contains('\n'), "{line}");
        let value: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(value["type"], "user");
        assert_eq!(value["message"]["role"], "user");
        assert_eq!(value["message"]["content"], "hi\nthere");
    }

    fn config(permission_mode: Option<&str>) -> SessionConfig {
        SessionConfig {
            session_id: "test".into(),
            cwd: std::env::temp_dir(),
            permission_mode: permission_mode.map(str::to_string),
            model: None,
            tools: None,
            instructions: None,
        }
    }

    #[test]
    fn args_with_plugin_tools_pass_the_mcp_config_right_after_p() {
        let launch = McpLaunch {
            command: "/bin/h7".into(),
            args: vec!["mcp-bridge".into()],
            env: vec![],
        };
        let mut cfg = config(None);
        cfg.tools = Some(PluginTools {
            launch: Some(launch.clone()),
            host: Some(stub_host()),
            builtins: None,
        });
        let args = claude_args(&cfg, None);
        assert_eq!(
            &args[..3],
            [
                "-p".to_string(),
                "--mcp-config".into(),
                launch.config_json()
            ]
        );
        assert_eq!(args[3], "--output-format"); // the variadic flag is closed by the next flag
        assert!(
            !args
                .iter()
                .any(|a| a == "--strict-mcp-config" || a == "--allowedTools")
        );
    }

    #[test]
    fn resume_args_put_the_token_before_the_mcp_config_and_keep_every_flag() {
        let launch = McpLaunch {
            command: "/bin/h7".into(),
            args: vec!["mcp-bridge".into()],
            env: vec![],
        };
        let mut cfg = config(Some("plan"));
        cfg.tools = Some(PluginTools {
            launch: Some(launch.clone()),
            host: Some(stub_host()),
            builtins: None,
        });
        let fresh = claude_args(&cfg, None);
        let resumed = claude_args(&cfg, Some("5d0c"));
        assert_eq!(
            &resumed[..5],
            [
                "-p".to_string(),
                "--resume".into(),
                "5d0c".into(),
                "--mcp-config".into(),
                launch.config_json()
            ]
        );
        // Every other flag as for a new session.
        let mut without: Vec<String> = resumed.clone();
        without.drain(1..3);
        assert_eq!(without, fresh);
    }

    #[test]
    fn a_saved_model_is_passed_at_start() {
        let mut cfg = config(None);
        cfg.model = Some("opus".into());
        let args = claude_args(&cfg, Some("t"));
        assert_eq!(&args[args.len() - 2..], ["--model", "opus"]);
        assert!(!claude_args(&config(None), None).contains(&"--model".to_string()));
    }

    /// Recorded with 2.1.346: a turn after `--resume` announces one session
    /// id. (The fixture is sanitised, so this checks the parse, not that the
    /// CLI kept the id: the recording did, before sanitising.)
    #[test]
    fn the_resume_fixture_announces_one_session_id() {
        const RESUME: &str = include_str!("../../tests/fixtures/claude/resume.jsonl");
        let events = parse_fixture(RESUME);
        let started: Vec<_> = events
            .iter()
            .filter_map(|e| match e {
                AgentEvent::SessionStarted {
                    backend_session_id, ..
                } => Some(backend_session_id.clone()),
                _ => None,
            })
            .collect();
        assert_eq!(
            started,
            [Some("00000000-0000-0000-0000-000000000000".to_string())]
        );
        assert!(events.contains(&AgentEvent::AssistantText {
            text: "lantern".into(),
            partial: false,
        }));
        assert!(matches!(
            events.last(),
            Some(AgentEvent::TurnCompleted {
                is_error: false,
                ..
            })
        ));
    }

    #[test]
    fn the_session_instruction_and_the_tool_timeout_reach_the_cli() {
        let mut cfg = config(None);
        assert!(claude_env(&cfg).is_empty());
        cfg.instructions = Some("You are running inside H7".into());
        cfg.tools = Some(PluginTools {
            launch: Some(McpLaunch::bridge("/bin/h7".into())),
            host: None,
            builtins: None,
        });
        let args = claude_args(&cfg, None);
        let at = args
            .iter()
            .position(|a| a == "--append-system-prompt")
            .unwrap();
        assert_eq!(args[at + 1], "You are running inside H7");
        assert_eq!(
            claude_env(&cfg),
            [("MCP_TOOL_TIMEOUT".to_string(), "1900000".to_string())]
        );
        assert_eq!(tool_kind("mcp__h7__h7_send"), ToolKind::Tunnel);
        assert_eq!(tool_kind("mcp__h7__echo"), ToolKind::Plugin);
    }

    #[test]
    fn args_without_a_launch_are_unchanged() {
        let mut cfg = config(None);
        cfg.tools = Some(PluginTools {
            launch: None,
            host: Some(stub_host()),
            builtins: None,
        });
        assert_eq!(claude_args(&cfg, None), claude_args(&config(None), None));
    }

    const BASE_ARGS: [&str; 7] = [
        "-p",
        "--output-format",
        "stream-json",
        "--input-format",
        "stream-json",
        "--verbose",
        "--include-partial-messages",
    ];

    const PROMPT_ARGS: [&str; 3] = [
        "--permission-prompt-tool",
        "stdio",
        "--allow-dangerously-skip-permissions",
    ];

    #[test]
    fn args_without_a_permission_mode_route_prompts_over_stdio() {
        let mut expected = BASE_ARGS.map(String::from).to_vec();
        expected.extend(PROMPT_ARGS.map(String::from));
        assert_eq!(claude_args(&config(None), None), expected);
    }

    #[test]
    fn args_with_a_permission_mode() {
        let mut expected = BASE_ARGS.map(String::from).to_vec();
        expected.extend(PROMPT_ARGS.map(String::from));
        expected.extend(["--permission-mode".into(), "acceptEdits".into()]);
        assert_eq!(claude_args(&config(Some("acceptEdits")), None), expected);
    }

    /// A session may switch from a mode that never prompts to one that does, so
    /// prompts always come over stdio.
    #[test]
    fn args_route_prompts_over_stdio_in_every_mode() {
        for mode in [
            None,
            Some("default"),
            Some("bypassPermissions"),
            Some("dontAsk"),
        ] {
            let args = claude_args(&config(mode), None);
            let at = args
                .iter()
                .position(|a| a == "--permission-prompt-tool")
                .unwrap();
            assert_eq!(args[at + 1], "stdio", "{mode:?}");
        }
    }

    #[test]
    fn auto_is_a_mode_but_not_one_that_asks() {
        assert_eq!(
            MODES,
            [
                "default",
                "acceptEdits",
                "plan",
                "auto",
                "bypassPermissions"
            ]
        );
        assert!(
            !ASKING_MODES.contains(&"auto"),
            "auto decides for itself: plugins may not deliver into it"
        );
        assert!(MODES.iter().all(|m| !m.is_empty()));
        // The mode reaches the CLI as given.
        let mut expected: Vec<String> = claude_args(&config(None), None);
        expected.extend(["--permission-mode".into(), "auto".into()]);
        assert_eq!(claude_args(&config(Some("auto")), None), expected);
    }

    #[test]
    fn set_model_and_mode_are_control_requests() {
        let model: Value = serde_json::from_str(&set_model_line("opus")).unwrap();
        assert_eq!(model["type"], "control_request");
        assert_eq!(
            model["request"],
            json!({"subtype": "set_model", "model": "opus"})
        );
        assert!(
            model["request_id"]
                .as_str()
                .unwrap()
                .starts_with("h7-set-model-")
        );
        let mode: Value = serde_json::from_str(&set_mode_line("plan")).unwrap();
        assert_eq!(
            mode["request"],
            json!({"subtype": "set_permission_mode", "mode": "plan"})
        );
        assert!(
            mode["request_id"]
                .as_str()
                .unwrap()
                .starts_with("h7-set-mode-")
        );
        assert_ne!(
            serde_json::from_str::<Value>(&set_mode_line("plan")).unwrap()["request_id"],
            mode["request_id"]
        );
        // The codec writes them.
        let mut codec = ClaudeCodec::default();
        let line = codec.set_model("haiku").unwrap().lines.remove(0);
        assert_eq!(
            serde_json::from_str::<Value>(&line).unwrap()["request"]["model"],
            "haiku"
        );
        let line = codec.set_mode("plan").unwrap().lines.remove(0);
        assert_eq!(
            serde_json::from_str::<Value>(&line).unwrap()["request"]["mode"],
            "plan"
        );
    }

    /// What the CLI answers a `set_permission_mode` it refuses (the shape
    /// recorded from 2.1.346: the code is in `error_code`).
    fn refused(id: &str, error: &str, code: &str) -> String {
        json!({
            "type": "control_response",
            "response": {"subtype": "error", "request_id": id, "error": error, "error_code": code},
        })
        .to_string()
    }

    const CONTROL_RESPONSES: &str =
        include_str!("../../tests/fixtures/claude/control_responses.jsonl");

    /// The recorded answers, in the order they arrived, to `plan` (p1),
    /// `auto` (p2), `bypassPermissions` (p3, the CLI not launched with the
    /// bypass flag) and `default` (p4), then `set_model haiku` (m1). The
    /// answer to `auto` came last, and said `default`.
    #[test]
    fn the_recorded_mode_answers_set_the_mode_the_cli_took() {
        let mut codec = ClaudeCodec::with_mode(None);
        let mut fixture = CONTROL_RESPONSES.to_owned();
        for (recorded, mode) in [
            ("p1", "plan"),
            ("p2", "auto"),
            ("p3", "bypassPermissions"),
            ("p4", "default"),
        ] {
            let id = request_id(&codec.set_mode(mode).unwrap());
            fixture = fixture.replace(&format!("\"{recorded}\""), &format!("\"{id}\""));
        }
        let lines: Vec<_> = fixture.lines().collect();
        assert_eq!(lines.len(), 5);
        // plan: taken, nothing to say while other switches are on their way.
        assert!(mode_events(codec.parse_line(lines[0])).is_empty());
        // bypass: refused, with the CLI's code and reason.
        let refusal = mode_events(codec.parse_line(lines[1]));
        assert!(
            matches!(&refusal[..], [AgentEvent::Notice { level: NoticeLevel::Warn, text }]
                if text.starts_with("Claude refused permissions bypassPermissions (bypass_not_launched): Cannot set")),
            "{refusal:?}"
        );
        // default: taken.
        assert!(mode_events(codec.parse_line(lines[2])).is_empty());
        // auto, out of order: the CLI took default. The session already holds
        // default (the last switch sent), so only the notice remains.
        assert_eq!(
            mode_events(codec.parse_line(lines[3])),
            [AgentEvent::Notice {
                level: NoticeLevel::Warn,
                text: "Claude took permissions default instead of auto".into(),
            }]
        );
        assert_eq!(codec.modes().current, "default");
        assert!(codec.modes().asked.is_empty());
        // The model answer is kept as it came.
        assert!(matches!(
            &codec.parse_line(lines[4])[..],
            [AgentEvent::Raw { .. }]
        ));
        // Every line is kept whole as `Raw` too.
        for line in lines {
            assert!(
                codec
                    .parse_line(line)
                    .iter()
                    .any(|e| matches!(e, AgentEvent::Raw { .. }))
            );
        }
    }

    /// `auto` alone, answered with `default`: the session is told the mode
    /// the CLI took, and why it is not the one asked.
    #[test]
    fn auto_answered_with_default_puts_the_session_on_default() {
        let mut codec = ClaudeCodec::with_mode(None);
        let auto = codec.set_mode("auto").unwrap();
        let answer = json!({"type": "control_response", "response": {"subtype": "success",
            "request_id": request_id(&auto), "response": {"mode": "default"}}});
        assert_eq!(
            mode_events(codec.parse_line(&answer.to_string())),
            [
                AgentEvent::Notice {
                    level: NoticeLevel::Warn,
                    text: "Claude took permissions default instead of auto".into(),
                },
                AgentEvent::ModeChanged {
                    mode: "default".into()
                },
            ]
        );
    }

    /// A refusal in the older shape (`code`) still gives the code.
    #[test]
    fn a_refusal_with_code_instead_of_error_code_still_says_why() {
        let mut codec = ClaudeCodec::with_mode(None);
        let plan = codec.set_mode("plan").unwrap();
        let line = json!({"type": "control_response", "response": {"subtype": "error",
            "request_id": request_id(&plan), "error": "no", "code": "invalid_mode"}});
        let events = mode_events(codec.parse_line(&line.to_string()));
        assert!(
            matches!(&events[0], AgentEvent::Notice { text, .. } if text.contains("(invalid_mode): no")),
            "{events:?}"
        );
    }

    /// Answers to two switches arriving in reverse order are each matched by
    /// id; the last to arrive sets the mode.
    #[test]
    fn mode_answers_out_of_order_are_matched_by_id() {
        let mut codec = ClaudeCodec::with_mode(None);
        let first = codec.set_mode("plan").unwrap();
        let second = codec.set_mode("acceptEdits").unwrap();
        let ok = |id: String, mode: &str| {
            json!({"type": "control_response", "response": {"subtype": "success",
                "request_id": id, "response": {"mode": mode}}})
            .to_string()
        };
        assert!(mode_events(codec.parse_line(&ok(request_id(&second), "acceptEdits"))).is_empty());
        assert_eq!(
            mode_events(codec.parse_line(&ok(request_id(&first), "plan"))),
            [AgentEvent::ModeChanged {
                mode: "plan".into()
            }]
        );
    }

    fn init(mode: &str) -> String {
        json!({"type": "system", "subtype": "init", "session_id": "s", "model": "m", "permissionMode": mode})
            .to_string()
    }

    fn request_id(output: &CodecOutput) -> String {
        let line: Value = serde_json::from_str(&output.lines[0]).unwrap();
        line["request_id"].as_str().unwrap().to_owned()
    }

    fn mode_events(events: Vec<AgentEvent>) -> Vec<AgentEvent> {
        events
            .into_iter()
            .filter(|e| {
                matches!(
                    e,
                    AgentEvent::ModeChanged { .. } | AgentEvent::Notice { .. }
                )
            })
            .collect()
    }

    /// The owner's case: cycling default, acceptEdits, plan, auto, bypass.
    /// The CLI took auto and refused bypass (not launched with
    /// `--allow-dangerously-skip-permissions`): the mode goes back to auto,
    /// with a warning that says why.
    #[test]
    fn a_refused_mode_switch_puts_the_mode_back_and_says_why() {
        let mut codec = ClaudeCodec::with_mode(None);
        assert!(mode_events(codec.parse_line(&init("default"))).is_empty());
        let auto = codec.set_mode("auto").unwrap();
        let success = json!({"type": "control_response", "response": {"subtype": "success", "request_id": request_id(&auto)}});
        assert!(mode_events(codec.parse_line(&success.to_string())).is_empty());
        let bypass = codec.set_mode("bypassPermissions").unwrap();
        let events = codec.parse_line(&refused(
            &request_id(&bypass),
            "Cannot set permission mode to bypassPermissions because the session was not launched with --dangerously-skip-permissions",
            "bypass_not_launched",
        ));
        assert_eq!(
            mode_events(events.clone()),
            [
                AgentEvent::Notice {
                    level: NoticeLevel::Warn,
                    text: "Claude refused permissions bypassPermissions (bypass_not_launched): Cannot set permission mode to bypassPermissions because the session was not launched with --dangerously-skip-permissions; still auto".into(),
                },
                AgentEvent::ModeChanged {
                    mode: "auto".into()
                },
            ]
        );
        // The CLI's line is kept, as every control response is.
        assert!(matches!(events.last(), Some(AgentEvent::Raw { .. })));
        // An answer to some other request changes nothing.
        let other = refused("h7-interrupt-9", "no turn", "x");
        assert!(mode_events(codec.parse_line(&other)).is_empty());
    }

    /// The CLI reports its mode at the start of every turn: a mode it
    /// changed itself (plan mode left through `ExitPlanMode`) is taken, but
    /// not while a switch is on its way (the report may predate it).
    #[test]
    fn the_mode_each_turn_reports_is_taken_when_it_changed() {
        let mut codec = ClaudeCodec::with_mode(Some("plan"));
        assert!(mode_events(codec.parse_line(&init("plan"))).is_empty());
        assert_eq!(
            mode_events(codec.parse_line(&init("default"))),
            [
                AgentEvent::Notice {
                    level: NoticeLevel::Info,
                    text: "permissions: default (Claude changed them)".into(),
                },
                AgentEvent::ModeChanged {
                    mode: "default".into()
                },
            ]
        );
        let pending = codec.set_mode("acceptEdits").unwrap();
        assert!(mode_events(codec.parse_line(&init("default"))).is_empty());
        let done = json!({"type": "control_response", "response": {"subtype": "success", "request_id": request_id(&pending)}});
        assert!(mode_events(codec.parse_line(&done.to_string())).is_empty());
        assert!(mode_events(codec.parse_line(&init("acceptEdits"))).is_empty());
        // Started without a mode: the first report is what the CLI chose.
        let codec = ClaudeCodec::with_mode(None);
        assert_eq!(
            mode_events(codec.parse_line(&init("plan"))),
            [
                AgentEvent::Notice {
                    level: NoticeLevel::Info,
                    text: "permissions: plan (Claude changed them)".into(),
                },
                AgentEvent::ModeChanged {
                    mode: "plan".into()
                },
            ]
        );
    }

    const APPROVAL_ALLOW: &str = include_str!("../../tests/fixtures/claude/approval_allow.jsonl");
    const APPROVAL_DENY: &str = include_str!("../../tests/fixtures/claude/approval_deny.jsonl");
    const APPROVAL_INTERRUPT: &str =
        include_str!("../../tests/fixtures/claude/approval_interrupt.jsonl");

    /// The `ApprovalRequested` every approval fixture holds for its `Write`.
    fn requested(id: &str) -> AgentEvent {
        AgentEvent::ApprovalRequested {
            id: id.into(),
            tool: "Write".into(),
            kind: ToolKind::Edit,
            input: serde_json::json!({"file_path": "REDACTED_PATH\\probe.txt", "content": "hi"}),
        }
    }

    /// Checks that `fixture` asks for the `Write` once, as approval `id`,
    /// after its tool call and before its result; returns that result.
    fn assert_approval_between_call_and_result(events: &[AgentEvent], id: &str) -> AgentEvent {
        let approvals: Vec<_> = events
            .iter()
            .filter(|e| matches!(e, AgentEvent::ApprovalRequested { .. }))
            .collect();
        assert_eq!(approvals, [&requested(id)], "{events:#?}");
        let call = position(
            events,
            "ToolCall",
            |e| matches!(e, AgentEvent::ToolCall { name, .. } if name == "Write"),
        );
        let AgentEvent::ToolCall { id: call_id, .. } = &events[call] else {
            unreachable!()
        };
        assert!(
            matches!(
                &events[call],
                AgentEvent::ToolCall {
                    kind: ToolKind::Edit,
                    ..
                }
            ),
            "{events:#?}"
        );
        let approval = position(events, "ApprovalRequested", |e| {
            matches!(e, AgentEvent::ApprovalRequested { .. })
        });
        let result = position(
            events,
            "ToolResult",
            |e| matches!(e, AgentEvent::ToolResult { id: r, .. } if r == call_id),
        );
        assert!(call < approval && approval < result, "{events:#?}");
        events[result].clone()
    }

    #[test]
    fn approval_allow_fixture_asks_then_writes() {
        let events = assert_turn(APPROVAL_ALLOW, "probe.txt");
        let result = assert_approval_between_call_and_result(
            &events,
            "c77288bc-646e-43e9-ab69-6646ede63098",
        );
        assert!(
            matches!(&result, AgentEvent::ToolResult { is_error: false, output, .. }
                if output.to_string().contains("File created successfully")),
            "{result:?}"
        );
    }

    #[test]
    fn approval_deny_fixture_asks_then_reports_the_denial() {
        let events = assert_turn(APPROVAL_DENY, "wasn't created");
        let result = assert_approval_between_call_and_result(
            &events,
            "ab290d7b-95b7-4d0c-8b12-cdc18fa956f8",
        );
        assert_eq!(
            result,
            AgentEvent::ToolResult {
                id: "toolu_01WHUEGHy5HKE5aWAZsMsoCm".into(),
                output: Value::from("denied by user"),
                is_error: true,
            }
        );
    }

    #[test]
    fn approval_interrupt_fixture_cancels_the_request_and_fails_the_turn() {
        let recorded = "7eea2ebd-586c-406a-845d-af278d24ecf4";
        let id = "test-interrupt-fixture";
        let events = parse_fixture(&APPROVAL_INTERRUPT.replace(recorded, id));
        assert_approval_between_call_and_result(&events, id);
        let requested = position(&events, "ApprovalRequested", |e| {
            matches!(e, AgentEvent::ApprovalRequested { .. })
        });
        let cancelled = position(&events, "ApprovalResolved", |e| {
            *e == AgentEvent::ApprovalResolved {
                id: id.into(),
                approved: false,
            }
        });
        assert!(requested < cancelled, "{events:#?}");
        assert!(
            matches!(
                events.last(),
                Some(AgentEvent::TurnCompleted { is_error: true, .. })
            ),
            "{events:#?}"
        );
    }

    #[test]
    fn a_permission_request_is_exactly_one_approval_request() {
        let line = APPROVAL_ALLOW
            .lines()
            .find(|l| l.contains(r#""subtype":"can_use_tool""#))
            .unwrap();
        assert_eq!(
            parse_line(line),
            vec![requested("c77288bc-646e-43e9-ab69-6646ede63098")]
        );
    }

    #[test]
    fn a_cancelled_permission_request_is_resolved_as_denied_and_kept_as_raw() {
        // The id may name a control request other than a permission prompt,
        // so the line itself is kept too.
        let id = "test-cancel-resolves";
        parse_line(&permission_request_line(id));
        let line = format!(r#"{{"type":"control_cancel_request","request_id":"{id}"}}"#);
        assert_eq!(
            parse_line(&line),
            vec![
                AgentEvent::ApprovalResolved {
                    id: id.into(),
                    approved: false,
                },
                AgentEvent::Raw {
                    backend: "claude".into(),
                    data: serde_json::from_str(&line).unwrap(),
                },
            ]
        );
    }

    /// Resolving a request nobody asked about, or one already answered,
    /// would break the event contract: such a cancel is only kept as `Raw`.
    #[test]
    fn a_cancel_of_a_request_not_open_is_only_raw() {
        let raw = |line: &str| AgentEvent::Raw {
            backend: "claude".into(),
            data: serde_json::from_str(line).unwrap(),
        };
        let unknown = r#"{"type":"control_cancel_request","request_id":"never-asked-r1"}"#;
        assert_eq!(parse_line(unknown), vec![raw(unknown)]);

        let id = "test-cancel-after-answer";
        parse_line(&permission_request_line(id));
        approval_line(id, true);
        let answered = format!(r#"{{"type":"control_cancel_request","request_id":"{id}"}}"#);
        assert_eq!(parse_line(&answered), vec![raw(&answered)]);
    }

    fn cancel_line(id: &str) -> String {
        format!(r#"{{"type":"control_cancel_request","request_id":"{id}"}}"#)
    }

    fn resolves(events: &[AgentEvent], id: &str) -> bool {
        events
            .iter()
            .any(|e| matches!(e, AgentEvent::ApprovalResolved { id: got, .. } if got == id))
    }

    /// Many requests open at once, in this session and in others, must not
    /// push a live request out: its cancel still resolves it.
    #[test]
    fn a_live_request_is_cancellable_however_many_others_are_open() {
        let codec = ClaudeCodec::default();
        codec.parse_line(&permission_request_line("live-first"));
        for n in 0..1000 {
            codec.parse_line(&permission_request_line(&format!("other-{n}")));
            let other = ClaudeCodec::default();
            other.parse_line(&permission_request_line(&format!("elsewhere-{n}")));
        }
        assert!(resolves(
            &codec.parse_line(&cancel_line("live-first")),
            "live-first"
        ));
        assert!(resolves(
            &codec.parse_line(&cancel_line("other-999")),
            "other-999"
        ));
        // Resolved once only.
        assert!(!resolves(
            &codec.parse_line(&cancel_line("live-first")),
            "live-first"
        ));
    }

    /// A session that ends with a request pending takes it along: nothing is
    /// left behind, and no other session can resolve it.
    #[test]
    fn a_session_ending_with_a_pending_request_leaves_nothing_behind() {
        let ended = ClaudeCodec::default();
        ended.parse_line(&permission_request_line("pending-at-exit"));
        let open = Arc::downgrade(&ended.open);
        let next = ClaudeCodec::default();
        assert!(!resolves(
            &next.parse_line(&cancel_line("pending-at-exit")),
            "pending-at-exit"
        ));
        drop(ended);
        assert!(open.upgrade().is_none(), "the pending request was leaked");
    }

    #[test]
    fn tool_names_map_to_kinds() {
        use ToolKind::*;
        let cases = [
            ("Read", Read),
            ("Glob", Read),
            ("LS", Read),
            ("Edit", Edit),
            ("Write", Edit),
            ("MultiEdit", Edit),
            ("NotebookEdit", Edit),
            ("Bash", Shell),
            ("Grep", Search),
            ("WebFetch", Web),
            ("WebSearch", Web),
            ("mcp__h7__note_add", Plugin),
            ("mcp__other__note_add", Other),
            ("Task", Other),
            ("TodoWrite", Other),
            ("read", Other),
            ("", Other),
        ];
        for (name, kind) in cases {
            assert_eq!(tool_kind(name), kind, "{name}");
        }
    }

    #[test]
    fn other_control_requests_and_malformed_permission_requests_are_raw() {
        for line in [
            r#"{"type":"control_request","request_id":"r1","request":{"subtype":"hook_callback","callback_id":"x"}}"#,
            r#"{"type":"control_request","request_id":"r1","request":{"subtype":"can_use_tool","input":{}}}"#,
            r#"{"type":"control_request","request":{"subtype":"can_use_tool","tool_name":"Write","input":{}}}"#,
            r#"{"type":"control_cancel_request"}"#,
        ] {
            assert_eq!(
                parse_line(line),
                vec![AgentEvent::Raw {
                    backend: "claude".into(),
                    data: serde_json::from_str(line).unwrap(),
                }],
                "{line}"
            );
        }
    }

    #[test]
    fn every_approval_fixture_line_yields_something() {
        for line in APPROVAL_ALLOW
            .lines()
            .chain(APPROVAL_DENY.lines())
            .chain(APPROVAL_INTERRUPT.lines())
        {
            assert!(!parse_line(line).is_empty(), "{line}");
        }
    }

    /// The allow fixture's permission request, with its id replaced by `id`
    /// (each test has its own codec).
    fn permission_request_line(id: &str) -> String {
        APPROVAL_ALLOW
            .lines()
            .find(|l| l.contains(r#""subtype":"can_use_tool""#))
            .unwrap()
            .replace("c77288bc-646e-43e9-ab69-6646ede63098", id)
    }

    /// The decision part of an answer line.
    fn decision(line: &str) -> Value {
        let value: Value = serde_json::from_str(line).unwrap();
        value["response"]["response"].clone()
    }

    #[test]
    fn allowing_echoes_the_requested_input_as_updated_input() {
        let id = "test-allow-echoes";
        assert_eq!(
            parse_line(&permission_request_line(id)),
            vec![requested(id)]
        );
        let line = approval_line(id, true);
        assert!(!line.contains('\n'), "{line}");
        assert_eq!(
            decision(&line),
            serde_json::json!({
                "behavior": "allow",
                "updatedInput": {"file_path": "REDACTED_PATH\\probe.txt", "content": "hi"},
            })
        );
        // Answered: the input is no longer kept.
        assert_eq!(
            decision(&approval_line(id, true)),
            serde_json::json!({"behavior": "allow"})
        );
    }

    #[test]
    fn denying_sends_no_input_and_forgets_it() {
        let id = "test-deny-forgets";
        parse_line(&permission_request_line(id));
        assert_eq!(
            decision(&approval_line(id, false)),
            serde_json::json!({"behavior": "deny", "message": "denied by user"})
        );
        assert_eq!(
            decision(&approval_line(id, true)),
            serde_json::json!({"behavior": "allow"})
        );
    }

    #[test]
    fn a_cancelled_request_forgets_its_input() {
        let id = "test-cancel-forgets";
        parse_line(&permission_request_line(id));
        parse_line(&format!(
            r#"{{"type":"control_cancel_request","request_id":"{id}"}}"#
        ));
        assert_eq!(
            decision(&approval_line(id, true)),
            serde_json::json!({"behavior": "allow"})
        );
    }

    /// The answers the recorded runs sent on stdin, for a request whose
    /// input is not known here (the recorded allow had no `updatedInput`).
    #[test]
    fn approval_line_allows_as_recorded() {
        let line = approval_line("never-asked-c77288bc", true);
        assert!(!line.contains('\n'), "{line}");
        let recorded = r#"{"type":"control_response","response":{"subtype":"success","request_id":"never-asked-c77288bc","response":{"behavior":"allow"}}}"#;
        assert_eq!(
            serde_json::from_str::<Value>(&line).unwrap(),
            serde_json::from_str::<Value>(recorded).unwrap()
        );
    }

    #[test]
    fn approval_line_denies_as_recorded() {
        let line = approval_line("ab290d7b-95b7-4d0c-8b12-cdc18fa956f8", false);
        assert!(!line.contains('\n'), "{line}");
        let recorded = r#"{"type":"control_response","response":{"subtype":"success","request_id":"ab290d7b-95b7-4d0c-8b12-cdc18fa956f8","response":{"behavior":"deny","message":"denied by user"}}}"#;
        assert_eq!(
            serde_json::from_str::<Value>(&line).unwrap(),
            serde_json::from_str::<Value>(recorded).unwrap()
        );
    }

    #[test]
    fn approval_line_escapes_the_id() {
        let line = approval_line("a\"b\nc", true);
        assert!(!line.contains('\n'), "{line}");
        let value: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(value["response"]["request_id"], "a\"b\nc");
    }

    #[test]
    fn interrupt_line_is_a_control_request_with_a_fresh_id() {
        let first: Value = serde_json::from_str(&interrupt_line()).unwrap();
        let second: Value = serde_json::from_str(&interrupt_line()).unwrap();
        assert_eq!(first["type"], "control_request");
        assert_eq!(first["request"]["subtype"], "interrupt");
        assert!(first["request_id"].is_string(), "{first}");
        assert_ne!(first["request_id"], second["request_id"]);
    }

    /// A hand-written turn (not recorded from the CLI): the `tool_use` of an
    /// `AskUserQuestion` with two questions, then its `can_use_tool` request.
    const ASK: &str = include_str!("../../tests/fixtures/claude/ask_user_question.jsonl");
    const ASK_ID: &str = "0b7c4e8e-ask";

    #[test]
    fn a_question_request_is_an_approval_request_for_the_question_tool() {
        let events = parse_fixture(ASK);
        let [call, asked] = events.as_slice() else {
            panic!("{events:#?}")
        };
        assert!(
            matches!(call, AgentEvent::ToolCall { name, .. } if name == QUESTION_TOOL),
            "{call:?}"
        );
        let AgentEvent::ApprovalRequested {
            id, tool, input, ..
        } = asked
        else {
            panic!("{asked:?}")
        };
        assert_eq!((id.as_str(), tool.as_str()), (ASK_ID, QUESTION_TOOL));
        assert_eq!(input["questions"][1]["multiSelect"], true);
        assert_eq!(
            input["questions"][0]["options"][0]["label"],
            "Generative art"
        );
    }

    #[test]
    fn answers_allow_with_the_input_and_the_answers_by_question() {
        parse_fixture(ASK);
        let answers = BTreeMap::from([
            (
                "What should the project be?".to_owned(),
                "Generative art".to_owned(),
            ),
            ("Which tools?".to_owned(), "plain JS, TypeScript".to_owned()),
        ]);
        let line = CODEC.with(|codec| codec.answer_line(ASK_ID, &answers));
        let value: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(value["type"], "control_response");
        assert_eq!(value["response"]["subtype"], "success");
        assert_eq!(value["response"]["request_id"], ASK_ID);
        let decision = decision(&line);
        assert_eq!(decision["behavior"], "allow");
        let updated = &decision["updatedInput"];
        assert_eq!(updated["questions"][0]["header"], "Project");
        assert_eq!(
            updated["answers"],
            json!({
                "What should the project be?": "Generative art",
                "Which tools?": "plain JS, TypeScript",
            })
        );
        // Answered: a cancel of it now is not a resolution.
        let cancel = cancel_line(ASK_ID);
        assert!(!resolves(&parse_line(&cancel), ASK_ID));
    }

    #[test]
    fn dismissed_questions_are_denied_with_their_own_reason() {
        parse_fixture(ASK);
        let line = approval_line(ASK_ID, false);
        assert_eq!(
            decision(&line),
            json!({"behavior": "deny", "message": "The user dismissed the questions."})
        );
        // Another tool's deny keeps the usual reason.
        let id = "test-other-deny";
        parse_line(&permission_request_line(id));
        assert_eq!(decision(&approval_line(id, false))["message"], DENIED);
    }

    #[test]
    fn the_answer_command_goes_through_the_codec() {
        parse_fixture(ASK);
        let mut codec = CODEC.with(Clone::clone);
        let answers = BTreeMap::from([("Which tools?".to_owned(), "mine".to_owned())]);
        let out = LineCodec::answer(&mut codec, ASK_ID, &answers);
        let [line] = out.lines.as_slice() else {
            panic!("{:?}", out.lines)
        };
        assert_eq!(
            decision(line)["updatedInput"]["answers"]["Which tools?"],
            "mine"
        );
    }

    fn reasoning(id: &str, text: &str, partial: bool) -> AgentEvent {
        AgentEvent::Reasoning {
            id: id.into(),
            text: text.into(),
            partial,
            summary: false,
        }
    }

    fn stream(event: Value) -> String {
        json!({"type": "stream_event", "event": event, "parent_tool_use_id": null, "session_id": "s"})
            .to_string()
    }

    #[test]
    fn thinking_blocks_are_recorded_reasoning_without_the_signature() {
        let codec = ClaudeCodec::default();
        let line = r#"{"type":"assistant","message":{"id":"msg_1","content":[{"type":"thinking","thinking":"hmm","signature":"s"},{"type":"redacted_thinking","data":"x"},{"type":"text","text":"hi"}]}}"#;
        assert_eq!(
            codec.parse_line(line),
            [
                reasoning("msg_1:0", "hmm", false),
                reasoning("msg_1:1", "[redacted by the model provider]", false),
                AgentEvent::AssistantText {
                    text: "hi".into(),
                    partial: false
                },
            ]
        );
    }

    #[test]
    fn stream_events_map_to_live_deltas_and_the_rest_is_dropped() {
        let codec = ClaudeCodec::default();
        let none: Vec<AgentEvent> = Vec::new();
        assert_eq!(
            codec.parse_line(&stream(
                json!({"type": "message_start", "message": {"id": "msg_2"}})
            )),
            none
        );
        assert_eq!(
            codec.parse_line(&stream(json!({"type": "content_block_start", "index": 0,
                "content_block": {"type": "thinking", "thinking": ""}}))),
            none
        );
        assert_eq!(
            codec.parse_line(&stream(json!({"type": "content_block_delta", "index": 0,
                "delta": {"type": "thinking_delta", "thinking": "let me"}}))),
            [reasoning("msg_2:0", "let me", true)]
        );
        // An empty delta, a signature: nothing.
        for delta in [
            json!({"type": "thinking_delta", "thinking": ""}),
            json!({"type": "signature_delta", "signature": "s"}),
            json!({"type": "input_json_delta", "partial_json": "{"}),
        ] {
            let line = stream(json!({"type": "content_block_delta", "index": 0, "delta": delta}));
            assert_eq!(codec.parse_line(&line), none, "{line}");
        }
        // The whole block: recorded under the streamed id.
        let line = r#"{"type":"assistant","message":{"id":"msg_2","content":[{"type":"thinking","thinking":"let me","signature":"s"}]}}"#;
        assert_eq!(
            codec.parse_line(line),
            [reasoning("msg_2:0", "let me", false)]
        );
        for event in [
            json!({"type": "content_block_stop", "index": 0}),
            json!({"type": "message_delta", "delta": {}}),
            json!({"type": "message_stop"}),
            json!({"type": "ping"}),
        ] {
            assert_eq!(codec.parse_line(&stream(event)), none);
        }
        // Text deltas are partial texts.
        assert_eq!(
            codec.parse_line(&stream(json!({"type": "content_block_delta", "index": 1,
                "delta": {"type": "text_delta", "text": "Hel"}}))),
            [AgentEvent::AssistantText {
                text: "Hel".into(),
                partial: true
            }]
        );
        // A subagent's stream is dropped.
        let sub = json!({"type": "stream_event", "parent_tool_use_id": "toolu_x",
            "event": {"type": "content_block_delta", "index": 0, "delta": {"type": "text_delta", "text": "x"}}});
        assert_eq!(codec.parse_line(&sub.to_string()), none);
    }

    #[test]
    fn a_tool_progress_line_is_live_elapsed_time() {
        let line = r#"{"type":"tool_progress","tool_use_id":"toolu_1","tool_name":"Bash","elapsed_time_seconds":2.5}"#;
        assert_eq!(
            parse_line(line),
            [AgentEvent::ToolProgress {
                id: "toolu_1".into(),
                chunk: String::new(),
                stream: OutputStream::Text,
                elapsed_ms: Some(2500),
            }]
        );
        // One without a tool id is kept as Raw.
        assert!(matches!(
            &parse_line(r#"{"type":"tool_progress","elapsed_time_seconds":1}"#)[..],
            [AgentEvent::Raw { .. }]
        ));
    }

    const PARTIAL: &str = include_str!("../../tests/fixtures/claude/partial_thinking_tool.jsonl");

    /// The recorded run with `--include-partial-messages`: the stream adds only live
    /// events (here a text delta; the thinking deltas were empty), the recorded events are
    /// the reasoning, the call, its result, the text and the end, and no stream line is `Raw`.
    #[test]
    fn the_partial_messages_fixture_records_the_same_turn_plus_reasoning() {
        let codec = ClaudeCodec::default();
        let events: Vec<AgentEvent> = PARTIAL.lines().flat_map(|l| codec.parse_line(l)).collect();
        let live: Vec<&AgentEvent> = events
            .iter()
            .filter(|e| crate::live::is_live(e, true))
            .collect();
        assert_eq!(
            live,
            [&AgentEvent::AssistantText {
                text: "Done.".into(),
                partial: true
            }]
        );
        let recorded: Vec<&AgentEvent> = events
            .iter()
            .filter(|e| !crate::live::is_live(e, true) && !matches!(e, AgentEvent::Raw { .. }))
            .collect();
        let names: Vec<&str> = recorded.iter().map(|e| e.type_name()).collect();
        assert_eq!(
            names,
            [
                "session_started",
                "reasoning",
                "tool_call",
                "tool_result",
                "assistant_text",
                "usage",
                "turn_completed"
            ]
        );
        assert_eq!(
            recorded[1],
            &reasoning("msg_011Chy7omSx9nazujgXimvFL:0", "", false)
        );
        assert!(
            events.iter().all(
                |e| !matches!(e, AgentEvent::Raw { data, .. } if data["type"] == "stream_event")
            ),
            "stream lines are never Raw"
        );
    }
}
