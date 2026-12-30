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
use h7_threads::kinds::{backend, limits, thread};
use prost::Message;
use serde_json::json;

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
    };
    let m = run(&d, &a(AGENT), stored::TOOL_CALL, call.encode_to_vec());
    assert_eq!(get(&m, AGENT, "tools"), Some(&Value::I64(1)));
    assert_eq!(
        get(&m, AGENT, "action"),
        Some(&Value::from("Read src/lib.rs"))
    );
}

#[test]
fn a_threads_own_tool_call_sets_nothing() {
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
    assert!(m.is_empty(), "{m:?}");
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
    // A new chat on the same backend.
    let m = swapped("codex", None);
    assert_eq!(get(&m, at, "backend"), Some(&Value::from("codex")));
    assert_eq!(get(&m, at, "model"), None);
}
