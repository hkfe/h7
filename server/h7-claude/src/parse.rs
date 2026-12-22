//! Turns the CLI's stdout lines into [`Event`]s.
//!
//! The line format was recorded from Claude Code 2.1.346 (see
//! `tests/fixtures/README.md`). Lines this parser does not know are
//! skipped; a line that is not JSON becomes a [`Event::Notice`].

use std::collections::HashMap;

use serde_json::Value;

use h7_backend::limit::{LimitReports, percent, unix_seconds};
use h7_backend::{Event, LimitState, Question, QuestionOption, UsageLimit};

/// The tool Claude uses to ask the user questions.
pub const QUESTION_TOOL: &str = "AskUserQuestion";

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
    /// Waiting for the answer to this process's optional `initialize`.
    initializing: bool,
    /// The hooks that `initialize` registered: H7 answers only their calls.
    hooks: Vec<crate::wire::HookEvent>,
    /// The condition of the goal `/goal` set, while it is on.
    goal: Option<String>,
    /// The CLI ended this turn over its Stop hooks' block (they blocked it
    /// too many times in a row): the goal was not met.
    goal_capped: bool,
    /// What the CLI said about the plan's usage limits.
    limits: LimitReports,
    /// The limit last told reached came from something other than a
    /// `rate_limit_event`: the model's next reply shows that it cleared.
    limit_guessed: bool,
    /// The main agent's last message of this turn came from the model, not
    /// from the CLI itself.
    model_spoke: bool,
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

    /// Lines the CLI must be sent, in order, since the last call: each
    /// control request H7 does not handle gets an error answer, so the CLI
    /// does not wait for one forever.
    pub fn take_replies(&mut self) -> Vec<String> {
        std::mem::take(&mut self.replies)
    }

    /// The first stdin line when initialization is enabled. Its answer
    /// belongs to the driver, even if the CLI refuses the request.
    pub(crate) fn initialize(&mut self, hooks: &[crate::wire::HookEvent]) -> String {
        self.initializing = true;
        self.hooks = hooks.to_vec();
        crate::wire::initialize(hooks)
    }

    /// The events in one stdout line.
    pub fn line(&mut self, line: &str) -> Vec<Event> {
        let line = line.trim();
        if line.is_empty() {
            return Vec::new();
        }
        let value = serde_json::from_str::<Value>(line)
            .or_else(|_| serde_json::from_str::<Value>(&replace_lone_surrogates(line)));
        let Ok(value) = value else {
            // A truncated initialize answer can contain private account
            // details even when we cannot read its request id.
            let message = "skipped a line from claude that is not JSON";
            let text = if self.initializing {
                message.to_owned()
            } else {
                format!("{message}: {}", cut(line, 120))
            };
            return vec![Event::Notice { text }];
        };
        match value["type"].as_str().unwrap_or_default() {
            "system" => self.system(&value),
            "stream_event" => match value["parent_tool_use_id"].as_str() {
                Some(parent) => self.nested_stream_event(parent, &value),
                None => stream_event(&value),
            },
            "assistant" => self.assistant(&value),
            "user" => self.user(&value),
            "control_request" => self.control_request(&value),
            "control_cancel_request" => vec![Event::ApprovalCancelled {
                request_id: string(&value["request_id"]),
            }],
            "control_response" => self.control_response(&value["response"]),
            "tool_progress" => nest(&value, tool_progress(&value)),
            "result" => self.result(&value),
            "rate_limit_event" => self.rate_limit(&value["rate_limit_info"]),
            _ => Vec::new(),
        }
    }

    fn system(&mut self, value: &Value) -> Vec<Event> {
        match value["subtype"].as_str().unwrap_or_default() {
            "init" => {
                let session_id = string(&value["session_id"]);
                let model = string(&value["model"]);
                let mode = string(&value["permissionMode"]);
                if self.session_id.as_deref() == Some(session_id.as_str()) {
                    // The same session again (a later turn, a compaction):
                    // only what changed on the CLI's side.
                    return self.changed(model, mode);
                }
                self.session_id = Some(session_id.clone());
                self.model = model.clone();
                self.mode = mode.clone();
                vec![Event::Started {
                    session_id,
                    model,
                    cwd: string(&value["cwd"]),
                    permission_mode: mode,
                    tools: strings(&value["tools"]),
                    mcp_servers: names(&value["mcp_servers"]),
                    slash_commands: strings(&value["slash_commands"]),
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
            "api_retry" => self.waiting_for_limit(&value["usage_limit"]),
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
            // The payload can include account details. Log only the outcome.
            crate::log(match response["subtype"].as_str() {
                Some("success") => "claude initialize: success",
                Some("error") => "claude initialize: error",
                _ => "claude initialize: unknown response",
            });
            return Vec::new();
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

    fn assistant(&mut self, value: &Value) -> Vec<Event> {
        if let Some(parent) = value["parent_tool_use_id"].as_str() {
            return self.nested_assistant(parent, value);
        }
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
        self.model_spoke = !synthetic;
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
        events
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
    fn user(&mut self, value: &Value) -> Vec<Event> {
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
        vec![Event::Goal {
            condition: goal,
            state: "unmet".into(),
            reason: (!reason.is_empty()).then(|| reason.to_string()),
        }]
    }

    /// A subagent's streaming event. Its text and thinking deltas are
    /// skipped (its finished messages say the same); only `message_delta`
    /// has the message's final output token count.
    fn nested_stream_event(&mut self, parent: &str, value: &Value) -> Vec<Event> {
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
    fn nested_assistant(&mut self, parent: &str, value: &Value) -> Vec<Event> {
        let mut events = assistant_blocks(value);
        let id = string(&value["message"]["id"]);
        let tokens = value["message"]["usage"]["output_tokens"].as_u64();
        if let Some(output_tokens) = tokens
            && self.nested_messages.get(parent) != Some(&id)
        {
            self.nested_messages.insert(parent.to_string(), id);
            events.push(Event::Usage { output_tokens });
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
        if is_error {
            events.push(Event::Notice {
                text: format!("the turn failed: {}", error_reason(value)),
            });
        }
        events.extend(self.limit_at_end(value, is_error));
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
            usage: value["usage"].clone(),
            context_tokens: self.context_tokens,
            context_window,
            cost_usd: value["total_cost_usd"].as_f64().unwrap_or(0.0),
            duration_ms: value["duration_ms"].as_u64().unwrap_or(0),
            is_error,
        });
        events
    }

    /// A `rate_limit_event`. Only its own `status` decides, not those of
    /// its windows. One that is missing or new to H7 says nothing.
    ///
    /// Neither a `rejected` event nor one in paid overage has been recorded
    /// yet: both are read as the Agent SDK declares them. Unconfirmed: that
    /// requests still go through while `isUsingOverage` is set, even with
    /// `rejected`, unless `overageStatus` is `rejected` too.
    fn rate_limit(&mut self, info: &Value) -> Vec<Event> {
        let overage = (info["isUsingOverage"] == true || info["overageInUse"] == true)
            && info["overageStatus"] != "rejected";
        let state = match info["status"].as_str() {
            // The plan is used up, but requests go through, for money.
            Some("allowed" | "allowed_warning" | "rejected") if overage => LimitState::Warning,
            Some("allowed") => LimitState::Ok,
            Some("allowed_warning") => LimitState::Warning,
            Some("rejected") => LimitState::Reached,
            _ => return Vec::new(),
        };
        let name = info["rateLimitType"].as_str();
        let window = name.map_or(&Value::Null, |name| &info["unifiedWindows"][name]);
        self.limit_guessed = false;
        let limit = UsageLimit {
            state,
            used_percent: percent(&info["utilization"], 1.0)
                .or_else(|| percent(&window["utilization"], 1.0)),
            resets_at: unix_seconds(&info["resetsAt"])
                .or_else(|| unix_seconds(&window["resetsAt"])),
            window: name.map(String::from),
        };
        self.limits.report(limit).into_iter().collect()
    }

    /// An `api_retry` line's `usage_limit`: there only while the CLI waits
    /// for the plan's limit to reset (declared by the Agent SDK, not
    /// recorded yet).
    fn waiting_for_limit(&mut self, usage_limit: &Value) -> Vec<Event> {
        if !usage_limit.is_object() || self.limits.state() == Some(LimitState::Reached) {
            return Vec::new();
        }
        self.limit_guessed = true;
        let limit = UsageLimit {
            resets_at: unix_seconds(&usage_limit["resets_at"]),
            window: usage_limit["rate_limit_type"].as_str().map(String::from),
            ..UsageLimit::new(LimitState::Reached)
        };
        self.limits.report(limit).into_iter().collect()
    }

    /// What the end of a turn says about the limit when no
    /// `rate_limit_event` did: a turn the CLI itself failed with its limit
    /// message reached it, and a reply from the model clears that again.
    fn limit_at_end(&mut self, result: &Value, is_error: bool) -> Option<Event> {
        let model_spoke = std::mem::take(&mut self.model_spoke);
        let reached = self.limits.state() == Some(LimitState::Reached);
        if is_error && !model_spoke && !reached && is_limit_message(&error_reason(result)) {
            self.limit_guessed = true;
            // Its reset is in words, in the user's time zone: left out.
            return self.limits.report(UsageLimit::new(LimitState::Reached));
        }
        if !is_error && model_spoke && reached && self.limit_guessed {
            self.limit_guessed = false;
            return self.limits.report(UsageLimit::new(LimitState::Ok));
        }
        None
    }

    /// A control request from the CLI. `can_use_tool` is an approval or
    /// a question; `hook_callback` is answered at once, with no change
    /// (`{}`), and told as [`Event::Hook`]; any other gets an error
    /// answer (the CLI waits for one) and a notice saying what was
    /// refused.
    fn control_request(&mut self, value: &Value) -> Vec<Event> {
        let subtype = value["request"]["subtype"].as_str().unwrap_or_default();
        if subtype == "can_use_tool" {
            return control_request(value);
        }
        if subtype == "hook_callback" {
            let request_id = string(&value["request_id"]);
            let callback = value["request"]["callback_id"].as_str().unwrap_or_default();
            // Only the callbacks H7 registered, as the SDK does.
            let registered = (self.hooks.iter()).any(|h| format!("h7-{h:?}") == callback);
            if !registered {
                let why = format!("H7 registered no hook callback {callback}");
                self.replies
                    .push(crate::wire::control_error(&request_id, &why));
                return Vec::new();
            }
            self.replies.push(crate::wire::hook_answer(&request_id));
            return hook_callback(&value["request"]);
        }
        let request_id = string(&value["request_id"]);
        let why = format!("H7 does not support the {subtype} request");
        self.replies
            .push(crate::wire::control_error(&request_id, &why));
        vec![Event::Notice {
            text: format!("claude asked for something H7 cannot answer: {subtype}"),
        }]
    }
}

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

/// Whether `text` is, as a whole, the CLI's message for a used up plan:
/// `You've hit your limit · resets Jan 29 at 1pm (Europe/Berlin)`, or the
/// same with the limit's name (`your weekly limit`).
fn is_limit_message(text: &str) -> bool {
    let text = text.trim().replace('\u{2019}', "'");
    let Some(rest) = text.strip_prefix("You've hit your ") else {
        return false;
    };
    let (limit, more) = match rest.split_once(" \u{b7} ") {
        Some((limit, more)) => (limit, Some(more)),
        None => (rest, None),
    };
    text.lines().count() == 1
        && text.chars().count() <= 200
        && (limit == "limit" || limit.ends_with(" limit"))
        && limit.split(' ').count() <= 4
        && more.is_none_or(|more| more.starts_with("resets "))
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
/// [`Event::ToolOutput`]. Lines with only a timer are skipped.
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
        (Some(id), Some(text)) => vec![Event::ToolOutput {
            id: id.into(),
            text,
        }],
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
        return vec![Event::Notice { text: output }];
    }
    tool_results(value)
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

/// A line's events as a subagent's, when it has a `parent_tool_use_id`.
fn nest(value: &Value, events: Vec<Event>) -> Vec<Event> {
    match value["parent_tool_use_id"].as_str() {
        Some(parent) => events
            .into_iter()
            .map(|event| Event::Nested {
                parent: parent.to_string(),
                event: Box::new(event),
            })
            .collect(),
        None => events,
    }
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
        return vec![Event::Notice {
            text: format!("claude refused: {}", string(&response["error"])),
        }];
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

/// The line with each `\u` escape of an unpaired UTF-16 surrogate
/// replaced by `\ufffd`. Claude Code cuts long tool output by UTF-16
/// index, so a string can end in half an emoji, which JavaScript writes
/// as a lone escape such as `\ud83d` and serde_json rejects.
fn replace_lone_surrogates(line: &str) -> String {
    fn escape_at(bytes: &[u8], at: usize) -> Option<u16> {
        let hex = bytes.get(at..at + 6)?;
        if hex[0] != b'\\' || hex[1] != b'u' {
            return None;
        }
        u16::from_str_radix(std::str::from_utf8(&hex[2..]).ok()?, 16).ok()
    }
    let bytes = line.as_bytes();
    let mut out = String::with_capacity(line.len());
    let mut start = 0;
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] != b'\\' {
            i += 1;
            continue;
        }
        let Some(unit) = escape_at(bytes, i) else {
            // Some other escape, such as `\\\\`: skip both characters.
            i += 2;
            continue;
        };
        let paired = (0xD800..0xDC00).contains(&unit)
            && escape_at(bytes, i + 6).is_some_and(|low| (0xDC00..0xE000).contains(&low));
        if paired {
            i += 12;
        } else if (0xD800..0xE000).contains(&unit) {
            out.push_str(&line[start..i]);
            out.push_str("\\ufffd");
            i += 6;
            start = i;
        } else {
            i += 6;
        }
    }
    out.push_str(&line[start..]);
    out
}

fn cut(text: &str, max: usize) -> String {
    text.chars().take(max).collect()
}

#[cfg(test)]
mod tests;
