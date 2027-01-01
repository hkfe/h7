#![allow(clippy::unwrap_used, clippy::expect_used)]

use h7_backend_acp::{AcpBackend, AcpDriver};
use h7_backend_contract::{Approval, Backend, EventBody, TurnStatus};
use h7_backend_runtime::{CliDriver, DriverError, Input, Reaction, RpcOutbox, SessionStart};
use serde_json::{Value, json};

fn start() -> SessionStart {
    let mut s = SessionStart::new("acp", "/w");
    s.program = Some("/opt/agent".into());
    s.args = vec!["--acp".into()];
    s
}

fn driver(start: &SessionStart) -> AcpDriver {
    AcpDriver::new(AcpBackend::new().unwrap().manifest(), start).unwrap()
}

fn parse(line: &str) -> Value {
    serde_json::from_str(line).unwrap()
}

fn from_agent(d: &mut AcpDriver, rpc: &mut RpcOutbox, line: Value) -> (Vec<EventBody>, Vec<Value>) {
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

fn ready(d: &mut AcpDriver, rpc: &mut RpcOutbox) -> Vec<Value> {
    let init = parse(&d.hello(rpc)[0]);
    let (_, sent) = from_agent(
        d,
        rpc,
        json!({"jsonrpc": "2.0", "id": init["id"], "result": {"protocolVersion": 1, "agentCapabilities": {"loadSession": true}}}),
    );
    let (_, after) = from_agent(
        d,
        rpc,
        json!({"jsonrpc": "2.0", "id": sent[0]["id"], "result": {"sessionId": "s-1", "modes": {"currentModeId": "default"}}}),
    );
    after
}

#[test]
fn an_acp_agent_needs_its_own_command() {
    let err = AcpDriver::new(
        AcpBackend::new().unwrap().manifest(),
        &SessionStart::new("acp", "/w"),
    )
    .err()
    .unwrap();
    assert!(matches!(err, DriverError::Setting { .. }));
    let d = driver(&start());
    let spec = d.launch().unwrap();
    assert_eq!(spec.program, std::path::PathBuf::from("/opt/agent"));
    assert_eq!(spec.args, ["--acp"]);
    assert!(d.jsonrpc_version());
}

#[test]
fn the_handshake_starts_a_new_session_and_reports_it() {
    let mut d = driver(&start());
    let mut rpc = RpcOutbox::new(true);
    let init = parse(&d.hello(&mut rpc)[0]);
    assert_eq!(init["jsonrpc"], "2.0");
    assert_eq!(init["method"], "initialize");
    assert_eq!(init["params"]["protocolVersion"], 1);
    assert_eq!(init["params"]["clientCapabilities"]["terminal"], false);
    let (_, sent) = from_agent(
        &mut d,
        &mut rpc,
        json!({"jsonrpc": "2.0", "id": init["id"], "result": {"protocolVersion": 1}}),
    );
    assert_eq!(sent[0]["method"], "session/new");
    assert_eq!(sent[0]["params"]["cwd"], "/w");
    let (events, _) = from_agent(
        &mut d,
        &mut rpc,
        json!({"jsonrpc": "2.0", "id": sent[0]["id"], "result": {"sessionId": "s-1", "models": {"currentModelId": "m1"}}}),
    );
    assert!(
        matches!(&events[0], EventBody::Started { session_id, model, .. } if session_id == "s-1" && model == "m1")
    );
    assert_eq!(d.session_id(), Some("s-1"));
}

#[test]
fn the_session_answer_reports_the_catalog_after_started() {
    let mut d = driver(&start());
    let mut rpc = RpcOutbox::new(true);
    let init = parse(&d.hello(&mut rpc)[0]);
    let (_, sent) = from_agent(
        &mut d,
        &mut rpc,
        json!({"jsonrpc": "2.0", "id": init["id"], "result": {"protocolVersion": 1}}),
    );
    let answer = json!({"jsonrpc": "2.0", "id": sent[0]["id"], "result": {"sessionId": "s-1", "models": {
        "currentModelId": "m2",
        "availableModels": [{"modelId": "m1", "name": "One"}, {"modelId": "m2", "name": "Two"}]
    }}});
    let (events, _) = from_agent(&mut d, &mut rpc, answer);
    assert!(
        matches!(&events[0], EventBody::Started { .. }),
        "{events:?}"
    );
    assert!(
        events
            .iter()
            .any(|e| matches!(e, EventBody::ModelsOffered { models } if models.len() == 2)),
        "{events:?}"
    );
    assert!(
        events
            .iter()
            .any(|e| matches!(e, EventBody::SelectionReported { model: Some(m), .. } if m == "m2")),
        "{events:?}"
    );
}

#[test]
fn a_refused_session_ends_the_turn_of_a_message_that_waits() {
    let mut d = driver(&start());
    let mut rpc = RpcOutbox::new(true);
    let init = parse(&d.hello(&mut rpc)[0]);
    let hi = Input::User {
        text: "hi".into(),
        images: vec![],
    };
    d.input(hi, &mut rpc).unwrap();
    let (events, _) = from_agent(
        &mut d,
        &mut rpc,
        json!({"jsonrpc": "2.0", "id": init["id"], "result": {"protocolVersion": 2}}),
    );
    let failed = |e: &EventBody| matches!(e, EventBody::TurnEnded { status, .. } if *status == TurnStatus::Failed);
    assert!(failed(events.last().unwrap()), "{events:?}");
}

#[test]
fn another_protocol_version_refuses_the_session() {
    let mut d = driver(&start());
    let mut rpc = RpcOutbox::new(true);
    let init = parse(&d.hello(&mut rpc)[0]);
    let (events, sent) = from_agent(
        &mut d,
        &mut rpc,
        json!({"jsonrpc": "2.0", "id": init["id"], "result": {"protocolVersion": 2}}),
    );
    assert!(sent.is_empty());
    assert!(matches!(&events[0], EventBody::Notice { .. }));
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
fn resume_loads_the_session_hiding_its_replay_or_warns_when_it_cannot() {
    let mut s = start();
    s.resume = Some("s-old".into());
    let mut d = driver(&s);
    let mut rpc = RpcOutbox::new(true);
    let init = parse(&d.hello(&mut rpc)[0]);
    let (_, sent) = from_agent(
        &mut d,
        &mut rpc,
        json!({"jsonrpc": "2.0", "id": init["id"], "result": {"protocolVersion": 1, "agentCapabilities": {"loadSession": true}}}),
    );
    assert_eq!(sent[0]["method"], "session/load");
    assert_eq!(sent[0]["params"]["sessionId"], "s-old");
    let (replayed, _) = from_agent(
        &mut d,
        &mut rpc,
        json!({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": "s-old", "update": {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "old"}}}}),
    );
    assert!(replayed.is_empty(), "{replayed:?}");
    let (events, _) = from_agent(
        &mut d,
        &mut rpc,
        json!({"jsonrpc": "2.0", "id": sent[0]["id"], "result": {}}),
    );
    assert!(matches!(&events[0], EventBody::Started { session_id, .. } if session_id == "s-old"));
    assert!(
        !events.iter().any(|e| matches!(
            e,
            EventBody::Text { .. } | EventBody::TextDelta { .. } | EventBody::TurnEnded { .. }
        )),
        "{events:?}"
    );
    // An agent that cannot load: a new session and a warning.
    let mut d = driver(&s);
    let mut rpc = RpcOutbox::new(true);
    let init = parse(&d.hello(&mut rpc)[0]);
    let (events, sent) = from_agent(
        &mut d,
        &mut rpc,
        json!({"jsonrpc": "2.0", "id": init["id"], "result": {"protocolVersion": 1}}),
    );
    assert!(matches!(&events[0], EventBody::Notice { .. }));
    assert_eq!(sent[0]["method"], "session/new");
}

#[test]
fn a_wanted_mode_is_set_before_the_first_prompt() {
    let mut s = start();
    s.mode = Some("plan".into());
    let mut d = driver(&s);
    let mut rpc = RpcOutbox::new(true);
    d.input(
        Input::User {
            text: "go".into(),
            images: vec![],
        },
        &mut rpc,
    )
    .unwrap();
    let after = ready(&mut d, &mut rpc);
    assert_eq!(after[0]["method"], "session/set_mode");
    assert_eq!(
        after[0]["params"],
        json!({"sessionId": "s-1", "modeId": "plan"})
    );
    assert_eq!(after.len(), 1, "the prompt waits for the mode");
    let (events, prompt) = from_agent(
        &mut d,
        &mut rpc,
        json!({"jsonrpc": "2.0", "id": after[0]["id"], "result": {}}),
    );
    assert!(matches!(&events[0], EventBody::ModeChanged { mode } if mode == "plan"));
    assert_eq!(prompt[0]["method"], "session/prompt");
}

#[test]
fn approvals_pick_a_one_time_option() {
    let mut d = driver(&start());
    let mut rpc = RpcOutbox::new(true);
    ready(&mut d, &mut rpc);
    let (events, _) = from_agent(
        &mut d,
        &mut rpc,
        json!({"jsonrpc": "2.0", "id": 77, "method": "session/request_permission", "params": {
            "sessionId": "s-1",
            "toolCall": {"toolCallId": "tc1", "title": "Run ls", "kind": "execute", "rawInput": {"command": "ls"}},
            "options": [{"optionId": "a1", "name": "Allow", "kind": "allow_once"}, {"optionId": "aa", "name": "Always", "kind": "allow_always"}]
        }}),
    );
    let request_id = events
        .iter()
        .find_map(|e| match e {
            EventBody::ApprovalNeeded { request_id, .. } => Some(request_id.clone()),
            _ => None,
        })
        .expect("permission asked");
    assert!(
        matches!(
            d.input(
                Input::Approval {
                    request_id: request_id.clone(),
                    approval: Approval::Deny("no".into()),
                    mode: None
                },
                &mut rpc
            ),
            Err(DriverError::Unsupported(_))
        ),
        "no one-time reject offered"
    );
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
    assert_eq!(reply["id"], 77);
    assert_eq!(
        reply["result"],
        json!({"outcome": {"outcome": "selected", "optionId": "a1"}})
    );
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
}

#[test]
fn interrupt_cancels_the_running_prompt_and_drops_the_queue() {
    let mut d = driver(&start());
    let mut rpc = RpcOutbox::new(true);
    ready(&mut d, &mut rpc);
    d.input(
        Input::User {
            text: "one".into(),
            images: vec![],
        },
        &mut rpc,
    )
    .unwrap();
    d.input(
        Input::User {
            text: "two".into(),
            images: vec![],
        },
        &mut rpc,
    )
    .unwrap();
    let reaction = d.input(Input::Interrupt, &mut rpc).unwrap();
    let cancel = parse(&reaction.lines[0]);
    assert_eq!(cancel["method"], "session/cancel");
    assert!(cancel.get("id").is_none(), "a notification");
    assert!(
        reaction.events.iter().any(|e| matches!(
            e.body,
            EventBody::TurnEnded {
                status: TurnStatus::Interrupted,
                ..
            }
        )),
        "the queued prompt is dropped as an interrupted turn"
    );
}

#[test]
fn prompts_queue_while_one_runs_and_the_parser_ends_the_turn() {
    let mut d = driver(&start());
    let mut rpc = RpcOutbox::new(true);
    ready(&mut d, &mut rpc);
    let first = parse(
        &d.input(
            Input::User {
                text: "one".into(),
                images: vec![],
            },
            &mut rpc,
        )
        .unwrap()
        .lines[0],
    );
    assert_eq!(first["method"], "session/prompt");
    assert_eq!(
        first["params"]["prompt"],
        json!([{"type": "text", "text": "one"}])
    );
    assert!(
        d.input(
            Input::User {
                text: "two".into(),
                images: vec![]
            },
            &mut rpc
        )
        .unwrap()
        .lines
        .is_empty()
    );
    let (events, next) = from_agent(
        &mut d,
        &mut rpc,
        json!({"jsonrpc": "2.0", "id": first["id"], "result": {"stopReason": "end_turn"}}),
    );
    assert!(
        events.iter().any(|e| matches!(
            e,
            EventBody::TurnEnded {
                status: TurnStatus::Completed,
                ..
            }
        )),
        "{events:?}"
    );
    assert_eq!(next[0]["method"], "session/prompt");
    assert_eq!(
        next[0]["params"]["prompt"],
        json!([{"type": "text", "text": "two"}])
    );
    // Its first word can take long.
    assert_eq!(events.last(), Some(&EventBody::TurnStarted));
}

/// An agent's config options: a model and a mode, as ACP's
/// `session/new` answer carries them.
fn config_options() -> Value {
    json!([
        {"id": "model", "name": "Model", "category": "model", "type": "select", "currentValue": "m1",
         "options": [{"value": "m1", "name": "One"}, {"value": "m2", "name": "Two"}]},
        {"id": "agent-mode", "name": "Mode", "category": "mode", "type": "select", "currentValue": "ask",
         "options": [{"value": "ask", "name": "Ask"}, {"value": "code", "name": "Code"}]}
    ])
}

/// A session whose agent answered `session/new` with config options;
/// the lines it sent after.
fn ready_with_options(d: &mut AcpDriver, rpc: &mut RpcOutbox) -> (Vec<EventBody>, Vec<Value>) {
    let init = parse(&d.hello(rpc)[0]);
    let (_, sent) = from_agent(
        d,
        rpc,
        json!({"jsonrpc": "2.0", "id": init["id"], "result": {"protocolVersion": 1}}),
    );
    from_agent(
        d,
        rpc,
        json!({"jsonrpc": "2.0", "id": sent[0]["id"], "result": {"sessionId": "s-1", "configOptions": config_options()}}),
    )
}

#[test]
fn an_agent_with_config_options_starts_with_their_current_model_and_mode() {
    let mut d = driver(&start());
    let mut rpc = RpcOutbox::new(true);
    let (events, _) = ready_with_options(&mut d, &mut rpc);
    assert!(
        matches!(&events[0], EventBody::Started { model, mode, .. } if model == "m1" && mode == "ask"),
        "{events:?}"
    );
}

#[test]
fn model_and_mode_go_through_the_agents_config_options_when_it_has_them() {
    let mut s = start();
    s.model = Some("m2".into());
    s.mode = Some("code".into());
    let mut d = driver(&s);
    let mut rpc = RpcOutbox::new(true);
    let (_, after) = ready_with_options(&mut d, &mut rpc);
    let methods: Vec<&Value> = after.iter().map(|l| &l["method"]).collect();
    assert_eq!(
        methods,
        ["session/set_config_option", "session/set_config_option"]
    );
    assert_eq!(
        after[0]["params"],
        json!({"sessionId": "s-1", "configId": "model", "value": "m2"})
    );
    assert_eq!(
        after[1]["params"],
        json!({"sessionId": "s-1", "configId": "agent-mode", "value": "code"})
    );
    // The answer carries every option again: the catalog follows it,
    // under H7's own name for the mode.
    let mut options = config_options();
    options[1]["currentValue"] = json!("code");
    let (events, _) = from_agent(
        &mut d,
        &mut rpc,
        json!({"jsonrpc": "2.0", "id": after[1]["id"], "result": {"configOptions": options}}),
    );
    assert!(
        events
            .iter()
            .any(|e| matches!(e, EventBody::SelectionReported { options, .. }
            if options.get("mode").map(String::as_str) == Some("code"))),
        "{events:?}"
    );
    assert!(
        events
            .iter()
            .any(|e| matches!(e, EventBody::ModeChanged { mode } if mode == "code")),
        "{events:?}"
    );
    // Live, too.
    let set = d
        .input(Input::SetModel { model: "m1".into() }, &mut rpc)
        .unwrap();
    let line = parse(&set.lines[0]);
    assert_eq!(line["method"], "session/set_config_option");
    assert_eq!(
        line["params"],
        json!({"sessionId": "s-1", "configId": "model", "value": "m1"})
    );
}

#[test]
fn an_agent_without_config_options_keeps_the_older_calls() {
    let mut d = driver(&start());
    let mut rpc = RpcOutbox::new(true);
    ready(&mut d, &mut rpc);
    let set = d
        .input(
            Input::SetMode {
                mode: "plan".into(),
            },
            &mut rpc,
        )
        .unwrap();
    let line = parse(&set.lines[0]);
    assert_eq!(line["method"], "session/set_mode");
    assert_eq!(
        line["params"],
        json!({"sessionId": "s-1", "modeId": "plan"})
    );
}
