//! The fake backend keeps the backend contract, and does what its scripts say.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use h7_backend_contract::rpc::{RpcError, RpcId, RpcResponse};
use h7_backend_contract::testing::*;
use h7_backend_contract::*;
use serde_json::json;

/// A turn with every kind of event body, after the events that open none.
fn every_kind() -> Script {
    Script::new()
        .event(EventBody::Started {
            session_id: "s1".into(),
            model: "m".into(),
            cwd: "/w".into(),
            mode: "default".into(),
            tools: vec!["Read".into()],
            mcp_servers: vec![],
            slash_commands: vec!["review".into()],
        })
        .event(EventBody::ModelsOffered {
            models: vec![ModelInfo {
                id: "m".into(),
                ..ModelInfo::default()
            }],
        })
        .event(EventBody::notice("hello".into()))
        .event(EventBody::TurnStarted)
        .event(EventBody::TextDelta { text: "he".into() })
        .text("hello")
        .thinking("hmm")
        .tool_call("t1", "Bash", json!({"command": "ls"}))
        .event(EventBody::ToolOutput {
            id: "t1".into(),
            text: "a\n".into(),
        })
        .tool_result("t1", "a", false)
        .approval("r1", "Bash", json!({"command": "rm a"}))
        .event(EventBody::ApprovalCancelled {
            request_id: "r1".into(),
        })
        .question("q1", "go on?")
        .event(EventBody::TaskEnded {
            task_id: "b1".into(),
            tool_use_id: None,
            status: "completed".into(),
            summary: "done".into(),
        })
        .event(EventBody::Limits(Limits {
            session: Some(0.5),
            weekly: None,
            resets_at_ms: None,
            limited: false,
        }))
        .event(EventBody::Compacted {
            pre_tokens: 10,
            post_tokens: 2,
        })
        .event(EventBody::ModelChanged { model: "n".into() })
        .event(EventBody::ModeChanged {
            mode: "plan".into(),
        })
        .event(EventBody::Goal {
            condition: "tests pass".into(),
            state: "set".into(),
            reason: None,
        })
        .event(EventBody::Hook {
            event: "PreToolUse".into(),
            input: json!({}),
            tool_use_id: Some("t1".into()),
        })
        .event(EventBody::warn(codes::DECLINED, "declined".into()))
        .usage(5)
        .turn_end(TurnStatus::Completed)
}

/// A turn with a subagent, which has one of its own.
fn subagents() -> Script {
    Script::new()
        .text("delegating")
        .subagent(
            "a1",
            Script::new()
                .text("child")
                .event(EventBody::SubagentProgress {
                    id: AgentId::new("a1"),
                    summary: "half way".into(),
                })
                .tool_call("t2", "Read", json!({"path": "x"}))
                .tool_result("t2", "x", false)
                .subagent("a2", Script::new().text("grandchild")),
        )
        .text("back")
        .turn_end(TurnStatus::Completed)
}

/// Replies and responses inside a turn, then a turn that fails.
fn replies() -> Script {
    Script::new()
        .reply(&rpc::response(&RpcId::Num(1), json!({}), true))
        .text("asked")
        .response_ok(RpcId::Num(7), json!({"ok": true}))
        .response_err(RpcId::Str("x".into()), -32000, "no")
        .turn_end(TurnStatus::Interrupted)
        .text("again")
        .event(EventBody::error(codes::TURN_FAILED, "it broke".into()))
        .turn_end(TurnStatus::Failed)
}

backend_contract_suite!(
    fake_backend_contract,
    make = |options: &ParserOptions| fake_backend().parser(options).unwrap(),
    fixtures = [
        ("every kind", every_kind().bytes()),
        ("subagents", subagents().bytes()),
        ("replies", replies().bytes()),
        (
            "junk mid-turn",
            Script::new()
                .text("a")
                .junk()
                .turn_end(TurnStatus::Completed)
                .bytes()
        ),
        (
            "a mode change only",
            Script::new()
                .event(EventBody::ModeChanged {
                    mode: "plan".into()
                })
                .bytes()
        ),
        (
            "ends mid-turn",
            Script::new()
                .text("a")
                .tool_call("t1", "Read", json!({}))
                .bytes()
        ),
    ],
    eof = Eof::FailsOpenTurn,
    oversize = |options: &ParserOptions, max: usize| {
        fake_backend().with_max_line(max).parser(options).unwrap()
    },
);

#[test]
fn a_script_reads_back_as_its_events_with_turn_starts_added() {
    for script in [every_kind(), subagents()] {
        let events = replay(&mut fake_backend().lines(), &script.bytes(), 4096);
        assert_eq!(events, TurnGate::default().pass(script.events()));
    }
}

#[test]
fn replies_and_responses_are_handed_over_in_order() {
    let mut parser = fake_backend().lines();
    let script = Script::new()
        .reply("first")
        .response_ok(RpcId::Num(1), json!({"a": 1}))
        .response_err(RpcId::Str("two".into()), -32000, "no")
        .reply("second");
    assert_eq!(parser.feed(&script.bytes()), Vec::<BackendEvent>::new());
    assert_eq!(parser.take_replies(), ["first", "second"]);
    assert_eq!(
        parser.take_responses(),
        [
            RpcResponse {
                id: RpcId::Num(1),
                result: Ok(json!({"a": 1})),
            },
            RpcResponse {
                id: RpcId::Str("two".into()),
                result: Err(RpcError {
                    code: -32000,
                    message: "no".into(),
                    data: None,
                }),
            },
        ]
    );
    assert_eq!(parser.take_replies(), Vec::<String>::new());
    assert_eq!(parser.take_responses(), Vec::<RpcResponse>::new());
}

#[test]
fn a_line_that_is_not_a_fake_line_is_one_bad_line() {
    for line in [
        "",
        JUNK,
        "[1, 2]",
        r#"{"reply": 5}"#,
        r#"{"response": {"method": "ping"}}"#,
        r#"{"response": {"id": 1}}"#,
        r#"{"type": "no_such_event"}"#,
        r#"{"type": "text"}"#,
    ] {
        let events = fake_backend().lines().feed(format!("{line}\n").as_bytes());
        assert!(
            matches!(
                &events[..],
                [BackendEvent {
                    agent: None,
                    body: EventBody::Notice { level: Level::Warn, code: Some(code), .. },
                }] if code == codes::BAD_LINE
            ),
            "{line:?}: {events:?}"
        );
    }
}

#[test]
fn output_ending_mid_turn_fails_it_with_an_error_notice() {
    let bytes = Script::new().text("a").bytes();
    let events = replay(&mut fake_backend().lines(), &bytes, 4096);
    let tail: Vec<_> = events[2..].iter().map(|e| &e.body).collect();
    assert!(
        matches!(
            &tail[..],
            [
                EventBody::Notice { level: Level::Error, code: Some(code), .. },
                EventBody::TurnEnded { status: TurnStatus::Failed, .. },
            ] if code == codes::TURN_FAILED
        ),
        "{events:?}"
    );
}

#[test]
fn a_fake_agent_answers_each_input_with_the_next_turn() {
    let first = Script::new().text("one").turn_end(TurnStatus::Completed);
    let second = Script::new().text("two").turn_end(TurnStatus::Completed);
    let mut agent = FakeAgent::new([first.clone(), second.clone()]);
    assert_eq!(agent.answer("a"), first.bytes());
    assert_eq!(agent.answer("b"), second.bytes());
    assert_eq!(agent.answer("c"), Vec::<u8>::new());
    assert_eq!(agent.inputs(), ["a", "b", "c"]);
    assert_eq!(agent.turns_left(), 0);
}
