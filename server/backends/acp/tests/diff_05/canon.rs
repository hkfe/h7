//! The form both versions' events are compared in, and the differences
//! between 0.5 and 0.6 that are intended.
//!
//! Plan 6A's "Event mapping from 0.5" table
//! (`docs/superpowers/plans/2026-12-25-h7-core-0.6-plan-6a-backend-parsers.md`)
//! says how a 0.5 `h7_backend::Event` becomes a 0.6 `EventBody`. Both sides
//! are turned into JSON here: an event both versions share is its serde
//! JSON (both enums are `tag = "type"`, `snake_case`) without null fields;
//! the variants the table changes get the shared shape built below.

use h7_backend::Event as Event05;
use h7_backend_contract::{BackendEvent, EventBody, Level, TurnStatus, codes, opens_turn};
use serde_json::{Value, json};

/// One intended difference between the 0.5 pump and the 0.6 parser.
pub struct Divergence {
    pub id: &'static str,
    /// Where Plan 6A (or the code it names) says so.
    pub cite: &'static str,
    pub what: &'static str,
}

/// Every difference the reference model (`reference.rs`) applies, or the
/// normalizer below hides. Anything else that differs is a finding.
pub const KNOWN_DIVERGENCES: &[Divergence] = &[
    // Mapping table: "New in 0.6: `TurnStarted`, ...". The gate's output is
    // checked (`canon06`) and the marker dropped.
    Divergence {
        id: "TURN_STARTED",
        cite: "Plan 6A, Event mapping from 0.5: \"New in 0.6: `TurnStarted`\"; Task 1 turn rule",
        what: "0.6 adds TurnStarted before a turn's first event",
    },
    // Mapping table row `TurnEnded { usage: Value, .., cost_usd: f64, .., is_error }`
    // -> `TurnEnded { status: TurnStatus, usage: Usage, .., cost_usd: Option<f64>, .. }`.
    Divergence {
        id: "TURN_ENDED_SHAPE",
        cite: "Plan 6A, Event mapping from 0.5, row `TurnEnded`; Task 9 rules: \"`cancelled` is `Interrupted`\"",
        what: "is_error becomes status (a `cancelled` stop is Interrupted); usage and cost are not compared",
    },
    // Mapping table rows `Event::warn(text)` -> `EventBody::warn(codes::X, text)`
    // and `Event::error(text)` -> `EventBody::error(codes::X, text)`.
    Divergence {
        id: "NOTICE_CODES",
        cite: "Plan 6A, Event mapping from 0.5, rows `Event::warn`/`Event::error`; Task 9 rules (TURN_FAILED, TURN_STOPPED)",
        what: "0.5's plain warn/error notices carry a code in 0.6; the text is kept",
    },
    // Global Constraints: "Every failure the parsers report is a coded
    // notice"; Task 1: `Lines` "reports an oversized line as a coded
    // warning"; Task 9 test `junk_is_a_coded_warning`.
    Divergence {
        id: "BAD_LINE",
        cite: "Plan 6A, Global Constraints (coded notices); Task 1 `Lines`; Task 9 `junk_is_a_coded_warning`",
        what: "a line 0.5 dropped silently (not JSON-RPC, over the line limit) is a BAD_LINE warning",
    },
    // Task 9 rules: "The turn ends on the reply to the request passed to
    // `prompt_sent`, or on any success reply with a `stopReason`". The 0.5
    // pump knew its prompt's id; the model takes a success reply with a
    // `stopReason` for it, as 0.6 does.
    Divergence {
        id: "PROMPT_REPLY",
        cite: "Plan 6A Task 9 rules: \"or on any success reply with a `stopReason`\"",
        what: "a success reply with a stopReason ends the turn even when no prompt id is known",
    },
    // Task 9 `finish_turn`: `open.sort_by(..)`. 0.5 drained a HashMap.
    Divergence {
        id: "APPROVAL_ORDER",
        cite: "Plan 6A Task 9 `finish_turn` (`open.sort_by`)",
        what: "approvals withdrawn at a turn's end come in request id order (0.5: HashMap order)",
    },
    // `LineHandler::end` (Task 1) and the ACP parser's `end`
    // (`server/backends/acp/src/parse.rs`, "The pipe is gone"): the output
    // ending fails the open turn. 0.5's pump said "connection closed" and
    // still wrote the cancelled answers to the agent's stdin.
    Divergence {
        id: "EOF",
        cite: "Plan 6A Task 1 `LineHandler::end`; `server/backends/acp/src/parse.rs` `end`",
        what: "the turn open at EOF fails with \"the agent's output ended\" and no answers are queued",
    },
    // Task 1 `lenient.rs`: "JSON written by JavaScript, read by serde_json";
    // `rpc::parse` reads every line through it.
    Divergence {
        id: "LENIENT",
        cite: "Plan 6A Task 1 `lenient` and `rpc::parse`",
        what: "a line with a lone UTF-16 surrogate escape is read (0.5 dropped it)",
    },
    // Task 1 `rpc::parse`: the id is read with `.filter(|id| !id.is_null())`.
    Divergence {
        id: "NULL_ID",
        cite: "Plan 6A Task 1 `rpc::parse` (a null id is no id)",
        what: "a message with a method and `\"id\": null` is a notification (0.5 dropped it)",
    },
    // Task 1 `RpcId` (`Num`/`Str`, mapping table row `rpc::Id`) for replies
    // too; 0.5's reader only took number ids, its own.
    Divergence {
        id: "STRING_ID_REPLY",
        cite: "Plan 6A Task 1 `rpc::parse`, `RpcResponse`; Task 9 rules (replies come out of `take_responses`)",
        what: "a reply with a string id is read (0.5 dropped it)",
    },
    // Task 1 `rpc::parse` doc: "An `error` that is not a well-formed error
    // object still answers its request", and a null `error` is no error.
    Divergence {
        id: "ERROR_NULL",
        cite: "Plan 6A Task 1 `rpc::parse` (`error.filter(|e| !e.is_null())`)",
        what: "a reply with `\"error\": null` is read as its `result` (0.5: an error \"null\")",
    },
    Divergence {
        id: "ERROR_MESSAGE",
        cite: "Plan 6A Task 1 `rpc::parse` doc and `rpc_error` (\"a malformed one keeps what it can\")",
        what: "a malformed error object keeps its integer code, message and data",
    },
    // `AcpParser::line` trims the line (Task 9 parse.rs); serde_json only
    // skips JSON whitespace.
    Divergence {
        id: "TRIM",
        cite: "Plan 6A Task 9 `LineHandler::line` (`line.trim()`)",
        what: "a line wrapped in non-JSON Unicode whitespace is read (0.5 dropped it)",
    },
    // Not modelled: what the 0.5 driver itself made (Started from the
    // handshake, ModelChanged from set_model, Ended, the interrupt notices).
    // Mapping table: "`EffortChanged`, `UserMessage`, `ApprovalResolved`,
    // `Ended` | dropped: H7 makes them, no parser does"; Plan 6B owns the
    // handshake. The reference never emits them, so nothing to hide.
    Divergence {
        id: "DRIVER_EVENTS",
        cite: "Plan 6A, Event mapping from 0.5, row \"dropped: H7 makes them\"; Global Constraints (Plan 6B owns spawning)",
        what: "Started, Ended and the driver's own notices are not parser events",
    },
    // 0.5's pump drained the updates queued when the prompt's reply came,
    // so an update the agent wrote just after its reply could land in the
    // ending turn (a race). The model, like 0.6, keeps line order.
    Divergence {
        id: "LINE_ORDER",
        cite: "Plan 6A Task 9 rules (\"`Pump` without its I/O\")",
        what: "lines are handled strictly in order; 0.5's thread race is not modelled",
    },
    // Client parity design, section 2: the parser reports the agent's
    // catalog (`available_commands_update`, `config_option_update`, the
    // answers to `session/new` and `session/set_config_option`). 0.5 read
    // none of it. The normalizer drops these events from the 0.6 side,
    // and the model warns where 0.6 does: a `config_option_update`
    // without its option list is a bad line (`options_changed`).
    Divergence {
        id: "CATALOG",
        cite: "Plan 6A, Event mapping from 0.5: \"New in 0.6: `ModelsOffered`\"; `server/backends/acp/src/catalog.rs`",
        what: "ModelsOffered, CommandsOffered and SelectionReported are new in 0.6; a config_option_update without options is a bad line",
    },
];

/// A `config_option_update` without its option list: 0.5 dropped it,
/// 0.6 warns with a bad line (`CATALOG`).
pub fn options_missing(update: &Value) -> bool {
    update["sessionUpdate"] == "config_option_update" && !update["configOptions"].is_array()
}

pub fn known(id: &str) -> bool {
    KNOWN_DIVERGENCES.iter().any(|d| d.id == id)
}

/// What the reference model emits: a 0.5 event, the end of a turn (with
/// what 0.6 needs for its status), or the warning 0.6 gives where 0.5
/// dropped a line.
#[derive(Debug, Clone)]
pub enum Out {
    Event(Event05),
    TurnEnded { failed: bool, reason: String },
    BadLine,
}

/// `value` without its null fields at the top level (an absent
/// `Option` is left out by one side, written as null by the other).
fn strip_nulls(value: Value) -> Value {
    match value {
        Value::Object(map) => {
            Value::Object(map.into_iter().filter(|(_, v)| !v.is_null()).collect())
        }
        other => other,
    }
}

fn level_name(level: Level) -> &'static str {
    match level {
        Level::Info => "info",
        Level::Warn => "warn",
        Level::Error => "error",
    }
}

fn status_name(status: TurnStatus) -> &'static str {
    match status {
        TurnStatus::Completed => "completed",
        TurnStatus::Failed => "failed",
        TurnStatus::Interrupted => "interrupted",
    }
}

/// NOTICE_CODES: the code 0.6 gives the notice 0.5 wrote as plain text.
fn code_for(level: &h7_backend::Level, text: &str) -> Value {
    if matches!(level, h7_backend::Level::Info) {
        return Value::Null;
    }
    if text.starts_with("The turn failed: ") {
        json!(codes::TURN_FAILED)
    } else if text.starts_with("The turn stopped: ") {
        json!(codes::TURN_STOPPED)
    } else {
        json!("unclassified 0.5 notice")
    }
}

/// A 0.5 event (as the mapper or the model made it) in canonical form.
pub fn event05(event: &Event05) -> Value {
    match event {
        Event05::Notice { text, level } => {
            let name = match level {
                h7_backend::Level::Info => "info",
                h7_backend::Level::Warn => "warn",
                h7_backend::Level::Error => "error",
            };
            json!({"type": "notice", "level": name, "code": code_for(level, text), "text": text})
        }
        other => strip_nulls(serde_json::to_value(other).expect("0.5 events serialize")),
    }
}

pub fn out05(out: &Out) -> Value {
    match out {
        Out::Event(event) => event05(event),
        Out::TurnEnded { failed, reason } => {
            let status = if *failed {
                "failed"
            } else if reason == "cancelled" {
                "interrupted"
            } else {
                "completed"
            };
            json!({"type": "turn_ended", "status": status,
                   "context_tokens": 0, "context_window": 0, "duration_ms": 0})
        }
        Out::BadLine => json!({"type": "notice", "level": "warn", "code": codes::BAD_LINE}),
    }
}

/// A 0.6 body in canonical form; `None` for the gate's `TurnStarted`.
pub fn body06(body: &EventBody) -> Option<Value> {
    Some(match body {
        EventBody::TurnStarted => return None,
        EventBody::ModelsOffered { .. }
        | EventBody::CommandsOffered { .. }
        | EventBody::SelectionReported { .. } => return None,
        EventBody::Notice {
            level, code, text, ..
        } => {
            if code.as_deref() == Some(codes::BAD_LINE) {
                json!({"type": "notice", "level": level_name(*level), "code": code})
            } else {
                json!({"type": "notice", "level": level_name(*level), "code": code, "text": text})
            }
        }
        EventBody::TurnEnded {
            status,
            context_tokens,
            context_window,
            duration_ms,
            ..
        } => json!({"type": "turn_ended", "status": status_name(*status),
                    "context_tokens": context_tokens, "context_window": context_window,
                    "duration_ms": duration_ms}),
        other => strip_nulls(serde_json::to_value(other).expect("0.6 events serialize")),
    })
}

/// 0.6 events in canonical form, after checking what the gate promises:
/// every event is the main agent's, every turn opens with one
/// `TurnStarted` before its first event, and no turn is left open once
/// the stream ended.
pub fn events06(events: &[BackendEvent], finished: bool) -> Result<Vec<Value>, String> {
    let mut open = false;
    let mut out = Vec::new();
    for (at, event) in events.iter().enumerate() {
        if event.agent.is_some() {
            return Err(format!("event {at} is a subagent's: {event:?}"));
        }
        match &event.body {
            EventBody::TurnStarted if open => {
                return Err(format!("event {at}: a second TurnStarted in one turn"));
            }
            EventBody::TurnStarted => open = true,
            body if opens_turn(body) && !open => {
                return Err(format!("event {at} is outside a turn: {body:?}"));
            }
            _ => {}
        }
        if matches!(event.body, EventBody::TurnEnded { .. }) {
            open = false;
        }
        out.extend(body06(&event.body));
    }
    if finished && open {
        return Err("a turn is still open after the output ended".into());
    }
    Ok(out)
}
