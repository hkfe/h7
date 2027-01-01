#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::BTreeMap;
use std::sync::Arc;

use h7_backend_contract::{
    AgentId, BackendEvent, EventBody, Level, Limits, Question, QuestionOption, SubagentKind,
    SubagentStatus, SubagentSupport, TurnStatus, Usage,
};
use h7_backend_runtime::NoTaint;
use h7_backend_runtime::codec::EntryCodec;
use h7_backend_runtime::mirror::{Mirror, RecordBody, Routed, kinds};
use h7_backend_runtime::record::Recorder;
use h7_backend_runtime::testing::MemStore;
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
    // No `RecordBody` encodes `file_diff`: Plan 9 writes those entries
    // itself. Listed so the kind name stays a schema event.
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
fn limits_say_that_turns_go_on_with_paid_extra_usage() {
    for paid_extra in [true, false] {
        let body = RecordBody::Event(EventBody::Limits(Limits {
            paid_extra,
            ..Limits::default()
        }));
        let bytes = SchemaCodec::new().encode(&body).unwrap();
        let ev = pb::thread::LimitsEvent::decode(bytes.as_ref()).unwrap();
        assert_eq!(ev.paid_extra, paid_extra.then_some(true));
    }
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
        EventBody::CommandsOffered {
            commands: Vec::new(),
        },
        EventBody::SelectionReported {
            model: None,
            options: BTreeMap::new(),
        },
    ] {
        assert!(
            codec.encode(&RecordBody::Event(body.clone())).is_err(),
            "{body:?}"
        );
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

fn addr(path: &str) -> Address {
    format!("h7://you/laptop/thread/1/{path}").parse().unwrap()
}

/// Every logged body, with the kind the mirror (or the thread actor) stores
/// it under and a check that decodes the stored bytes as the message the
/// schema names for that kind.
type Check = fn(&[u8]) -> bool;

fn row(kind: &'static str, body: RecordBody, check: Check) -> (&'static str, RecordBody, Check) {
    (kind, body, check)
}

fn table() -> Vec<(&'static str, RecordBody, Check)> {
    use pb::thread as t;
    let ev = RecordBody::Event;
    vec![
        row(
            kinds::SESSION_STARTED,
            ev(EventBody::Started {
                session_id: "s1".into(),
                model: "m".into(),
                cwd: "/w".into(),
                mode: "default".into(),
                tools: vec!["Bash".into()],
                mcp_servers: Vec::new(),
                slash_commands: Vec::new(),
                resumed: None,
            }),
            |b| t::SessionStartedEvent::decode(b).is_ok_and(|e| e.session_id == "s1"),
        ),
        row(kinds::TURN_STARTED, ev(EventBody::TurnStarted), |b| {
            t::TurnStartedEvent::decode(b).is_ok()
        }),
        row(
            kinds::TURN_ENDED,
            ev(EventBody::TurnEnded {
                status: TurnStatus::Failed,
                usage: Usage::default(),
                context_tokens: 1,
                context_window: 2,
                cost_usd: None,
                duration_ms: 77,
            }),
            |b| t::TurnEndedEvent::decode(b).is_ok_and(|e| e.duration_ms == 77),
        ),
        row(
            kinds::TEXT,
            ev(EventBody::Text {
                text: "hello".into(),
            }),
            |b| t::TextEvent::decode(b).is_ok_and(|e| e.text == "hello"),
        ),
        row(
            kinds::THINKING,
            ev(EventBody::Thinking { text: "hmm".into() }),
            |b| t::ThinkingEvent::decode(b).is_ok_and(|e| e.text == "hmm"),
        ),
        row(
            kinds::TOOL_CALL,
            ev(EventBody::ToolCall {
                id: "t1".into(),
                name: "Bash".into(),
                input: json!({}),
            }),
            |b| t::ToolCallEvent::decode(b).is_ok_and(|e| e.name == "Bash"),
        ),
        row(
            kinds::TOOL_RESULT,
            ev(EventBody::ToolResult {
                id: "t1".into(),
                output: "out".into(),
                is_error: true,
            }),
            |b| t::ToolResultEvent::decode(b).is_ok_and(|e| e.is_error && e.output == "out"),
        ),
        row(
            kinds::APPROVAL_NEEDED,
            ev(EventBody::ApprovalNeeded {
                request_id: "r1".into(),
                tool: "Write".into(),
                input: json!({}),
                tool_use_id: None,
            }),
            |b| t::ApprovalNeededEvent::decode(b).is_ok_and(|e| e.tool == "Write"),
        ),
        row(
            kinds::QUESTION,
            ev(EventBody::Question {
                request_id: "r2".into(),
                questions: vec![Question {
                    question: "which?".into(),
                    header: "h".into(),
                    multi_select: false,
                    options: vec![QuestionOption {
                        label: "a".into(),
                        description: "d".into(),
                    }],
                }],
                input: json!({}),
                tool_use_id: None,
            }),
            |b| {
                t::QuestionEvent::decode(b)
                    .is_ok_and(|e| e.questions.first().is_some_and(|q| q.options.len() == 1))
            },
        ),
        row(
            kinds::APPROVAL_CANCELLED,
            ev(EventBody::ApprovalCancelled {
                request_id: "r3".into(),
            }),
            |b| t::ApprovalCancelledEvent::decode(b).is_ok_and(|e| e.request_id == "r3"),
        ),
        row(
            kinds::TASK_ENDED,
            ev(EventBody::TaskEnded {
                task_id: "k1".into(),
                tool_use_id: None,
                status: "done".into(),
                summary: "s".into(),
            }),
            |b| t::TaskEndedEvent::decode(b).is_ok_and(|e| e.task_id == "k1"),
        ),
        row(
            kinds::AGENT_STARTED,
            RecordBody::AgentStarted {
                child: addr("agent/a"),
                parent: addr("agent/root"),
                kind: SubagentKind::Workflow,
                description: "d".into(),
                subagent_type: None,
                background: true,
                implicit: false,
                opaque: false,
            },
            |b| {
                t::AgentStartedEvent::decode(b)
                    .is_ok_and(|e| e.kind == t::AgentKind::Workflow as i32 && e.background)
            },
        ),
        row(
            kinds::AGENT_PROGRESS,
            ev(EventBody::SubagentProgress {
                id: AgentId::new("a"),
                summary: "half".into(),
            }),
            |b| t::AgentProgressEvent::decode(b).is_ok_and(|e| e.summary == "half"),
        ),
        row(
            kinds::AGENT_ENDED,
            RecordBody::AgentEnded {
                child: addr("agent/a"),
                status: SubagentStatus::Interrupted,
                result: "r".into(),
            },
            |b| {
                t::AgentEndedEvent::decode(b)
                    .is_ok_and(|e| e.status == t::AgentStatus::Interrupted as i32)
            },
        ),
        row(
            kinds::AGENT_USAGE,
            ev(EventBody::SubagentUsage {
                id: AgentId::new("a"),
                total_tokens: 900,
                duration_ms: 5,
            }),
            |b| t::AgentUsageEvent::decode(b).is_ok_and(|e| e.total_tokens == 900),
        ),
        row(
            kinds::AGENT_REOPENED,
            RecordBody::AgentReopened {
                child: addr("agent/b"),
            },
            |b| t::AgentReopenedEvent::decode(b).is_ok_and(|e| e.child.ends_with("agent/b")),
        ),
        row(
            kinds::USAGE,
            ev(EventBody::Usage { output_tokens: 42 }),
            |b| t::UsageEvent::decode(b).is_ok_and(|e| e.output_tokens == 42),
        ),
        row(
            kinds::LIMITS,
            ev(EventBody::Limits(Limits {
                session: Some(0.25),
                weekly: None,
                resets_at_ms: Some(9),
                limited: true,
                paid_extra: false,
            })),
            |b| {
                t::LimitsEvent::decode(b)
                    .is_ok_and(|e| e.limited && e.resets_at_ms == Some(9) && e.paid_extra.is_none())
            },
        ),
        row(
            kinds::COMPACTED,
            ev(EventBody::Compacted {
                pre_tokens: 10,
                post_tokens: 3,
            }),
            |b| t::CompactedEvent::decode(b).is_ok_and(|e| e.post_tokens == 3),
        ),
        row(
            kinds::MODEL_CHANGED,
            ev(EventBody::ModelChanged {
                model: "opus".into(),
            }),
            |b| {
                t::ModelChangedEvent::decode(b)
                    .is_ok_and(|e| e.model == "opus" && e.asked == Some(false))
            },
        ),
        row(
            kinds::MODE_CHANGED,
            ev(EventBody::ModeChanged {
                mode: "plan".into(),
            }),
            |b| t::ModeChangedEvent::decode(b).is_ok_and(|e| e.mode == "plan"),
        ),
        row(
            kinds::GOAL,
            ev(EventBody::Goal {
                condition: "c".into(),
                state: "met".into(),
                reason: None,
            }),
            |b| t::GoalEvent::decode(b).is_ok_and(|e| e.state == "met"),
        ),
        row(
            kinds::HOOK,
            ev(EventBody::Hook {
                event: "PreToolUse".into(),
                input: json!({}),
                tool_use_id: None,
            }),
            |b| t::HookEvent::decode(b).is_ok_and(|e| e.event == "PreToolUse"),
        ),
        row(
            kinds::NOTICE,
            ev(EventBody::error("x/y", "bad".into())),
            |b| t::NoticeEvent::decode(b).is_ok_and(|e| e.level == t::Level::Error as i32),
        ),
        row(
            kinds::USER_MESSAGE,
            RecordBody::UserMessage {
                text: "hi".into(),
                images: 0,
            },
            |b| t::UserMessageEvent::decode(b).is_ok_and(|e| e.text == "hi"),
        ),
        row(
            kinds::APPROVAL,
            RecordBody::Approval {
                request_id: "r1".into(),
                decision: "allow".into(),
                edited: None,
                reason: None,
                mode: None,
            },
            |b| t::ApprovalEvent::decode(b).is_ok_and(|e| e.decision == "allow"),
        ),
        row(
            kinds::ANSWER,
            RecordBody::Answer {
                request_id: "r2".into(),
                answers: BTreeMap::new(),
            },
            |b| t::AnswerEvent::decode(b).is_ok_and(|e| e.request_id == "r2"),
        ),
    ]
}

/// What is written for a kind decodes as that kind's schema message, for
/// every logged body (review item: encode and kind must agree).
#[test]
fn every_logged_body_decodes_as_its_kinds_message() {
    let codec = SchemaCodec::new();
    let rows = table();
    // Every kind but `file_diff` (Plan 9 encodes it) has a row.
    assert_eq!(rows.len(), ALL_KINDS.len() - 1);
    for (kind, body, check) in rows {
        assert!(
            registry::event_by_log_kind(&codec.kind(kind)).is_some(),
            "{kind} has no schema event"
        );
        let bytes = codec.encode_as(kind, &body).unwrap();
        assert!(
            check(bytes.as_ref()),
            "{kind}: stored bytes do not decode as its message"
        );
        assert_eq!(bytes, codec.encode(&body).unwrap(), "{kind}");
    }
}

/// A body stored under a kind that is not its own (and is not a folded
/// subagent event) is refused instead of written as the wrong message.
#[test]
fn a_body_under_a_foreign_kind_is_refused() {
    let codec = SchemaCodec::new();
    let text = RecordBody::Event(EventBody::Text { text: "x".into() });
    assert!(codec.encode_as(kinds::TURN_ENDED, &text).is_err());
    let spawned = RecordBody::Event(EventBody::SubagentSpawned {
        id: AgentId::new("a"),
        kind: SubagentKind::Task,
        description: "d".into(),
        subagent_type: None,
        background: false,
        implicit: false,
    });
    assert!(codec.encode_as(kinds::AGENT_ENDED, &spawned).is_err());
    assert!(codec.encode_as(kinds::AGENT_PROGRESS, &spawned).is_ok());
    // Live-only bodies keep their own refusal under any kind.
    let delta = RecordBody::Event(EventBody::TextDelta { text: "x".into() });
    assert!(codec.encode_as(kinds::TEXT, &delta).is_err());
}

/// End to end through the recorder: a backend without subagent support
/// (`SubagentSupport::None`) folds subagent events under `agent_progress`.
/// Every stored entry is `thread.<kind>`, a schema event, and its payload
/// decodes as that event's message.
#[tokio::test]
async fn a_folding_mirror_stores_entries_that_decode_as_their_kind() {
    use pb::thread as t;
    let root: Address = "h7://you/laptop/thread/1".parse().unwrap();
    let mut mirror =
        Mirror::new(root.clone(), Arc::new(NoTaint)).with_support(SubagentSupport::None);
    let store = Arc::new(MemStore::default());
    let mut recorder = Recorder::new(store.clone(), Arc::new(SchemaCodec::new()), root);
    let sub = AgentId::new("toolu_1");
    let events = [
        BackendEvent::main(EventBody::SubagentSpawned {
            id: sub.clone(),
            kind: SubagentKind::Task,
            description: "look around".into(),
            subagent_type: None,
            background: false,
            implicit: false,
        }),
        BackendEvent::sub(sub.clone(), EventBody::Text { text: "x".into() }),
        BackendEvent::main(EventBody::SubagentUsage {
            id: sub.clone(),
            total_tokens: 7,
            duration_ms: 9,
        }),
        BackendEvent::main(EventBody::SubagentFinished {
            id: sub.clone(),
            status: SubagentStatus::Completed,
            result: "done".into(),
        }),
        BackendEvent::main(EventBody::TurnEnded {
            status: TurnStatus::Completed,
            usage: Usage::default(),
            context_tokens: 0,
            context_window: 0,
            cost_usd: None,
            duration_ms: 0,
        }),
    ];
    for event in events {
        for routed in mirror.route(event) {
            if matches!(routed, Routed::Log(_)) {
                recorder.record(routed, None).await.unwrap();
            }
        }
    }
    let entries = store.all();
    let mut progress = 0;
    for (_, entry) in &entries {
        assert!(
            registry::event_by_log_kind(&entry.kind).is_some(),
            "{} is not a schema event",
            entry.kind
        );
        let b = entry.payload.as_ref();
        match entry.kind.as_str() {
            "thread.agent_progress" => {
                let e = t::AgentProgressEvent::decode(b).unwrap();
                assert_eq!(e.agent_id, "toolu_1");
                assert!(!e.summary.is_empty());
                progress += 1;
            }
            "thread.agent_started" => {
                assert!(!t::AgentStartedEvent::decode(b).unwrap().child.is_empty())
            }
            "thread.agent_ended" => {
                assert!(!t::AgentEndedEvent::decode(b).unwrap().child.is_empty())
            }
            "thread.text" => assert_eq!(t::TextEvent::decode(b).unwrap().text, "x"),
            "thread.turn_ended" => assert_eq!(
                t::TurnEndedEvent::decode(b).unwrap().status,
                t::TurnStatus::Completed as i32
            ),
            other => panic!("unexpected stored kind {other}"),
        }
    }
    assert_eq!(progress, 3, "spawned, usage and finished are folded");
}

/// The view stored with a tool call and with an approval of one: what the
/// TUI's rows and cards show (`Search 'x' in src`, `Edit a.rs`).
fn stored_view(
    codec_cwd: Option<&str>,
    body: &RecordBody,
    kind: &'static str,
) -> pb::thread::ToolView {
    let codec = SchemaCodec::new();
    let bytes = match codec_cwd {
        Some(cwd) => codec.encode_in(kind, body, std::path::Path::new(cwd)),
        None => codec.encode_as(kind, body),
    }
    .unwrap();
    match kind {
        kinds::TOOL_CALL => {
            pb::thread::ToolCallEvent::decode(bytes.as_ref())
                .unwrap()
                .view
        }
        _ => {
            pb::thread::ApprovalNeededEvent::decode(bytes.as_ref())
                .unwrap()
                .view
        }
    }
    .expect("a tool call is stored with its view")
}

#[test]
fn a_tool_call_and_its_approval_say_what_they_do_with_paths_in_the_threads_folder() {
    use pb::thread::ToolKind as K;
    let call = |name: &str, input: serde_json::Value| {
        RecordBody::Event(EventBody::ToolCall {
            id: "t1".into(),
            name: name.into(),
            input,
        })
    };
    let ask = |name: &str, input: serde_json::Value| {
        RecordBody::Event(EventBody::ApprovalNeeded {
            request_id: "r1".into(),
            tool: name.into(),
            input,
            tool_use_id: Some("t1".into()),
        })
    };
    let cases = [
        (
            Some("/w"),
            call("Grep", json!({"pattern": "x", "path": "/w/src"})),
            kinds::TOOL_CALL,
            (K::Look, "Search", "'x' in src", "Search 'x' in src"),
        ),
        (
            Some("/w"),
            ask("Edit", json!({"file_path": "/w/foo.rs"})),
            kinds::APPROVAL_NEEDED,
            (K::Edit, "Edit", "foo.rs", "Edit foo.rs"),
        ),
        (
            Some("/w"),
            call("Bash", json!({"command": "cargo test"})),
            kinds::TOOL_CALL,
            (K::Run, "Run", "cargo test", "Run cargo test"),
        ),
        // No folder known: the path is shown whole.
        (
            None,
            call("Read", json!({"file_path": "/w/src/lib.rs"})),
            kinds::TOOL_CALL,
            (K::Look, "Read", "/w/src/lib.rs", "Read /w/src/lib.rs"),
        ),
    ];
    for (cwd, body, kind, (k, verb, target, summary)) in cases {
        let v = stored_view(cwd, &body, kind);
        assert_eq!(
            (
                v.kind,
                v.verb.as_str(),
                v.target.as_str(),
                v.summary.as_str()
            ),
            (k as i32, verb, target, summary),
            "{body:?}"
        );
    }
}

#[tokio::test]
async fn a_recorder_given_the_sessions_folder_stores_tool_paths_relative_to_it() {
    let root: Address = "h7://you/laptop/thread/1".parse().unwrap();
    let store = Arc::new(MemStore::default());
    let mut recorder =
        Recorder::new(store.clone(), Arc::new(SchemaCodec::new()), root.clone()).with_cwd("/w");
    let body = RecordBody::Event(EventBody::ToolCall {
        id: "t1".into(),
        name: "Edit".into(),
        input: json!({"file_path": "/w/foo.rs"}),
    });
    let record = h7_backend_runtime::mirror::Record {
        thread: root,
        kind: kinds::TOOL_CALL,
        body,
        taint: 0,
    };
    recorder.record(Routed::Log(record), None).await.unwrap();
    let entries = store.all();
    let (_, entry) = entries.first().expect("the call is stored");
    let view = pb::thread::ToolCallEvent::decode(entry.payload.as_ref())
        .unwrap()
        .view
        .unwrap();
    assert_eq!(view.summary, "Edit foo.rs");
}

fn work_route() -> h7_backend_runtime::SessionRoute {
    h7_backend_runtime::SessionRoute {
        backend: "codex".into(),
        model: Some("gpt-5".into()),
        account: Some("work".into()),
    }
}

fn on(kind: &'static str, body: EventBody, route: &h7_backend_runtime::SessionRoute) -> Vec<u8> {
    SchemaCodec::new()
        .encode_on(
            kind,
            &RecordBody::Event(body),
            std::path::Path::new("/w"),
            route,
        )
        .unwrap()
        .to_vec()
}

#[test]
fn agent_entries_carry_the_route_that_wrote_them_and_a_turn_start_its_route() {
    use pb::thread as t;
    let r = work_route();
    let want = Some(t::Route {
        backend: "codex".into(),
        model: Some("gpt-5".into()),
        account: Some("work".into()),
    });
    let text = EventBody::Text { text: "x".into() };
    let b = on(kinds::TEXT, text.clone(), &r);
    assert_eq!(t::TextEvent::decode(b.as_slice()).unwrap().origin, want);
    let b = on(
        kinds::THINKING,
        EventBody::Thinking { text: "y".into() },
        &r,
    );
    assert_eq!(t::ThinkingEvent::decode(b.as_slice()).unwrap().origin, want);
    let call = EventBody::ToolCall {
        id: "t1".into(),
        name: "Bash".into(),
        input: json!({"command": "ls"}),
    };
    let b = on(kinds::TOOL_CALL, call, &r);
    let ev = t::ToolCallEvent::decode(b.as_slice()).unwrap();
    assert_eq!(ev.origin, want);
    assert!(ev.view.is_some(), "the view is still written");
    let result = EventBody::ToolResult {
        id: "t1".into(),
        output: "ok".into(),
        is_error: false,
    };
    let b = on(kinds::TOOL_RESULT, result, &r);
    assert_eq!(
        t::ToolResultEvent::decode(b.as_slice()).unwrap().origin,
        want
    );
    let b = on(kinds::TURN_STARTED, EventBody::TurnStarted, &r);
    let ev = t::TurnStartedEvent::decode(b.as_slice()).unwrap();
    assert_eq!((ev.route, ev.purpose), (want, None));
    // With no route known, nothing is stamped.
    let b = SchemaCodec::new()
        .encode_in(
            kinds::TEXT,
            &RecordBody::Event(text),
            std::path::Path::new("/w"),
        )
        .unwrap();
    assert_eq!(t::TextEvent::decode(b.as_ref()).unwrap().origin, None);
}

#[test]
fn a_coded_notice_carries_its_problem_from_its_backend() {
    use pb::thread as t;
    let limited = EventBody::Notice {
        level: Level::Error,
        code: Some("h7/backend_limited".into()),
        text: "the plan limit is hit".into(),
        cause: Some("usage report".into()),
        next: None,
    };
    let b = on(kinds::NOTICE, limited.clone(), &work_route());
    let ev = t::NoticeEvent::decode(b.as_slice()).unwrap();
    // The old field keeps a renamed code's old name; the envelope has the new.
    assert_eq!(ev.code.as_deref(), Some("h7/limited"));
    let p = ev.problem.expect("a coded notice carries problem");
    assert_eq!(
        (p.code.as_str(), p.from.as_str(), p.cause.as_deref()),
        ("h7/backend_limited", "backend:codex", Some("usage report"))
    );
    // With no route known, the server raised it.
    let b = SchemaCodec::new()
        .encode(&RecordBody::Event(limited))
        .unwrap();
    let ev = t::NoticeEvent::decode(b.as_ref()).unwrap();
    assert_eq!(ev.problem.unwrap().from, "server");
    // A notice with no code has no envelope.
    let plain = EventBody::Notice {
        level: Level::Info,
        code: None,
        text: "t".into(),
        cause: None,
        next: None,
    };
    let b = on(kinds::NOTICE, plain, &work_route());
    assert!(
        t::NoticeEvent::decode(b.as_slice())
            .unwrap()
            .problem
            .is_none()
    );
}

#[test]
fn a_summary_turn_starts_with_its_route_and_purpose_summary() {
    use pb::thread as t;
    let codec = SchemaCodec::new();
    let b = codec
        .encode_on(
            kinds::TURN_STARTED,
            &RecordBody::SummaryTurn,
            std::path::Path::new("/w"),
            &work_route(),
        )
        .unwrap();
    let ev = t::TurnStartedEvent::decode(b.as_ref()).unwrap();
    assert_eq!(ev.purpose, Some(t::TurnPurpose::Summary as i32));
    assert_eq!(ev.route.unwrap().backend, "codex");
    assert_eq!(codec.kind(kinds::TURN_STARTED), "thread.turn_started");
}

#[test]
fn entries_that_are_not_an_agents_are_written_as_before() {
    let codec = SchemaCodec::new();
    let r = work_route();
    let cwd = std::path::Path::new("/w");
    let bodies = [
        (
            kinds::TURN_ENDED,
            RecordBody::Event(EventBody::TurnEnded {
                status: TurnStatus::Completed,
                usage: Usage::default(),
                context_tokens: 1,
                context_window: 2,
                cost_usd: None,
                duration_ms: 3,
            }),
        ),
        (
            kinds::MODEL_CHANGED,
            RecordBody::Event(EventBody::ModelChanged { model: "m".into() }),
        ),
        (
            kinds::USER_MESSAGE,
            RecordBody::UserMessage {
                text: "hi".into(),
                images: 0,
            },
        ),
    ];
    for (kind, body) in bodies {
        assert_eq!(
            codec.encode_on(kind, &body, cwd, &r).unwrap(),
            codec.encode_in(kind, &body, cwd).unwrap(),
            "{kind}"
        );
    }
}

fn started(resumed: Option<bool>) -> EventBody {
    EventBody::Started {
        session_id: "s1".into(),
        model: "gpt-5".into(),
        cwd: "/w".into(),
        mode: "default".into(),
        tools: Vec::new(),
        mcp_servers: Vec::new(),
        slash_commands: Vec::new(),
        resumed,
    }
}

#[test]
fn a_session_start_says_its_backend_account_and_whether_it_resumed() {
    use pb::thread::SessionStartedEvent as S;
    let b = on(kinds::SESSION_STARTED, started(Some(true)), &work_route());
    let ev = S::decode(b.as_slice()).unwrap();
    assert_eq!(
        (ev.backend.as_deref(), ev.account.as_deref(), ev.resumed),
        (Some("codex"), Some("work"), Some(true))
    );
    // The default login names no account; a resume that failed says so.
    let mut default_login = work_route();
    default_login.account = None;
    let b = on(kinds::SESSION_STARTED, started(Some(false)), &default_login);
    let ev = S::decode(b.as_slice()).unwrap();
    assert_eq!(
        (ev.backend.as_deref(), ev.account, ev.resumed),
        (Some("codex"), None, Some(false))
    );
    // A driver that cannot tell leaves `resumed` unset.
    let b = on(kinds::SESSION_STARTED, started(None), &work_route());
    assert_eq!(S::decode(b.as_slice()).unwrap().resumed, None);
}
