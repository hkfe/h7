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
fn replies_are_written_in_json_rpc_form() {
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
}

#[test]
fn keys_tell_number_ids_from_string_ids() {
    assert_eq!(key("codex", &RpcId::Num(7)), "codex-n7");
    assert_eq!(key("acp", &RpcId::Str("7".into())), "acp-s7");
}

#[test]
fn a_malformed_error_reply_still_answers_its_request() {
    let RpcMessage::Response {
        id,
        result: Err(error),
    } = parse(r#"{"id":2,"error":{"code":-1}}"#).unwrap()
    else {
        panic!("not an error response");
    };
    assert_eq!(id, RpcId::Num(2));
    assert_eq!(error.code, -1);
    assert_eq!(error.message, r#"{"code":-1}"#);

    let RpcMessage::Response {
        id,
        result: Err(error),
    } = parse(r#"{"id":2,"error":"boom"}"#).unwrap()
    else {
        panic!("not an error response");
    };
    assert_eq!(id, RpcId::Num(2));
    assert_eq!(error.code, -32603);
    assert_eq!(error.message, r#""boom""#);

    let RpcMessage::Response {
        result: Err(error), ..
    } = parse(r#"{"id":3,"error":{"code":"x","message":"bad code","data":[1]}}"#).unwrap()
    else {
        panic!("not an error response");
    };
    assert_eq!(
        (error.code, error.message.as_str(), error.data),
        (-32603, "bad code", Some(json!([1])))
    );
}

#[test]
fn an_error_reply_keeps_its_data() {
    let RpcMessage::Response {
        result: Err(error), ..
    } = parse(r#"{"id":4,"error":{"code":-32000,"message":"m","data":{"why":"x"}}}"#).unwrap()
    else {
        panic!("not an error response");
    };
    assert_eq!(error.data, Some(json!({"why": "x"})));
}

#[test]
fn lines_that_are_no_json_rpc_message_are_refused() {
    let cases = [
        ("not json", RpcParseError::NotJson),
        // No id, no method.
        (r#"{"params":{}}"#, RpcParseError::Shape),
        // An id that is neither a number nor a string.
        (r#"{"id":{"x":1},"result":1}"#, RpcParseError::Shape),
        // A reply needs a result or an error.
        (r#"{"id":5}"#, RpcParseError::Shape),
        (r#"{"id":5,"foo":1}"#, RpcParseError::Shape),
        // A method must be a string.
        (r#"{"id":1,"method":5}"#, RpcParseError::Shape),
        (r#"{"id":1,"method":5,"result":1}"#, RpcParseError::Shape),
        (r#"{"method":null}"#, RpcParseError::Shape),
    ];
    for (line, error) in cases {
        assert_eq!(parse(line), Err(error), "{line}");
    }
}

#[test]
fn a_null_result_is_a_result_and_a_null_error_is_none() {
    // A null result is a result; a null error is no error.
    assert_eq!(
        parse(r#"{"id":5,"result":null}"#).unwrap(),
        RpcMessage::Response {
            id: RpcId::Num(5),
            result: Ok(Value::Null)
        }
    );
    assert_eq!(
        parse(r#"{"id":5,"error":null,"result":1}"#).unwrap(),
        RpcMessage::Response {
            id: RpcId::Num(5),
            result: Ok(json!(1))
        }
    );
}
