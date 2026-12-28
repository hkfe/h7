//! One canonical JSON form for the events of both parsers, so they compare
//! with `==`: `{"agent": <parent tool use id or null>, "body": <event>}`.
//!
//! The 0.5 side is `h7_backend::Event` as serde writes it, with `Nested {
//! parent, event }` unwrapped into `agent`. The 0.6 side is
//! `BackendEvent { agent, body }` mapped back to 0.5's shapes by Plan 6A's
//! "Event mapping from 0.5" table. Every difference this folds away is one
//! of [`KNOWN_DIVERGENCES`]; anything else stays and shows as a mismatch.

use std::collections::{BTreeMap, BTreeSet};

use h7_backend::Event as OldEvent;
use h7_backend_contract::{BackendEvent, EventBody, Level, TurnStatus, Usage, codes};
use serde_json::{Value, json};

/// The differences between the 0.5 and 0.6 Claude parsers that the plan
/// asks for. Each entry: the name the harness counts it under, and where
/// the plan says so (`docs/superpowers/plans/2026-12-25-h7-core-0.6-plan-6a-backend-parsers.md`).
pub const KNOWN_DIVERGENCES: &[(&str, &str)] = &[
    (
        "turn_started",
        // Plan 6A, "Event mapping from 0.5": "New in 0.6: `TurnStarted`, ...".
        // Task 1: `TurnGate` "Adds a `TurnStarted` before the first
        // main-agent event of each turn"; `Lines` runs it. Parser::line
        // itself never emits one; the harness checks where the gate puts it.
        "Plan 6A event mapping: New in 0.6: TurnStarted (Task 1 TurnGate, via Lines)",
    ),
    (
        "models_offered",
        // Task 10: "the models in the awaited `initialize` answer come out
        // as `ModelsOffered` (0.5 wrote them to a live registry)". Only after
        // `initialize`, which the 0.5 parser keeps crate-private, so the
        // differential never calls it; `initialize_*` tests cover this.
        "Plan 6A Task 10: initialize answer models come out as ModelsOffered (0.5 wrote a registry)",
    ),
    (
        "coded_notice",
        // Mapping table: "`Event::warn(text)` | `EventBody::warn(codes::X, text)`"
        // and "`Event::error(text)` | `EventBody::error(codes::X, text)`";
        // Global Constraints: "Every failure the parsers report is a coded
        // notice". The code (and cause, next) is dropped after the harness
        // checks every warn and error carries a known code.
        "Plan 6A event mapping: Event::warn/error(text) -> EventBody::warn/error(codes::X, text)",
    ),
    (
        "turn_ended_fields",
        // Mapping table: "`TurnEnded { usage: Value, ..., cost_usd: f64,
        // duration_ms, is_error }` | `EventBody::TurnEnded { status:
        // TurnStatus, usage: Usage, ..., cost_usd: Option<f64>, duration_ms }`".
        // Task 10 step 3.10: status Failed iff is_error, usage =
        // Usage::from_anthropic(&usage), cost_usd = total_cost_usd.as_f64().
        // Folded back: is_error = status == Failed, usage = usage.raw (after
        // checking the counts are from_anthropic's), cost None = 0.0.
        "Plan 6A event mapping: TurnEnded status/Usage/cost Option (Task 10 step 3.10)",
    ),
    (
        "started_mode",
        // Mapping table: "`Started { permission_mode, .. }` |
        // `EventBody::Started { mode, .. }`" (a rename).
        "Plan 6A event mapping: Started.permission_mode -> Started.mode",
    ),
    (
        "bad_line_oversized",
        // Task 1 `Lines`: "frames lines, reports an oversized line as a
        // coded warning". 0.5 framed lines in its process driver, not in the
        // parser, so the reference framing in `pair.rs` expects this warning
        // for a line over the limit.
        "Plan 6A Task 1: Lines reports a line over LineBuffer's limit as a coded BAD_LINE warning",
    ),
    (
        "subagent_lifecycle",
        // Task 15: "`Parser::line` now also emits `SubagentSpawned`,
        // `SubagentProgress`, `SubagentFinished`". Folded away only once the
        // parser emits them (see `Canon::t15`).
        "Plan 6A Task 15: Parser::line emits SubagentSpawned/Progress/Finished",
    ),
    (
        "task_ended_to_subagent_finished",
        // Task 15: "...and replaces a subagent's `TaskEnded` with its
        // `SubagentFinished`".
        "Plan 6A Task 15: a subagent's TaskEnded is replaced by its SubagentFinished",
    ),
    (
        "approval_attributed_to_subagent",
        // Task 15 rules: "an `ApprovalNeeded` or `Question` whose
        // `tool_use_id` is a subagent's tool call carries that subagent as
        // its agent". 0.5 emitted these on the main agent.
        "Plan 6A Task 15: ApprovalNeeded/Question of a subagent's call carry that subagent",
    ),
    (
        "control_reply_id",
        // 0.5 answered a `control_request` whose `request_id` is not a
        // string (a number, missing) with `"request_id":""`, so the CLI
        // waited for an answer forever. 0.6 echoes the id as the CLI wrote
        // it (`wire::hook_answer` / `wire::control_error`, PR #1459, layer-1
        // test `an_answer_names_the_request_with_the_id_the_cli_sent`).
        // Folded in `pair.rs::reply_ids_05`: 0.5's empty id becomes the
        // line's id, and the replies must then be equal.
        "PR #1459 review fix: a control answer echoes the CLI's request_id as written (0.5 sent \"\")",
    ),
];

/// 0.5's replies to `line` with its empty `request_id` replaced by the id
/// the line has when that id is not a string (see `control_reply_id`).
/// Returns how many replies changed.
pub fn reply_ids_05(line: &str, replies: &mut [String]) -> usize {
    // Read as 0.5 does (trimmed; a lone surrogate does not stop it), and
    // without a byte order mark.
    let line = line.trim().trim_start_matches('\u{feff}');
    let Ok(value) =
        serde_json::from_str::<Value>(line).or_else(|_| serde_json::from_str(&no_surrogates(line)))
    else {
        return 0;
    };
    if value["type"] != "control_request" || value["request_id"].is_string() {
        return 0;
    }
    let id = format!("\"request_id\":{}", value["request_id"]);
    let mut changed = 0;
    for reply in replies.iter_mut() {
        if reply.contains("\"request_id\":\"\"") {
            *reply = reply.replacen("\"request_id\":\"\"", &id, 1);
            changed += 1;
        }
    }
    changed
}

/// `line` with every `\\uD800`..`\\uDFFF` escape made `\\uFFFD`, so a
/// lone surrogate in some string does not hide the line's `request_id`.
fn no_surrogates(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut rest = line;
    while let Some(at) = rest.find("\\u") {
        out.push_str(&rest[..at]);
        let hex = rest.get(at + 2..at + 6).unwrap_or_default();
        match u16::from_str_radix(hex, 16) {
            Ok(0xD800..=0xDFFF) if hex.len() == 4 => out.push_str("\\uFFFD"),
            _ => out.push_str(&rest[at..at + 2 + hex.len()]),
        }
        rest = &rest[at + 2 + hex.len()..];
    }
    out.push_str(rest);
    out
}

/// Fixtures neither parser has events for in this harness, each with the
/// [`KNOWN_DIVERGENCES`] entry that says why. The per-fixture "events were
/// compared" check skips them (and checks they stay silent).
pub const SILENT_FIXTURES: &[(&str, &str)] = &[(
    // One `control_response` to `initialize`. The harness never sends
    // `initialize` (0.5 kept it crate-private), so both parsers read it as
    // an answer to no request and say nothing. Plan 6A Task 10: "the models
    // in the awaited `initialize` answer come out as `ModelsOffered`";
    // `the_initialize_answer_offers_its_models` covers that path.
    "server/h7-claude/tests/fixtures/initialize_models.jsonl",
    "models_offered",
)];

/// The codes a parser may put on a warning or an error.
const KNOWN_CODES: &[&str] = &[
    codes::BAD_LINE,
    codes::TURN_FAILED,
    codes::TURN_STOPPED,
    codes::REFUSED,
    codes::UNSUPPORTED,
    codes::DECLINED,
    codes::BACKEND_ERROR,
];

/// The canonical form of a line too long for the line buffer.
pub fn oversized() -> Value {
    json!({"agent": null, "body": {"type": "notice", "level": "warn", "oversized": true}})
}

/// Normalizes 0.6 events; counts each allowlisted difference it folds away
/// and records anything that breaks a 0.6 rule (a warning with no code...).
#[derive(Debug, Default)]
pub struct Canon {
    /// The parser has Task 15's subagent mirroring.
    pub t15: bool,
    /// How often each [`KNOWN_DIVERGENCES`] entry was folded away.
    pub folded: BTreeMap<&'static str, usize>,
    /// How many 0.5 events went into a comparison.
    pub compared: usize,
    /// Broken 0.6 rules seen (empty when all is well).
    pub violations: Vec<String>,
    /// Task 15: the subagents 0.6 announced with `SubagentSpawned`.
    spawned: BTreeSet<String>,
    /// Task 15: the subagents 0.6 ended with `SubagentFinished`.
    finished: BTreeSet<String>,
    /// Each 0.6 `ToolCall` made by a subagent: call id to that agent.
    calls: BTreeMap<String, String>,
}

impl Canon {
    pub fn new(t15: bool) -> Canon {
        Canon {
            t15,
            ..Canon::default()
        }
    }

    pub fn fold(&mut self, name: &'static str) {
        debug_assert!(KNOWN_DIVERGENCES.iter().any(|(n, _)| *n == name), "{name}");
        *self.folded.entry(name).or_default() += 1;
    }

    /// A 0.5 event in canonical form.
    pub fn old(&mut self, event: &OldEvent) -> Value {
        self.compared += 1;
        match event {
            OldEvent::Nested { parent, event } => {
                json!({"agent": parent, "body": self.old_body(event)})
            }
            event => json!({"agent": null, "body": self.old_body(event)}),
        }
    }

    fn old_body(&mut self, event: &OldEvent) -> Value {
        let mut value = serde_json::to_value(event).unwrap();
        if let Value::Object(map) = &mut value
            && map["type"] == "started"
            && let Some(mode) = map.remove("permission_mode")
        {
            map.insert("mode".into(), mode);
        }
        value
    }

    /// A 0.6 event in canonical form; `None` for one with no 0.5
    /// counterpart that the allowlist drops.
    pub fn new_event(&mut self, event: &BackendEvent) -> Option<Value> {
        let mut agent = event.agent.as_ref().map(|a| a.0.clone());
        if let (EventBody::ToolCall { id, .. }, Some(by)) = (&event.body, &agent) {
            self.calls.insert(id.clone(), by.clone());
        }
        let body = match &event.body {
            EventBody::TurnStarted => {
                self.fold("turn_started");
                return None;
            }
            EventBody::SubagentSpawned { .. }
            | EventBody::SubagentProgress { .. }
            | EventBody::SubagentFinished { .. }
                if self.t15 =>
            {
                self.lifecycle(&event.body);
                self.fold("subagent_lifecycle");
                return None;
            }
            EventBody::ApprovalNeeded { tool_use_id, .. }
            | EventBody::Question { tool_use_id, .. }
                if self.t15
                    && self.attributed_to_subagent(agent.as_deref(), tool_use_id.as_deref()) =>
            {
                self.fold("approval_attributed_to_subagent");
                agent = None;
                serde_json::to_value(&event.body).unwrap()
            }
            EventBody::Notice {
                level, code, text, ..
            } => self.notice(*level, code.as_deref(), text),
            EventBody::TurnEnded {
                status,
                usage,
                context_tokens,
                context_window,
                cost_usd,
                duration_ms,
            } => {
                self.fold("turn_ended_fields");
                if *status == TurnStatus::Interrupted {
                    self.violations
                        .push("TurnEnded status Interrupted: 0.5 had no such turn end".into());
                }
                let from_raw = Usage::from_anthropic(&usage.raw);
                if *usage != from_raw {
                    self.violations.push(format!(
                        "TurnEnded usage {usage:?} is not Usage::from_anthropic of its raw ({from_raw:?})"
                    ));
                }
                json!({
                    "type": "turn_ended",
                    "usage": usage.raw,
                    "context_tokens": context_tokens,
                    "context_window": context_window,
                    // 0.5's cost was an f64 that was 0.0 when the CLI gave
                    // none; 0.6's None maps back to that, so None and 0.0
                    // compare equal here by design of the mapping.
                    "cost_usd": cost_usd.unwrap_or(0.0),
                    "duration_ms": duration_ms,
                    "is_error": *status == TurnStatus::Failed,
                })
            }
            EventBody::Started { .. } => {
                self.fold("started_mode");
                serde_json::to_value(&event.body).unwrap()
            }
            body => serde_json::to_value(body).unwrap(),
        };
        Some(json!({"agent": agent, "body": body}))
    }

    fn notice(&mut self, level: Level, code: Option<&str>, text: &str) -> Value {
        let level_name = match level {
            Level::Info => "info",
            Level::Warn => "warn",
            Level::Error => "error",
        };
        match code {
            Some(code) => {
                self.fold("coded_notice");
                if !KNOWN_CODES.contains(&code) {
                    self.violations
                        .push(format!("notice with an unknown code {code}"));
                }
            }
            None if level != Level::Info => self
                .violations
                .push(format!("{level_name} notice with no code: {text}")),
            None => {}
        }
        if level == Level::Warn
            && code == Some(codes::BAD_LINE)
            && text.starts_with("skipped a line of ")
            && text.ends_with(" bytes from the backend: over the line limit")
        {
            self.fold("bad_line_oversized");
            return json!({"type": "notice", "level": "warn", "oversized": true});
        }
        json!({"type": "notice", "text": text, "level": level_name})
    }

    /// Task 15 rule: an approval or question on a subagent is folded back
    /// to the main agent only when `agent` is a subagent 0.6 spawned and
    /// `tool_use_id` is a call that same subagent made. Any other agent on
    /// it (a wrong or made-up one) stays and shows as a mismatch.
    fn attributed_to_subagent(&self, agent: Option<&str>, tool_use_id: Option<&str>) -> bool {
        match (agent, tool_use_id) {
            (Some(agent), Some(call)) => {
                self.spawned.contains(agent)
                    && self.calls.get(call).map(String::as_str) == Some(agent)
            }
            _ => false,
        }
    }

    /// Task 15 ordering: a subagent is spawned once, reports progress and
    /// finishes only after its spawn, and finishes at most once.
    fn lifecycle(&mut self, body: &EventBody) {
        match body {
            EventBody::SubagentSpawned { id, .. } => {
                if !self.spawned.insert(id.0.clone()) {
                    self.violations
                        .push(format!("subagent {} spawned twice", id.0));
                }
            }
            EventBody::SubagentProgress { id, .. } => {
                if !self.spawned.contains(&id.0) {
                    self.violations
                        .push(format!("progress for subagent {} before its spawn", id.0));
                }
                if self.finished.contains(&id.0) {
                    self.violations
                        .push(format!("progress for subagent {} after it finished", id.0));
                }
            }
            EventBody::SubagentFinished { id, .. } => {
                if !self.spawned.contains(&id.0) {
                    self.violations
                        .push(format!("subagent {} finished before its spawn", id.0));
                }
                if !self.finished.insert(id.0.clone()) {
                    self.violations
                        .push(format!("subagent {} finished twice", id.0));
                }
            }
            _ => {}
        }
    }

    /// Task 15: a 0.5 `TaskEnded` whose `tool_use_id` (or `task_id`) is a
    /// subagent 0.6 has finished, and that 0.6 did not emit itself, was
    /// replaced by that `SubagentFinished`. Checked per event: any other
    /// `TaskEnded` (a background Bash task's, say) must still match.
    /// Call after every 0.6 event of `new` went through [`Canon::new_event`].
    pub fn replaced_task_ends(&mut self, old: &mut Vec<Value>, new: &[Value]) {
        if !self.t15 {
            return;
        }
        let finished = &self.finished;
        let replaced = |event: &Value| {
            let body = &event["body"];
            body["type"] == "task_ended"
                && !new.contains(event)
                && [&body["tool_use_id"], &body["task_id"]]
                    .iter()
                    .any(|id| id.as_str().is_some_and(|id| finished.contains(id)))
        };
        let before = old.len();
        old.retain(|event| !replaced(event));
        for _ in old.len()..before {
            self.fold("task_ended_to_subagent_finished");
        }
    }
}

/// A readable account of where two canonical event lists part.
pub fn explain(old: &[Value], new: &[Value]) -> String {
    let mut out = String::new();
    for i in 0..old.len().max(new.len()) {
        let (a, b) = (old.get(i), new.get(i));
        let mark = if a == b { "  " } else { "!!" };
        out.push_str(&format!(
            "{mark} #{i}\n     0.5: {}\n     0.6: {}\n",
            a.map_or("-".into(), short),
            b.map_or("-".into(), short)
        ));
    }
    out
}

/// `value` as JSON, cut to 600 characters.
fn short(value: &Value) -> String {
    let text = value.to_string();
    if text.len() <= 600 {
        return text;
    }
    let cut: String = text.chars().take(600).collect();
    format!("{cut}... ({} bytes)", text.len())
}
