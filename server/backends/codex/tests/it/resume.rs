//! Whether a Codex session resumed the thread it was asked for, from the
//! answer to `thread/resume`, `thread/fork` or `thread/start`. The answers
//! are synthetic, in the app-server shape of the other driver tests: no
//! recording of a failed resume exists.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use h7_backend_codex::{CodexBackend, CodexDriver};
use h7_backend_contract::{Backend, EventBody};
use h7_backend_runtime::{CliDriver, Reaction, RpcOutbox, SessionStart};
use serde_json::{Value, json};

fn parse(line: &str) -> Value {
    serde_json::from_str(line).unwrap()
}

/// Codex's answer to `request`: its result, or an error.
fn answer(
    d: &mut CodexDriver,
    rpc: &mut RpcOutbox,
    request: &Value,
    result: Result<Value, &str>,
) -> (Vec<EventBody>, Vec<Value>) {
    let line = match result {
        Ok(result) => json!({"id": request["id"], "result": result}),
        Err(message) => json!({"id": request["id"], "error": {"code": -32603, "message": message}}),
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

fn thread(id: &str) -> Value {
    json!({"thread": {"id": id}, "model": "gpt-x", "cwd": "/w",
           "approvalPolicy": "on-request", "approvalsReviewer": "user",
           "sandbox": {"type": "readOnly", "networkAccess": false}})
}

/// The `resumed` of the session `start` opens, with `outcome` the answer
/// to the first thread request, and a working `thread/start` after it.
fn resumed(start: &SessionStart, outcome: Result<Value, &str>) -> Option<bool> {
    let mut d = CodexDriver::new(CodexBackend::new().unwrap().manifest(), start).unwrap();
    let mut rpc = RpcOutbox::new(false);
    let init = parse(&d.hello(&mut rpc)[0]);
    let (_, sent) = answer(&mut d, &mut rpc, &init, Ok(json!({})));
    let (mut events, retry) = answer(&mut d, &mut rpc, &sent[1], outcome);
    if let Some(fresh) = retry.iter().find(|l| l["method"] == "thread/start") {
        events = answer(&mut d, &mut rpc, fresh, Ok(thread("t-new"))).0;
    }
    let started = events.iter().find_map(|e| match e {
        EventBody::Started { resumed, .. } => Some(*resumed),
        _ => None,
    });
    started.expect("the session started")
}

fn resuming(fork: bool) -> SessionStart {
    let mut start = SessionStart::new("codex", "/w");
    start.resume = Some("t-old".into());
    start.fork = fork;
    start
}

#[test]
fn a_new_thread_asked_for_none_says_nothing() {
    let start = SessionStart::new("codex", "/w");
    assert_eq!(resumed(&start, Ok(thread("t-1"))), None);
}

#[test]
fn a_thread_resumed_says_so() {
    assert_eq!(resumed(&resuming(false), Ok(thread("t-old"))), Some(true));
}

#[test]
fn a_resume_that_fails_starts_a_thread_that_is_not_resumed() {
    let failed = resumed(
        &resuming(false),
        Err("no rollout found for thread id t-old"),
    );
    assert_eq!(failed, Some(false));
}

#[test]
fn a_fork_holds_its_chat_and_a_refused_one_does_not() {
    assert_eq!(resumed(&resuming(true), Ok(thread("t-fork"))), Some(true));
    assert_eq!(resumed(&resuming(true), Err("unknown method")), Some(false));
}
