#![allow(clippy::expect_used, clippy::unwrap_used)]

//! The MCP endpoint (plugin API v3 14.1): a fake MCP client on loopback
//! lists and calls a plugin tool, a wrong or missing token is refused,
//! and the endpoint gates a call only on a backend whose own requests do
//! not all reach the gate. Fake tools stand for `svc/tools` and a
//! counting gate for the thread's.

use std::sync::{Arc, Mutex};

use h7_backend_contract::Reach;
use h7_kernel::Address;
use h7_kernel::store::BoxFuture;
use h7_server::mcp::{Endpoint, Gated, McpError, Session, ToolGate, ToolSource};
use h7_services_api::pb::tools as t;
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

/// `svc/tools` with the plugin tool `notes.search` and a tool no plugin
/// gives; it records each run as (name, input, thread).
#[derive(Default)]
struct Tools {
    ran: Mutex<Vec<(String, String, String)>>,
}

fn tool(name: &str, owner: &str, model_doc: Option<&str>) -> t::ToolInfo {
    t::ToolInfo {
        name: name.into(),
        description: format!("{name} does things."),
        input_schema_json: r#"{"properties":{"q":{"type":"string"}},"type":"object"}"#.into(),
        owner: owner.into(),
        model_doc: model_doc.map(str::to_owned),
        confirm: None,
    }
}

impl ToolSource for Tools {
    fn list(&self) -> BoxFuture<'_, Result<Vec<t::ToolInfo>, McpError>> {
        Box::pin(async {
            Ok(vec![
                tool("loose", "h7://you/laptop/client/x", None),
                tool(
                    "notes.search",
                    "h7://you/laptop/plugin/notes",
                    Some("Finds notes by their words."),
                ),
            ])
        })
    }

    fn invoke<'a>(
        &'a self,
        name: &'a str,
        input_json: &'a str,
        thread: &'a Address,
    ) -> BoxFuture<'a, Result<(String, bool), McpError>> {
        Box::pin(async move {
            let run = (name.to_owned(), input_json.to_owned(), thread.to_string());
            self.ran.lock().unwrap().push(run);
            Ok((format!("found {input_json}"), false))
        })
    }
}

/// One call a gate was asked about: (thread, tool, input, call id).
type Asked = (String, String, Value, Option<String>);

/// A gate that answers `answer` and records each call it is asked about.
struct Gate {
    answer: Gated,
    asked: Mutex<Vec<Asked>>,
}

impl ToolGate for Gate {
    fn check<'a>(
        &'a self,
        thread: &'a Address,
        tool: &'a str,
        input: &'a Value,
        call: Option<&'a str>,
    ) -> BoxFuture<'a, Gated> {
        let asked = (
            thread.to_string(),
            tool.to_owned(),
            input.clone(),
            call.map(str::to_owned),
        );
        self.asked.lock().unwrap().push(asked);
        let answer = self.answer.clone();
        Box::pin(async move { answer })
    }
}

struct Rig {
    endpoint: Endpoint,
    tools: Arc<Tools>,
    gate: Arc<Gate>,
}

async fn rig(answer: Gated) -> Rig {
    let tools = Arc::new(Tools::default());
    let gate = Arc::new(Gate {
        answer,
        asked: Mutex::default(),
    });
    let endpoint = Endpoint::start(tools.clone(), gate.clone()).await.unwrap();
    Rig {
        endpoint,
        tools,
        gate,
    }
}

fn allow() -> Gated {
    Gated::Allow { input: None }
}

fn thread(id: &str) -> Address {
    format!("h7://you/laptop/thread/{id}").parse().unwrap()
}

/// Sends `head` (the request line and headers, without the blank line)
/// and `body`; the status and the body of the answer.
async fn raw(port: u16, head: &str, body: &str) -> (u16, String) {
    let mut s = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    let req = format!(
        "{head}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
        body.len()
    );
    s.write_all(req.as_bytes()).await.unwrap();
    let mut out = String::new();
    s.read_to_string(&mut out).await.unwrap();
    let status = out.split(' ').nth(1).unwrap().parse().unwrap();
    let body = out.split_once("\r\n\r\n").unwrap().1.to_owned();
    (status, body)
}

/// POSTs `msg` to `url` with `token`, as an MCP client does.
async fn post(rig: &Rig, url: &str, token: Option<&str>, msg: &Value) -> (u16, String) {
    let port = rig.endpoint.port();
    let path = url
        .strip_prefix(&format!("http://127.0.0.1:{port}"))
        .unwrap();
    let mut head = format!(
        "POST {path} HTTP/1.1\r\nhost: 127.0.0.1:{port}\r\ncontent-type: application/json\r\n\
         accept: application/json, text/event-stream"
    );
    if let Some(token) = token {
        head.push_str(&format!("\r\nauthorization: Bearer {token}"));
    }
    raw(port, &head, &msg.to_string()).await
}

/// A JSON-RPC request's result (or error) in session `s`.
async fn rpc(rig: &Rig, s: &Session, method: &str, params: Value) -> Value {
    let msg = json!({"jsonrpc": "2.0", "id": 7, "method": method, "params": params});
    let (status, body) = post(rig, &s.url, Some(&s.token), &msg).await;
    assert_eq!(status, 200, "{body}");
    let answer: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(answer["id"], 7);
    answer
}

fn search(q: &str) -> Value {
    json!({"name": "notes_search", "arguments": {"q": q}})
}

#[tokio::test]
async fn a_client_lists_and_calls_a_plugin_tool() {
    let rig = rig(allow()).await;
    let one = thread("1");
    let s = rig.endpoint.open(&one, Reach::All).unwrap();
    let init = rpc(
        &rig,
        &s,
        "initialize",
        json!({"protocolVersion": "2025-03-26"}),
    )
    .await;
    assert_eq!(init["result"]["protocolVersion"], "2025-03-26");
    assert_eq!(init["result"]["serverInfo"]["name"], "h7");
    assert!(init["result"]["capabilities"]["tools"].is_object());
    let note = json!({"jsonrpc": "2.0", "method": "notifications/initialized"});
    assert_eq!(post(&rig, &s.url, Some(&s.token), &note).await.0, 202);
    let listed = rpc(&rig, &s, "tools/list", json!({})).await;
    assert_eq!(
        listed["result"]["tools"],
        json!([{
            "name": "notes_search",
            "description": "Finds notes by their words.",
            "inputSchema": {"properties": {"q": {"type": "string"}}, "type": "object"},
        }]),
        "only plugin tools, with the text the model reads"
    );
    let called = rpc(&rig, &s, "tools/call", search("tea")).await;
    assert_eq!(
        called["result"],
        json!({"content": [{"type": "text", "text": r#"found {"q":"tea"}"#}], "isError": false})
    );
    let ran = rig.tools.ran.lock().unwrap().clone();
    let want = (
        String::from("notes.search"),
        String::from(r#"{"q":"tea"}"#),
        one.to_string(),
    );
    assert_eq!(ran, vec![want], "run by its H7 name, for the thread");
    let loose = rpc(&rig, &s, "tools/call", json!({"name": "loose"})).await;
    assert_eq!(loose["error"]["code"], -32602, "not a plugin tool");
}

#[tokio::test]
async fn a_missing_or_wrong_token_is_refused() {
    let rig = rig(allow()).await;
    let (one, two) = (thread("1"), thread("2"));
    let s = rig.endpoint.open(&one, Reach::All).unwrap();
    let other = rig.endpoint.open(&two, Reach::All).unwrap();
    let closed = rig.endpoint.open(&one, Reach::All).unwrap();
    assert!(rig.endpoint.close(&closed.token));
    let msg = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": search("tea")});
    let cases: [(&str, Option<&str>, u16); 4] = [
        ("no token", None, 401),
        ("a token nobody holds", Some("00ff"), 401),
        ("a closed session's token", Some(closed.token.as_str()), 401),
        ("another thread's token", Some(other.token.as_str()), 403),
    ];
    for (what, token, want) in cases {
        let (status, _) = post(&rig, &s.url, token, &msg).await;
        assert_eq!(status, want, "{what}");
    }
    assert!(rig.tools.ran.lock().unwrap().is_empty(), "nothing ran");
}

#[tokio::test]
async fn a_request_from_another_host_or_origin_is_refused() {
    let rig = rig(allow()).await;
    let s = rig.endpoint.open(&thread("1"), Reach::All).unwrap();
    let port = rig.endpoint.port();
    let path = s.url.split_once(&format!(":{port}")).unwrap().1.to_owned();
    let auth = format!("authorization: Bearer {}", s.token);
    let body = json!({"jsonrpc": "2.0", "id": 1, "method": "ping"}).to_string();
    let heads = [
        format!("POST {path} HTTP/1.1\r\nhost: evil.example:{port}\r\n{auth}"),
        format!(
            "POST {path} HTTP/1.1\r\nhost: 127.0.0.1:{port}\r\norigin: http://evil.example\r\n{auth}"
        ),
    ];
    for head in heads {
        assert_eq!(raw(port, &head, &body).await.0, 403, "{head}");
    }
    let ok = format!("POST {path} HTTP/1.1\r\nhost: localhost:{port}\r\n{auth}");
    assert_eq!(raw(port, &ok, &body).await.0, 200);
}

#[tokio::test]
async fn on_an_asked_backend_the_gate_sees_each_call_once() {
    let rig = rig(allow()).await;
    let one = thread("1");
    let s = rig.endpoint.open(&one, Reach::Asked).unwrap();
    let mut params = search("tea");
    params["_meta"] = json!({"claudecode/toolUseId": "toolu_1"});
    let called = rpc(&rig, &s, "tools/call", params).await;
    assert_eq!(called["result"]["isError"], false);
    let asked = rig.gate.asked.lock().unwrap().clone();
    let want = (
        one.to_string(),
        "notes.search".to_owned(),
        json!({"q": "tea"}),
        Some("toolu_1".to_owned()),
    );
    assert_eq!(asked, vec![want]);
    assert_eq!(rig.tools.ran.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn a_call_the_gate_denies_does_not_run() {
    let rig = rig(Gated::Deny {
        why: "h7/approval_denied: guard: not today".into(),
    })
    .await;
    let s = rig.endpoint.open(&thread("1"), Reach::Asked).unwrap();
    let called = rpc(&rig, &s, "tools/call", search("tea")).await;
    assert_eq!(called["result"]["isError"], true);
    let text = called["result"]["content"][0]["text"].as_str().unwrap();
    assert!(text.contains("not today"), "{text}");
    assert!(rig.tools.ran.lock().unwrap().is_empty());
}

#[tokio::test]
async fn an_edited_input_is_the_one_that_runs() {
    let rig = rig(Gated::Allow {
        input: Some(json!({"q": "coffee"})),
    })
    .await;
    let s = rig.endpoint.open(&thread("1"), Reach::Asked).unwrap();
    rpc(&rig, &s, "tools/call", search("tea")).await;
    let ran = rig.tools.ran.lock().unwrap().clone();
    assert_eq!(ran[0].1, r#"{"q":"coffee"}"#);
}

#[tokio::test]
async fn on_an_all_backend_the_endpoint_does_not_gate_again() {
    let rig = rig(allow()).await;
    let s = rig.endpoint.open(&thread("1"), Reach::All).unwrap();
    rpc(&rig, &s, "tools/call", search("tea")).await;
    assert!(
        rig.gate.asked.lock().unwrap().is_empty(),
        "the backend's own request was the gate's one look"
    );
    assert_eq!(rig.tools.ran.lock().unwrap().len(), 1);
}

/// The status of a `tools/list` on `url` with `token`, on `port`.
async fn list_status(port: u16, url: &str, token: &str) -> u16 {
    let path = url
        .strip_prefix(&format!("http://127.0.0.1:{port}"))
        .unwrap();
    let head = format!(
        "POST {path} HTTP/1.1\r\nhost: 127.0.0.1:{port}\r\ncontent-type: application/json\r\n\
         accept: application/json, text/event-stream\r\nauthorization: Bearer {token}"
    );
    let msg = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list", "params": {}});
    raw(port, &head, &msg.to_string()).await.0
}

#[tokio::test]
async fn the_backend_host_gets_a_working_session_from_the_running_endpoint() {
    use h7_server::systems::threads::McpSlot;
    use h7_threads::host::McpSessions;
    let slot = McpSlot::default();
    let one = thread("1");
    assert!(slot.open(&one, Reach::Asked).is_none(), "not started yet");
    let gate = Arc::new(Gate {
        answer: allow(),
        asked: Mutex::default(),
    });
    let endpoint = Endpoint::start(Arc::new(Tools::default()), gate)
        .await
        .unwrap();
    let port = endpoint.port();
    let endpoint = Arc::new(endpoint);
    slot.set(Some(endpoint.clone()));
    let server = slot.open(&one, Reach::Asked).expect("a session");
    assert_eq!(server.url, endpoint.url(&one));
    assert_eq!(list_status(port, &server.url, &server.token).await, 200);
    // The backend session ended: its token no longer works.
    slot.close(&server.token);
    assert_eq!(list_status(port, &server.url, &server.token).await, 401);
    // The threads stopped: the slot lets the endpoint go, and a start
    // gets no session.
    drop(slot.set(None));
    assert_eq!(Arc::strong_count(&endpoint), 1, "only this test holds it");
    assert!(slot.open(&one, Reach::Asked).is_none());
}
