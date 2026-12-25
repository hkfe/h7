#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::BTreeMap;

use h7_backend_contract::{AgentId, EventBody, Level, SubagentStatus, TurnStatus, Usage};
use h7_backend_runtime::codec::EntryCodec;
use h7_backend_runtime::mirror::{RecordBody, kinds};
use h7_backend_services::SchemaCodec;
use h7_kernel::Address;
use h7_services_api::{pb, registry};
use prost::Message;
use serde_json::json;

const ALL_KINDS: &[&str] = &[
    kinds::SESSION_STARTED,
    kinds::TURN_STARTED,
    kinds::TURN_ENDED,
    kinds::TEXT,
    kinds::THINKING,
    kinds::TOOL_CALL,
    kinds::TOOL_RESULT,
    kinds::APPROVAL_NEEDED,
    kinds::QUESTION,
    kinds::APPROVAL_CANCELLED,
    kinds::TASK_ENDED,
    kinds::AGENT_STARTED,
    kinds::AGENT_PROGRESS,
    kinds::AGENT_ENDED,
    kinds::AGENT_USAGE,
    kinds::AGENT_REOPENED,
    kinds::USAGE,
    kinds::LIMITS,
    kinds::COMPACTED,
    kinds::MODEL_CHANGED,
    kinds::MODE_CHANGED,
    kinds::GOAL,
    kinds::HOOK,
    kinds::NOTICE,
    kinds::USER_MESSAGE,
    kinds::APPROVAL,
    kinds::ANSWER,
    kinds::FILE_DIFF,
];

#[test]
fn every_record_kind_is_a_schema_event() {
    let codec = SchemaCodec::new();
    for kind in ALL_KINDS {
        let stored = codec.kind(kind);
        assert_eq!(stored, format!("thread.{kind}"));
        assert!(
            registry::event_by_log_kind(&stored).is_some(),
            "{stored} is not in thread.toml"
        );
    }
}

#[test]
fn a_tool_call_keeps_its_input_as_json_text() {
    let body = RecordBody::Event(EventBody::ToolCall {
        id: "t1".into(),
        name: "Bash".into(),
        input: json!({"command": "ls"}),
    });
    let bytes = SchemaCodec::new().encode(&body).unwrap();
    let ev = pb::thread::ToolCallEvent::decode(bytes.as_ref()).unwrap();
    assert_eq!(ev.name, "Bash");
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&ev.input_json).unwrap(),
        json!({"command": "ls"})
    );
}

#[test]
fn a_turn_end_carries_status_and_usage() {
    let usage = Usage {
        input_tokens: 10,
        output_tokens: 20,
        cache_read_tokens: 3,
        cache_write_tokens: 4,
        raw: json!({"input_tokens": 10}),
    };
    let body = RecordBody::Event(EventBody::TurnEnded {
        status: TurnStatus::Interrupted,
        usage,
        context_tokens: 100,
        context_window: 200_000,
        cost_usd: Some(0.5),
        duration_ms: 1234,
    });
    let ev = pb::thread::TurnEndedEvent::decode(SchemaCodec::new().encode(&body).unwrap().as_ref())
        .unwrap();
    assert_eq!(ev.status, pb::thread::TurnStatus::Interrupted as i32);
    let u = ev.usage.unwrap();
    assert_eq!(
        (
            u.input_tokens,
            u.output_tokens,
            u.cache_read_tokens,
            u.cache_write_tokens
        ),
        (10, 20, 3, 4)
    );
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&u.raw_json).unwrap(),
        json!({"input_tokens": 10})
    );
    assert_eq!(ev.cost_usd, Some(0.5));
    assert_eq!(ev.duration_ms, 1234);
}

#[test]
fn the_actors_own_records_encode() {
    let codec = SchemaCodec::new();
    let child: Address = "h7://you/laptop/thread/1/agent/a".parse().unwrap();
    let ended = RecordBody::AgentEnded {
        child: child.clone(),
        status: SubagentStatus::Failed,
        result: "no".into(),
    };
    let ev = pb::thread::AgentEndedEvent::decode(codec.encode(&ended).unwrap().as_ref()).unwrap();
    assert_eq!(ev.child, child.to_string());
    assert_eq!(ev.status, pb::thread::AgentStatus::Failed as i32);
    let mut answers = BTreeMap::new();
    answers.insert("q".to_owned(), "yes".to_owned());
    let ans = pb::thread::AnswerEvent::decode(
        codec
            .encode(&RecordBody::Answer {
                request_id: "r".into(),
                answers,
            })
            .unwrap()
            .as_ref(),
    )
    .unwrap();
    assert_eq!(ans.answers.get("q").map(String::as_str), Some("yes"));
    let user = pb::thread::UserMessageEvent::decode(
        codec
            .encode(&RecordBody::UserMessage {
                text: "hi".into(),
                images: 2,
            })
            .unwrap()
            .as_ref(),
    )
    .unwrap();
    assert_eq!((user.text.as_str(), user.images), ("hi", 2));
    let notice = RecordBody::Event(EventBody::Notice {
        level: Level::Warn,
        code: Some("claude/x".into()),
        text: "t".into(),
        cause: None,
        next: Some("n".into()),
    });
    let n = pb::thread::NoticeEvent::decode(codec.encode(&notice).unwrap().as_ref()).unwrap();
    assert_eq!(n.level, pb::thread::Level::Warn as i32);
    assert_eq!(n.code.as_deref(), Some("claude/x"));
    assert_eq!(n.next.as_deref(), Some("n"));
}

#[test]
fn live_only_bodies_are_refused() {
    let codec = SchemaCodec::new();
    for body in [
        EventBody::TextDelta { text: "x".into() },
        EventBody::ThinkingStarted,
        EventBody::ThinkingDelta { text: "x".into() },
        EventBody::ToolOutput {
            id: "t".into(),
            text: "x".into(),
        },
        EventBody::ModelsOffered { models: Vec::new() },
    ] {
        assert!(codec.encode(&RecordBody::Event(body.clone())).is_err(), "{body:?}");
    }
}

/// A backend without subagent support folds subagent lifecycle events into
/// one child and logs them under `agent_progress` with their body intact
/// (Plan 6B Mirror::fold). They must decode as `AgentProgressEvent`.
#[test]
fn a_folded_subagent_event_is_written_as_progress() {
    let codec = SchemaCodec::new();
    let finished = RecordBody::Event(EventBody::SubagentFinished {
        id: AgentId("sub-1".into()),
        status: SubagentStatus::Completed,
        result: "done".into(),
    });
    let bytes = codec.encode_as(kinds::AGENT_PROGRESS, &finished).unwrap();
    let ev = pb::thread::AgentProgressEvent::decode(bytes.as_ref()).unwrap();
    assert_eq!(ev.agent_id, "sub-1");
    assert!(ev.summary.contains("done"), "{}", ev.summary);

    let spawned = RecordBody::Event(EventBody::SubagentSpawned {
        id: AgentId("sub-2".into()),
        kind: h7_backend_contract::SubagentKind::Task,
        description: "look around".into(),
        subagent_type: None,
        background: false,
        implicit: false,
    });
    let ev = pb::thread::AgentProgressEvent::decode(
        codec
            .encode_as(kinds::AGENT_PROGRESS, &spawned)
            .unwrap()
            .as_ref(),
    )
    .unwrap();
    assert_eq!(ev.agent_id, "sub-2");
    assert!(ev.summary.contains("look around"), "{}", ev.summary);

    // Everywhere else `encode_as` is `encode`.
    let child: Address = "h7://you/laptop/thread/1/agent/a".parse().unwrap();
    let ended = RecordBody::AgentEnded {
        child,
        status: SubagentStatus::Stopped,
        result: "r".into(),
    };
    assert_eq!(
        codec.encode_as(kinds::AGENT_ENDED, &ended).unwrap(),
        codec.encode(&ended).unwrap()
    );
}
