#![allow(clippy::unwrap_used, clippy::expect_used)]

//! Plan 9 Task 10: the thread and limits derivers.

use std::collections::BTreeMap;
use std::sync::Arc;

use bytes::Bytes;
use h7_kernel::{Address, Hash, LogEntry};
use h7_services_api::pb;
use h7_statetree::Value;
use h7_statetree::derive::{DeriveError, Deriver, Op, Tx};
use h7_statetree::traits::TreeRead;
use h7_threads::derive::{LimitsDeriver, THREAD_KINDS, ThreadDeriver, derivers};
use h7_threads::facts::{JsonFacts, SchemaFacts};
use h7_threads::kinds::backend::stored;
use h7_threads::kinds::{backend, limits, thread, tree};
use prost::Message;
use serde_json::json;

/// Log entries by kind, each with its encoded payload.
type Entries<'a> = Vec<(&'a str, Vec<u8>)>;

fn a(s: &str) -> Address {
    s.parse().unwrap()
}

struct Empty;

impl TreeRead for Empty {
    fn get(&self, _addr: &Address, _prop: &str) -> Option<&Value> {
        None
    }
    fn exists(&self, _addr: &Address) -> bool {
        false
    }
}

fn entry(actor: &Address, kind: &str, payload: Vec<u8>) -> LogEntry {
    LogEntry {
        seq: 1,
        prev_hash: Hash([0; 32]),
        time_ms: 77,
        cause: None,
        actor: actor.clone(),
        kind: kind.into(),
        taint: 0,
        payload: Bytes::from(payload),
    }
}

fn try_run(
    d: &dyn Deriver,
    at: &Address,
    kind: &str,
    payload: Vec<u8>,
) -> Result<BTreeMap<(String, String), Value>, DeriveError> {
    let mut tx = Tx::new(&Empty);
    d.derive(at, &entry(at, kind, payload), &mut tx)?;
    let mut out = BTreeMap::new();
    for op in tx.ops() {
        match op {
            Op::Set { addr, prop, value } => {
                out.insert((addr.to_string(), prop.clone()), value.clone());
            }
            Op::Add { addr, prop, n } => {
                out.insert((addr.to_string(), prop.clone()), Value::I64(*n));
            }
            Op::Remove { .. } => {}
        }
    }
    Ok(out)
}

fn run(
    d: &dyn Deriver,
    at: &Address,
    kind: &str,
    payload: Vec<u8>,
) -> BTreeMap<(String, String), Value> {
    try_run(d, at, kind, payload).unwrap()
}

fn get<'a>(m: &'a BTreeMap<(String, String), Value>, addr: &str, prop: &str) -> Option<&'a Value> {
    m.get(&(addr.to_string(), prop.to_string()))
}

#[test]
fn a_created_thread_gets_its_node() {
    let d = ThreadDeriver::new(Arc::new(JsonFacts));
    let t = a("h7://you/laptop/thread/1");
    let created = pb::thread::CreatedEvent {
        kind: Some("thread".into()),
        title: Some("fix".into()),
        backend: "claude".into(),
        model: Some("opus".into()),
        mode: None,
        cwd: "/w".into(),
        background: Some(false),
        chain: vec![],
        parent: None,
        mirrored: Some(false),
        ..Default::default()
    };
    let m = run(&d, &t, thread::CREATED, created.encode_to_vec());
    let at = "h7://you/laptop/thread/1";
    assert_eq!(get(&m, at, "title"), Some(&Value::from("fix")));
    assert_eq!(get(&m, at, "status"), Some(&Value::from("idle")));
    assert_eq!(get(&m, at, "backend"), Some(&Value::from("claude")));
    assert_eq!(get(&m, at, "cwd"), Some(&Value::from("/w")));
    assert_eq!(get(&m, at, "model"), Some(&Value::from("opus")));
    assert_eq!(get(&m, at, "tier"), Some(&Value::from("warm")));
    assert_eq!(get(&m, at, "updated_ms"), Some(&Value::Time(77)));
}

/// Derives `entries` (kind, payload) in one transaction, as seq 1, 2, ...
/// of `at`'s log, and returns the final value of each property it sets.
fn run_log(
    d: &dyn Deriver,
    at: &Address,
    entries: Vec<(&str, Vec<u8>)>,
) -> BTreeMap<(String, String), Value> {
    let mut tx = Tx::new(&Empty);
    for (i, (kind, payload)) in entries.into_iter().enumerate() {
        let mut e = entry(at, kind, payload);
        e.seq = u64::try_from(i).unwrap() + 1;
        d.derive(at, &e, &mut tx).unwrap();
    }
    let mut out = BTreeMap::new();
    for op in tx.ops() {
        if let Op::Set { addr, prop, .. } = op {
            out.insert(
                (addr.to_string(), prop.clone()),
                tx.get(addr, prop).unwrap_or(Value::Null),
            );
        }
    }
    out
}

#[test]
fn a_mirrored_agents_late_created_keeps_it_running_and_named() {
    let d = ThreadDeriver::new(Arc::new(JsonFacts));
    let ag = a("h7://you/laptop/thread/1/agent/toolu_1");
    let at = "h7://you/laptop/thread/1/agent/toolu_1";
    // The parent's CLI writes `agent_started` into the subagent's own log
    // before the parent's actor creates its thread (an untitled create).
    let started = json!({"record": "agent_started", "child": at, "parent": "h7://you/laptop/thread/1",
        "kind": "task", "description": "audit the lexer", "subagent_type": null,
        "background": false, "implicit": false, "opaque": false});
    let created = pb::thread::CreatedEvent {
        kind: Some("agent".into()),
        title: Some(String::new()),
        backend: "claude".into(),
        mirrored: Some(true),
        ..Default::default()
    };
    let m = run_log(
        &d,
        &ag,
        vec![
            (
                backend::AGENT_STARTED,
                serde_json::to_vec(&started).unwrap(),
            ),
            (thread::CREATED, created.encode_to_vec()),
            // Replayed or repeated, it still sets nothing back.
            (thread::CREATED, created.encode_to_vec()),
        ],
    );
    assert_eq!(get(&m, at, "status"), Some(&Value::from("running")));
    assert_eq!(get(&m, at, "name"), Some(&Value::from("audit the lexer")));
    assert_eq!(
        get(&m, at, "tier"),
        Some(&Value::from("warm")),
        "a tier it lacked"
    );
}

#[test]
fn a_repeated_created_resets_nothing_and_an_empty_title_blanks_no_name() {
    let d = ThreadDeriver::new(Arc::new(JsonFacts));
    let t = a("h7://you/laptop/thread/1");
    let at = "h7://you/laptop/thread/1";
    let named = pb::thread::CreatedEvent {
        kind: Some("thread".into()),
        title: Some("fix".into()),
        backend: "claude".into(),
        ..Default::default()
    };
    let untitled = pb::thread::CreatedEvent {
        title: Some(String::new()),
        ..named.clone()
    };
    let started = json!({"record": "event", "type": "turn_started"});
    let m = run_log(
        &d,
        &t,
        vec![
            (thread::CREATED, named.encode_to_vec()),
            (backend::TURN_STARTED, serde_json::to_vec(&started).unwrap()),
            (thread::CREATED, untitled.encode_to_vec()),
        ],
    );
    assert_eq!(get(&m, at, "status"), Some(&Value::from("running")));
    assert_eq!(get(&m, at, "title"), Some(&Value::from("fix")));
    // A first creation, untitled, still sets the initial state.
    let m = run_log(&d, &t, vec![(thread::CREATED, untitled.encode_to_vec())]);
    assert_eq!(get(&m, at, "status"), Some(&Value::from("idle")));
    assert_eq!(get(&m, at, "title"), Some(&Value::from("")));
}

#[test]
fn a_created_workflow_has_a_name_and_no_model() {
    let d = ThreadDeriver::new(Arc::new(JsonFacts));
    let w = a("h7://you/laptop/thread/1/workflow/w");
    let created = pb::thread::CreatedEvent {
        kind: Some("workflow".into()),
        title: Some("build".into()),
        backend: "claude".into(),
        model: Some("opus".into()),
        ..Default::default()
    };
    let m = run(&d, &w, thread::CREATED, created.encode_to_vec());
    let at = "h7://you/laptop/thread/1/workflow/w";
    assert_eq!(get(&m, at, "name"), Some(&Value::from("build")));
    assert_eq!(get(&m, at, "title"), None);
    assert_eq!(get(&m, at, "model"), None, "a Workflow node has no model");
    assert_eq!(
        get(&m, at, "backend"),
        None,
        "backend is a Thread prop only"
    );
    assert_eq!(get(&m, at, "cwd"), None, "cwd is a Thread prop only");
}

#[test]
fn an_agent_uses_name_and_turns_add_tokens() {
    let d = ThreadDeriver::new(Arc::new(JsonFacts));
    let ag = a("h7://you/laptop/thread/1/agent/2");
    let titled = run(
        &d,
        &ag,
        thread::TITLED,
        pb::thread::TitledEvent {
            title: "helper".into(),
        }
        .encode_to_vec(),
    );
    assert_eq!(
        get(&titled, "h7://you/laptop/thread/1/agent/2", "name"),
        Some(&Value::from("helper"))
    );
    let ended = json!({"record": "event", "type": "turn_ended", "status": "failed",
        "usage": {"input_tokens": 10, "output_tokens": 5, "cache_read_tokens": 0, "cache_write_tokens": 0, "raw": null},
        "context_tokens": 0, "context_window": 0, "cost_usd": null, "duration_ms": 1});
    let m = run(
        &d,
        &ag,
        backend::TURN_ENDED,
        serde_json::to_vec(&ended).unwrap(),
    );
    assert_eq!(
        get(&m, "h7://you/laptop/thread/1/agent/2", "tokens"),
        Some(&Value::I64(15))
    );
    assert_eq!(
        get(&m, "h7://you/laptop/thread/1/agent/2", "status"),
        Some(&Value::from("failed"))
    );
    assert_eq!(
        get(&m, "h7://you/laptop/thread/1/agent/2", "updated_ms"),
        None,
        "updated_ms is a Thread prop only"
    );
}

fn turn_ended(context_tokens: u64, context_window: u64, cost_usd: Option<f64>) -> Vec<u8> {
    let ended = json!({"record": "event", "type": "turn_ended", "status": "completed",
        "usage": {"input_tokens": 1, "output_tokens": 1, "cache_read_tokens": 0, "cache_write_tokens": 0, "raw": null},
        "context_tokens": context_tokens, "context_window": context_window, "cost_usd": cost_usd, "duration_ms": 1});
    serde_json::to_vec(&ended).unwrap()
}

#[test]
fn a_threads_turn_end_sets_its_context_and_adds_its_cost() {
    let d = ThreadDeriver::new(Arc::new(JsonFacts));
    let at = "h7://you/laptop/thread/1";
    let t = a(at);
    // (context, window, cost) -> (context_tokens, context_window, cost added in micro-dollars)
    let cases = [
        (
            (46_000, 200_000, Some(0.38)),
            (Some(46_000), Some(200_000), Some(380_000)),
        ),
        // No window reported: the last one known stays; no cost adds none.
        ((12_000, 0, None), (Some(12_000), None, None)),
        // A cost that is not a real amount adds none.
        ((1, 100, Some(f64::NAN)), (Some(1), Some(100), None)),
        ((1, 100, Some(-1.0)), (Some(1), Some(100), None)),
    ];
    for ((used, window, cost), (want_used, want_window, want_cost)) in cases {
        let m = run(&d, &t, backend::TURN_ENDED, turn_ended(used, window, cost));
        let u64_of = |p: &str| match get(&m, at, p) {
            Some(Value::U64(n)) => Some(*n),
            _ => None,
        };
        let added = match get(&m, at, "cost_micro_usd") {
            Some(Value::I64(n)) => Some(*n),
            _ => None,
        };
        assert_eq!(
            (u64_of("context_tokens"), u64_of("context_window"), added),
            (want_used, want_window, want_cost),
            "{used} {window} {cost:?}"
        );
    }
}

#[test]
fn an_agents_turn_end_sets_no_context_or_cost() {
    let d = ThreadDeriver::new(Arc::new(JsonFacts));
    let at = "h7://you/laptop/thread/1/agent/2";
    let m = run(
        &d,
        &a(at),
        backend::TURN_ENDED,
        turn_ended(5, 10, Some(1.0)),
    );
    for prop in ["context_tokens", "context_window", "cost_micro_usd"] {
        assert_eq!(get(&m, at, prop), None, "{prop} is a Thread prop only");
    }
}

#[test]
fn children_named_in_the_parents_log_show() {
    let d = ThreadDeriver::new(Arc::new(JsonFacts));
    let t = a("h7://you/laptop/thread/1");
    let spawned = pb::thread::ChildSpawnedEvent {
        child: "h7://you/laptop/thread/1/agent/9".into(),
        kind: "agent".into(),
        title: "w".into(),
        queued: true,
        prompted: None,
    };
    let m = run(&d, &t, thread::CHILD_SPAWNED, spawned.encode_to_vec());
    assert_eq!(
        get(&m, "h7://you/laptop/thread/1/agent/9", "status"),
        Some(&Value::from("queued"))
    );
    assert_eq!(
        get(&m, "h7://you/laptop/thread/1/agent/9", "name"),
        Some(&Value::from("w"))
    );
    let mirrored = json!({"record": "agent_started", "child": "h7://you/laptop/thread/1/workflow/w", "parent": "h7://you/laptop/thread/1",
        "kind": "workflow", "description": "build", "subagent_type": null, "background": true, "implicit": false, "opaque": true});
    let m = run(
        &d,
        &t,
        backend::AGENT_STARTED,
        serde_json::to_vec(&mirrored).unwrap(),
    );
    assert_eq!(
        get(&m, "h7://you/laptop/thread/1/workflow/w", "name"),
        Some(&Value::from("build"))
    );
    assert_eq!(
        get(&m, "h7://you/laptop/thread/1/workflow/w", "status"),
        Some(&Value::from("running"))
    );
    let done = pb::thread::ChildDoneEvent {
        child: "h7://you/laptop/thread/1/agent/9".into(),
        status: "done".into(),
        tokens: 12,
    };
    let m = run(&d, &t, thread::CHILD_DONE, done.encode_to_vec());
    assert_eq!(
        get(&m, "h7://you/laptop/thread/1/agent/9", "status"),
        Some(&Value::from("done"))
    );
    let ended = json!({"record": "agent_ended", "child": "h7://you/laptop/thread/1/workflow/w", "status": "stopped", "result": ""});
    let m = run(
        &d,
        &t,
        backend::AGENT_ENDED,
        serde_json::to_vec(&ended).unwrap(),
    );
    assert_eq!(
        get(&m, "h7://you/laptop/thread/1/workflow/w", "status"),
        Some(&Value::from("stopped"))
    );
}

#[test]
fn a_workflows_progress_is_its_phase() {
    let d = ThreadDeriver::new(Arc::new(JsonFacts));
    let w = a("h7://you/laptop/thread/1/workflow/w");
    let progress =
        json!({"record": "event", "type": "subagent_progress", "id": "w", "summary": "tests"});
    let m = run(
        &d,
        &w,
        backend::AGENT_PROGRESS,
        serde_json::to_vec(&progress).unwrap(),
    );
    assert_eq!(
        get(&m, "h7://you/laptop/thread/1/workflow/w", "phase"),
        Some(&Value::from("tests"))
    );
    let usage =
        json!({"record": "event", "type": "subagent_usage", "id": "w", "total_tokens": 4200});
    let m = run(
        &d,
        &w,
        backend::AGENT_USAGE,
        serde_json::to_vec(&usage).unwrap(),
    );
    assert_eq!(
        get(&m, "h7://you/laptop/thread/1/workflow/w", "tokens"),
        Some(&Value::U64(4200)),
        "a workflow shows its agents' tokens"
    );
}

#[test]
fn unreadable_backend_records_set_nothing_and_bad_thread_entries_fail() {
    let d = ThreadDeriver::new(Arc::new(JsonFacts));
    let t = a("h7://you/laptop/thread/1");
    let m = run(&d, &t, backend::TURN_ENDED, b"not json".to_vec());
    assert!(m.is_empty(), "{m:?}");
    let err = try_run(&d, &t, thread::TITLED, vec![0xff, 0xff, 0xff]).unwrap_err();
    assert!(
        matches!(&err, DeriveError::Payload { kind, .. } if kind == thread::TITLED),
        "{err:?}"
    );
    let spawned = pb::thread::ChildSpawnedEvent {
        child: "not an address".into(),
        ..Default::default()
    };
    let err = try_run(&d, &t, thread::CHILD_SPAWNED, spawned.encode_to_vec()).unwrap_err();
    assert!(
        matches!(&err, DeriveError::Payload { kind, .. } if kind == thread::CHILD_SPAWNED),
        "{err:?}"
    );
}

#[test]
fn limits_become_the_limits_node() {
    let l = a("h7://you/laptop/limits/main");
    let ev = pb::limits::ChangedEvent {
        hot: 2,
        warm: 5,
        parked: 9,
        hot_mb: 600,
        budget_mb: 4000,
        rate: vec![pb::limits::RateWait {
            key: "work/opus".into(),
            waiting: 3,
        }],
        spawns_waiting: 1,
        helpers_waiting: 0,
        at_ms: 77,
    };
    let m = run(&LimitsDeriver, &l, limits::CHANGED, ev.encode_to_vec());
    let at = "h7://you/laptop/limits/main";
    assert_eq!(get(&m, at, "hot"), Some(&Value::U64(2)));
    assert_eq!(get(&m, at, "warm"), Some(&Value::U64(5)));
    assert_eq!(get(&m, at, "parked"), Some(&Value::U64(9)));
    assert_eq!(get(&m, at, "hot_mb"), Some(&Value::U64(600)));
    assert_eq!(get(&m, at, "budget_mb"), Some(&Value::U64(4000)));
    assert_eq!(get(&m, at, "rate_waiting"), Some(&Value::U64(3)));
    let Some(Value::Map(rate)) = get(&m, at, "rate") else {
        panic!("rate is a map")
    };
    assert_eq!(rate.get("work/opus"), Some(&Value::U64(3)));
    assert_eq!(get(&m, at, "spawns_waiting"), Some(&Value::U64(1)));
    assert_eq!(get(&m, at, "helpers_waiting"), Some(&Value::U64(0)));
    assert_eq!(get(&m, at, "updated_ms"), Some(&Value::Time(77)));
}

#[test]
fn a_rename_sets_the_title_and_a_pin_sets_pinned_on_a_thread_only() {
    let d = ThreadDeriver::new(Arc::new(JsonFacts));
    let t = a("h7://you/laptop/thread/1");
    let ag = a("h7://you/laptop/thread/1/agent/2");
    let renamed = pb::thread::RenamedEvent {
        title: "new name".into(),
    }
    .encode_to_vec();
    let m = run(&d, &t, thread::RENAMED, renamed.clone());
    assert_eq!(
        get(&m, "h7://you/laptop/thread/1", "title"),
        Some(&Value::from("new name"))
    );
    let m = run(&d, &ag, thread::RENAMED, renamed);
    assert_eq!(
        get(&m, "h7://you/laptop/thread/1/agent/2", "name"),
        Some(&Value::from("new name"))
    );
    let pinned = pb::thread::PinnedEvent { pinned: true }.encode_to_vec();
    let m = run(&d, &t, thread::PINNED, pinned.clone());
    assert_eq!(
        get(&m, "h7://you/laptop/thread/1", "pinned"),
        Some(&Value::Bool(true))
    );
    // tree.toml gives only a Thread node `pinned`.
    assert!(run(&d, &ag, thread::PINNED, pinned).is_empty());
}

#[test]
fn a_queue_record_sets_the_whole_queue_on_a_thread_only() {
    let d = ThreadDeriver::new(Arc::new(JsonFacts));
    let t = a("h7://you/laptop/thread/1");
    let ag = a("h7://you/laptop/thread/1/agent/2");
    let item = |id: &str, text: &str, images: usize| pb::thread::QueueItem {
        id: id.into(),
        rev: 2,
        text: text.into(),
        hashes: vec![vec![1; 32]; images],
        media_types: vec!["image/png".into(); images],
        held: None,
    };
    // (items, paused) -> the shown list, paused
    let cases = [
        (
            vec![item("q1", "one", 0), item("q3", "two", 2)],
            Some(true),
            true,
        ),
        (vec![], None, false),
    ];
    for (items, paused, shown_paused) in cases {
        let ev = pb::thread::QueueEvent {
            items: items.clone(),
            paused,
            next: Some(4),
        }
        .encode_to_vec();
        let m = run(&d, &t, thread::QUEUE, ev.clone());
        let want: Vec<Value> = items
            .iter()
            .map(|i| {
                let shown = pb::tree::QueuedMessage {
                    id: i.id.clone(),
                    rev: i.rev,
                    text: i.text.clone(),
                    images: u32::try_from(i.hashes.len()).unwrap(),
                };
                Value::Bytes(shown.encode_to_vec().into())
            })
            .collect();
        assert_eq!(
            get(&m, "h7://you/laptop/thread/1", "queued"),
            Some(&Value::List(want))
        );
        assert_eq!(
            get(&m, "h7://you/laptop/thread/1", "queue_paused"),
            Some(&Value::Bool(shown_paused))
        );
        assert!(run(&d, &ag, thread::QUEUE, ev).is_empty());
    }
}

#[test]
fn a_mode_and_an_effort_set_a_thread_only_and_a_default_effort_unsets_it() {
    let d = ThreadDeriver::new(Arc::new(h7_threads::facts::SchemaFacts));
    let t = a("h7://you/laptop/thread/1");
    let ag = a("h7://you/laptop/thread/1/agent/2");
    let at = "h7://you/laptop/thread/1";
    let mode = pb::thread::ModeChangedEvent {
        mode: "plan".into(),
    }
    .encode_to_vec();
    let m = run(&d, &t, backend::stored::MODE_CHANGED, mode.clone());
    assert_eq!(get(&m, at, "mode"), Some(&Value::from("plan")));
    let effort = |e: &str| pb::thread::EffortChangedEvent { effort: e.into() }.encode_to_vec();
    let m = run(&d, &t, thread::EFFORT_CHANGED, effort("high"));
    assert_eq!(get(&m, at, "effort"), Some(&Value::from("high")));
    let m = run(&d, &t, thread::EFFORT_CHANGED, effort(""));
    assert_eq!(get(&m, at, "effort"), Some(&Value::Null));
    // tree.toml gives only a Thread node `mode` and `effort`.
    let sub = "h7://you/laptop/thread/1/agent/2";
    let m = run(&d, &ag, backend::stored::MODE_CHANGED, mode);
    assert_eq!(get(&m, sub, "mode"), None);
    assert!(run(&d, &ag, thread::EFFORT_CHANGED, effort("high")).is_empty());
}

const AGENT: &str = "h7://you/laptop/thread/1/agent/9";

#[test]
fn an_agents_progress_is_its_action() {
    let d = ThreadDeriver::new(Arc::new(JsonFacts));
    let progress = json!({"record": "event", "type": "subagent_progress", "id": "9", "summary": "reading the lexer"});
    let m = run(
        &d,
        &a(AGENT),
        backend::AGENT_PROGRESS,
        serde_json::to_vec(&progress).unwrap(),
    );
    assert_eq!(
        get(&m, AGENT, "action"),
        Some(&Value::from("reading the lexer"))
    );
}

#[test]
fn an_agents_tool_call_counts_and_becomes_its_action() {
    let d = ThreadDeriver::new(Arc::new(SchemaFacts));
    let call = pb::thread::ToolCallEvent {
        id: "t1".into(),
        name: "Read".into(),
        input_json: "{}".into(),
        view: Some(pb::thread::ToolView {
            verb: "Read".into(),
            target: "src/lib.rs".into(),
            ..Default::default()
        }),
        origin: None,
    };
    let m = run(&d, &a(AGENT), stored::TOOL_CALL, call.encode_to_vec());
    assert_eq!(get(&m, AGENT, "tools"), Some(&Value::I64(1)));
    assert_eq!(
        get(&m, AGENT, "action"),
        Some(&Value::from("Read src/lib.rs"))
    );
}

#[test]
fn a_threads_own_tool_call_only_adds_to_its_history() {
    let d = ThreadDeriver::new(Arc::new(SchemaFacts));
    let call = pb::thread::ToolCallEvent {
        id: "t1".into(),
        name: "Read".into(),
        ..Default::default()
    };
    let m = run(
        &d,
        &a("h7://you/laptop/thread/1"),
        stored::TOOL_CALL,
        call.encode_to_vec(),
    );
    // No tool counts or action on a Thread: only its seed estimate grows.
    let thread = "h7://you/laptop/thread/1";
    assert_eq!(m.len(), 1, "{m:?}");
    assert!(
        matches!(get(&m, thread, "history_tokens"), Some(Value::I64(n)) if *n > 0),
        "{m:?}"
    );
}

#[test]
fn an_agent_started_in_its_parents_log_gets_its_start_time() {
    let d = ThreadDeriver::new(Arc::new(JsonFacts));
    let started = json!({"record": "agent_started", "child": AGENT, "parent": "h7://you/laptop/thread/1",
        "kind": "agent", "description": "audit", "subagent_type": null, "background": false, "implicit": false, "opaque": false});
    let m = run(
        &d,
        &a("h7://you/laptop/thread/1"),
        backend::AGENT_STARTED,
        serde_json::to_vec(&started).unwrap(),
    );
    assert_eq!(get(&m, AGENT, "started_ms"), Some(&Value::Time(77)));
}

#[test]
fn a_swap_sets_the_backend_and_resets_model_mode_and_effort() {
    let d = ThreadDeriver::new(Arc::new(JsonFacts));
    let t = a("h7://you/laptop/thread/1");
    let at = "h7://you/laptop/thread/1";
    let swapped = pb::thread::BackendSwappedEvent {
        backend: "codex".into(),
        from: "claude".into(),
        model: Some("gpt".into()),
        mode: None,
        fresh: None,
    }
    .encode_to_vec();
    let m = run(&d, &t, thread::BACKEND_SWAPPED, swapped);
    assert_eq!(get(&m, at, "backend"), Some(&Value::from("codex")));
    assert_eq!(get(&m, at, "model"), Some(&Value::from("gpt")));
    assert_eq!(get(&m, at, "mode"), Some(&Value::Null));
    assert_eq!(get(&m, at, "effort"), Some(&Value::Null));
}

#[test]
fn a_chip_is_a_context_node_until_it_goes() {
    let d = ThreadDeriver::new(Arc::new(JsonFacts));
    let t = a("h7://you/laptop/thread/1");
    let attached = pb::thread::ContextAttachedEvent {
        chip: Some(pb::thread::ContextChip {
            id: "3".into(),
            title: "git: PR #2".into(),
            kind: "log".into(),
            body: "failing".into(),
        }),
    }
    .encode_to_vec();
    let m = run(&d, &t, thread::CONTEXT_ATTACHED, attached);
    let chip = "h7://you/laptop/thread/1/context/3";
    assert_eq!(get(&m, chip, "title"), Some(&Value::from("git: PR #2")));
    assert_eq!(get(&m, chip, "body"), Some(&Value::from("failing")));
    let removed = pb::thread::ContextRemovedEvent { id: "3".into() }.encode_to_vec();
    let mut tx = Tx::new(&Empty);
    d.derive(&t, &entry(&t, thread::CONTEXT_REMOVED, removed), &mut tx)
        .unwrap();
    let gone: Vec<String> = tx
        .ops()
        .iter()
        .filter_map(|op| match op {
            Op::Remove { addr } => Some(addr.to_string()),
            _ => None,
        })
        .collect();
    assert_eq!(gone, vec![chip.to_string()]);
}

#[test]
fn the_set_is_ordered_and_covers_every_kind_once() {
    let ds = derivers(Arc::new(JsonFacts));
    assert_eq!(ds.len(), 2);
    assert_eq!(ds[0].kinds(), &THREAD_KINDS[..]);
    assert_eq!(ds[1].kinds(), &[limits::CHANGED][..]);
    assert_ne!(ds[0].name(), ds[1].name());
    let mut all: Vec<&str> = ds.iter().flat_map(|d| d.kinds().iter().copied()).collect();
    let n = all.len();
    all.sort_unstable();
    all.dedup();
    assert_eq!(all.len(), n);
    for kind in thread::ALL {
        assert!(all.contains(&kind), "{kind}");
    }
}

#[test]
fn a_moved_thread_shows_its_new_backend_and_not_the_old_model() {
    let d = ThreadDeriver::new(Arc::new(JsonFacts));
    let at = "h7://you/laptop/thread/1";
    let swapped = |from: &str, model: Option<&str>| {
        let e = pb::thread::BackendSwappedEvent {
            from: from.into(),
            backend: "codex".into(),
            model: model.map(str::to_owned),
            mode: None,
            ..Default::default()
        };
        run(&d, &a(at), thread::BACKEND_SWAPPED, e.encode_to_vec())
    };
    let m = swapped("claude", None);
    assert_eq!(get(&m, at, "backend"), Some(&Value::from("codex")));
    assert_eq!(get(&m, at, "model"), Some(&Value::Null));
    let m = swapped("claude", Some("gpt"));
    assert_eq!(get(&m, at, "model"), Some(&Value::from("gpt")));
    // A new chat on the same backend keeps the name of its default.
    let on = pb::thread::Route {
        backend: "codex".into(),
        ..Default::default()
    };
    let e = pb::thread::RouteChangedEvent {
        route: Some(on.clone()),
        from: Some(on),
        kind: pb::thread::RouteChange::Session as i32,
        fresh: Some(true),
        ..Default::default()
    };
    let m = run(&d, &a(at), thread::ROUTE_CHANGED, e.encode_to_vec());
    assert_eq!(get(&m, at, "backend"), Some(&Value::from("codex")));
    assert_eq!(get(&m, at, "model"), None);
}

// Contract 6.1: the typed and derived props, beside the old strings.

const T: &str = "h7://you/laptop/thread/1";

/// `run_log` with a time per entry (`ended_ms` is the end entry's).
fn run_timed(
    d: &dyn Deriver,
    at: &Address,
    entries: Vec<(&str, Vec<u8>, u64)>,
) -> BTreeMap<(String, String), Value> {
    let mut tx = Tx::new(&Empty);
    for (i, (kind, payload, time_ms)) in entries.into_iter().enumerate() {
        let mut e = entry(at, kind, payload);
        e.seq = u64::try_from(i).unwrap() + 1;
        e.time_ms = time_ms;
        d.derive(at, &e, &mut tx).unwrap();
    }
    let mut out = BTreeMap::new();
    for op in tx.ops() {
        if let Op::Set { addr, prop, .. } = op {
            out.insert(
                (addr.to_string(), prop.clone()),
                tx.get(addr, prop).unwrap_or(Value::Null),
            );
        }
    }
    out
}

fn n(v: i32) -> Value {
    Value::I64(i64::from(v))
}

fn created_thread() -> Vec<u8> {
    pb::thread::CreatedEvent {
        kind: Some("thread".into()),
        title: Some("fix".into()),
        backend: "claude".into(),
        ..Default::default()
    }
    .encode_to_vec()
}

fn record(v: serde_json::Value) -> Vec<u8> {
    serde_json::to_vec(&v).unwrap()
}

fn turn_started() -> Vec<u8> {
    record(json!({"record": "event", "type": "turn_started"}))
}

fn turn_ended_as(status: &str) -> Vec<u8> {
    record(
        json!({"record": "event", "type": "turn_ended", "status": status,
        "usage": {"input_tokens": 1, "output_tokens": 1, "cache_read_tokens": 0, "cache_write_tokens": 0, "raw": null},
        "context_tokens": 0, "context_window": 0, "cost_usd": null, "duration_ms": 1}),
    )
}

fn tier(t: &str) -> Vec<u8> {
    pb::thread::TierEvent {
        tier: t.into(),
        reason: "test".into(),
        person: None,
    }
    .encode_to_vec()
}

fn prompt_open(id: &str) -> Vec<u8> {
    pb::tree::PromptOpenEvent {
        id: id.into(),
        question: "Run cargo test?".into(),
        choices: vec!["allow".into(), "deny".into()],
        timeout_ms: None,
    }
    .encode_to_vec()
}

fn prompt_closed(id: &str, outcome: &str) -> Vec<u8> {
    pb::tree::PromptClosedEvent {
        id: id.into(),
        outcome: outcome.into(),
        answer: None,
        by: None,
    }
    .encode_to_vec()
}

fn agent_started(child: &str, kind: &str) -> Vec<u8> {
    record(
        json!({"record": "agent_started", "child": child, "parent": T,
        "kind": kind, "description": "audit", "subagent_type": null, "background": false,
        "implicit": false, "opaque": false}),
    )
}

fn agent_ended(child: &str, status: &str, result: &str) -> Vec<u8> {
    record(json!({"record": "agent_ended", "child": child, "status": status, "result": result}))
}

/// The thread's (state, busy, needs_you) after `entries`.
fn flags(entries: Vec<(&str, Vec<u8>)>) -> (Option<Value>, Option<Value>, Option<Value>) {
    let d = ThreadDeriver::new(Arc::new(JsonFacts));
    let m = run_log(&d, &a(T), entries);
    (
        get(&m, T, "state").cloned(),
        get(&m, T, "busy").cloned(),
        get(&m, T, "needs_you").cloned(),
    )
}

#[test]
fn a_threads_state_follows_its_turns_beside_its_status() {
    use pb::tree::ThreadState as S;
    let d = ThreadDeriver::new(Arc::new(JsonFacts));
    let t = a(T);
    // (entries after the create) -> (status, state, ended_reason)
    let cases: Vec<(Entries, &str, S, Option<pb::thread::TurnStatus>)> = vec![
        (vec![], "idle", S::Idle, None),
        (
            vec![(backend::TURN_STARTED, turn_started())],
            "running",
            S::Running,
            None,
        ),
        (
            vec![
                (backend::TURN_STARTED, turn_started()),
                (
                    backend::APPROVAL_NEEDED,
                    record(json!({"record": "event", "type": "approval_needed"})),
                ),
            ],
            "waiting",
            S::Waiting,
            None,
        ),
        (
            vec![
                (backend::TURN_STARTED, turn_started()),
                (backend::TURN_ENDED, turn_ended_as("completed")),
            ],
            "idle",
            S::Idle,
            Some(pb::thread::TurnStatus::Completed),
        ),
        (
            vec![
                (backend::TURN_STARTED, turn_started()),
                (backend::TURN_ENDED, turn_ended_as("interrupted")),
            ],
            "idle",
            S::Idle,
            Some(pb::thread::TurnStatus::Interrupted),
        ),
        (
            vec![
                (backend::TURN_STARTED, turn_started()),
                (backend::TURN_ENDED, turn_ended_as("failed")),
            ],
            "failed",
            S::Failed,
            Some(pb::thread::TurnStatus::Failed),
        ),
    ];
    for (rest, status, state, reason) in cases {
        let mut log = vec![(thread::CREATED, created_thread())];
        log.extend(rest);
        let m = run_log(&d, &t, log);
        assert_eq!(get(&m, T, "status"), Some(&Value::from(status)), "{status}");
        assert_eq!(get(&m, T, "state"), Some(&n(state as i32)), "{status}");
        assert_eq!(
            get(&m, T, "ended_reason").cloned(),
            reason.map(|r| n(r as i32)),
            "{status}"
        );
    }
}

#[test]
fn a_threads_heat_follows_its_tier_and_cold_is_parked() {
    use pb::tree::Tier as H;
    let d = ThreadDeriver::new(Arc::new(JsonFacts));
    let t = a(T);
    let m = run_log(&d, &t, vec![(thread::CREATED, created_thread())]);
    assert_eq!(get(&m, T, "heat"), Some(&n(H::Warm as i32)));
    for (name, heat) in [("hot", H::Hot), ("warm", H::Warm), ("cold", H::Parked)] {
        let m = run(&d, &t, thread::TIER, tier(name));
        assert_eq!(get(&m, T, "tier"), Some(&Value::from(name)));
        assert_eq!(get(&m, T, "heat"), Some(&n(heat as i32)), "{name}");
    }
    // Only a Thread has `heat`.
    let ag = a("h7://you/laptop/thread/1/agent/2");
    let m = run(&d, &ag, thread::TIER, tier("hot"));
    assert_eq!(get(&m, "h7://you/laptop/thread/1/agent/2", "heat"), None);
}

#[test]
fn busy_and_needs_you_truth_table() {
    let yes = Some(Value::Bool(true));
    let no = Some(Value::Bool(false));
    let sub = "h7://you/laptop/thread/1/agent/toolu_1";
    let flow = "h7://you/laptop/thread/1/workflow/w1";
    let started = || (backend::TURN_STARTED, turn_started());
    let ended = || (backend::TURN_ENDED, turn_ended_as("completed"));
    let created = || (thread::CREATED, created_thread());
    let hot = || (thread::TIER, tier("hot"));
    let warm = || (thread::TIER, tier("warm"));
    let ask = || (tree::PROMPT_OPEN, prompt_open("p4"));
    // (what happened, entries) -> (busy, needs_you)
    let cases: Vec<(&str, Entries, _, _)> = vec![
        ("created", vec![created()], no.clone(), no.clone()),
        (
            "a turn runs",
            vec![created(), hot(), started()],
            yes.clone(),
            no.clone(),
        ),
        (
            "a turn waits on an approval",
            vec![
                created(),
                hot(),
                started(),
                (
                    backend::APPROVAL_NEEDED,
                    record(json!({"record": "event", "type": "approval_needed"})),
                ),
                ask(),
            ],
            yes.clone(),
            yes.clone(),
        ),
        (
            "the approval is answered",
            vec![
                created(),
                hot(),
                started(),
                ask(),
                (tree::PROMPT_CLOSED, prompt_closed("p4", "answered")),
                (
                    backend::APPROVAL,
                    record(json!({"record": "event", "type": "approval"})),
                ),
            ],
            yes.clone(),
            no.clone(),
        ),
        (
            "one of two prompts closes",
            vec![
                created(),
                started(),
                ask(),
                (tree::PROMPT_OPEN, prompt_open("p5")),
                (tree::PROMPT_CLOSED, prompt_closed("p4", "timed_out")),
            ],
            yes.clone(),
            yes.clone(),
        ),
        (
            "the turn ended",
            vec![created(), hot(), started(), ended()],
            no.clone(),
            no.clone(),
        ),
        (
            "a mirrored subagent outlives the turn",
            vec![
                created(),
                hot(),
                started(),
                (backend::AGENT_STARTED, agent_started(sub, "task")),
                ended(),
            ],
            yes.clone(),
            no.clone(),
        ),
        (
            "the mirrored subagent ended",
            vec![
                created(),
                hot(),
                started(),
                (backend::AGENT_STARTED, agent_started(sub, "task")),
                ended(),
                (backend::AGENT_ENDED, agent_ended(sub, "completed", "")),
            ],
            no.clone(),
            no.clone(),
        ),
        (
            "a mirrored workflow runs",
            vec![
                created(),
                hot(),
                (backend::AGENT_STARTED, agent_started(flow, "workflow")),
            ],
            yes.clone(),
            no.clone(),
        ),
        (
            "the process went with a subagent open",
            vec![
                created(),
                hot(),
                started(),
                (backend::AGENT_STARTED, agent_started(sub, "task")),
                warm(),
            ],
            no.clone(),
            no.clone(),
        ),
        (
            "a child H7 runs keeps nothing busy",
            vec![
                created(),
                hot(),
                (
                    thread::CHILD_SPAWNED,
                    pb::thread::ChildSpawnedEvent {
                        child: "h7://you/laptop/thread/1/agent/c1".into(),
                        kind: "agent".into(),
                        title: "helper".into(),
                        queued: false,
                        prompted: None,
                    }
                    .encode_to_vec(),
                ),
            ],
            no.clone(),
            no.clone(),
        ),
        (
            "a workflow H7 runs keeps nothing busy",
            vec![
                created(),
                hot(),
                (
                    thread::CHILD_SPAWNED,
                    pb::thread::ChildSpawnedEvent {
                        child: flow.into(),
                        kind: "workflow".into(),
                        title: "build".into(),
                        queued: true,
                        prompted: None,
                    }
                    .encode_to_vec(),
                ),
            ],
            no.clone(),
            no.clone(),
        ),
    ];
    for (what, entries, busy, needs_you) in cases {
        let (_, b, y) = flags(entries);
        assert_eq!((b, y), (busy, needs_you), "{what}");
    }
}

#[test]
fn a_thread_whose_process_went_mid_turn_reads_idle() {
    use pb::tree::ThreadState as S;
    let (state, busy, _) = flags(vec![
        (thread::CREATED, created_thread()),
        (thread::TIER, tier("hot")),
        (backend::TURN_STARTED, turn_started()),
        (thread::TIER, tier("warm")),
    ]);
    assert_eq!(state, Some(n(S::Idle as i32)));
    assert_eq!(busy, Some(Value::Bool(false)));
    // An idle or failed thread keeps its state when it cools.
    let (state, ..) = flags(vec![
        (thread::CREATED, created_thread()),
        (backend::TURN_STARTED, turn_started()),
        (backend::TURN_ENDED, turn_ended_as("failed")),
        (thread::TIER, tier("warm")),
    ]);
    assert_eq!(state, Some(n(S::Failed as i32)));
}

#[test]
fn prompts_under_a_thread_get_a_state_and_others_do_not() {
    use pb::tree::PromptState as P;
    let d = ThreadDeriver::new(Arc::new(JsonFacts));
    let t = a(T);
    let p = "h7://you/laptop/thread/1/prompt/p1";
    for (outcome, state) in [
        ("answered", P::Answered),
        ("timed_out", P::TimedOut),
        ("cancelled", P::Cancelled),
    ] {
        let m = run_log(
            &d,
            &t,
            vec![
                (tree::PROMPT_OPEN, prompt_open("p1")),
                (tree::PROMPT_CLOSED, prompt_closed("p1", outcome)),
            ],
        );
        assert_eq!(get(&m, p, "state"), Some(&n(state as i32)), "{outcome}");
    }
    let m = run(&d, &t, tree::PROMPT_OPEN, prompt_open("p1"));
    assert_eq!(get(&m, p, "state"), Some(&n(P::Open as i32)));
    // A plugin's prompt is the plugin host's to type.
    let plugin = a("h7://you/laptop/plugin/git");
    assert!(run(&d, &plugin, tree::PROMPT_OPEN, prompt_open("p1")).is_empty());
}

#[test]
fn a_notice_gets_its_tone_and_a_chip_its_form() {
    use pb::thread::Level as L;
    use pb::tree::ContextKind as C;
    let d = ThreadDeriver::new(Arc::new(JsonFacts));
    let t = a(T);
    for (level, tone) in [
        ("info", Some(L::Info)),
        ("warn", Some(L::Warn)),
        ("error", Some(L::Error)),
        ("loud", None),
    ] {
        let ev = pb::tree::NoticeEvent {
            id: "n1".into(),
            level: level.into(),
            code: "h7/x".into(),
            message: "m".into(),
            next: String::new(),
            problem: None,
        };
        let m = run(&d, &t, tree::NOTICE, ev.encode_to_vec());
        let at = "h7://you/laptop/thread/1/notice/n1";
        assert_eq!(
            get(&m, at, "tone").cloned(),
            tone.map(|l| n(l as i32)),
            "{level}"
        );
    }
    for (kind, form) in [
        ("text", n(C::Text as i32)),
        ("diff", n(C::Diff as i32)),
        ("log", n(C::Log as i32)),
        ("table", Value::Null),
    ] {
        let attached = pb::thread::ContextAttachedEvent {
            chip: Some(pb::thread::ContextChip {
                id: "3".into(),
                title: "t".into(),
                kind: kind.into(),
                body: "b".into(),
            }),
        };
        let m = run(&d, &t, thread::CONTEXT_ATTACHED, attached.encode_to_vec());
        let chip = "h7://you/laptop/thread/1/context/3";
        assert_eq!(get(&m, chip, "form"), Some(&form), "{kind}");
        assert_eq!(get(&m, chip, "kind"), Some(&Value::from(kind)));
    }
}

#[test]
fn agents_get_an_ordinal_in_start_order_and_their_end_from_the_end_entry() {
    use pb::tree::AgentState as S;
    let d = ThreadDeriver::new(Arc::new(JsonFacts));
    let one = "h7://you/laptop/thread/1/agent/toolu_1";
    let two = "h7://you/laptop/thread/1/agent/toolu_2";
    let three = "h7://you/laptop/thread/1/agent/c3";
    let spawned = pb::thread::ChildSpawnedEvent {
        child: three.into(),
        kind: "agent".into(),
        title: "helper".into(),
        queued: true,
        prompted: None,
    };
    let m = run_timed(
        &d,
        &a(T),
        vec![
            (backend::AGENT_STARTED, agent_started(one, "task"), 100),
            (backend::AGENT_STARTED, agent_started(two, "skill"), 200),
            (thread::CHILD_SPAWNED, spawned.encode_to_vec(), 300),
            // A reopen and a second start keep the first ordinal.
            (
                backend::AGENT_ENDED,
                agent_ended(one, "completed", "found it\n\n  the lexer drops tabs  \n"),
                400,
            ),
            (
                backend::AGENT_REOPENED,
                record(json!({"record": "agent_reopened", "child": two})),
                450,
            ),
            (backend::AGENT_STARTED, agent_started(two, "skill"), 500),
            (
                backend::AGENT_ENDED,
                agent_ended(two, "interrupted", ""),
                600,
            ),
        ],
    );
    assert_eq!(get(&m, one, "ordinal"), Some(&Value::U64(1)));
    assert_eq!(get(&m, two, "ordinal"), Some(&Value::U64(2)));
    assert_eq!(get(&m, three, "ordinal"), Some(&Value::U64(3)));
    assert_eq!(get(&m, one, "state"), Some(&n(S::Done as i32)));
    assert_eq!(get(&m, one, "ended"), Some(&Value::Bool(true)));
    assert_eq!(get(&m, one, "ended_ms"), Some(&Value::Time(400)));
    assert_eq!(
        get(&m, one, "result"),
        Some(&Value::from("the lexer drops tabs")),
        "the last line"
    );
    assert_eq!(
        get(&m, one, "kind"),
        Some(&n(pb::thread::AgentKind::Task as i32))
    );
    assert_eq!(
        get(&m, two, "kind"),
        Some(&n(pb::thread::AgentKind::Skill as i32))
    );
    assert_eq!(get(&m, two, "state"), Some(&n(S::Stopped as i32)));
    assert_eq!(get(&m, two, "ended_ms"), Some(&Value::Time(600)));
    assert_eq!(get(&m, two, "result"), None, "no answer, no result");
    assert_eq!(get(&m, three, "state"), Some(&n(S::Queued as i32)));
    assert_eq!(get(&m, three, "ended"), Some(&Value::Bool(false)));
    assert_eq!(get(&m, three, "ended_ms"), Some(&Value::Null));
    assert_eq!(get(&m, three, "kind"), None, "H7 runs it: no backend kind");
}

#[test]
fn a_child_h7_runs_goes_through_every_agent_state() {
    use pb::tree::AgentState as S;
    let d = ThreadDeriver::new(Arc::new(JsonFacts));
    let c = "h7://you/laptop/thread/1/agent/c1";
    let spawned = |queued| {
        pb::thread::ChildSpawnedEvent {
            child: c.into(),
            kind: "agent".into(),
            title: "helper".into(),
            queued,
            prompted: None,
        }
        .encode_to_vec()
    };
    let done = |status: &str| {
        pb::thread::ChildDoneEvent {
            child: c.into(),
            status: status.into(),
            tokens: 0,
        }
        .encode_to_vec()
    };
    let parent = a(T);
    let m = run(&d, &parent, thread::CHILD_SPAWNED, spawned(true));
    assert_eq!(get(&m, c, "state"), Some(&n(S::Queued as i32)));
    let m = run(&d, &parent, thread::CHILD_SPAWNED, spawned(false));
    assert_eq!(get(&m, c, "state"), Some(&n(S::Starting as i32)));
    for (status, state) in [
        ("done", S::Done),
        ("failed", S::Failed),
        ("stopped", S::Stopped),
        ("refused", S::Refused),
        ("dropped", S::Dropped),
    ] {
        let m = run(&d, &parent, thread::CHILD_DONE, done(status));
        assert_eq!(get(&m, c, "status"), Some(&Value::from(status)));
        assert_eq!(get(&m, c, "state"), Some(&n(state as i32)), "{status}");
        assert_eq!(get(&m, c, "ended"), Some(&Value::Bool(true)), "{status}");
        assert_eq!(get(&m, c, "ended_ms"), Some(&Value::Time(77)), "{status}");
    }
    // In its own log: created, a turn, the turn's end.
    let me = a(c);
    let created = pb::thread::CreatedEvent {
        kind: Some("agent".into()),
        title: Some("helper".into()),
        backend: "claude".into(),
        ..Default::default()
    };
    let m = run(&d, &me, thread::CREATED, created.encode_to_vec());
    assert_eq!(get(&m, c, "state"), Some(&n(S::Starting as i32)));
    let m = run(&d, &me, backend::TURN_STARTED, turn_started());
    assert_eq!(get(&m, c, "state"), Some(&n(S::Running as i32)));
    let m = run(
        &d,
        &me,
        backend::APPROVAL_NEEDED,
        record(json!({"record": "event", "type": "approval_needed"})),
    );
    assert_eq!(get(&m, c, "state"), Some(&n(S::Waiting as i32)));
    let m = run(&d, &me, backend::TURN_ENDED, turn_ended_as("completed"));
    assert_eq!(get(&m, c, "state"), Some(&n(S::Done as i32)));
    assert_eq!(get(&m, c, "status"), Some(&Value::from("idle")));
}

#[test]
fn a_mirrored_agents_turn_end_does_not_end_it() {
    use pb::tree::AgentState as S;
    let d = ThreadDeriver::new(Arc::new(JsonFacts));
    let sub = "h7://you/laptop/thread/1/agent/toolu_1";
    let m = run_log(
        &d,
        &a(sub),
        vec![
            (backend::AGENT_STARTED, agent_started(sub, "peer")),
            (backend::TURN_ENDED, turn_ended_as("completed")),
        ],
    );
    assert_eq!(get(&m, sub, "state"), Some(&n(S::Running as i32)));
    assert_eq!(get(&m, sub, "ended"), Some(&Value::Bool(false)));
}

#[test]
fn a_workflows_state_follows_its_start_and_end() {
    use pb::tree::WorkflowState as W;
    let d = ThreadDeriver::new(Arc::new(JsonFacts));
    let w = "h7://you/laptop/thread/1/workflow/w1";
    for (status, want) in [
        ("completed", W::Done),
        ("failed", W::Failed),
        ("stopped", W::Stopped),
    ] {
        let m = run_log(
            &d,
            &a(T),
            vec![
                (backend::AGENT_STARTED, agent_started(w, "workflow")),
                (backend::AGENT_ENDED, agent_ended(w, status, "ok")),
            ],
        );
        assert_eq!(get(&m, w, "state"), Some(&n(want as i32)), "{status}");
        for prop in ["ended", "ordinal", "kind", "result"] {
            assert_eq!(get(&m, w, prop), None, "a Workflow has no {prop}");
        }
        assert_eq!(get(&m, w, "mirrored"), Some(&Value::Bool(true)));
    }
    let m = run(
        &d,
        &a(T),
        backend::AGENT_STARTED,
        agent_started(w, "workflow"),
    );
    assert_eq!(get(&m, w, "state"), Some(&n(W::Running as i32)));
}

// Plugin API v3 8.5: the Thread's `turn` and `backend`, which the plugin
// host stamps on each event it delivers.

fn swapped_to(backend: &str, from: &str) -> Vec<u8> {
    pb::thread::BackendSwappedEvent {
        backend: backend.into(),
        from: from.into(),
        model: None,
        mode: None,
        fresh: None,
    }
    .encode_to_vec()
}

#[test]
fn a_threads_turn_and_backend_are_right_after_each_entry() {
    let d = ThreadDeriver::new(Arc::new(JsonFacts));
    let t = a(T);
    let asked = || record(json!({"record": "event", "type": "approval_needed"}));
    let answered = || record(json!({"record": "event", "type": "approval"}));
    // (kind, payload, turn and backend after it), as seq 1, 2, ...
    let log: Vec<(&str, Vec<u8>, Option<u64>, &str)> = vec![
        (thread::CREATED, created_thread(), None, "claude"),
        (backend::TURN_STARTED, turn_started(), Some(2), "claude"),
        (
            backend::TURN_ENDED,
            turn_ended_as("completed"),
            None,
            "claude",
        ),
        (
            thread::BACKEND_SWAPPED,
            swapped_to("codex", "claude"),
            None,
            "codex",
        ),
        (backend::TURN_STARTED, turn_started(), Some(5), "codex"),
        (backend::APPROVAL_NEEDED, asked(), Some(5), "codex"),
        (backend::APPROVAL, answered(), Some(5), "codex"),
        (backend::TURN_ENDED, turn_ended_as("failed"), None, "codex"),
    ];
    let mut tx = Tx::new(&Empty);
    for (i, (kind, payload, turn, backend)) in log.into_iter().enumerate() {
        let mut e = entry(&t, kind, payload);
        e.seq = u64::try_from(i).unwrap() + 1;
        d.derive(&t, &e, &mut tx).unwrap();
        let got = tx.get(&t, "turn").as_ref().and_then(Value::as_u64);
        assert_eq!(got, turn, "turn after {kind} at {}", e.seq);
        let got = tx.get(&t, "backend");
        assert_eq!(
            got.as_ref().and_then(Value::as_str),
            Some(backend),
            "backend after {kind} at {}",
            e.seq
        );
    }
}

#[test]
fn each_turn_entry_sets_the_turn_from_itself_alone() {
    let d = ThreadDeriver::new(Arc::new(JsonFacts));
    let t = a(T);
    // A turn start on an empty node: its own seq, nothing read before it.
    let mut e = entry(&t, backend::TURN_STARTED, turn_started());
    e.seq = 41;
    let mut tx = Tx::new(&Empty);
    d.derive(&t, &e, &mut tx).unwrap();
    assert_eq!(tx.get(&t, "turn"), Some(Value::U64(41)));
    // A turn end clears it, with no start before it.
    let m = run(&d, &t, backend::TURN_ENDED, turn_ended_as("completed"));
    assert_eq!(get(&m, T, "turn"), Some(&Value::Null));
    // Only a Thread has a turn: an Agent's own turns set none.
    let agent = "h7://you/laptop/thread/1/agent/a1";
    let m = run(&d, &a(agent), backend::TURN_STARTED, turn_started());
    assert_eq!(get(&m, agent, "turn"), None);
}

#[test]
fn a_thread_whose_process_went_mid_turn_has_no_turn() {
    let d = ThreadDeriver::new(Arc::new(JsonFacts));
    let m = run_log(
        &d,
        &a(T),
        vec![
            (thread::CREATED, created_thread()),
            (thread::TIER, tier("hot")),
            (backend::TURN_STARTED, turn_started()),
            (thread::TIER, tier("warm")),
        ],
    );
    assert_eq!(get(&m, T, "turn"), Some(&Value::Null));
}
