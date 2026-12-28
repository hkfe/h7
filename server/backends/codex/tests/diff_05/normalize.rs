//! One canonical JSON form for the events of both sides: 0.5's
//! `h7_backend::Event` and 0.6's `BackendEvent`, per Plan 6A's "Event
//! mapping from 0.5" table
//! (`docs/superpowers/plans/2026-12-25-h7-core-0.6-plan-6a-backend-parsers.md`,
//! lines 87-106). Every place where the two may differ is an entry of
//! [`KNOWN_DIVERGENCES`]; the normalizer and the harness name the entry
//! they apply through [`allow`], which counts its uses.

use std::collections::BTreeMap;
use std::sync::Mutex;

use h7_backend_contract::{BackendEvent, EventBody, Level, codes, opens_turn};
use serde_json::{Value, json};

/// A difference between 0.5 and 0.6 that the plan intends.
#[derive(Debug)]
pub struct Divergence {
    pub id: &'static str,
    /// Where Plan 6A says so (`plan-6a:<line>`, lines of
    /// `docs/superpowers/plans/2026-12-25-h7-core-0.6-plan-6a-backend-parsers.md`).
    pub plan: &'static str,
    pub what: &'static str,
}

/// Everything the 0.5 oracle and the 0.6 port may disagree on. Anything
/// else is a finding.
pub const KNOWN_DIVERGENCES: &[Divergence] = &[
    // 0.5 had no turn start event. 0.6's `TurnGate` (in `Lines`) adds one
    // before the first event of a turn, and Codex's own `turn/started`
    // becomes one. The normalizer drops `TurnStarted` from the 0.6 side;
    // `check_turns` proves instead that each one sits where the turn rule
    // puts it.
    Divergence {
        id: "turn-started",
        plan: "plan-6a:103 (new in 0.6: TurnStarted), plan-6a:111 (turn rule), plan-6a:3412 (`turn/started` becomes `TurnStarted`)",
        what: "TurnStarted from TurnGate and from turn/started",
    },
    // 0.5 warnings and errors had no code; 0.6's carry one of
    // `codes::*`. The normalizer drops `code`, `cause` and `next`, after
    // checking that every warning and error has a known code.
    Divergence {
        id: "notice-codes",
        plan: "plan-6a:96-97 (`Event::warn(text)` / `Event::error(text)` become `EventBody::warn(codes::X, text)` / `error(codes::X, text)`), plan-6a:32, plan-6a:3456, plan-6a:3476-3477",
        what: "notice codes",
    },
    // `Started.permission_mode` is `mode` in 0.6. The Codex parser emits
    // no `Started` (0.5's driver made it from the `thread/start` reply;
    // Plan 6B does now), so this entry is only the shared normalizer's.
    Divergence {
        id: "started-mode",
        plan: "plan-6a:93",
        what: "Started.permission_mode renamed mode",
    },
    // 0.5 `TurnEnded { usage: Value, cost_usd: f64, is_error }` is 0.6
    // `TurnEnded { usage: Usage, cost_usd: Option<f64>, status }`. The
    // canonical form keeps `usage` as the raw object (`Usage::raw`, after
    // checking its counts), `failed` for `is_error` / `status == Failed`
    // (0.5 had no interrupted status: an interrupted turn was not an
    // error there either), and no cost: Codex reports none, 0.5 said 0.0
    // and 0.6 says `None`.
    Divergence {
        id: "turn-ended-shape",
        plan: "plan-6a:94 (TurnEnded fields), plan-6a:3451 (`turn_status`), plan-6a:3467-3468 (`cost_usd: None`, Codex reports no cost)",
        what: "TurnEnded status/usage/cost_usd Option",
    },
    // H7 itself makes these in 0.6; no parser does. The Codex mapper made
    // none of them in 0.5 either.
    Divergence {
        id: "dropped-05-variants",
        plan: "plan-6a:99",
        what: "EffortChanged, UserMessage, ApprovalResolved, Ended dropped",
    },
    // 0.5's JSON-RPC reader (`h7_backend::rpc`) dropped without a word a
    // line over the limit, a line that is not JSON and a line that is not
    // a JSON-RPC message (a non-string `method`, a float or out-of-range
    // id, a reply with neither `result` nor `error`, a non-object).
    // 0.6 reports each as a `BAD_LINE` warning. Allowed by class: on one
    // line, 0.5 gave nothing and 0.6 gave only `BAD_LINE` warnings.
    Divergence {
        id: "bad-line-where-05-was-silent",
        plan: "plan-6a:111 (`BAD_LINE` notices), plan-6a:1227-1229 (oversized line), plan-6a:3749-3750 and plan-6a:3597 (line that is not JSON-RPC)",
        what: "BAD_LINE for oversized and non-JSON-RPC lines",
    },
    // A message with a string `method` and `"id": null`: 0.5's reader
    // dropped it (a null id is no `Id`); 0.6 reads a null id as no id, so
    // the message is a notification. (JSON-RPC 2.0 would call it a
    // request with a null id; Codex never sends one.) The harness hands
    // 0.5 the same line without its `id`, so both sides stay in step,
    // and the outputs must then be equal.
    Divergence {
        id: "null-id-is-notification",
        plan: "plan-6a:1331 (`value.get(\"id\").filter(|id| !id.is_null())`)",
        what: "a null id with a method is a notification",
    },
    // 0.6 reads the models a backend offers as an event. The 0.6 parser
    // lists them itself (client parity design, section 2): on
    // `account/updated` it queues a `model/list` request, which 0.5 never
    // did, and a complete list becomes `ModelsOffered`. The normalizer
    // drops that event from the 0.6 side, and the harness drops the
    // queued `model/list` request lines from 0.6's replies.
    Divergence {
        id: "models-offered",
        plan: "plan-6a:103 (new in 0.6: ModelsOffered), plan-6a:44 (a Codex `model/list` answer becomes `ModelsOffered`)",
        what: "ModelsOffered is new, and the parser asks for the model list itself",
    },
    // A `serverRequest/resolved` that names another thread. 0.5's driver
    // dropped every notification of another thread, this one too, so the
    // prompt stayed open. The plan's text says the same of notifications
    // (plan-6a:3414: "notifications of other threads are dropped. ...
    // Requests are not filtered"). The 0.6 behaviour comes from the
    // collaboration agents code (Plan 6A Task 11, plan-6a:4727 and
    // plan-6a:4740): `src/parse.rs::resolved` runs before the thread
    // filter, because every request is pending in the main mapper whatever
    // thread asked. Task 11 speaks of child threads only; 0.6 extends this
    // to any thread name, an unknown one included, which is safe because
    // request ids are unique per connection. Layer 1 guards it:
    // `tests/parse.rs::a_request_is_cancelled_when_its_resolution_names_any_thread`
    // and `tests/collab.rs::a_closed_agents_request_is_still_cancelled_when_codex_resolves_it`.
    // The harness hands 0.5 the resolution even for another thread, so
    // both sides stay in step, and the outputs must then be equal.
    Divergence {
        id: "resolved-request-of-another-thread",
        plan: "plan-6a:4727 and plan-6a:4740 (Task 11, collaboration agents: every request is pending in the main mapper; `src/parse.rs::resolved` runs before the thread filter), extended to any thread; plan-6a:3414 drops other threads' notifications, which 0.5 did",
        what: "serverRequest/resolved of another thread still cancels the request",
    },
];

static USES: Mutex<BTreeMap<&'static str, u64>> = Mutex::new(BTreeMap::new());

/// Applies the entry `id` of [`KNOWN_DIVERGENCES`]; panics on an id that
/// is not there, so the list stays the only allowlist.
pub fn allow(id: &'static str) {
    assert!(
        KNOWN_DIVERGENCES.iter().any(|d| d.id == id),
        "{id} is not in KNOWN_DIVERGENCES"
    );
    *USES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .entry(id)
        .or_default() += 1;
}

/// How often each entry was applied so far (in this test binary).
pub fn uses() -> BTreeMap<&'static str, u64> {
    USES.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

const CODES: &[&str] = &[
    codes::BAD_LINE,
    codes::TURN_FAILED,
    codes::TURN_STOPPED,
    codes::REFUSED,
    codes::UNSUPPORTED,
    codes::DECLINED,
    codes::BACKEND_ERROR,
    codes::MANIFEST,
];

/// A 0.5 event in canonical form; `None` for one 0.6 parsers never make.
pub fn old(event: &h7_backend::Event) -> Option<Value> {
    use h7_backend::Event;
    match event {
        Event::EffortChanged { .. }
        | Event::UserMessage { .. }
        | Event::ApprovalResolved { .. }
        | Event::Ended { .. } => {
            allow("dropped-05-variants");
            return None;
        }
        Event::Nested { parent, event } => {
            // `Nested { parent, event }` is `BackendEvent { agent:
            // Some(parent), body }` (plan-6a:98): a mapping, not a
            // divergence.
            let mut inner = old(event)?;
            inner["agent"] = json!(parent);
            return Some(inner);
        }
        _ => {}
    }
    let mut value = serde_json::to_value(event).expect("0.5 events serialize");
    let kind = value["type"].as_str().map(str::to_owned);
    match kind.as_deref() {
        Some("started") => {
            allow("started-mode");
            let fields = value.as_object_mut().expect("an object");
            let mode = fields.remove("permission_mode").unwrap_or(Value::Null);
            fields.insert("mode".into(), mode);
        }
        Some("turn_ended") => {
            allow("turn-ended-shape");
            let fields = value.as_object_mut().expect("an object");
            assert_eq!(fields.remove("cost_usd"), Some(json!(0.0)), "0.5 cost");
            let failed = fields.remove("is_error").unwrap_or(Value::Null);
            fields.insert("failed".into(), failed);
        }
        _ => {}
    }
    Some(value)
}

/// A 0.6 event in canonical form; `None` for one 0.5 had no counterpart
/// of (its entry is applied).
pub fn new(event: &BackendEvent) -> Option<Value> {
    match &event.body {
        EventBody::TurnStarted => {
            allow("turn-started");
            return None;
        }
        EventBody::ModelsOffered { .. } => {
            allow("models-offered");
            return None;
        }
        _ => {}
    }
    let mut value = serde_json::to_value(&event.body).expect("0.6 events serialize");
    match &event.body {
        EventBody::TurnEnded {
            status,
            usage,
            cost_usd,
            ..
        } => {
            allow("turn-ended-shape");
            assert_eq!(*cost_usd, None, "Codex reports no cost");
            // 0.5 clients read the counts out of the raw object; 0.6's
            // `Usage` must hold the same.
            let last = &usage.raw["last"];
            let count = |key: &str| last[key].as_u64().unwrap_or(0);
            assert_eq!(
                (
                    usage.input_tokens,
                    usage.output_tokens,
                    usage.cache_read_tokens,
                    usage.cache_write_tokens
                ),
                (
                    count("inputTokens"),
                    count("outputTokens"),
                    count("cachedInputTokens"),
                    0
                ),
                "usage counts of {:?}",
                usage.raw
            );
            let fields = value.as_object_mut().expect("an object");
            fields.remove("cost_usd");
            fields.remove("status");
            fields.insert("usage".into(), usage.raw.clone());
            fields.insert(
                "failed".into(),
                json!(*status == h7_backend_contract::TurnStatus::Failed),
            );
        }
        EventBody::Notice { level, code, .. } => {
            if *level != Level::Info {
                let code = code.as_deref().expect("a warning or error has a code");
                assert!(CODES.contains(&code), "unknown code {code}");
                allow("notice-codes");
            }
            let fields = value.as_object_mut().expect("an object");
            fields.remove("code");
            fields.remove("cause");
            fields.remove("next");
        }
        EventBody::Started { .. } => allow("started-mode"),
        _ => {}
    }
    if let Some(agent) = &event.agent {
        value["agent"] = json!(agent.as_str());
    }
    Some(value)
}

pub fn old_all(events: &[h7_backend::Event]) -> Vec<Value> {
    events.iter().filter_map(old).collect()
}

pub fn new_all(events: &[BackendEvent]) -> Vec<Value> {
    events.iter().filter_map(new).collect()
}

/// Whether `event` is a `BAD_LINE` warning.
pub fn is_bad_line(event: &BackendEvent) -> bool {
    matches!(
        &event.body,
        EventBody::Notice { level: Level::Warn, code: Some(code), .. } if code == codes::BAD_LINE
    )
}

/// The turn rule (plan-6a:111) on a whole 0.6 stream: a main-agent event
/// that opens a turn comes only inside one, a turn starts once, and
/// `TurnEnded` closes it.
pub fn check_turns(events: &[BackendEvent]) -> Result<(), String> {
    let mut open = false;
    for (at, event) in events.iter().enumerate() {
        if event.agent.is_some() {
            continue;
        }
        match &event.body {
            EventBody::TurnStarted if open => {
                return Err(format!("event {at}: a second TurnStarted"));
            }
            EventBody::TurnStarted => open = true,
            body if opens_turn(body) && !open => {
                return Err(format!("event {at}: {body:?} outside a turn"));
            }
            EventBody::TurnEnded { .. } => open = false,
            _ => {}
        }
    }
    Ok(())
}
