#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::time::{Duration, Instant};

use h7_backend_contract::rpc::{RpcError, RpcId, RpcResponse};
use h7_backend_runtime::RpcOutbox;
use serde_json::{Value, json};

fn parse(line: &str) -> Value {
    serde_json::from_str(line).unwrap()
}

fn ok(id: i64) -> RpcResponse {
    RpcResponse {
        id: RpcId::Num(id),
        result: Ok(json!({})),
    }
}

#[test]
fn requests_get_rising_ids_and_the_version_when_asked() {
    let mut plain = RpcOutbox::new(false);
    let (id, line) = plain.request("initialize", json!({"a": 1}));
    assert_eq!(id, RpcId::Num(1));
    assert_eq!(
        parse(&line),
        json!({"id": 1, "method": "initialize", "params": {"a": 1}})
    );
    let (second, _) = plain.request("thread/start", json!({}));
    assert_eq!(second, RpcId::Num(2));
    let mut versioned = RpcOutbox::new(true);
    let (_, line) = versioned.request("initialize", json!({}));
    assert_eq!(parse(&line)["jsonrpc"], "2.0");
    assert_eq!(
        parse(&versioned.notify("session/cancel", json!({"sessionId": "s"}))),
        json!({"jsonrpc": "2.0", "method": "session/cancel", "params": {"sessionId": "s"}})
    );
    assert!(
        parse(&plain.notify("initialized", json!({})))
            .get("id")
            .is_none()
    );
}

#[test]
fn a_response_resolves_its_request_once() {
    let mut rpc = RpcOutbox::new(false);
    rpc.request("a", json!({}));
    rpc.request_tagged("b", json!({}), "plan");
    assert_eq!(rpc.pending(), 2);
    let sent = rpc.resolve(&ok(2)).unwrap();
    assert_eq!(
        (sent.method.as_str(), sent.tag.as_deref()),
        ("b", Some("plan"))
    );
    assert!(rpc.resolve(&ok(2)).is_none(), "answered twice");
    assert!(
        rpc.resolve(&RpcResponse {
            id: RpcId::Str("x".into()),
            result: Ok(json!(1))
        })
        .is_none()
    );
    let failed = RpcResponse {
        id: RpcId::Num(1),
        result: Err(RpcError {
            code: -1,
            message: "no".into(),
            data: None,
        }),
    };
    assert_eq!(rpc.resolve(&failed).unwrap().method, "a");
    assert_eq!(rpc.pending(), 0);
}

#[test]
fn untracked_requests_take_an_id_but_wait_for_nothing() {
    let mut rpc = RpcOutbox::new(true);
    let (id, line) = rpc.request_untracked("session/prompt", json!({}));
    assert_eq!(id, RpcId::Num(1));
    assert_eq!(parse(&line)["method"], "session/prompt");
    assert_eq!(rpc.pending(), 0);
    assert_eq!(rpc.request("x", json!({})).0, RpcId::Num(2));
}

#[test]
fn an_overdue_request_is_told_once_and_drain_empties_the_outbox() {
    let mut rpc = RpcOutbox::new(false);
    rpc.request("slow", json!({}));
    let now = Instant::now();
    assert!(rpc.overdue(now, Duration::from_secs(60)).is_empty());
    let later = now + Duration::from_secs(61);
    assert_eq!(rpc.overdue(later, Duration::from_secs(60)).len(), 1);
    assert!(
        rpc.overdue(later, Duration::from_secs(60)).is_empty(),
        "told once"
    );
    let drained = rpc.drain();
    assert_eq!(drained.len(), 1);
    assert_eq!(rpc.pending(), 0);
}
