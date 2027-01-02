//! Turns the Claude CLI's stdout lines into normalized backend events.
//!
//! The line format was recorded from Claude Code 2.1.346 (see
//! `tests/fixtures/README.md`). Lines this parser does not know are
//! skipped; a line that is not JSON becomes a coded warning.

use std::collections::HashMap;

use serde_json::Value;

use h7_backend_contract::agents::FORKED_SKILL;
use h7_backend_contract::lenient::lenient;
use h7_backend_contract::{
    AgentId, AgentTree, BackendEvent, EventBody as Event, LineHandler, ParserOptions, Question,
    QuestionOption, SpawnRequest, SubagentKind, SubagentStatus, TurnStatus, Usage, codes,
    opens_turn,
};

use crate::QUESTION_TOOL;
use crate::limits::RateLimits;

/// Parses one session's stdout, line by line.
#[derive(Debug, Default)]
pub struct Parser {
    session_id: Option<String>,
    /// The model and permission mode the CLI last reported, so a later
    /// `init` of the same session that reports others says they changed.
    model: String,
    mode: String,
    context_tokens: u64,
    /// The model of the main agent's last message, whose context window
    /// `result` reports (subagents and helper calls use others).
    main_model: String,
    /// The last message id seen of each subagent, so each of its messages
    /// counts its tokens once. A message that streams (`message_start`)
    /// is recorded here first, so its assistant lines, which carry only the
    /// early usage snapshot, count nothing; its `message_delta` counts.
    nested_messages: HashMap<String, String>,
    /// Lines to write back to the CLI's stdin: the answers to control
    /// requests H7 does not handle (see [`Parser::take_replies`]).
    replies: Vec<String>,
    /// Waiting for the answer to this process's `initialize`. Only that
    /// answer clears it: if `Lines` drops the answer as too long, it stays
    /// set, so unreadable lines keep losing their excerpts (fails closed).
    initializing: bool,
    /// The hooks that `initialize` registered: H7 answers only their calls.
    hooks: Vec<crate::wire::HookEvent>,
    /// The condition of the goal `/goal` set, while it is on.
    goal: Option<String>,
    /// The CLI ended this turn over its Stop hooks' block (they blocked it
    /// too many times in a row): the goal was not met.
    goal_capped: bool,
    /// The provider refused the login in this turn.
    login_refused: bool,
    /// The plan's usage limits, as `rate_limit_event`s report them.
    rate: RateLimits,
    /// The subagents open in this session (spec 7.2).
    agents: AgentTree,
    /// A main-agent turn is open (implicit agents seen now end with it).
    in_turn: bool,
    /// Which subagent made each of its tool calls: approvals and questions
    /// name the call, not the agent.
    calls: HashMap<String, AgentId>,
    /// The time to use instead of the wall clock (Unix ms), for tests.
    clock: Option<u64>,
}

impl Parser {
    pub fn new() -> Self {
        Self::default()
    }

    /// A parser for a process that resumes a chat whose context held
    /// `context_tokens`: a turn that ends before Claude's first message
    /// (an interrupt, an early error, a local command) reports that, not 0.
    pub fn with_context(context_tokens: u64) -> Self {
        Parser {
            context_tokens,
            ..Self::default()
        }
    }

    /// A parser set up from the thread's options. `session_id` is not used:
    /// the CLI's `init` says it, and the first one must give `Started`.
    pub fn with_options(options: &ParserOptions) -> Self {
        Parser {
            context_tokens: options.context_tokens,
            clock: options.now_ms,
            ..Self::default()
        }
    }

    /// Makes the parser read the time as `now_ms` (Unix ms) instead of the
    /// wall clock, so tests can move time on.
    pub fn set_clock(&mut self, now_ms: u64) {
        self.clock = Some(now_ms);
    }

    /// Whether `line` is, or may be a broken piece of, the answer to
    /// `initialize`, which can hold private account details: a debug tap
    /// must leave it out.
    pub fn may_hold_account(&self, line: &str) -> bool {
        self.initializing
            && (line.contains(crate::wire::INITIALIZE_ID)
                || serde_json::from_str::<serde::de::IgnoredAny>(line).is_err())
    }

    /// Lines the CLI must be sent, in order, since the last call: each
    /// control request H7 does not handle gets an error answer, so the CLI
    /// does not wait for one forever.
    pub fn take_replies(&mut self) -> Vec<String> {
        std::mem::take(&mut self.replies)
    }

    /// The first stdin line when the control protocol is used. Its answer
    /// belongs to the parser (it reports the models offered), even if the
    /// CLI refuses the request.
    pub fn initialize(&mut self, hooks: &[crate::wire::HookEvent]) -> String {
        self.initializing = true;
        self.hooks = hooks.to_vec();
        crate::wire::initialize(hooks)
    }

    /// The events in one stdout line, with the subagent lifecycle mirrored.
    pub fn line(&mut self, line: &str) -> Vec<BackendEvent> {
        let events = self.parse_line(line);
        self.mirror(events)
    }

    /// A `system` line. Task lifecycle lines of known agents feed the
    /// agent tree; the rest are as before.
    fn system_line(&mut self, value: &Value) -> Vec<BackendEvent> {
        let task = value["task_id"].as_str().unwrap_or_default();
        let named = value["tool_use_id"].as_str().map(AgentId::new);
        match value["subtype"].as_str().unwrap_or_default() {
            "task_started" => {
                if let Some(id) = named {
                    self.agents.alias(task, &id);
                }
                Vec::new()
            }
            "task_progress" => {
                let Some(id) = named.or_else(|| self.agents.resolve(task)) else {
                    return Vec::new();
                };
                let summary = (value["summary"].as_str())
                    .or_else(|| value["description"].as_str())
                    .unwrap_or_default();
                self.agents.progress(&id, summary)
            }
            _ => main(self.system(value)),
        }
    }

    /// Adds what `events` mean for subagents: implicit starts before a line
    /// of an unknown agent, starts after start calls, ends after results,
    /// task ends of agents, and ends at the main turn's end.
    fn mirror(&mut self, events: Vec<BackendEvent>) -> Vec<BackendEvent> {
        let mut out = Vec::with_capacity(events.len());
        for mut event in events {
            if let (Some(agent), Event::ToolCall { id, .. }) = (&event.agent, &event.body) {
                self.calls.insert(id.clone(), agent.clone());
            }
            // An approval or question about a subagent's call is that
            // subagent's: its child shows it waiting (spec 7.2).
            if event.agent.is_none()
                && let Event::ApprovalNeeded {
                    tool_use_id: Some(call),
                    ..
                }
                | Event::Question {
                    tool_use_id: Some(call),
                    ..
                }
                | Event::ToolPrecheck {
                    tool_use_id: Some(call),
                    ..
                } = &event.body
                && let Some(agent) = self.calls.get(call)
            {
                event.agent = Some(agent.clone());
            }
            if let Some(agent) = &event.agent {
                // A forked command belongs to the turn that runs it, even
                // when its lines come before the main agent's first one.
                let in_turn = self.in_turn || agent.as_str().starts_with(FORKED_SKILL);
                out.extend(self.agents.touch(agent, in_turn));
            } else if opens_turn(&event.body) {
                self.in_turn = true;
            }
            match &event.body {
                Event::ToolCall { id, name, input } => {
                    let spawn = spawn_request(id, name, input, event.agent.clone());
                    out.push(event);
                    if let Some(request) = spawn {
                        out.extend(self.agents.spawn(request));
                    }
                }
                Event::ToolResult {
                    id,
                    output,
                    is_error,
                } => {
                    // A call that has its result asks for nothing more.
                    self.calls.remove(id);
                    let ended =
                        self.agents
                            .call_result(&AgentId::new(id.as_str()), output, *is_error);
                    out.push(event);
                    out.extend(ended);
                }
                Event::TaskEnded {
                    task_id,
                    tool_use_id,
                    status,
                    summary,
                } => {
                    // A notice for any known agent is its end (nothing, if
                    // it ended already); only unknown tasks (shells) stay
                    // `TaskEnded`.
                    let agent = (tool_use_id.as_deref())
                        .and_then(|id| self.agents.resolve(id))
                        .or_else(|| self.agents.resolve(task_id));
                    match agent {
                        Some(id) => {
                            let ended = self.agents.task_ended(
                                &id,
                                SubagentStatus::from_cli(status),
                                summary,
                            );
                            out.extend(ended);
                        }
                        None => out.push(event),
                    }
                }
                Event::TurnEnded { status, .. } if event.agent.is_none() => {
                    let failed = *status == TurnStatus::Failed;
                    out.extend(self.agents.turn_ended(failed));
                    self.in_turn = false;
                    out.push(event);
                }
                _ => out.push(event),
            }
        }
        // The calls of agents that ended ask for nothing more.
        if out
            .iter()
            .any(|e| matches!(e.body, Event::SubagentFinished { .. }))
        {
            let agents = &self.agents;
            self.calls.retain(|_, agent| agents.is_open(agent));
        }
        out
    }

    /// The events in one stdout line, before subagent mirroring.
    fn parse_line(&mut self, line: &str) -> Vec<BackendEvent> {
        let line = line.trim();
        if line.is_empty() {
            return Vec::new();
        }
        let Ok(value) = serde_json::from_str::<Value>(&lenient(line)) else {
            // A truncated initialize answer can contain private account
            // details even when we cannot read its request id.
            let message = "skipped a line from claude that is not JSON";
            let text = if self.initializing {
                message.to_owned()
            } else {
                format!("{message}: {}", cut(line, 120))
            };
            return main(vec![Event::warn(codes::BAD_LINE, text)]);
        };
        match value["type"].as_str().unwrap_or_default() {
            "system" => self.system_line(&value),
            "stream_event" => match value["parent_tool_use_id"].as_str() {
                Some(parent) => self.nested_stream_event(parent, &value),
                None => main(stream_event(&value)),
            },
            "assistant" => self.assistant(&value),
            "user" => self.user(&value),
            "control_request" => main(self.control_request(&value)),
            "control_cancel_request" => main(vec![Event::ApprovalCancelled {
                request_id: string(&value["request_id"]),
            }]),
            "control_response" => main(self.control_response(&value["response"])),
            "tool_progress" => nest(&value, tool_progress(&value)),
            "result" => main(self.result(&value)),
            "rate_limit_event" => {
                let now = self.now();
                let changed = self.rate.update(&value["rate_limit_info"], now);
                main(changed.map(Event::Limits).into_iter().collect())
            }
            _ => Vec::new(),
        }
    }

    /// The bodies of one line's events (tests).
    #[cfg(test)]
    pub(crate) fn bodies(&mut self, line: &str) -> Vec<Event> {
        h7_backend_contract::bodies(self.line(line))
    }

    /// The time: the clock set for tests, else the wall clock.
    fn now(&self) -> u64 {
        self.clock.unwrap_or_else(crate::limits::now_ms)
    }

    fn system(&mut self, value: &Value) -> Vec<Event> {
        match value["subtype"].as_str().unwrap_or_default() {
            "init" => {
                let session_id = string(&value["session_id"]);
                let model = string(&value["model"]);
                let mode = string(&value["permissionMode"]);
                if self.session_id.as_deref() == Some(session_id.as_str()) {
                    // The same session again: a later turn begins, though its
                    // first word can take long (in a compaction the turn is
                    // open already). And what changed on the CLI's side.
                    let mut events = vec![Event::TurnStarted];
                    events.extend(self.changed(model, mode));
                    return events;
                }
                self.session_id = Some(session_id.clone());
                self.model = model.clone();
                self.mode = mode.clone();
                vec![Event::Started {
                    session_id,
                    model,
                    cwd: string(&value["cwd"]),
                    mode,
                    tools: strings(&value["tools"]),
                    mcp_servers: names(&value["mcp_servers"]),
                    slash_commands: strings(&value["slash_commands"]),
                    resumed: None,
                }]
            }
            "compact_boundary" => {
                let meta = &value["compact_metadata"];
                let post_tokens = meta["post_tokens"].as_u64();
                // The context is what is left: `/compact`'s turn has no
                // assistant message to say so.
                if let Some(post_tokens) = post_tokens {
                    self.context_tokens = post_tokens;
                }
                vec![Event::Compacted {
                    pre_tokens: meta["pre_tokens"].as_u64().unwrap_or(0),
                    post_tokens: post_tokens.unwrap_or(0),
                }]
            }
            "notification" if value["key"] == "stop-hook-block-cap" => {
                self.goal_capped = true;
                Vec::new()
            }
            "task_notification" => vec![Event::TaskEnded {
                task_id: string(&value["task_id"]),
                tool_use_id: value["tool_use_id"].as_str().map(str::to_string),
                status: string(&value["status"]),
                summary: string(&value["summary"]),
            }],
            _ => Vec::new(),
        }
    }

    /// `ModelChanged` and `ModeChanged` for a model or mode that differs
    /// from the last one reported; an empty one is not a change.
    fn changed(&mut self, model: String, mode: String) -> Vec<Event> {
        let mut events = Vec::new();
        if !model.is_empty() && model != self.model {
            self.model = model.clone();
            events.push(Event::ModelChanged { model });
        }
        if !mode.is_empty() && mode != self.mode {
            self.mode = mode.clone();
            events.push(Event::ModeChanged { mode });
        }
        events
    }

    fn control_response(&mut self, response: &Value) -> Vec<Event> {
        if self.initializing && response["request_id"] == crate::wire::INITIALIZE_ID {
            self.initializing = false;
            // The payload can include account details: read only its models
            // and commands.
            // Say so when refused, without the payload's text.
            if response["subtype"] != "success" {
                return vec![Event::warn(
                    codes::REFUSED,
                    "claude refused initialize; hooks and the model list are unavailable".into(),
                )];
            }
            return crate::catalog::offered(&response["response"]);
        }
        let events = control_response(response);
        for event in &events {
            match event {
                Event::ModelChanged { model } => self.model = model.clone(),
                Event::ModeChanged { mode } => self.mode = mode.clone(),
                _ => {}
            }
        }
        events
    }

    fn assistant(&mut self, value: &Value) -> Vec<BackendEvent> {
        if let Some(parent) = value["parent_tool_use_id"].as_str() {
            return self.nested_assistant(parent, value);
        }
        // The documented code: the text differs by the cause.
        self.login_refused |= value["error"] == "authentication_failed";
        if let Some(model) = value["message"]["model"].as_str()
            && model != "<synthetic>"
        {
            self.main_model = model.to_string();
        }
        let usage = &value["message"]["usage"];
        // A message the CLI makes itself (an API error, "Prompt is too
        // long") has model `<synthetic>` and a zeroed usage: it says
        // nothing about the context.
        let synthetic = value["message"]["model"] == "<synthetic>";
        if usage.is_object() && !synthetic {
            let tokens: u64 = [
                "input_tokens",
                "cache_creation_input_tokens",
                "cache_read_input_tokens",
            ]
            .iter()
            .map(|k| usage[k].as_u64().unwrap_or(0))
            // Saturating: a nonsense count must not overflow.
            .fold(0, u64::saturating_add);
            if tokens > 0 {
                self.context_tokens = tokens;
            }
        }
        let mut events = assistant_blocks(value);
        events.extend(self.goal_command(value));
        main(events)
    }

    /// What `/goal` said, in the message the CLI makes for its output
    /// (`local_command_run` names the command): `Goal set: <condition>`
    /// or `Goal cleared: <condition>`. Anything else (its usage) changes
    /// nothing.
    fn goal_command(&mut self, value: &Value) -> Option<Event> {
        if value["local_command_run"]["command"] != "goal" {
            return None;
        }
        let text = (blocks(value))
            .filter_map(|block| block["text"].as_str())
            .collect::<String>();
        let text = text.trim();
        let (state, condition) = match text.strip_prefix("Goal set:") {
            Some(rest) => ("set", rest.trim()),
            None => ("cleared", text.strip_prefix("Goal cleared:")?.trim()),
        };
        self.goal = (state == "set").then(|| condition.to_string());
        Some(Event::Goal {
            condition: condition.to_string(),
            state: state.into(),
            reason: None,
        })
    }

    /// A `user` line. One the CLI marks `goal_not_met` is the goal's
    /// Stop hook keeping the turn going: `Stop hook feedback:\n[<goal>]:
    /// <why>`. A goal this parser did not see set (one of a resumed chat)
    /// is read from it.
    fn user(&mut self, value: &Value) -> Vec<BackendEvent> {
        if value["goal_not_met"] != true || value["parent_tool_use_id"].is_string() {
            return nest(value, user_line(value));
        }
        let text = content_text(&value["message"]["content"]);
        let feedback = text.trim();
        let feedback = (feedback.strip_prefix("Stop hook feedback:"))
            .unwrap_or(feedback)
            .trim();
        let goal = match &self.goal {
            Some(goal) => goal.clone(),
            None => match feedback.strip_prefix('[').and_then(|f| f.split_once("]:")) {
                Some((goal, _)) => goal.to_string(),
                None => return Vec::new(),
            },
        };
        self.goal = Some(goal.clone());
        let reason = (feedback.strip_prefix(&format!("[{goal}]:")))
            .unwrap_or(feedback)
            .trim();
        main(vec![Event::Goal {
            condition: goal,
            state: "unmet".into(),
            reason: (!reason.is_empty()).then(|| reason.to_string()),
        }])
    }

    /// A subagent's streaming event. Its text and thinking deltas are
    /// skipped (its finished messages say the same); only `message_delta`
    /// has the message's final output token count.
    fn nested_stream_event(&mut self, parent: &str, value: &Value) -> Vec<BackendEvent> {
        let event = &value["event"];
        match event["type"].as_str().unwrap_or_default() {
            "message_start" => {
                if let Some(id) = event["message"]["id"].as_str() {
                    self.nested_messages
                        .insert(parent.to_string(), id.to_string());
                }
                Vec::new()
            }
            "message_delta" => nest(value, message_usage(event)),
            _ => Vec::new(),
        }
    }

    /// A subagent's message: its blocks, and its tokens once per message
    /// when it does not stream (see `nested_messages`).
    fn nested_assistant(&mut self, parent: &str, value: &Value) -> Vec<BackendEvent> {
        let mut events = assistant_blocks(value);
        let id = string(&value["message"]["id"]);
        let tokens = value["message"]["usage"]["output_tokens"].as_u64();
        if let Some(output_tokens) = tokens
            && self.nested_messages.get(parent) != Some(&id)
        {
            self.nested_messages.insert(parent.to_string(), id);
            events.push(Event::Usage { output_tokens });
        }
        if let Some(agent_id) = value["agent_id"].as_str() {
            self.agents.alias(agent_id, &AgentId::new(parent));
        }
        nest(value, events)
    }

    /// The context window of the main agent's model among the models a
    /// turn used: that of its last message, else the one `init` named,
    /// else the largest.
    fn context_window(&self, models: &serde_json::Map<String, Value>) -> Option<u64> {
        let window = |model: &str| models.get(model)?["contextWindow"].as_u64();
        (window(&self.main_model))
            .or_else(|| window(&self.model))
            .or_else(|| {
                models
                    .values()
                    .filter_map(|m| m["contextWindow"].as_u64())
                    .max()
            })
    }

    /// A `result` line: `TurnEnded`, after a notice with the reason when
    /// the turn failed. The server's `handoff.rs` recognises a refused turn
    /// by how the notice starts and where [`error_reason`] cuts: change them
    /// together.
    fn result(&mut self, value: &Value) -> Vec<Event> {
        let is_error = value["is_error"].as_bool().unwrap_or(false);
        let mut events = Vec::new();
        let login_refused = std::mem::take(&mut self.login_refused);
        if is_error {
            events.push(Event::error(
                match login_refused {
                    true => codes::LOGIN_REFUSED,
                    false => codes::TURN_FAILED,
                },
                format!("{TURN_FAILED}{}", error_reason(value)),
            ));
        }
        let context_window = value["modelUsage"]
            .as_object()
            .and_then(|models| self.context_window(models))
            .unwrap_or(0);
        // The goal's Stop hook lets a turn end only once the goal is met,
        // and the CLI then drops it: a turn that ends well while a goal is
        // on met it, unless the CLI overrode the hook.
        let capped = std::mem::take(&mut self.goal_capped);
        if !is_error
            && !capped
            && value["subtype"] == "success"
            && let Some(condition) = self.goal.take()
        {
            events.push(Event::Goal {
                condition,
                state: "met".into(),
                reason: None,
            });
        }
        events.push(Event::TurnEnded {
            status: if is_error {
                TurnStatus::Failed
            } else {
                TurnStatus::Completed
            },
            usage: Usage::from_anthropic(&value["usage"]),
            context_tokens: self.context_tokens,
            context_window,
            cost_usd: value["total_cost_usd"].as_f64(),
            duration_ms: value["duration_ms"].as_u64().unwrap_or(0),
        });
        events
    }

    /// A control request from the CLI. `can_use_tool` is an approval or
    /// a question; `PreToolUse`'s `hook_callback` asks H7's hooks
    /// ([`Event::ToolPrecheck`]), and the driver answers it; any other
    /// `hook_callback` is answered at once, with no change (`{}`), and
    /// told as [`Event::Hook`]; any other request gets an error answer
    /// (the CLI waits for one) and a notice saying what was refused.
    fn control_request(&mut self, value: &Value) -> Vec<Event> {
        let subtype = value["request"]["subtype"].as_str().unwrap_or_default();
        if subtype == "can_use_tool" {
            return control_request(value);
        }
        // The answer names the request as the CLI wrote its id (the CLI
        // waits for an answer to that id).
        let request_id = &value["request_id"];
        if subtype == "hook_callback" {
            let callback = value["request"]["callback_id"].as_str().unwrap_or_default();
            // Only the callbacks H7 registered, as the SDK does.
            let registered = (self.hooks.iter()).any(|h| format!("h7-{h:?}") == callback);
            if !registered {
                let why = format!("H7 registered no hook callback {callback}");
                self.replies
                    .push(crate::wire::control_error(request_id, &why));
                return Vec::new();
            }
            if callback == PRE_TOOL_USE {
                return pre_tool_use(value);
            }
            self.replies.push(crate::wire::hook_answer(request_id));
            return hook_callback(&value["request"]);
        }
        let why = format!("H7 does not support the {subtype} request");
        self.replies
            .push(crate::wire::control_error(request_id, &why));
        vec![Event::warn(
            codes::UNSUPPORTED,
            format!("claude asked for something H7 cannot answer: {subtype}"),
        )]
    }
}

/// How the notice of a failed turn starts; the CLI's reason follows.
pub(crate) const TURN_FAILED: &str = "the turn failed: ";

/// Why a failed turn ended: the CLI's `errors`, else its `result` text,
/// else the subtype (`error_max_turns`, ...).
fn error_reason(value: &Value) -> String {
    let errors: Vec<&str> = value["errors"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .filter(|e| !e.trim().is_empty())
        .collect();
    if !errors.is_empty() {
        return cut(&errors.join("; "), 500);
    }
    if let Some(text) = value["result"].as_str().filter(|t| !t.trim().is_empty()) {
        return cut(text.trim(), 500);
    }
    match value["subtype"].as_str().filter(|s| !s.is_empty()) {
        Some(subtype) => subtype.to_string(),
        None => "no reason given".to_string(),
    }
}

/// The events of an assistant message's blocks.
fn assistant_blocks(value: &Value) -> Vec<Event> {
    blocks(value)
        .filter_map(|block| match block["type"].as_str()? {
            "text" => Some(Event::Text {
                text: string(&block["text"]),
            }),
            "thinking" => Some(Event::Thinking {
                text: string(&block["thinking"]),
            }),
            "redacted_thinking" => Some(Event::Thinking {
                text: String::new(),
            }),
            "tool_use" => Some(Event::ToolCall {
                id: string(&block["id"]),
                name: string(&block["name"]),
                input: block["input"].clone(),
            }),
            _ => None,
        })
        .collect()
}

/// A streaming event of the main chat.
fn stream_event(value: &Value) -> Vec<Event> {
    let event = &value["event"];
    match event["type"].as_str().unwrap_or_default() {
        "content_block_delta" => {}
        "content_block_start" => {
            let kind = &event["content_block"]["type"];
            return if kind == "thinking" || kind == "redacted_thinking" {
                vec![Event::ThinkingStarted]
            } else {
                Vec::new()
            };
        }
        "message_delta" => return message_usage(event),
        _ => return Vec::new(),
    }
    let delta = &event["delta"];
    match delta["type"].as_str().unwrap_or_default() {
        "text_delta" => vec![Event::TextDelta {
            text: string(&delta["text"]),
        }],
        "thinking_delta" => vec![Event::ThinkingDelta {
            text: string(&delta["thinking"]),
        }],
        _ => Vec::new(),
    }
}

/// A `message_delta` event's final output token count.
fn message_usage(event: &Value) -> Vec<Event> {
    event["usage"]["output_tokens"]
        .as_u64()
        .map(|output_tokens| Event::Usage { output_tokens })
        .into_iter()
        .collect()
}

/// A `tool_progress` line. The CLI sends them for long tools; when one
/// carries output text (`output` or `content`), it becomes
/// [`Event::ToolOutput`]. Lines with only a timer are skipped. Each is a
/// whole status line, so it ends with a newline: the next is not joined
/// to it.
fn tool_progress(value: &Value) -> Vec<Event> {
    let text = [
        &value["output"],
        &value["content"],
        &value["data"]["output"],
    ]
    .into_iter()
    .map(content_text)
    .find(|t| !t.is_empty());
    match (value["tool_use_id"].as_str(), text) {
        (Some(id), Some(mut text)) => {
            if !text.ends_with('\n') {
                text.push('\n');
            }
            vec![Event::ToolOutput {
                id: id.into(),
                text,
            }]
        }
        _ => Vec::new(),
    }
}

/// A `user` line: its tool results, or what a local command (`/context`,
/// `/cost`, ...) printed, which the CLI sends back as a user message
/// wrapped in `<local-command-stdout>` (or `-stderr`).
fn user_line(value: &Value) -> Vec<Event> {
    let content = &value["message"]["content"];
    let text = match content {
        Value::String(text) => Some(text.as_str()),
        Value::Array(blocks) => match &blocks[..] {
            [block] if block["type"] == "text" => block["text"].as_str(),
            _ => None,
        },
        _ => None,
    };
    if let Some(output) = text.and_then(local_command_output) {
        // The CLI's answer to H7's own `set_model`: the thread's route row
        // says the switch already, in the catalog's words.
        if model_echo(&output) {
            return Vec::new();
        }
        return vec![Event::notice(output)];
    }
    tool_results(value)
}

/// `Set model to haiku (claude-haiku-5-5)`, with or without the CLI's
/// bold: what the CLI prints when its model is changed.
fn model_echo(output: &str) -> bool {
    output.starts_with("Set model to ")
}

/// The text inside `<local-command-stdout>` or `<local-command-stderr>`,
/// if `text` is one; `None` for anything else or an empty one.
fn local_command_output(text: &str) -> Option<String> {
    let text = text.trim();
    ["stdout", "stderr"].iter().find_map(|stream| {
        let inner = text
            .strip_prefix(&format!("<local-command-{stream}>"))?
            .strip_suffix(&format!("</local-command-{stream}>"))?
            .trim();
        (!inner.is_empty()).then(|| inner.to_string())
    })
}

fn tool_results(value: &Value) -> Vec<Event> {
    blocks(value)
        .filter(|block| block["type"] == "tool_result")
        .map(|block| Event::ToolResult {
            id: string(&block["tool_use_id"]),
            output: content_text(&block["content"]),
            is_error: block["is_error"].as_bool().unwrap_or(false),
        })
        .collect()
}

/// The subagent a tool call starts, if it starts one.
fn spawn_request(
    id: &str,
    name: &str,
    input: &Value,
    parent: Option<AgentId>,
) -> Option<SpawnRequest> {
    let (kind, background) = match name {
        "Task" | "Agent" => (SubagentKind::Task, input["run_in_background"] == true),
        "Workflow" => (SubagentKind::Workflow, true),
        _ => return None,
    };
    let description = (input["description"].as_str())
        .or_else(|| input["name"].as_str())
        .unwrap_or_default()
        .to_owned();
    Some(SpawnRequest {
        id: AgentId::new(id),
        parent,
        kind,
        description,
        subagent_type: input["subagent_type"].as_str().map(str::to_owned),
        background,
        ends_with_turn: false,
    })
}

/// A line's events as a subagent's when it has a `parent_tool_use_id`.
fn nest(value: &Value, events: Vec<Event>) -> Vec<BackendEvent> {
    let agent = value["parent_tool_use_id"].as_str().map(AgentId::new);
    events
        .into_iter()
        .map(|body| BackendEvent::of(agent.clone(), body))
        .collect()
}

/// The main agent's events.
fn main(events: Vec<Event>) -> Vec<BackendEvent> {
    events.into_iter().map(BackendEvent::main).collect()
}

/// H7's callback id for `PreToolUse`.
const PRE_TOOL_USE: &str = "h7-PreToolUse";

/// A `PreToolUse` callback: H7's hooks are asked about the call before
/// Claude decides. The tool use id is the request's, else the input's.
fn pre_tool_use(value: &Value) -> Vec<Event> {
    let request = &value["request"];
    let input = &request["input"];
    let tool_use_id = (request["tool_use_id"].as_str())
        .or_else(|| input["tool_use_id"].as_str())
        .map(str::to_owned);
    vec![Event::ToolPrecheck {
        request_id: string(&value["request_id"]),
        tool: string(&input["tool_name"]),
        input: input["tool_input"].clone(),
        tool_use_id,
    }]
}

/// A `hook_callback` request: the hook's name is the input's
/// `hook_event_name`, else the one in H7's callback id (`h7-PreToolUse`).
fn hook_callback(request: &Value) -> Vec<Event> {
    let input = request["input"].clone();
    let event = (input["hook_event_name"].as_str())
        .or_else(|| request["callback_id"].as_str()?.strip_prefix("h7-"))
        .unwrap_or_default()
        .to_string();
    let tool_use_id = (request["tool_use_id"].as_str())
        .or_else(|| input["tool_use_id"].as_str())
        .map(str::to_owned);
    vec![Event::Hook {
        event,
        input,
        tool_use_id,
    }]
}

/// A `can_use_tool` request: an approval or a question.
fn control_request(value: &Value) -> Vec<Event> {
    let request = &value["request"];
    let request_id = string(&value["request_id"]);
    let tool = string(&request["tool_name"]);
    let input = request["input"].clone();
    let tool_use_id = request["tool_use_id"].as_str().map(str::to_owned);
    if tool == QUESTION_TOOL {
        let questions = input["questions"]
            .as_array()
            .into_iter()
            .flatten()
            .map(question)
            .collect();
        return vec![Event::Question {
            request_id,
            questions,
            input,
            tool_use_id,
        }];
    }
    vec![Event::ApprovalNeeded {
        request_id,
        tool,
        input,
        tool_use_id,
    }]
}

fn question(value: &Value) -> Question {
    Question {
        question: string(&value["question"]),
        header: string(&value["header"]),
        multi_select: value["multiSelect"].as_bool().unwrap_or(false),
        options: value["options"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|o| QuestionOption {
                label: string(&o["label"]),
                description: string(&o["description"]),
            })
            .collect(),
    }
}

fn control_response(response: &Value) -> Vec<Event> {
    if response["subtype"] == "error" {
        return vec![Event::error(
            codes::REFUSED,
            format!("claude refused: {}", string(&response["error"])),
        )];
    }
    let answer = &response["response"];
    if let Some(model) = answer["model"].as_str() {
        return vec![Event::ModelChanged {
            model: model.into(),
        }];
    }
    if let Some(mode) = answer["mode"].as_str() {
        return vec![Event::ModeChanged { mode: mode.into() }];
    }
    Vec::new()
}

/// A tool result's content as text: a string, or its text blocks joined.
pub fn content_text(content: &Value) -> String {
    match content {
        Value::String(s) => s.clone(),
        Value::Array(items) => items
            .iter()
            .filter_map(|item| item["text"].as_str())
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

fn blocks(value: &Value) -> impl Iterator<Item = &Value> {
    value["message"]["content"].as_array().into_iter().flatten()
}

fn string(value: &Value) -> String {
    value.as_str().unwrap_or_default().to_owned()
}

fn strings(value: &Value) -> Vec<String> {
    value
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|v| v.as_str().map(str::to_owned))
        .collect()
}

fn names(value: &Value) -> Vec<String> {
    value
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|v| v["name"].as_str().map(str::to_owned))
        .collect()
}

fn cut(text: &str, max: usize) -> String {
    text.chars().take(max).collect()
}

impl LineHandler for Parser {
    fn line(&mut self, line: &str) -> Vec<BackendEvent> {
        Parser::line(self, line)
    }

    fn take_replies(&mut self) -> Vec<String> {
        Parser::take_replies(self)
    }
}

#[cfg(test)]
mod tests;
