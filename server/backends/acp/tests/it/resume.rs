//! Whether an ACP session resumed the chat it was asked for, from
//! `session/load`, for the generic agent and the Gemini and OpenCode
//! presets. The agent messages are synthetic, as every ACP exchange here
//! (see `tests/fixtures/acp-v1/README.md`).

#![allow(clippy::unwrap_used, clippy::expect_used)]

use h7_backend_acp::{AcpBackend, AcpDriver};
use h7_backend_contract::{Backend, EventBody};
use h7_backend_runtime::{CliDriver, Reaction, RpcOutbox, SessionStart};
use serde_json::{Value, json};

fn parse(line: &str) -> Value {
    serde_json::from_str(line).unwrap()
}

/// The agent's answer to `request`: its result, or an error.
fn answer(
    d: &mut AcpDriver,
    rpc: &mut RpcOutbox,
    request: &Value,
    result: Result<Value, &str>,
) -> (Vec<EventBody>, Vec<Value>) {
    let line = match result {
        Ok(result) => json!({"jsonrpc": "2.0", "id": request["id"], "result": result}),
        Err(message) => json!({"jsonrpc": "2.0", "id": request["id"],
                               "error": {"code": -32002, "message": message}}),
    };
    let mut events: Vec<EventBody> = (d.feed(format!("{line}\n").as_bytes()).into_iter())
        .map(|e| e.body)
        .collect();
    let mut lines = Vec::new();
    for response in d.take_responses() {
        let sent = rpc.resolve(&response).expect("an answer to H7's request");
        let Reaction {
            events: more,
            lines: out,
        } = d.on_response(sent, response, rpc);
        events.extend(more.into_iter().map(|e| e.body));
        lines.extend(out.iter().map(|l| parse(l)));
    }
    (events, lines)
}

/// How a session request goes.
#[derive(Clone, Copy)]
enum Load {
    /// The agent cannot load a chat.
    Unable,
    Works,
    Fails,
}

/// The `resumed` of the session `start` opens on `backend`.
fn resumed(backend: &AcpBackend, start: &SessionStart, load: Load) -> Option<bool> {
    let mut d = AcpDriver::new(backend.manifest(), start).unwrap();
    let mut rpc = RpcOutbox::new(true);
    let init = parse(&d.hello(&mut rpc)[0]);
    let can_load = !matches!(load, Load::Unable);
    let caps = json!({"protocolVersion": 1, "agentCapabilities": {"loadSession": can_load}});
    let (_, mut sent) = answer(&mut d, &mut rpc, &init, Ok(caps));
    if sent[0]["method"] == "session/load" {
        let outcome = match load {
            Load::Fails => Err("Resource not found: s-old"),
            _ => Ok(json!({})),
        };
        let (events, retry) = answer(&mut d, &mut rpc, &sent[0], outcome);
        if let Some(found) = started(&events) {
            return found;
        }
        sent = retry;
    }
    assert_eq!(sent[0]["method"], "session/new");
    let (events, _) = answer(
        &mut d,
        &mut rpc,
        &sent[0],
        Ok(json!({"sessionId": "s-new"})),
    );
    started(&events).expect("the session started")
}

fn started(events: &[EventBody]) -> Option<Option<bool>> {
    events.iter().find_map(|e| match e {
        EventBody::Started { resumed, .. } => Some(*resumed),
        _ => None,
    })
}

/// Each backend, with a start for it.
fn backends() -> Vec<(AcpBackend, SessionStart)> {
    let mut generic = SessionStart::new("acp", "/w");
    generic.program = Some("/opt/agent".into());
    vec![
        (AcpBackend::new().unwrap(), generic),
        (
            AcpBackend::gemini().unwrap(),
            SessionStart::new("gemini", "/w"),
        ),
        (
            AcpBackend::opencode().unwrap(),
            SessionStart::new("opencode", "/w"),
        ),
    ]
}

fn resuming(mut start: SessionStart, fork: bool) -> SessionStart {
    start.resume = Some("s-old".into());
    start.fork = fork;
    start
}

#[test]
fn a_new_session_asked_for_none_says_nothing() {
    for (backend, start) in backends() {
        assert_eq!(resumed(&backend, &start, Load::Works), None, "{start:?}");
    }
}

#[test]
fn a_loaded_session_is_resumed() {
    for (backend, start) in backends() {
        let start = resuming(start, false);
        assert_eq!(
            resumed(&backend, &start, Load::Works),
            Some(true),
            "{start:?}"
        );
    }
}

#[test]
fn a_load_that_fails_gives_a_new_session_that_is_not_resumed() {
    for (backend, start) in backends() {
        let start = resuming(start, false);
        assert_eq!(
            resumed(&backend, &start, Load::Fails),
            Some(false),
            "{start:?}"
        );
    }
}

#[test]
fn an_agent_that_cannot_load_or_fork_starts_a_session_that_is_not_resumed() {
    for (backend, start) in backends() {
        let plain = resuming(start.clone(), false);
        assert_eq!(
            resumed(&backend, &plain, Load::Unable),
            Some(false),
            "{plain:?}"
        );
        // ACP has no fork: a new session, with nothing of the chat.
        let fork = resuming(start, true);
        assert_eq!(
            resumed(&backend, &fork, Load::Works),
            Some(false),
            "{fork:?}"
        );
    }
}
