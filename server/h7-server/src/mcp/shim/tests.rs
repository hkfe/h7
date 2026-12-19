//! Protocol round trips: JSON-RPC lines in, JSON-RPC lines out, against a
//! host with two tools.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use serde_json::{Value, json};

use super::*;

/// Two tools; `fail` answers with an error; every call is recorded.
#[derive(Default)]
struct TwoTools {
    calls: Vec<(String, Value)>,
}

impl ToolHost for TwoTools {
    fn list(&mut self) -> Result<Vec<Tool>, String> {
        Ok(vec![
            Tool {
                name: "git_status".into(),
                description: "The git status of the thread's folder".into(),
                input_schema: json!({"type": "object", "properties": {}}),
            },
            Tool {
                name: "git_fail".into(),
                description: "Always fails".into(),
                input_schema: json!({"type": "object"}),
            },
        ])
    }

    fn call(&mut self, name: &str, arguments: Value) -> Result<CallOutput, CallError> {
        self.calls.push((name.to_owned(), arguments));
        match name {
            "git_status" => Ok(CallOutput::Text("clean".into())),
            "git_fail" => Ok(CallOutput::Error("not a git folder".into())),
            _ => Err(CallError::UnknownTool),
        }
    }
}

/// Sends one line and parses the answer, if any.
fn send(shim: &mut Shim<TwoTools>, line: &str) -> Option<Value> {
    shim.handle(line)
        .map(|out| serde_json::from_str(&out).expect("the answer is JSON"))
}

fn initialized() -> Shim<TwoTools> {
    let mut shim = Shim::new(TwoTools::default());
    let init = json!({
        "jsonrpc": "2.0", "id": 0, "method": "initialize",
        "params": {"protocolVersion": "2025-06-18", "capabilities": {},
                   "clientInfo": {"name": "claude-code", "version": "2"}}
    });
    send(&mut shim, &init.to_string()).expect("initialize answers");
    assert_eq!(
        send(
            &mut shim,
            r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#
        ),
        None
    );
    shim
}

#[test]
fn initialize_names_the_server_and_offers_tools() {
    let mut shim = Shim::new(TwoTools::default());
    let out = send(
        &mut shim,
        r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"c","version":"1"}}}"#,
    )
    .unwrap();
    assert_eq!(out["jsonrpc"], "2.0");
    assert_eq!(out["id"], 1);
    assert_eq!(out["result"]["protocolVersion"], "2025-06-18");
    assert_eq!(out["result"]["serverInfo"]["name"], "h7");
    assert_eq!(
        out["result"]["serverInfo"]["version"],
        env!("CARGO_PKG_VERSION")
    );
    assert!(out["result"]["capabilities"]["tools"].is_object());
}

#[test]
fn initialize_keeps_a_supported_older_version_and_answers_ours_otherwise() {
    let mut shim = Shim::new(TwoTools::default());
    let out = send(
        &mut shim,
        r#"{"jsonrpc":"2.0","id":"a","method":"initialize","params":{"protocolVersion":"2024-11-05"}}"#,
    )
    .unwrap();
    assert_eq!(out["id"], "a");
    assert_eq!(out["result"]["protocolVersion"], "2024-11-05");

    let mut shim = Shim::new(TwoTools::default());
    let out = send(
        &mut shim,
        r#"{"jsonrpc":"2.0","id":2,"method":"initialize","params":{"protocolVersion":"1999-01-01"}}"#,
    )
    .unwrap();
    assert_eq!(out["result"]["protocolVersion"], LATEST_VERSION);
}

#[test]
fn tools_list_returns_each_tool_with_its_schema() {
    let mut shim = initialized();
    let out = send(
        &mut shim,
        r#"{"jsonrpc":"2.0","id":3,"method":"tools/list"}"#,
    )
    .unwrap();
    assert_eq!(out["id"], 3);
    let tools = out["result"]["tools"].as_array().unwrap();
    assert_eq!(tools.len(), 2);
    assert_eq!(tools[0]["name"], "git_status");
    assert_eq!(
        tools[0]["description"],
        "The git status of the thread's folder"
    );
    assert_eq!(
        tools[0]["inputSchema"],
        json!({"type": "object", "properties": {}})
    );
    assert!(out["result"].get("nextCursor").is_none());
}

#[test]
fn tools_call_returns_text_content() {
    let mut shim = initialized();
    let out = send(
        &mut shim,
        r#"{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"git_status","arguments":{"path":"."}}}"#,
    )
    .unwrap();
    assert_eq!(out["id"], 4);
    assert_eq!(
        out["result"],
        json!({"content": [{"type": "text", "text": "clean"}], "isError": false})
    );
    assert_eq!(
        shim.host().calls,
        [("git_status".to_owned(), json!({"path": "."}))]
    );
}

#[test]
fn tools_call_without_arguments_passes_an_empty_object() {
    let mut shim = initialized();
    send(
        &mut shim,
        r#"{"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"git_status"}}"#,
    )
    .unwrap();
    assert_eq!(shim.host().calls[0].1, json!({}));
}

#[test]
fn a_handler_error_is_an_is_error_result_not_a_protocol_error() {
    let mut shim = initialized();
    let out = send(
        &mut shim,
        r#"{"jsonrpc":"2.0","id":6,"method":"tools/call","params":{"name":"git_fail","arguments":{}}}"#,
    )
    .unwrap();
    assert!(out.get("error").is_none());
    assert_eq!(
        out["result"],
        json!({"content": [{"type": "text", "text": "not a git folder"}], "isError": true})
    );
}

#[test]
fn an_unknown_tool_is_invalid_params() {
    let mut shim = initialized();
    let out = send(
        &mut shim,
        r#"{"jsonrpc":"2.0","id":7,"method":"tools/call","params":{"name":"nope"}}"#,
    )
    .unwrap();
    assert_eq!(out["id"], 7);
    assert_eq!(out["error"]["code"], INVALID_PARAMS);
    assert!(out["error"]["message"].as_str().unwrap().contains("nope"));
}

#[test]
fn a_call_without_a_name_is_invalid_params_and_reaches_no_tool() {
    let mut shim = initialized();
    for params in [
        r#"{}"#,
        r#"{"name":3}"#,
        r#"{"name":"git_status","arguments":[1]}"#,
    ] {
        let line = format!(r#"{{"jsonrpc":"2.0","id":8,"method":"tools/call","params":{params}}}"#);
        let out = send(&mut shim, &line).unwrap();
        assert_eq!(out["error"]["code"], INVALID_PARAMS, "{params}");
    }
    assert!(shim.host().calls.is_empty());
}

#[test]
fn a_host_that_cannot_list_answers_an_internal_error() {
    struct Down;
    impl ToolHost for Down {
        fn list(&mut self) -> Result<Vec<Tool>, String> {
            Err("the H7 server is not running".into())
        }
        fn call(&mut self, _: &str, _: Value) -> Result<CallOutput, CallError> {
            Err(CallError::Failed("the H7 server is not running".into()))
        }
    }
    let mut shim = Shim::new(Down);
    shim.handle(r#"{"jsonrpc":"2.0","id":0,"method":"initialize","params":{}}"#);
    let out: Value = serde_json::from_str(
        &shim
            .handle(r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#)
            .unwrap(),
    )
    .unwrap();
    assert_eq!(out["error"]["code"], INTERNAL_ERROR);
    assert_eq!(out["error"]["message"], "the H7 server is not running");

    // A call that cannot reach the host is a result the agent can read.
    let out: Value = serde_json::from_str(
        &shim
            .handle(r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"x"}}"#)
            .unwrap(),
    )
    .unwrap();
    assert_eq!(out["result"]["isError"], true);
    assert_eq!(
        out["result"]["content"][0]["text"],
        "the H7 server is not running"
    );
}

#[test]
fn ping_answers_an_empty_result_even_before_initialize() {
    let mut shim = Shim::new(TwoTools::default());
    let out = send(&mut shim, r#"{"jsonrpc":"2.0","id":9,"method":"ping"}"#).unwrap();
    assert_eq!(out, json!({"jsonrpc": "2.0", "id": 9, "result": {}}));
}

#[test]
fn tools_before_initialize_are_refused() {
    let mut shim = Shim::new(TwoTools::default());
    let out = send(
        &mut shim,
        r#"{"jsonrpc":"2.0","id":10,"method":"tools/list"}"#,
    )
    .unwrap();
    assert_eq!(out["error"]["code"], INVALID_REQUEST);
    let out = send(
        &mut shim,
        r#"{"jsonrpc":"2.0","id":11,"method":"tools/call","params":{"name":"git_status"}}"#,
    )
    .unwrap();
    assert_eq!(out["error"]["code"], INVALID_REQUEST);
    assert!(shim.host().calls.is_empty());
}

#[test]
fn an_unknown_method_is_method_not_found() {
    let mut shim = initialized();
    let out = send(
        &mut shim,
        r#"{"jsonrpc":"2.0","id":12,"method":"resources/list"}"#,
    )
    .unwrap();
    assert_eq!(out["id"], 12);
    assert_eq!(out["error"]["code"], METHOD_NOT_FOUND);
}

#[test]
fn notifications_never_get_an_answer() {
    let mut shim = initialized();
    for line in [
        r#"{"jsonrpc":"2.0","method":"notifications/cancelled","params":{"requestId":1}}"#,
        r#"{"jsonrpc":"2.0","method":"tools/list"}"#,
        r#"{"jsonrpc":"2.0","method":"no/such"}"#,
    ] {
        assert_eq!(send(&mut shim, line), None, "{line}");
    }
}

#[test]
fn bad_input_gets_the_json_rpc_error_codes() {
    let mut shim = initialized();
    let out = send(&mut shim, "{not json").unwrap();
    assert_eq!(out["error"]["code"], PARSE_ERROR);
    assert_eq!(out["id"], Value::Null);

    for line in [
        r#"[{"jsonrpc":"2.0","id":1,"method":"ping"}]"#,
        r#"{"jsonrpc":"1.0","id":1,"method":"ping"}"#,
        r#"{"jsonrpc":"2.0","id":1}"#,
        r#"{"jsonrpc":"2.0","id":{"x":1},"method":"ping"}"#,
        r#""ping""#,
    ] {
        let out = send(&mut shim, line).unwrap();
        assert_eq!(out["error"]["code"], INVALID_REQUEST, "{line}");
    }
}

#[test]
fn responses_from_the_client_are_ignored() {
    let mut shim = initialized();
    assert_eq!(
        send(&mut shim, r#"{"jsonrpc":"2.0","id":1,"result":{}}"#),
        None
    );
    assert_eq!(
        send(
            &mut shim,
            r#"{"jsonrpc":"2.0","id":1,"error":{"code":1,"message":"x"}}"#
        ),
        None
    );
}

#[test]
fn serve_answers_line_by_line_and_skips_blank_lines() {
    let input = concat!(
        r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18"}}"#,
        "\r\n\n",
        r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
        "\n",
        r#"{"jsonrpc":"2.0","id":2,"method":"tools/list"}"#,
        "\n",
        r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"git_status","arguments":{}}}"#,
    );
    let mut out = Vec::new();
    serve(input.as_bytes(), &mut out, TwoTools::default()).unwrap();
    let out = String::from_utf8(out).unwrap();
    let lines: Vec<Value> = out
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(lines.len(), 3, "{out}");
    assert!(out.ends_with('\n'));
    assert_eq!(
        lines.iter().map(|l| l["id"].clone()).collect::<Vec<_>>(),
        [json!(1), json!(2), json!(3)]
    );
    assert_eq!(lines[2]["result"]["content"][0]["text"], "clean");
}

#[test]
fn an_answer_is_always_one_line() {
    struct Multiline;
    impl ToolHost for Multiline {
        fn list(&mut self) -> Result<Vec<Tool>, String> {
            Ok(Vec::new())
        }
        fn call(&mut self, _: &str, _: Value) -> Result<CallOutput, CallError> {
            Ok(CallOutput::Text("a\nb\r\nc".into()))
        }
    }
    let mut out = Vec::new();
    let input = concat!(
        r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}"#,
        "\n",
        r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"x"}}"#,
        "\n",
    );
    serve(input.as_bytes(), &mut out, Multiline).unwrap();
    let out = String::from_utf8(out).unwrap();
    assert_eq!(out.lines().count(), 2, "{out}");
    let last: Value = serde_json::from_str(out.lines().last().unwrap()).unwrap();
    assert_eq!(last["result"]["content"][0]["text"], "a\nb\r\nc");
}
