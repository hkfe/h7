#![allow(clippy::unwrap_used, clippy::expect_used)]

use h7_backend_contract::rpc::*;
use serde_json::{Value, json};

#[test]
fn requests_notifications_and_responses_are_told_apart() {
    assert_eq!(
        parse(r#"{"id":7,"method":"item/fileChange/requestApproval","params":{"itemId":"p1"}}"#)
            .unwrap(),
        RpcMessage::Request {
            id: RpcId::Num(7),
            method: "item/fileChange/requestApproval".into(),
            params: json!({"itemId":"p1"})
        }
    );
    assert_eq!(
        parse(r#"{"jsonrpc":"2.0","method":"session/update","params":{}}"#).unwrap(),
        RpcMessage::Notification {
            method: "session/update".into(),
            params: json!({})
        }
    );
    assert_eq!(
        parse(r#"{"id":"a","result":{"stopReason":"end_turn"}}"#).unwrap(),
        RpcMessage::Response {
            id: RpcId::Str("a".into()),
            result: Ok(json!({"stopReason":"end_turn"}))
        }
    );
    let RpcMessage::Response {
        result: Err(error), ..
    } = parse(r#"{"id":2,"error":{"code":-32000,"message":"boom"}}"#).unwrap()
    else {
        panic!("not an error response");
    };
    assert_eq!((error.code, error.message.as_str()), (-32000, "boom"));
}

#[test]
fn junk_is_refused() {
    assert_eq!(parse("not json"), Err(RpcParseError::NotJson));
    assert_eq!(parse(r#"{"params":{}}"#), Err(RpcParseError::Shape));
    assert_eq!(
        parse(r#"{"id":{"x":1},"result":1}"#),
        Err(RpcParseError::Shape)
    );
}

#[test]
fn replies_and_keys() {
    let reply: Value = serde_json::from_str(&response(
        &RpcId::Num(9),
        json!({"decision":"decline"}),
        false,
    ))
    .unwrap();
    assert_eq!(reply, json!({"id": 9, "result": {"decision": "decline"}}));
    let error: Value =
        serde_json::from_str(&error_response(&RpcId::Str("x".into()), -32601, "no", true)).unwrap();
    assert_eq!(
        error,
        json!({"jsonrpc": "2.0", "id": "x", "error": {"code": -32601, "message": "no"}})
    );
    assert_eq!(key("codex", &RpcId::Num(7)), "codex-n7");
    assert_eq!(key("acp", &RpcId::Str("7".into())), "acp-s7");
}
