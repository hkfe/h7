//! Turns the CLI's stdout lines into [`Event`]s.
//!
//! The line format was recorded from Claude Code 2.1.346 (see
//! `tests/fixtures/README.md`). Lines this parser does not know are
//! skipped; a line that is not JSON becomes a [`Event::Notice`].

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use serde_json::Value;

use crate::steer::Steering;
use h7_backend::{Event, Limits, ModelInfo, QUESTION_TOOL, Question, QuestionOption, live};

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
    /// Waiting for the answer to this process's `initialize`.
    initializing: bool,
    /// The hooks that `initialize` registered: H7 answers only their calls.
    hooks: Vec<crate::wire::HookEvent>,
    /// The names of the program whose models the answer to `initialize`
    /// lists. None learns nothing (a replay).
    learn_into: Vec<PathBuf>,
    /// The condition of the goal `/goal` set, while it is on.
    goal: Option<String>,
    /// The CLI ended this turn over its Stop hooks' block (they blocked it
    /// too many times in a row): the goal was not met.
    goal_capped: bool,
    /// The plan's usage limits as last reported (see [`Parser::limits`]).
    limits: Option<Limits>,
    /// Each window's last known reset (Unix ms), whether or not it was
    /// limiting then: a later rejection that names no reset uses its own
    /// window's, while it is still ahead. `overage` is extra usage's.
    resets: HashMap<String, u64>,
    /// The reset each window's last known use belongs to; `None` while
    /// no reset ahead of that use is known, so the next one learned is
    /// its period's.
    use_resets: HashMap<String, Option<u64>>,
    /// Shared with the process's writer (see `steer.rs`).
    steering: Arc<Steering>,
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

    /// Makes the parser read the time as `now_ms` (Unix ms) instead of the
    /// wall clock, so tests can move time on.
    pub fn set_clock(&mut self, now_ms: u64) {
        self.clock = Some(now_ms);
    }

    pub(crate) fn steering(&self) -> Arc<Steering> {
        Arc::clone(&self.steering)
    }

    /// This parser reads the output of the program with these `names`: keep
    /// the models it says it offers under each, for [`ClaudeBackend::catalog`](crate::ClaudeBackend).
    pub(crate) fn learning(mut self, names: [Option<&PathBuf>; 2]) -> Self {
        self.learn_into = names.into_iter().flatten().cloned().collect();
        self
    }

    /// Whether `line` is, or may be a broken piece of, the answer to
    /// `initialize`, which can hold private account details.
    pub(crate) fn may_hold_account(&self, line: &str) -> bool {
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
            return vec![Event::warn(text)];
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
            "rate_limit_event" => self.limits(&value["rate_limit_info"]),
            "command_lifecycle" => self.steered(&value),
            _ => Vec::new(),
        }
    }

    /// What became of a user line. Only one steered into a turn says
    /// something new: `started` once Claude reads it, `cancelled` if it
    /// was dropped before.
    fn steered(&mut self, value: &Value) -> Vec<Event> {
        let taken = match value["state"].as_str() {
            Some("started") => true,
            Some("cancelled") => false,
            _ => return Vec::new(),
        };
        let id = string(&value["command_uuid"]);
        match self.steering.settled(&id) {
            true => vec![Event::Steered { id, taken }],
            false => Vec::new(),
        }
    }

    fn system(&mut self, value: &Value) -> Vec<Event> {
        match value["subtype"].as_str().unwrap_or_default() {
            "init" => {
                self.steering.learn(&value["capabilities"]);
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
            "task_notification" => vec![Event::TaskEnded {
                task_id: string(&value["task_id"]),
                tool_use_id: value["tool_use_id"].as_str().map(str::to_string),
                status: string(&value["status"]),
                summary: string(&value["summary"]),
            }],
            _ => Vec::new(),
        }
    }

    /// A `rate_limit_event`'s `rate_limit_info`, merged into the limits
    /// known so far: a window it leaves out keeps its last value. Reported
    /// only when it changes them.
    ///
    /// Use: a window's use is `unifiedWindows.<window>.utilization`, or
    /// the top-level `utilization` when `rateLimitType` names that window.
    /// A use is cleared when the reset it belongs to has passed and a new
    /// one is known, but the info names no use.
    ///
    /// Status: `status` is `allowed`, `allowed_warning` or `rejected`
    /// (refused until a reset); only `allowed` has been recorded so far.
    /// Only info with one of these changes `limited` and `resets_at_ms`:
    /// any other info updates only the use and the resets kept per window.
    /// A rejection does not limit while extra usage (overage) is in use or
    /// allowed. The limiting windows are the one `rateLimitType` names plus
    /// every window shown rejected by its own status (see
    /// [`shown_rejected`]); with no `rateLimitType` and one window shown
    /// rejected, that window counts as named.
    ///
    /// Reset: for the named window, the first still ahead of the top-level
    /// `resetsAt`, its own (`overageResetsAt` for `overage`) and the last
    /// one known for it; else a passed one the info names. For each other
    /// limiting window, the last one known if still ahead. The rejection
    /// lasts until all have reset, so the reset is the latest of them, and
    /// unknown if one is. The top-level `resetsAt` and `utilization` belong
    /// to `rateLimitType`, so an inferred window uses neither. Every reset
    /// named is kept, whatever the status, but a passed one never replaces
    /// one still ahead.
    fn limits(&mut self, info: &Value) -> Vec<Event> {
        if !info.is_object() {
            return Vec::new();
        }
        let mut limits = self.limits.clone().unwrap_or_default();
        let fraction = |value: &Value| {
            (value.as_f64())
                .filter(|u| u.is_finite())
                .map(|u| u.clamp(0.0, 1.0))
        };
        let windows = &info["unifiedWindows"];
        let rejected = shown_rejected(info);
        // `inferred`: the window comes from its own `rejected` status.
        let (window, inferred) = match info["rateLimitType"].as_str() {
            Some(window) => (window, false),
            None => match rejected[..] {
                [window] => (window, true),
                _ => ("", false),
            },
        };
        // The top-level use and reset belong to `rateLimitType`: an
        // inferred window has only its own.
        let top = |field: &str| (!inferred).then_some(&info[field]);
        let used = |name: &str| {
            fraction(&windows[name]["utilization"]).or_else(|| {
                (window == name)
                    .then(|| top("utilization").and_then(fraction))
                    .flatten()
            })
        };
        let (session, weekly) = (used("five_hour"), used("seven_day"));
        let status = info["status"].as_str();
        let known = matches!(status, Some("allowed" | "allowed_warning" | "rejected"));
        let now = self.now();
        let reset = first_ahead(
            [
                top("resetsAt").and_then(Value::as_u64),
                windows[window]["resetsAt"].as_u64(),
                (window == "overage")
                    .then(|| info["overageResetsAt"].as_u64())
                    .flatten(),
            ],
            now,
        );
        // Kept whatever the status, so a later rejection that names no
        // reset can still use it.
        self.remember_resets(info, window, reset, now);
        // A use with no reset ahead of it known belongs to the first one
        // learned after it.
        for (name, period) in &mut self.use_resets {
            if period.is_none() {
                *period = (self.resets.get(name).copied()).filter(|&ms| ms > now);
            }
        }
        // The period each use reported here belongs to.
        for (name, used) in [("five_hour", session), ("seven_day", weekly)] {
            if used.is_some() {
                let named = window_reset(info, name, now).is_some()
                    || (window == name && top("resetsAt").is_some_and(Value::is_u64));
                let kept = self.resets.get(name).copied();
                let period = kept.filter(|&ms| ms > now || named);
                self.use_resets.insert(name.to_string(), period);
            }
        }
        // The window rolled over since its use was reported: the use is
        // stale.
        let stale = |name: &str| {
            (self.use_resets.get(name).copied().flatten()).is_some_and(|ms| ms <= now)
                && self.reset_ahead(name, now).is_some()
        };
        let stale_session = session.is_none() && stale("five_hour");
        let stale_weekly = weekly.is_none() && stale("seven_day");
        if !known && session.is_none() && weekly.is_none() && !stale_session && !stale_weekly {
            return Vec::new();
        }
        limits.session = session.or(limits.session.filter(|_| !stale_session));
        limits.weekly = weekly.or(limits.weekly.filter(|_| !stale_weekly));
        if known {
            let mut limited_by: Vec<&str> =
                (!window.is_empty()).then_some(window).into_iter().collect();
            for name in rejected {
                if !limited_by.contains(&name) {
                    limited_by.push(name);
                }
            }
            let overage = info["isUsingOverage"] == true || shown_allowed(info, "overage");
            limits.limited = status == Some("rejected") && !overage;
            let reset = if limited_by.is_empty() {
                reset
            } else {
                (limited_by.iter())
                    .map(|&name| {
                        let kept = self.reset_ahead(name, now);
                        if name == window { kept.or(reset) } else { kept }
                    })
                    .collect::<Option<Vec<_>>>()
                    .and_then(|resets| resets.into_iter().max())
            };
            limits.resets_at_ms = reset.filter(|_| limits.limited);
        }
        if self.limits.as_ref() == Some(&limits) {
            return Vec::new();
        }
        self.limits = Some(limits.clone());
        vec![Event::Limits(limits)]
    }

    /// The time: the clock set for tests, else the wall clock.
    fn now(&self) -> u64 {
        self.clock.unwrap_or_else(now_ms)
    }

    /// Keeps every reset `info` names, each under its own window: the
    /// limiting window's `reset`, each `unifiedWindows` entry's and extra
    /// usage's `overageResetsAt`. A reset that has passed never replaces
    /// one still ahead.
    fn remember_resets(&mut self, info: &Value, window: &str, reset: Option<u64>, now: u64) {
        let mut named: Vec<(&str, u64)> = (info["unifiedWindows"].as_object())
            .into_iter()
            .flat_map(|w| w.keys())
            .filter_map(|name| Some((name.as_str(), window_reset(info, name, now)?)))
            .collect();
        named.extend(window_reset(info, "overage", now).map(|ms| ("overage", ms)));
        named.extend(reset.filter(|_| !window.is_empty()).map(|ms| (window, ms)));
        for (name, ms) in named {
            if ms > now || self.resets.get(name).is_none_or(|&kept| kept <= now) {
                self.resets.insert(name.to_string(), ms);
            }
        }
    }

    /// The last reset known for `window`, if it is still ahead of `now`.
    fn reset_ahead(&self, window: &str, now: u64) -> Option<u64> {
        (self.resets.get(window).copied()).filter(|&ms| ms > now)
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
            // The payload can include account details. Read only its models,
            // and log only the outcome.
            if response["subtype"] == "success" {
                let offered = models(&response["response"]["models"]);
                for program in &self.learn_into {
                    live::learn(crate::backend::ID, program, offered.clone(), None);
                }
            }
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
            events.push(Event::error(format!(
                "the turn failed: {}",
                error_reason(value)
            )));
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
            usage: value["usage"].clone(),
            context_tokens: self.context_tokens,
            context_window,
            cost_usd: value["total_cost_usd"].as_f64().unwrap_or(0.0),
            duration_ms: value["duration_ms"].as_u64().unwrap_or(0),
            is_error,
        });
        events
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
        vec![Event::warn(format!(
            "claude asked for something H7 cannot answer: {subtype}"
        ))]
    }
}

/// The models in an `initialize` answer. `default` is hidden: `/model` has
/// a row of its own for it, and takes its efforts from here. A list with no
/// other model is no answer. Anything odd is skipped.
fn models(list: &Value) -> Vec<ModelInfo> {
    let text = |value: &Value| value.as_str().unwrap_or_default().trim().to_owned();
    let entries = || list.as_array().into_iter().flatten();
    // A CLI that says nothing of efforts for any model leaves them unknown,
    // which is not the same as none.
    let says_efforts = entries().any(|model| {
        !model["supportsEffort"].is_null() || !model["supportedEffortLevels"].is_null()
    });
    let models: Vec<ModelInfo> = entries()
        .filter_map(|model| {
            let id = text(&model["value"]);
            if id.is_empty() {
                return None;
            }
            let name = text(&model["displayName"]);
            let mut efforts = strings(&model["supportedEffortLevels"]);
            // It takes efforts but does not say which: all we know.
            if efforts.is_empty() && (model["supportsEffort"] == true || !says_efforts) {
                efforts = crate::backend::EFFORTS.map(String::from).into();
            }
            Some(ModelInfo {
                name: if name.is_empty() { id.clone() } else { name },
                description: text(&model["description"]),
                efforts,
                default_effort: None,
                images: true,
                hidden: id == "default",
                id,
            })
        })
        .collect();
    if models.iter().all(|model| model.hidden) {
        return Vec::new();
    }
    models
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
        return vec![Event::notice(output)];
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
        return vec![Event::error(format!(
            "claude refused: {}",
            string(&response["error"])
        ))];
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

/// The windows `info` shows rejected by their own `status`. Extra
/// usage's own status is `overageStatus`, counted when `rateLimitType`
/// names the `overage` window: on a plan window's rejection it only says
/// extra usage is not available.
fn shown_rejected(info: &Value) -> Vec<&str> {
    let mut rejected: Vec<&str> = (info["unifiedWindows"].as_object().into_iter())
        .flatten()
        .filter(|(_, w)| w["status"] == "rejected")
        .map(|(name, _)| name.as_str())
        .collect();
    if info["rateLimitType"] == "overage"
        && info["overageStatus"] == "rejected"
        && !rejected.contains(&"overage")
    {
        rejected.push("overage");
    }
    rejected
}

/// Whether `info` shows window `name` allowed by its own status (for
/// extra usage, also `overageStatus`), as [`shown_rejected`] reads it.
fn shown_allowed(info: &Value, name: &str) -> bool {
    let allowed = |status: &Value| matches!(status.as_str(), Some("allowed" | "allowed_warning"));
    allowed(&info["unifiedWindows"][name]["status"])
        || (name == "overage" && allowed(&info["overageStatus"]))
}

/// The reset `info` names for window `name` (Unix ms): its
/// `unifiedWindows` entry's `resetsAt`, or `overageResetsAt` for extra
/// usage, whichever is first still ahead of `now`.
fn window_reset(info: &Value, name: &str, now: u64) -> Option<u64> {
    first_ahead(
        [
            info["unifiedWindows"][name]["resetsAt"].as_u64(),
            (name == "overage")
                .then(|| info["overageResetsAt"].as_u64())
                .flatten(),
        ],
        now,
    )
}

/// Of resets named in Unix seconds, the first still ahead of `now`, else
/// the first named; in Unix ms.
fn first_ahead<const N: usize>(named: [Option<u64>; N], now: u64) -> Option<u64> {
    let mut named = named.into_iter().flatten().map(|s| s.saturating_mul(1000));
    let first = named.next()?;
    Some(if first > now {
        first
    } else {
        named.find(|&ms| ms > now).unwrap_or(first)
    })
}

/// The wall clock in Unix milliseconds.
fn now_ms() -> u64 {
    (std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH))
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

fn cut(text: &str, max: usize) -> String {
    text.chars().take(max).collect()
}

#[cfg(test)]
mod tests;
