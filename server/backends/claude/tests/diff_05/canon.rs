//! One canonical JSON form for the events of both parsers, so they compare
//! with `==`: `{"agent": <parent tool use id or null>, "body": <event>}`.
//!
//! The 0.5 side is `h7_backend::Event` as serde writes it, with `Nested {
//! parent, event }` unwrapped into `agent`. The 0.6 side is
//! `BackendEvent { agent, body }` mapped back to 0.5's shapes by Plan 6A's
//! "Event mapping from 0.5" table. Every difference this folds away is one
//! of [`KNOWN_DIVERGENCES`]; anything else stays and shows as a mismatch.

use std::collections::BTreeMap;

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
];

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
    /// Broken 0.6 rules seen (empty when all is well).
    pub violations: Vec<String>,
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
                self.fold("subagent_lifecycle");
                return None;
            }
            EventBody::ApprovalNeeded { .. } | EventBody::Question { .. }
                if self.t15 && agent.is_some() =>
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

    /// Task 15: on a line where the 0.6 parser finished a subagent, the
    /// 0.5 `TaskEnded`s it has no `TaskEnded` for were replaced.
    pub fn replaced_task_ends(&mut self, old: &mut Vec<Value>, new: &[Value], finished: bool) {
        if !self.t15 || !finished {
            return;
        }
        let before = old.len();
        old.retain(|event| event["body"]["type"] != "task_ended" || new.contains(event));
        for _ in old.len()..before {
            self.fold("task_ended_to_subagent_finished");
        }
    }
}

/// Whether `events` hold a `SubagentFinished`.
pub fn finishes_subagent(events: &[BackendEvent]) -> bool {
    (events.iter()).any(|e| matches!(e.body, EventBody::SubagentFinished { .. }))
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
