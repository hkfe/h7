//! Protocol round trips: JSON-RPC lines in, JSON-RPC lines out, against a
//! host with two tools.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::io;
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

use serde_json::{Value, json};

use super::*;

/// The shim and its host, run one line at a time.
struct Session<H> {
    shim: Shim,
    host: H,
}

impl<H: ToolHost> Session<H> {
    fn new(host: H) -> Self {
        Self {
            shim: Shim::new(),
            host,
        }
    }

    fn handle(&mut self, line: &str) -> Option<String> {
        self.shim.handle(&self.host, line)
    }

    fn host(&self) -> &H {
        &self.host
    }
}

/// Two tools; `fail` answers with an error; every call is recorded.
#[derive(Default)]
struct TwoTools {
    calls: Mutex<Vec<(String, Value)>>,
}

impl TwoTools {
    fn calls(&self) -> Vec<(String, Value)> {
        self.calls.lock().unwrap().clone()
    }
}

impl ToolHost for TwoTools {
    fn list(&self) -> Result<Vec<Tool>, String> {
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

    fn call(&self, name: &str, arguments: Value) -> Result<CallOutput, CallError> {
        self.calls
            .lock()
            .unwrap()
            .push((name.to_owned(), arguments));
        match name {
            "git_status" => Ok(CallOutput::Text("clean".into())),
            "git_fail" => Ok(CallOutput::Error("not a git folder".into())),
            _ => Err(CallError::UnknownTool),
        }
    }
}

/// Sends one line and parses the answer, if any.
fn send(shim: &mut Session<TwoTools>, line: &str) -> Option<Value> {
    shim.handle(line)
        .map(|out| serde_json::from_str(&out).expect("the answer is JSON"))
}

fn initialized() -> Session<TwoTools> {
    let mut shim = Session::new(TwoTools::default());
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
    let mut shim = Session::new(TwoTools::default());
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
    let mut shim = Session::new(TwoTools::default());
    let out = send(
        &mut shim,
        r#"{"jsonrpc":"2.0","id":"a","method":"initialize","params":{"protocolVersion":"2024-11-05"}}"#,
    )
    .unwrap();
    assert_eq!(out["id"], "a");
    assert_eq!(out["result"]["protocolVersion"], "2024-11-05");

    let mut shim = Session::new(TwoTools::default());
    let out = send(
        &mut shim,
        r#"{"jsonrpc":"2.0","id":2,"method":"initialize","params":{"protocolVersion":"1999-01-01"}}"#,
    )
    .unwrap();
    assert_eq!(out["result"]["protocolVersion"], LATEST_VERSION);
}

#[test]
fn initialize_does_not_offer_2025_03_26_which_needs_batches() {
    let mut shim = Session::new(TwoTools::default());
    let out = send(
        &mut shim,
        r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-03-26"}}"#,
    )
    .unwrap();
    assert_eq!(out["result"]["protocolVersion"], LATEST_VERSION);
}

#[test]
fn a_malformed_initialize_is_invalid_params_and_enables_no_tools() {
    let mut shim = Session::new(TwoTools::default());
    for line in [
        r#"{"jsonrpc":"2.0","id":1,"method":"initialize"}"#,
        r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":[]}"#,
        r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}"#,
        r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":20251125}}"#,
    ] {
        let out = send(&mut shim, line).unwrap();
        assert_eq!(out["id"], 1, "{line}");
        assert_eq!(out["error"]["code"], INVALID_PARAMS, "{line}");
    }
    let out = send(
        &mut shim,
        r#"{"jsonrpc":"2.0","id":2,"method":"tools/list"}"#,
    )
    .unwrap();
    assert_eq!(out["error"]["code"], INVALID_REQUEST);
}

#[test]
fn tools_list_with_a_cursor_is_invalid_params() {
    let mut shim = initialized();
    let out = send(
        &mut shim,
        r#"{"jsonrpc":"2.0","id":3,"method":"tools/list","params":{"cursor":"x"}}"#,
    )
    .unwrap();
    assert_eq!(out["id"], 3);
    assert_eq!(out["error"]["code"], INVALID_PARAMS);
    // A null cursor is the same as none.
    let out = send(
        &mut shim,
        r#"{"jsonrpc":"2.0","id":4,"method":"tools/list","params":{"cursor":null}}"#,
    )
    .unwrap();
    assert_eq!(out["id"], 4);
    assert_eq!(out["result"]["tools"].as_array().unwrap().len(), 2);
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
        shim.host().calls(),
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
    assert_eq!(shim.host().calls()[0].1, json!({}));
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
    assert!(shim.host().calls().is_empty());
}

#[test]
fn a_host_that_cannot_list_answers_an_internal_error() {
    struct Down;
    impl ToolHost for Down {
        fn list(&self) -> Result<Vec<Tool>, String> {
            Err("the H7 server is not running".into())
        }
        fn call(&self, _: &str, _: Value) -> Result<CallOutput, CallError> {
            Err(CallError::Failed("the H7 server is not running".into()))
        }
    }
    let mut shim = Session::new(Down);
    shim.handle(r#"{"jsonrpc":"2.0","id":0,"method":"initialize","params":{"protocolVersion":"2025-11-25"}}"#);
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
    let mut shim = Session::new(TwoTools::default());
    let out = send(&mut shim, r#"{"jsonrpc":"2.0","id":9,"method":"ping"}"#).unwrap();
    assert_eq!(out, json!({"jsonrpc": "2.0", "id": 9, "result": {}}));
}

#[test]
fn tools_before_initialize_are_refused() {
    let mut shim = Session::new(TwoTools::default());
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
    assert!(shim.host().calls().is_empty());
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
    // MCP ids are never null: an error with no request has no id.
    assert_eq!(out.get("id"), None);

    for line in [
        r#"[{"jsonrpc":"2.0","id":1,"method":"ping"}]"#,
        r#"{"jsonrpc":"1.0","id":1,"method":"ping"}"#,
        r#"{"jsonrpc":"2.0","id":1}"#,
        r#"{"jsonrpc":"2.0","id":{"x":1},"method":"ping"}"#,
        r#"{"jsonrpc":"2.0","id":null,"method":"tools/call","params":{"name":"git_status"}}"#,
        r#"{"jsonrpc":"2.0","id":1.5,"method":"tools/call","params":{"name":"git_status"}}"#,
        r#""ping""#,
    ] {
        let out = send(&mut shim, line).unwrap();
        assert_eq!(out["error"]["code"], INVALID_REQUEST, "{line}");
        assert_ne!(out.get("id"), Some(&Value::Null), "{line}");
    }
    assert!(shim.host().calls().is_empty());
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
    assert_eq!(
        send(
            &mut shim,
            r#"{"jsonrpc":"2.0","id":null,"error":{"code":-32700,"message":"x"}}"#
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
    let mut lines: Vec<Value> = out
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(lines.len(), 3, "{out}");
    assert!(out.ends_with('\n'));
    // Host requests run on their own threads, so answers come in any order.
    lines.sort_by_key(|l| l["id"].as_i64());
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
        fn list(&self) -> Result<Vec<Tool>, String> {
            Ok(Vec::new())
        }
        fn call(&self, _: &str, _: Value) -> Result<CallOutput, CallError> {
            Ok(CallOutput::Text("a\nb\r\nc".into()))
        }
    }
    let mut out = Vec::new();
    let input = concat!(
        r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25"}}"#,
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

/// Parses every answer `serve` wrote.
fn answers(out: &[u8]) -> Vec<Value> {
    std::str::from_utf8(out)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

#[test]
fn a_line_that_is_not_utf8_is_a_parse_error_and_serving_goes_on() {
    let mut input = b"\xff\n".to_vec();
    input.extend_from_slice(br#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#);
    input.push(b'\n');
    let mut out = Vec::new();
    serve(&input[..], &mut out, TwoTools::default()).unwrap();
    let lines = answers(&out);
    assert_eq!(lines.len(), 2, "{lines:?}");
    assert_eq!(lines[0]["error"]["code"], PARSE_ERROR);
    assert_eq!(lines[0].get("id"), None);
    assert_eq!(lines[1], json!({"jsonrpc": "2.0", "id": 1, "result": {}}));
}

/// Holds every call until the gate opens, or fails after ten seconds.
struct Gate {
    open: Mutex<mpsc::Receiver<()>>,
}

impl ToolHost for Gate {
    fn list(&self) -> Result<Vec<Tool>, String> {
        Ok(Vec::new())
    }

    fn call(&self, _: &str, _: Value) -> Result<CallOutput, CallError> {
        match self
            .open
            .lock()
            .unwrap()
            .recv_timeout(Duration::from_secs(10))
        {
            Ok(()) => Ok(CallOutput::Text("done".into())),
            Err(_) => Ok(CallOutput::Error("the ping was never answered".into())),
        }
    }
}

/// Keeps every answer; opens the gate once request 3 is answered.
struct Watch {
    answers: Arc<Mutex<Vec<Value>>>,
    open: mpsc::Sender<()>,
}

impl Write for Watch {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let answer: Value = serde_json::from_slice(buf).unwrap();
        if answer["id"] == 3 {
            self.open.send(()).unwrap();
        }
        self.answers.lock().unwrap().push(answer);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[test]
fn ping_answers_while_a_call_is_still_running() {
    let (open, gate) = mpsc::channel();
    let answers = Arc::new(Mutex::new(Vec::new()));
    let output = Watch {
        answers: Arc::clone(&answers),
        open,
    };
    let host = Gate {
        open: Mutex::new(gate),
    };
    let input = concat!(
        r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25"}}"#,
        "\n",
        r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"slow"}}"#,
        "\n",
        r#"{"jsonrpc":"2.0","id":3,"method":"ping"}"#,
        "\n",
    );
    serve(input.as_bytes(), output, host).unwrap();
    let answers = answers.lock().unwrap();
    assert_eq!(
        answers.iter().map(|a| a["id"].clone()).collect::<Vec<_>>(),
        [json!(1), json!(3), json!(2)]
    );
    assert_eq!(answers[2]["result"]["content"][0]["text"], "done");
    assert_eq!(answers[2]["result"]["isError"], false);
}

#[test]
fn a_host_that_panics_answers_an_internal_error_and_serving_goes_on() {
    struct Panics;
    impl ToolHost for Panics {
        fn list(&self) -> Result<Vec<Tool>, String> {
            Ok(Vec::new())
        }
        fn call(&self, _: &str, _: Value) -> Result<CallOutput, CallError> {
            panic!("tool host bug");
        }
    }
    let input = concat!(
        r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25"}}"#,
        "\n",
        r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"x"}}"#,
        "\n",
        r#"{"jsonrpc":"2.0","id":3,"method":"ping"}"#,
        "\n",
    );
    let mut out = Vec::new();
    serve(input.as_bytes(), &mut out, Panics).unwrap();
    let mut lines = answers(&out);
    lines.sort_by_key(|l| l["id"].as_i64());
    assert_eq!(lines.len(), 3, "{lines:?}");
    assert_eq!(lines[1]["id"], 2);
    assert_eq!(lines[1]["error"]["code"], INTERNAL_ERROR);
    assert_eq!(lines[2], json!({"jsonrpc": "2.0", "id": 3, "result": {}}));
}

#[test]
fn a_line_over_the_limit_is_read_past_and_serving_goes_on() {
    let ping = r#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#;
    let max = ping.len();
    let long = format!(
        r#"{{"jsonrpc":"2.0","id":2,"method":"ping","x":"{}"}}"#,
        "a".repeat(64)
    );
    let input = format!("{ping}\r\n{long}\n{ping}");
    let mut out = Vec::new();
    serve_lines(input.as_bytes(), &mut out, TwoTools::default(), max).unwrap();
    let lines = answers(&out);
    assert_eq!(lines.len(), 3, "{lines:?}");
    assert_eq!(lines[0], json!({"jsonrpc": "2.0", "id": 1, "result": {}}));
    assert_eq!(lines[1]["error"]["code"], INVALID_REQUEST);
    assert_eq!(lines[1].get("id"), None);
    assert_eq!(lines[2], json!({"jsonrpc": "2.0", "id": 1, "result": {}}));
}

#[test]
fn a_line_one_byte_over_the_limit_is_refused_and_serving_goes_on() {
    let ping = r#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#;
    let max = ping.len();
    // Valid JSON of max + 1 bytes: it fits in the read window with its \n.
    let over = r#"{"jsonrpc":"2.0","id":2,"method":"ping"} "#;
    assert_eq!(over.len(), max + 1);
    let input = format!("{over}\n{ping}\n");
    let mut out = Vec::new();
    serve_lines(input.as_bytes(), &mut out, TwoTools::default(), max).unwrap();
    let lines = answers(&out);
    assert_eq!(lines.len(), 2, "{lines:?}");
    assert_eq!(lines[0]["error"]["code"], INVALID_REQUEST);
    assert_eq!(lines[0].get("id"), None);
    assert_eq!(lines[1], json!({"jsonrpc": "2.0", "id": 1, "result": {}}));
}

/// Fails every write, or only the answer to one request id.
struct Broken {
    id: Option<i64>,
}

impl Write for Broken {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let answer: Value = serde_json::from_slice(buf).unwrap();
        match self.id {
            Some(id) if answer["id"] != id => Ok(buf.len()),
            _ => Err(io::Error::new(io::ErrorKind::BrokenPipe, "gone")),
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[test]
fn serve_fails_when_the_output_is_broken() {
    let input = concat!(
        r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25"}}"#,
        "\n",
        r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"git_status"}}"#,
        "\n",
        r#"{"jsonrpc":"2.0","id":3,"method":"ping"}"#,
        "\n",
    );
    let err = serve(input.as_bytes(), Broken { id: None }, TwoTools::default()).unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::BrokenPipe);
}

#[test]
fn serve_fails_when_only_a_call_answer_cannot_be_written() {
    // Input ends right after the call, so the error is seen after the end.
    let input = concat!(
        r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25"}}"#,
        "\n",
        r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"git_status"}}"#,
        "\n",
    );
    let err = serve(
        input.as_bytes(),
        Broken { id: Some(2) },
        TwoTools::default(),
    )
    .unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::BrokenPipe);
}
