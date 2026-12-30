#![allow(clippy::unwrap_used, clippy::expect_used)]

use bytes::Bytes;
use h7_identity::{Level, Limits, Tools};
use h7_kernel::{Address, Hash, LogEntry, genesis_hash};
use h7_services_api::pb;
use h7_threads::facts::JsonFacts;
use h7_threads::kinds::{backend, thread, tree};
use h7_threads::msg::{CreateThread, ThreadKind, Tier};
use h7_threads::state::{Status, ThreadState, encode_created};
use prost::Message;
use serde_json::json;

fn a(s: &str) -> Address {
    s.parse().unwrap()
}

fn limits() -> Limits {
    Limits {
        owner: "you".into(),
        tools: Tools::All,
        workspace: None,
        token_budget: Some(1_000),
        wall_budget_ms: None,
        concurrency: Some(2),
        isolation: Level::I0,
        expires_at: 2_000_000_000,
    }
}

struct Log {
    me: Address,
    seq: u64,
    state: ThreadState,
}

impl Log {
    fn new(me: &str) -> Log {
        let me = a(me);
        let state = ThreadState::new(&me);
        Log { me, seq: 0, state }
    }

    fn push(&mut self, kind: &str, payload: Vec<u8>) {
        self.seq += 1;
        let e = LogEntry {
            seq: self.seq,
            prev_hash: Hash([0; 32]),
            time_ms: 1_000 + self.seq,
            cause: None,
            actor: self.me.clone(),
            kind: kind.into(),
            taint: 0,
            payload: Bytes::from(payload),
        };
        self.state
            .apply(&self.me, &e, Hash([self.seq as u8; 32]), &JsonFacts);
    }

    fn json(&mut self, kind: &str, v: serde_json::Value) {
        self.push(kind, serde_json::to_vec(&v).unwrap());
    }
}

fn create() -> CreateThread {
    CreateThread {
        kind: ThreadKind::Thread,
        title: "fix the tests".into(),
        backend: "claude".into(),
        model: Some("opus".into()),
        mode: None,
        cwd: "/w".into(),
        background: false,
        mirrored: false,
        chain: vec![limits()],
        seen: Vec::new(),
    }
}

fn turn_ended(status: &str, input: u64, output: u64) -> serde_json::Value {
    json!({"record": "event", "type": "turn_ended", "status": status,
           "usage": {"input_tokens": input, "output_tokens": output, "cache_read_tokens": 0, "cache_write_tokens": 0, "raw": null},
           "context_tokens": 0, "context_window": 0, "cost_usd": null, "duration_ms": 1})
}

fn agent_started(child: &str, parent: &str) -> serde_json::Value {
    json!({"record": "agent_started", "child": child, "parent": parent, "kind": "agent",
           "description": "explore", "subagent_type": null, "background": false, "implicit": false, "opaque": false})
}

#[test]
fn a_new_state_starts_at_the_genesis_head() {
    let me = a("h7://you/laptop/thread/1");
    let s = ThreadState::new(&me);
    assert_eq!((s.head_seq, s.head_hash), (0, genesis_hash(&me)));
    assert_eq!((s.status, s.tier), (Status::New, Tier::Warm));
    assert_eq!(s.info(&me).status, "new");
}

#[test]
fn a_thread_folds_turns_rules_and_tiers() {
    let mut log = Log::new("h7://you/laptop/thread/1");
    let me = log.me.clone();
    log.push(
        thread::CREATED,
        encode_created(&create(), &me, None).unwrap(),
    );
    assert_eq!(log.state.status, Status::Idle);
    let created = log.state.created.as_ref().unwrap();
    assert_eq!(created.chain, vec![limits()]);
    assert_eq!(created.kind, ThreadKind::Thread);
    assert_eq!(created.model.as_deref(), Some("opus"));
    assert_eq!(created.at_ms, 1_001);
    assert_eq!(log.state.title, "fix the tests");
    log.json(
        backend::TURN_STARTED,
        json!({"record": "event", "type": "turn_started"}),
    );
    assert!(log.state.turn_open);
    assert_eq!(log.state.status, Status::Running);
    log.json(
        backend::APPROVAL_NEEDED,
        json!({"record": "event", "type": "approval_needed"}),
    );
    assert_eq!(log.state.status, Status::Waiting);
    log.json(backend::APPROVAL, json!({"record": "approval"}));
    assert_eq!(log.state.status, Status::Running);
    log.json(backend::TURN_ENDED, turn_ended("completed", 300, 50));
    assert_eq!(
        (log.state.tokens, log.state.turns, log.state.turn_open),
        (350, 1, false)
    );
    assert_eq!(log.state.status, Status::Idle);
    let rule = pb::thread::RuleAddedEvent {
        scope: "session".into(),
        rule: "Bash(cargo test)".into(),
    };
    log.push(thread::RULE_ADDED, rule.encode_to_vec());
    log.push(thread::RULE_ADDED, rule.encode_to_vec());
    assert_eq!(log.state.session_rules.len(), 1, "a rule is kept once");
    log.push(
        thread::TIER,
        pb::thread::TierEvent {
            tier: "hot".into(),
            reason: "say".into(),
            person: None,
        }
        .encode_to_vec(),
    );
    assert_eq!(log.state.tier, Tier::Hot);
    log.push(
        thread::TITLED,
        pb::thread::TitledEvent {
            title: "new".into(),
        }
        .encode_to_vec(),
    );
    assert_eq!(log.state.title, "new");
    assert_eq!(log.state.head_seq, 9);
    assert_eq!(log.state.head_hash, Hash([9; 32]));
    assert_eq!(log.state.bad_entries, 0);
    let info = log.state.info(&me);
    assert_eq!(
        (
            info.thread,
            info.title.as_str(),
            info.status.as_str(),
            info.tier,
            info.tokens
        ),
        (me, "new", "idle", Tier::Hot, 350)
    );
}

#[test]
fn a_failed_turn_fails_the_thread() {
    let mut log = Log::new("h7://you/laptop/thread/1");
    log.json(
        backend::TURN_STARTED,
        json!({"record": "event", "type": "turn_started"}),
    );
    log.json(backend::TURN_ENDED, turn_ended("failed", 1, 2));
    assert_eq!((log.state.status, log.state.tokens), (Status::Failed, 3));
}

#[test]
fn children_and_their_tokens_are_counted() {
    let mut log = Log::new("h7://you/laptop/thread/1");
    let me = log.me.clone();
    log.push(
        thread::CREATED,
        encode_created(&create(), &me, None).unwrap(),
    );
    let child = "h7://you/laptop/thread/1/agent/a1";
    let spawned = pb::thread::ChildSpawnedEvent {
        child: child.into(),
        kind: "agent".into(),
        title: "helper".into(),
        queued: false,
        prompted: None,
    };
    log.push(thread::CHILD_SPAWNED, spawned.encode_to_vec());
    assert_eq!(log.state.open_children(), 1);
    log.push(
        thread::CHILD_DONE,
        pb::thread::ChildDoneEvent {
            child: child.into(),
            status: "done".into(),
            tokens: 400,
        }
        .encode_to_vec(),
    );
    assert_eq!(log.state.open_children(), 0);
    log.json(backend::TURN_ENDED, turn_ended("completed", 100, 0));
    let r = log.state.restored();
    assert_eq!((r.tokens, r.children, r.first_ms), (500, 0, 1_001));
}

#[test]
fn queued_children_hold_no_slot() {
    let mut log = Log::new("h7://you/laptop/thread/1");
    let queued = pb::thread::ChildSpawnedEvent {
        child: "h7://you/laptop/thread/1/agent/q".into(),
        kind: "agent".into(),
        title: "later".into(),
        queued: true,
        prompted: None,
    };
    log.push(thread::CHILD_SPAWNED, queued.encode_to_vec());
    assert_eq!(log.state.children.len(), 1);
    assert_eq!(log.state.open_children(), 0);
}

#[test]
fn a_child_reported_done_twice_counts_its_tokens_once() {
    let mut log = Log::new("h7://you/laptop/thread/1");
    let child = "h7://you/laptop/thread/1/agent/a1";
    let spawned = pb::thread::ChildSpawnedEvent {
        child: child.into(),
        kind: "agent".into(),
        title: "helper".into(),
        queued: false,
        prompted: None,
    };
    log.push(thread::CHILD_SPAWNED, spawned.encode_to_vec());
    let done = pb::thread::ChildDoneEvent {
        child: child.into(),
        status: "done".into(),
        tokens: 400,
    };
    log.push(thread::CHILD_DONE, done.encode_to_vec());
    log.push(thread::CHILD_DONE, done.encode_to_vec());
    assert_eq!(log.state.child_tokens, 400);
    assert_eq!(log.state.bad_entries, 0);
    // A child this log never saw start still counts (it ran before a fork).
    let other = pb::thread::ChildDoneEvent {
        child: "h7://you/laptop/thread/1/agent/old".into(),
        status: "done".into(),
        tokens: 7,
    };
    log.push(thread::CHILD_DONE, other.encode_to_vec());
    assert_eq!(log.state.child_tokens, 407);
}

#[test]
fn mirrored_subagents_show_in_the_parent_and_in_their_own_log() {
    let mut parent = Log::new("h7://you/laptop/thread/1");
    parent.json(
        backend::AGENT_STARTED,
        agent_started(
            "h7://you/laptop/thread/1/agent/x",
            "h7://you/laptop/thread/1",
        ),
    );
    let info = parent
        .state
        .children
        .get(&a("h7://you/laptop/thread/1/agent/x"))
        .unwrap();
    assert!(info.mirrored && info.done.is_none());
    assert_eq!(
        parent.state.open_children(),
        0,
        "mirrored children hold no spawn slot"
    );
    parent.json(backend::AGENT_ENDED, json!({"record": "agent_ended", "child": "h7://you/laptop/thread/1/agent/x", "status": "completed", "result": ""}));
    assert_eq!(
        parent
            .state
            .children
            .values()
            .next()
            .unwrap()
            .done
            .as_deref(),
        Some("completed")
    );
    parent.json(
        backend::AGENT_REOPENED,
        json!({"record": "agent_reopened", "child": "h7://you/laptop/thread/1/agent/x"}),
    );
    assert!(
        parent
            .state
            .children
            .values()
            .next()
            .unwrap()
            .done
            .is_none()
    );

    let mut child = Log::new("h7://you/laptop/thread/1/agent/x");
    child.json(
        backend::AGENT_STARTED,
        agent_started(
            "h7://you/laptop/thread/1/agent/x",
            "h7://you/laptop/thread/1",
        ),
    );
    assert!(child.state.mirrored);
    assert_eq!(child.state.status, Status::Running);
    assert_eq!(child.state.title, "explore");
    child.json(backend::AGENT_USAGE, json!({"record": "event", "type": "subagent_usage", "id": "x", "total_tokens": 900, "duration_ms": 1}));
    assert_eq!(child.state.tokens, 900);
    child.json(backend::AGENT_ENDED, json!({"record": "agent_ended", "child": "h7://you/laptop/thread/1/agent/x", "status": "failed", "result": ""}));
    assert_eq!(child.state.status, Status::Failed);
}

#[test]
fn prompts_open_and_close() {
    let mut log = Log::new("h7://you/laptop/thread/1");
    log.push(
        tree::PROMPT_OPEN,
        pb::tree::PromptOpenEvent {
            id: "p1".into(),
            question: "run?".into(),
            choices: vec![],
            timeout_ms: None,
        }
        .encode_to_vec(),
    );
    assert!(log.state.open_prompts.contains("p1"));
    log.push(
        tree::PROMPT_CLOSED,
        pb::tree::PromptClosedEvent {
            id: "p1".into(),
            outcome: "answered".into(),
            answer: None,
            by: None,
        }
        .encode_to_vec(),
    );
    assert!(log.state.open_prompts.is_empty());
}

#[test]
fn bad_entries_are_counted_not_fatal() {
    let mut log = Log::new("h7://you/laptop/thread/1");
    log.push(thread::CREATED, b"\xff\xff garbage".to_vec());
    log.push(backend::TURN_ENDED, b"not json".to_vec());
    assert_eq!(log.state.bad_entries, 2);
    assert_eq!(log.state.head_seq, 2, "the head still moves");
    log.push(
        thread::TIER,
        pb::thread::TierEvent {
            tier: "lukewarm".into(),
            reason: "?".into(),
            person: None,
        }
        .encode_to_vec(),
    );
    assert_eq!(log.state.bad_entries, 3);
    assert_eq!(log.state.tier, Tier::Warm);
    // Kinds this state does not read, and user messages, are not bad.
    log.push("thread.text", b"anything".to_vec());
    log.push(backend::USER_MESSAGE, b"anything".to_vec());
    assert_eq!(log.state.bad_entries, 3);
    assert_eq!(log.state.head_seq, 5);
}

#[test]
fn a_second_created_entry_is_bad_and_changes_nothing() {
    let mut log = Log::new("h7://you/laptop/thread/1");
    let me = log.me.clone();
    log.push(
        thread::CREATED,
        encode_created(&create(), &me, None).unwrap(),
    );
    log.json(
        backend::TURN_STARTED,
        json!({"record": "event", "type": "turn_started"}),
    );
    let mut again = create();
    again.title = "other".into();
    again.chain = vec![];
    log.push(thread::CREATED, encode_created(&again, &me, None).unwrap());
    assert_eq!(log.state.bad_entries, 1);
    assert_eq!(log.state.title, "fix the tests");
    assert_eq!(log.state.status, Status::Running);
    assert_eq!(log.state.created.as_ref().unwrap().chain, vec![limits()]);
}

#[test]
fn a_created_entry_with_no_kind_is_a_thread() {
    let mut log = Log::new("h7://you/laptop/thread/1");
    let e = pb::thread::CreatedEvent {
        backend: "codex".into(),
        cwd: "/w".into(),
        ..Default::default()
    };
    log.push(thread::CREATED, e.encode_to_vec());
    let created = log.state.created.as_ref().unwrap();
    assert_eq!(created.kind, ThreadKind::Thread);
    assert!(created.chain.is_empty() && !created.background && !created.mirrored);
    assert_eq!(log.state.bad_entries, 0);
}

#[test]
fn the_snapshot_round_trips_and_takes_its_head_from_the_store() {
    let mut log = Log::new("h7://you/laptop/thread/1");
    let me = log.me.clone();
    log.push(
        thread::CREATED,
        encode_created(&create(), &me, None).unwrap(),
    );
    let bytes = log.state.encode(&log.me).unwrap();
    let back = ThreadState::decode(&log.me, &bytes, 1, Hash([1; 32])).unwrap();
    assert_eq!(back, log.state);
    assert!(ThreadState::decode(&log.me, b"{", 1, Hash([1; 32])).is_err());
}

#[test]
fn a_snapshot_with_children_rules_and_prompts_round_trips() {
    let mut log = Log::new("h7://you/laptop/thread/1/agent/a1");
    let me = log.me.clone();
    let parent = a("h7://you/laptop/thread/1");
    let mut c = create();
    c.kind = ThreadKind::Agent;
    c.background = true;
    log.push(
        thread::CREATED,
        encode_created(&c, &me, Some(&parent)).unwrap(),
    );
    assert_eq!(
        log.state.created.as_ref().unwrap().parent.as_ref(),
        Some(&parent)
    );
    let spawned = pb::thread::ChildSpawnedEvent {
        child: "h7://you/laptop/thread/1/agent/a1/agent/b".into(),
        kind: "agent".into(),
        title: "helper".into(),
        queued: true,
        prompted: None,
    };
    log.push(thread::CHILD_SPAWNED, spawned.encode_to_vec());
    log.json(
        backend::AGENT_STARTED,
        agent_started(
            "h7://you/laptop/thread/1/agent/a1/agent/m",
            "h7://you/laptop/thread/1/agent/a1",
        ),
    );
    log.push(
        thread::RULE_ADDED,
        pb::thread::RuleAddedEvent {
            scope: "session".into(),
            rule: "Bash(cargo test)".into(),
        }
        .encode_to_vec(),
    );
    log.push(
        tree::PROMPT_OPEN,
        pb::tree::PromptOpenEvent {
            id: "p1".into(),
            question: "run?".into(),
            choices: vec!["yes".into()],
            timeout_ms: Some(5),
        }
        .encode_to_vec(),
    );
    assert_eq!(log.state.children.len(), 2);
    assert_eq!(log.state.bad_entries, 0);
    let bytes = log.state.encode(&me).unwrap();
    let back = ThreadState::decode(&me, &bytes, 5, Hash([5; 32])).unwrap();
    assert_eq!(back, log.state);
}
