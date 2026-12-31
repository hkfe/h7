#![allow(clippy::unwrap_used, clippy::expect_used)]

//! The facts of backend records as the server stores them: kind
//! `thread.<record>` with the schema's Protobuf payload (the schema codec
//! of `h7-backend-services`). They must give the same facts as the JSON
//! records, so a thread folded from its own log resumes its session.

use bytes::Bytes;
use h7_identity::{Level, Limits, Tools};
use h7_kernel::{Address, Hash, LogEntry};
use h7_services_api::pb::thread as t;
use h7_threads::facts::{Fact, JsonFacts, RecordFacts, SchemaFacts};
use h7_threads::kinds::backend::{self, stored};
use h7_threads::kinds::thread;
use h7_threads::msg::{CreateThread, ThreadKind};
use h7_threads::state::{ThreadState, encode_created};
use prost::Message;
use serde_json::json;

fn a(s: &str) -> Address {
    s.parse().unwrap()
}

const CHILD: &str = "h7://t/n/thread/1/agent/a1";
const PARENT: &str = "h7://t/n/thread/1";

/// (stored kind, schema payload, JSON kind, JSON payload): one record each.
fn twins() -> Vec<(&'static str, Vec<u8>, &'static str, serde_json::Value)> {
    vec![
        (
            stored::SESSION_STARTED,
            t::SessionStartedEvent {
                session_id: "s1".into(),
                model: "m".into(),
                ..Default::default()
            }
            .encode_to_vec(),
            backend::SESSION_STARTED,
            json!({"session_id": "s1", "model": "m"}),
        ),
        (
            stored::TURN_STARTED,
            t::TurnStartedEvent::default().encode_to_vec(),
            backend::TURN_STARTED,
            json!({}),
        ),
        (
            stored::TURN_ENDED,
            t::TurnEndedEvent {
                status: t::TurnStatus::Failed as i32,
                usage: Some(t::Usage {
                    input_tokens: 100,
                    output_tokens: 20,
                    ..Default::default()
                }),
                cost_usd: Some(0.5),
                context_tokens: 50,
                context_window: 200,
                ..Default::default()
            }
            .encode_to_vec(),
            backend::TURN_ENDED,
            json!({"status": "failed", "usage": {"input_tokens": 100, "output_tokens": 20}, "cost_usd": 0.5,
                "context_tokens": 50, "context_window": 200}),
        ),
        (
            stored::USAGE,
            t::UsageEvent { output_tokens: 7 }.encode_to_vec(),
            backend::USAGE,
            json!({"output_tokens": 7}),
        ),
        (
            stored::APPROVAL_NEEDED,
            t::ApprovalNeededEvent::default().encode_to_vec(),
            backend::APPROVAL_NEEDED,
            json!({}),
        ),
        (
            stored::QUESTION,
            t::QuestionEvent::default().encode_to_vec(),
            backend::QUESTION,
            json!({}),
        ),
        (
            stored::APPROVAL,
            t::ApprovalEvent {
                request_id: "r".into(),
                decision: "allow".into(),
                ..Default::default()
            }
            .encode_to_vec(),
            backend::APPROVAL,
            json!({"request_id": "r", "decision": "allow"}),
        ),
        (
            stored::ANSWER,
            t::AnswerEvent::default().encode_to_vec(),
            backend::ANSWER,
            json!({}),
        ),
        (
            stored::APPROVAL_CANCELLED,
            t::ApprovalCancelledEvent::default().encode_to_vec(),
            backend::APPROVAL_CANCELLED,
            json!({}),
        ),
        (
            stored::MODEL_CHANGED,
            t::ModelChangedEvent {
                model: "x".into(),
                asked: Some(false),
            }
            .encode_to_vec(),
            backend::MODEL_CHANGED,
            json!({"model": "x"}),
        ),
        (
            stored::MODE_CHANGED,
            t::ModeChangedEvent {
                mode: "plan".into(),
            }
            .encode_to_vec(),
            backend::MODE_CHANGED,
            json!({"mode": "plan"}),
        ),
        (
            stored::AGENT_STARTED,
            t::AgentStartedEvent {
                child: CHILD.into(),
                parent: PARENT.into(),
                kind: t::AgentKind::Workflow as i32,
                description: "build".into(),
                opaque: true,
                ..Default::default()
            }
            .encode_to_vec(),
            backend::AGENT_STARTED,
            json!({"child": CHILD, "parent": PARENT, "kind": "workflow", "description": "build", "opaque": true}),
        ),
        (
            stored::AGENT_REOPENED,
            t::AgentReopenedEvent {
                child: CHILD.into(),
            }
            .encode_to_vec(),
            backend::AGENT_REOPENED,
            json!({"child": CHILD}),
        ),
        (
            stored::AGENT_ENDED,
            t::AgentEndedEvent {
                child: CHILD.into(),
                status: t::AgentStatus::Stopped as i32,
                result: String::new(),
            }
            .encode_to_vec(),
            backend::AGENT_ENDED,
            json!({"child": CHILD, "status": "stopped"}),
        ),
        (
            stored::AGENT_PROGRESS,
            t::AgentProgressEvent {
                agent_id: "a1".into(),
                summary: "step 2".into(),
            }
            .encode_to_vec(),
            backend::AGENT_PROGRESS,
            json!({"summary": "step 2"}),
        ),
        (
            stored::AGENT_USAGE,
            t::AgentUsageEvent {
                agent_id: "a1".into(),
                total_tokens: 900,
                duration_ms: 3,
            }
            .encode_to_vec(),
            backend::AGENT_USAGE,
            json!({"total_tokens": 900}),
        ),
    ]
}

#[test]
fn stored_records_give_the_facts_of_their_json_twins() {
    for (kind, payload, json_kind, json) in twins() {
        let schema = SchemaFacts.facts(kind, &payload);
        let from_json = JsonFacts.facts(json_kind, &serde_json::to_vec(&json).unwrap());
        assert!(schema.is_some(), "{kind} gave no fact");
        assert_eq!(schema, from_json, "{kind}");
    }
}

#[test]
fn every_stored_record_kind_but_the_user_message_has_a_twin() {
    let covered: Vec<&str> = twins().into_iter().map(|(k, ..)| k).collect();
    for kind in stored::ALL {
        assert_eq!(
            covered.contains(&kind),
            kind != stored::USER_MESSAGE,
            "{kind}"
        );
    }
    let names: Vec<String> = backend::ALL.iter().map(|k| format!("thread.{k}")).collect();
    assert_eq!(stored::ALL.to_vec(), names);
}

#[test]
fn schema_facts_still_read_json_records() {
    let started = json!({"session_id": "s9", "model": ""});
    assert_eq!(
        SchemaFacts.facts(
            backend::SESSION_STARTED,
            &serde_json::to_vec(&started).unwrap()
        ),
        Some(Fact::SessionStarted {
            session_id: "s9".into(),
            model: String::new(),
            backend: None,
            account: None,
        })
    );
}

#[test]
fn unreadable_or_unknown_stored_values_give_no_fact() {
    let unknown_status = t::TurnEndedEvent {
        status: 99,
        ..Default::default()
    }
    .encode_to_vec();
    assert_eq!(SchemaFacts.facts(stored::TURN_ENDED, &unknown_status), None);
    assert_eq!(
        SchemaFacts.facts(stored::SESSION_STARTED, &[0xff, 0xff]),
        None
    );
    let no_child = t::AgentEndedEvent {
        child: String::new(),
        status: t::AgentStatus::Completed as i32,
        result: String::new(),
    }
    .encode_to_vec();
    assert_eq!(SchemaFacts.facts(stored::AGENT_ENDED, &no_child), None);
    assert_eq!(SchemaFacts.facts(stored::USER_MESSAGE, &[]), None);
    assert_eq!(SchemaFacts.facts("thread.text", &[]), None);
}

fn entry(me: &Address, seq: u64, kind: &str, payload: Vec<u8>) -> LogEntry {
    LogEntry {
        seq,
        prev_hash: Hash([0; 32]),
        time_ms: 1_000 + seq,
        cause: None,
        actor: me.clone(),
        kind: kind.into(),
        taint: 0,
        payload: Bytes::from(payload),
    }
}

fn created(me: &Address) -> Vec<u8> {
    let c = CreateThread {
        kind: ThreadKind::Thread,
        title: "t".into(),
        backend: "b".into(),
        model: None,
        mode: None,
        cwd: "/w".into(),
        background: false,
        mirrored: false,
        chain: vec![Limits {
            owner: "you".into(),
            tools: Tools::All,
            workspace: None,
            token_budget: None,
            wall_budget_ms: None,
            concurrency: None,
            isolation: Level::I0,
            expires_at: 2_000_000_000,
        }],
        seen: Vec::new(),
    };
    encode_created(&c, me, None).unwrap()
}

#[test]
fn a_thread_folded_from_stored_records_knows_its_session_and_turns() {
    let me = a("h7://t/n/thread/1");
    let mut state = ThreadState::new(&me);
    let started = t::SessionStartedEvent {
        session_id: "chat-1".into(),
        model: "m2".into(),
        ..Default::default()
    };
    let ended = t::TurnEndedEvent {
        status: t::TurnStatus::Completed as i32,
        usage: Some(t::Usage {
            input_tokens: 3,
            output_tokens: 4,
            ..Default::default()
        }),
        ..Default::default()
    };
    let log = [
        (thread::CREATED, created(&me)),
        (stored::SESSION_STARTED, started.encode_to_vec()),
        (
            stored::TURN_STARTED,
            t::TurnStartedEvent::default().encode_to_vec(),
        ),
        (stored::TURN_ENDED, ended.encode_to_vec()),
        (
            stored::USER_MESSAGE,
            t::UserMessageEvent::default().encode_to_vec(),
        ),
    ];
    for (i, (kind, payload)) in log.into_iter().enumerate() {
        let seq = i as u64 + 1;
        state.apply(
            &me,
            &entry(&me, seq, kind, payload),
            Hash([seq as u8; 32]),
            &SchemaFacts,
        );
    }
    assert_eq!(state.session_id(), Some("chat-1"));
    assert_eq!(state.model.as_deref(), Some("m2"));
    assert_eq!((state.turns, state.tokens, state.turn_open), (1, 7, false));
    assert_eq!(state.bad_entries, 0);
}

#[test]
fn a_stored_record_that_does_not_decode_is_a_bad_entry() {
    let me = a("h7://t/n/thread/1");
    let mut state = ThreadState::new(&me);
    state.apply(
        &me,
        &entry(&me, 1, stored::TURN_ENDED, vec![0xff, 0xff]),
        Hash([1; 32]),
        &SchemaFacts,
    );
    assert_eq!(state.bad_entries, 1);
}
