#![allow(clippy::unwrap_used, clippy::expect_used)]

use h7_backend_codex::{CodexBackend, CodexDriver, policy};
use h7_backend_contract::{Approval, Backend, EventBody, TurnStatus, codes};
use h7_backend_runtime::{
    CliBackend, CliDriver, DriverError, Input, Reaction, RpcOutbox, SessionStart,
};
use serde_json::{Value, json};

fn driver(start: &SessionStart) -> CodexDriver {
    CodexDriver::new(CodexBackend::new().unwrap().manifest(), start).unwrap()
}

fn parse(line: &str) -> Value {
    serde_json::from_str(line).unwrap()
}

/// What the engine does with a line from codex: feed it, then hand each
/// answer to one of H7's requests back to the driver.
fn from_codex(
    d: &mut CodexDriver,
    rpc: &mut RpcOutbox,
    line: Value,
) -> (Vec<EventBody>, Vec<Value>) {
    let mut events: Vec<EventBody> = d
        .feed(format!("{line}\n").as_bytes())
        .into_iter()
        .map(|e| e.body)
        .collect();
    let mut lines: Vec<Value> = d.take_lines().iter().map(|l| parse(l)).collect();
    for response in d.take_responses() {
        let sent = rpc
            .resolve(&response)
            .expect("an answer to a request H7 sent");
        let Reaction {
            events: more,
            lines: out,
        } = d.on_response(sent, response, rpc);
        events.extend(more.into_iter().map(|e| e.body));
        lines.extend(out.iter().map(|l| parse(l)));
    }
    (events, lines)
}

fn thread_result(id: &str, sandbox: Value) -> Value {
    json!({"thread": {"id": id}, "model": "fake-codex-model", "cwd": "/w",
           "approvalPolicy": "on-request", "approvalsReviewer": "user", "sandbox": sandbox})
}

/// Runs the handshake to a ready thread; returns the requests sent after it.
fn ready(d: &mut CodexDriver, rpc: &mut RpcOutbox) -> (Vec<EventBody>, Vec<Value>) {
    let init = parse(&d.hello(rpc)[0]);
    assert_eq!(init["method"], "initialize");
    let (_, sent) = from_codex(d, rpc, json!({"id": init["id"], "result": {}}));
    assert_eq!(sent[0]["method"], "initialized");
    let thread = &sent[1];
    from_codex(
        d,
        rpc,
        json!({"id": thread["id"], "result": thread_result("t-1", json!({"type": "readOnly", "networkAccess": false}))}),
    )
}

#[test]
fn modes_map_to_codex_policies() {
    assert_eq!(
        policy("default"),
        Some(("on-request", "read-only", "readOnly"))
    );
    assert_eq!(
        policy("plan"),
        Some(("on-request", "read-only", "readOnly"))
    );
    assert_eq!(
        policy("acceptEdits"),
        Some(("on-request", "workspace-write", "workspaceWrite"))
    );
    assert_eq!(
        policy("bypassPermissions"),
        Some(("never", "danger-full-access", "dangerFullAccess"))
    );
    assert_eq!(policy("auto"), None);
    let mut start = SessionStart::new("codex", "/w");
    start.mode = Some("auto".into());
    assert!(matches!(
        CodexDriver::new(CodexBackend::new().unwrap().manifest(), &start),
        Err(DriverError::UnknownMode { .. })
    ));
}

#[test]
fn a_new_thread_starts_reports_itself_and_asks_for_limits_and_models() {
    let mut start = SessionStart::new("codex", "/w");
    start.model = Some("gpt-x".into());
    let mut d = driver(&start);
    assert_eq!(d.args(), ["app-server"]);
    let mut rpc = RpcOutbox::new(false);
    let init = parse(&d.hello(&mut rpc)[0]);
    let (_, sent) = from_codex(&mut d, &mut rpc, json!({"id": init["id"], "result": {}}));
    assert_eq!(sent[1]["method"], "thread/start");
    assert_eq!(sent[1]["params"]["model"], "gpt-x");
    assert_eq!(sent[1]["params"]["approvalPolicy"], "on-request");
    assert_eq!(sent[1]["params"]["approvalsReviewer"], "user");
    assert_eq!(sent[1]["params"]["sandbox"], "read-only");
    let (events, after) = from_codex(
        &mut d,
        &mut rpc,
        json!({"id": sent[1]["id"], "result": thread_result("t-1", json!({"type": "readOnly", "networkAccess": false}))}),
    );
    assert!(
        matches!(&events[0], EventBody::Started { session_id, model, mode, .. } if session_id == "t-1" && model == "fake-codex-model" && mode == "default")
    );
    assert_eq!(d.thread_id(), Some("t-1"));
    let methods: Vec<&str> = after
        .iter()
        .map(|v| v["method"].as_str().unwrap())
        .collect();
    assert_eq!(methods, ["account/rateLimits/read", "model/list"]);
    // Limits and every page of models.
    let (limits, _) = from_codex(
        &mut d,
        &mut rpc,
        json!({"id": after[0]["id"], "result": {"rateLimits": {"limitId": "codex", "primary": {"usedPercent": 25, "windowDurationMins": 300}}}}),
    );
    assert!(
        matches!(limits.as_slice(), [EventBody::Limits(_)]),
        "{limits:?}"
    );
    let page = |models: Value, next: Value| json!({"data": models, "nextCursor": next});
    let (none, more) = from_codex(
        &mut d,
        &mut rpc,
        json!({"id": after[1]["id"], "result": page(json!([{"id": "gpt-x", "displayName": "GPT X"}]), json!("c2"))}),
    );
    assert!(none.is_empty());
    assert_eq!(more[0]["params"]["cursor"], "c2");
    let (offered, _) = from_codex(
        &mut d,
        &mut rpc,
        json!({"id": more[0]["id"], "result": page(json!([{"model": "gpt-y", "hidden": true, "inputModalities": ["text", "image"]}]), Value::Null)}),
    );
    match offered.as_slice() {
        [EventBody::ModelsOffered { models }] => {
            assert_eq!(
                models.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(),
                ["gpt-x", "gpt-y"]
            );
            assert_eq!(models[0].label, "GPT X");
            assert!(models[1].hidden && models[1].images);
        }
        other => panic!("{other:?}"),
    }
}

/// A driver told to go on with the chat `t-old`, and the request it sent
/// for that.
fn reopening(fork: bool) -> (CodexDriver, RpcOutbox, Value) {
    let mut start = SessionStart::new("codex", "/w");
    start.resume = Some("t-old".into());
    start.fork = fork;
    let mut d = driver(&start);
    let mut rpc = RpcOutbox::new(false);
    let init = parse(&d.hello(&mut rpc)[0]);
    let (_, mut sent) = from_codex(&mut d, &mut rpc, json!({"id": init["id"], "result": {}}));
    (d, rpc, sent.remove(1))
}

#[test]
fn resume_asks_for_the_thread_without_its_turns() {
    let (_, _, sent) = reopening(false);
    assert_eq!(sent["method"], "thread/resume");
    assert_eq!(sent["params"]["threadId"], "t-old");
    assert_eq!(sent["params"]["excludeTurns"], true);
    assert_eq!(reopening(true).2["method"], "thread/fork");
}

#[test]
fn a_chat_that_does_not_open_is_refused_and_no_new_one_is_started() {
    let cases = [
        (
            "no rollout found for thread id t-old",
            codes::SESSION_NOT_FOUND,
        ),
        ("thread not found: t-old", codes::SESSION_NOT_FOUND),
        (
            "no rollout found for thread id t-other",
            codes::BACKEND_ERROR,
        ),
        ("not logged in", codes::BACKEND_ERROR),
        (
            "failed to read thread: permission denied",
            codes::BACKEND_ERROR,
        ),
        (
            "session t-old is archived. Run `codex unarchive t-old`",
            codes::BACKEND_ERROR,
        ),
        ("unknown method", codes::BACKEND_ERROR),
    ];
    for (message, code) in cases {
        for fork in [false, true] {
            let (mut d, mut rpc, sent) = reopening(fork);
            let input = Input::User {
                text: "waits".into(),
                images: vec![],
            };
            d.input(input.clone(), &mut rpc).unwrap();
            let (events, lines) = from_codex(
                &mut d,
                &mut rpc,
                json!({"id": sent["id"], "error": {"code": -32600, "message": message}}),
            );
            assert!(lines.is_empty(), "{message}: {lines:?}");
            assert!(
                matches!(&events[0], EventBody::Notice { code: Some(got), text, .. }
                    if got == code && text.contains(message)),
                "{message}: {events:?}"
            );
            // The message that waited ends, and nothing more is taken.
            assert!(
                matches!(
                    events[1..],
                    [
                        EventBody::TurnStarted,
                        EventBody::TurnEnded {
                            status: TurnStatus::Failed,
                            ..
                        }
                    ]
                ),
                "{events:?}"
            );
            assert!(d.refused() && d.input(input, &mut rpc).is_err());
        }
    }
}

#[test]
fn a_thread_that_cannot_start_ends_the_turns_of_the_messages_that_wait() {
    let mut d = driver(&SessionStart::new("codex", "/w"));
    let mut rpc = RpcOutbox::new(false);
    let init = parse(&d.hello(&mut rpc)[0]);
    for text in ["one", "two"] {
        let input = Input::User {
            text: text.into(),
            images: vec![],
        };
        d.input(input, &mut rpc).unwrap();
    }
    let (_, sent) = from_codex(&mut d, &mut rpc, json!({"id": init["id"], "result": {}}));
    let (events, _) = from_codex(
        &mut d,
        &mut rpc,
        json!({"id": sent[1]["id"], "error": {"code": -32603, "message": "no"}}),
    );
    let failed = events.iter().filter(
        |e| matches!(e, EventBody::TurnEnded { status, .. } if *status == TurnStatus::Failed),
    );
    assert_eq!(failed.count(), 2, "{events:?}");
}

#[test]
fn a_looser_sandbox_than_asked_ends_the_session() {
    let mut d = driver(&SessionStart::new("codex", "/w"));
    let mut rpc = RpcOutbox::new(false);
    let init = parse(&d.hello(&mut rpc)[0]);
    let (_, sent) = from_codex(&mut d, &mut rpc, json!({"id": init["id"], "result": {}}));
    let (events, after) = from_codex(
        &mut d,
        &mut rpc,
        json!({"id": sent[1]["id"], "result": thread_result("t-1", json!({"type": "dangerFullAccess"}))}),
    );
    assert!(
        matches!(&events[0], EventBody::Notice { code: Some(code), .. } if code == codes::BACKEND_ERROR),
        "{events:?}"
    );
    assert!(after.is_empty());
    assert!(
        d.input(
            Input::User {
                text: "hi".into(),
                images: vec![]
            },
            &mut rpc
        )
        .is_err()
    );
}

#[test]
fn messages_wait_for_the_thread_and_carry_mode_model_and_effort_once() {
    let mut d = driver(&SessionStart::new("codex", "/w"));
    let mut rpc = RpcOutbox::new(false);
    let early = d
        .input(
            Input::User {
                text: "first".into(),
                images: vec![],
            },
            &mut rpc,
        )
        .unwrap();
    assert!(early.lines.is_empty(), "queued until the thread exists");
    let (_, after) = ready(&mut d, &mut rpc);
    let turn = after
        .iter()
        .find(|v| v["method"] == "turn/start")
        .expect("the queued message is sent");
    assert_eq!(turn["params"]["threadId"], "t-1");
    assert_eq!(
        turn["params"]["input"][0],
        json!({"type": "text", "text": "first"})
    );
    d.input(
        Input::SetModel {
            model: "gpt-y".into(),
        },
        &mut rpc,
    )
    .unwrap();
    d.input(
        Input::SetEffort {
            effort: "high".into(),
        },
        &mut rpc,
    )
    .unwrap();
    let mode = d
        .input(
            Input::SetMode {
                mode: "acceptEdits".into(),
            },
            &mut rpc,
        )
        .unwrap();
    assert!(matches!(mode.events[0].body, EventBody::ModeChanged { .. }));
    let next = parse(
        &d.input(
            Input::User {
                text: "second".into(),
                images: vec![],
            },
            &mut rpc,
        )
        .unwrap()
        .lines[0],
    );
    assert_eq!(next["params"]["model"], "gpt-y");
    assert_eq!(next["params"]["effort"], "high");
    assert_eq!(next["params"]["approvalPolicy"], "on-request");
    assert_eq!(
        next["params"]["sandboxPolicy"],
        json!({"type": "workspaceWrite"})
    );
    let third = parse(
        &d.input(
            Input::User {
                text: "third".into(),
                images: vec![],
            },
            &mut rpc,
        )
        .unwrap()
        .lines[0],
    );
    assert!(third["params"].get("model").is_none() && third["params"].get("effort").is_none());
    assert_eq!(
        third["params"]["sandboxPolicy"],
        json!({"type": "workspaceWrite"}),
        "the mode stays"
    );
}

#[test]
fn a_rejected_turn_ends_failed_and_interrupt_names_the_running_turn() {
    let mut d = driver(&SessionStart::new("codex", "/w"));
    let mut rpc = RpcOutbox::new(false);
    ready(&mut d, &mut rpc);
    let start = parse(
        &d.input(
            Input::User {
                text: "x".into(),
                images: vec![],
            },
            &mut rpc,
        )
        .unwrap()
        .lines[0],
    );
    let (events, _) = from_codex(
        &mut d,
        &mut rpc,
        json!({"id": start["id"], "error": {"code": -32600, "message": "bad turn"}}),
    );
    assert!(
        matches!(
            events.as_slice(),
            [
                EventBody::TurnStarted,
                EventBody::Notice { .. },
                EventBody::TurnEnded {
                    status: TurnStatus::Failed,
                    ..
                }
            ]
        ),
        "{events:?}"
    );
    let start = parse(
        &d.input(
            Input::User {
                text: "y".into(),
                images: vec![],
            },
            &mut rpc,
        )
        .unwrap()
        .lines[0],
    );
    // Interrupt before the turn id is known waits for it.
    assert!(
        d.input(Input::Interrupt, &mut rpc)
            .unwrap()
            .lines
            .is_empty()
    );
    let (_, sent) = from_codex(
        &mut d,
        &mut rpc,
        json!({"id": start["id"], "result": {"turn": {"id": "turn-2", "status": "inProgress"}}}),
    );
    assert_eq!(sent[0]["method"], "turn/interrupt");
    assert_eq!(
        sent[0]["params"],
        json!({"threadId": "t-1", "turnId": "turn-2"})
    );
    let again = parse(&d.input(Input::Interrupt, &mut rpc).unwrap().lines[0]);
    assert_eq!(again["params"]["turnId"], "turn-2");
}

#[test]
fn approvals_and_answers_reply_to_codexs_request() {
    let mut d = driver(&SessionStart::new("codex", "/w"));
    let mut rpc = RpcOutbox::new(false);
    ready(&mut d, &mut rpc);
    let (events, _) = from_codex(
        &mut d,
        &mut rpc,
        json!({"id": 900, "method": "item/commandExecution/requestApproval", "params": {"threadId": "t-1", "itemId": "c1", "command": "echo test", "cwd": "."}}),
    );
    let request_id = events
        .iter()
        .find_map(|e| match e {
            EventBody::ApprovalNeeded { request_id, .. } => Some(request_id.clone()),
            _ => None,
        })
        .expect("approval asked");
    assert!(matches!(
        d.input(
            Input::Approval {
                request_id: request_id.clone(),
                approval: Approval::AllowEdited(json!({})),
                mode: None
            },
            &mut rpc
        ),
        Err(DriverError::Unsupported(_))
    ));
    let reply = parse(
        &d.input(
            Input::Approval {
                request_id: request_id.clone(),
                approval: Approval::Allow,
                mode: None,
            },
            &mut rpc,
        )
        .unwrap()
        .lines[0],
    );
    assert_eq!(reply, json!({"id": 900, "result": {"decision": "accept"}}));
    assert!(matches!(
        d.input(
            Input::Approval {
                request_id,
                approval: Approval::Allow,
                mode: None
            },
            &mut rpc
        ),
        Err(DriverError::NoRequest(_))
    ));
    assert!(matches!(
        d.input(
            Input::ToolResult {
                id: "t".into(),
                output: String::new(),
                is_error: false
            },
            &mut rpc
        ),
        Err(DriverError::Unsupported(_))
    ));
}

#[test]
fn the_backend_builds_a_codex_driver() {
    let backend = CodexBackend::new().unwrap();
    assert!(CliBackend::driver(&backend, &SessionStart::new("codex", "/w")).is_ok());
}

#[test]
fn the_default_model_is_the_one_codex_marks_default() {
    let mut d = driver(&SessionStart::new("codex", "/w"));
    let mut rpc = RpcOutbox::new(false);
    let (_, after) = ready(&mut d, &mut rpc);
    assert!(matches!(
        d.input(
            Input::SetModel {
                model: "default".into()
            },
            &mut rpc
        ),
        Err(DriverError::Setting { .. })
    ));
    let list = after.iter().find(|v| v["method"] == "model/list").unwrap();
    let models = json!([{"model": "gpt-x"}, {"model": "gpt-y", "isDefault": true}]);
    from_codex(
        &mut d,
        &mut rpc,
        json!({"id": list["id"], "result": {"data": models, "nextCursor": null}}),
    );
    let set = d
        .input(
            Input::SetModel {
                model: "default".into(),
            },
            &mut rpc,
        )
        .unwrap();
    assert!(matches!(&set.events[0].body, EventBody::ModelChanged { model } if model == "gpt-y"));
    let turn = parse(
        &d.input(
            Input::User {
                text: "x".into(),
                images: vec![],
            },
            &mut rpc,
        )
        .unwrap()
        .lines[0],
    );
    assert_eq!(turn["params"]["model"], "gpt-y");
}
