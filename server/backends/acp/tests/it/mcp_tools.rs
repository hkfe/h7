//! Plugin tools on ACP agents (plugin API v3 14.1): an agent that declares
//! HTTP MCP gets H7's endpoint in `session/new` and `session/load`; one
//! that takes only stdio gets none.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::Path;

use h7_backend_acp::{
    AcpBackend, AcpDriver, GEMINI, MANIFEST, OPENCODE, mcp_server, takes_http_mcp,
};
use h7_backend_contract::{
    Backend, BackendManifest, EventBody, McpTransport, PluginTools, Reach, ToolKind, ToolView,
};
use h7_backend_runtime::{CliDriver, McpServer, Reaction, RpcOutbox, SessionStart};
use serde_json::{Value, json};

const TOKEN: &str = "0123456789abcdef-session-token";
const URL: &str = "http://127.0.0.1:4000/mcp/k1";

fn start(mcp: bool) -> SessionStart {
    let mut s = SessionStart::new("acp", "/w");
    s.program = Some("/opt/agent".into());
    s.args = vec!["--acp".into()];
    if mcp {
        s.mcp = Some(McpServer {
            url: URL.into(),
            token: TOKEN.into(),
        });
    }
    s
}

fn driver(start: &SessionStart) -> AcpDriver {
    AcpDriver::new(AcpBackend::new().unwrap().manifest(), start).unwrap()
}

fn parse(line: &str) -> Value {
    serde_json::from_str(line).unwrap()
}

/// The session request the driver sends once the agent answers
/// `initialize` with `capabilities`.
fn session_request(start: &SessionStart, capabilities: Value) -> Value {
    let mut d = driver(start);
    let mut rpc = RpcOutbox::new(true);
    let init = parse(&d.hello(&mut rpc)[0]);
    let answer = json!({"jsonrpc": "2.0", "id": init["id"],
        "result": {"protocolVersion": 1, "agentCapabilities": capabilities}});
    d.feed(format!("{answer}\n").as_bytes());
    let mut sent = Vec::new();
    for response in d.take_responses() {
        let request = rpc.resolve(&response).unwrap();
        let Reaction { lines, .. } = d.on_response(request, response, &mut rpc);
        sent.extend(lines.iter().map(|l| parse(l)));
    }
    sent.into_iter()
        .find(|l| {
            l["method"]
                .as_str()
                .is_some_and(|m| m.starts_with("session/"))
        })
        .expect("a session request")
}

fn h7_server() -> Value {
    json!([{
        "type": "http",
        "name": "h7",
        "url": URL,
        "headers": [{"name": "Authorization", "value": format!("Bearer {TOKEN}")}],
    }])
}

#[test]
fn every_acp_manifest_takes_plugin_tools_over_http_mcp_and_the_endpoint_gates_the_calls() {
    for (name, toml) in [
        ("acp", MANIFEST),
        ("gemini", GEMINI),
        ("opencode", OPENCODE),
    ] {
        let m = BackendManifest::parse(toml).unwrap();
        assert_eq!(m.tools.plugin_tools, PluginTools::Mcp, "{name}");
        assert_eq!(m.tools.transport, McpTransport::Http, "{name}");
        // An agent may run an MCP tool without asking: the endpoint gates it.
        assert_eq!(m.hooks.tool_check, Reach::Asked, "{name}");
    }
}

#[test]
fn an_agent_that_takes_http_mcp_gets_the_endpoint_in_a_new_session() {
    let http = json!({"mcpCapabilities": {"http": true}});
    let request = session_request(&start(true), http.clone());
    assert_eq!(request["method"], "session/new");
    assert_eq!(request["params"]["mcpServers"], h7_server());
    // No endpoint for this start: none.
    let request = session_request(&start(false), http);
    assert_eq!(request["params"]["mcpServers"], json!([]));
}

#[test]
fn a_loaded_session_gets_the_endpoint_too() {
    let mut resumed = start(true);
    resumed.resume = Some("s-old".into());
    let request = session_request(
        &resumed,
        json!({"loadSession": true, "mcpCapabilities": {"http": true}}),
    );
    assert_eq!(request["method"], "session/load");
    assert_eq!(request["params"]["sessionId"], "s-old");
    assert_eq!(request["params"]["mcpServers"], h7_server());
}

#[test]
fn an_agent_that_takes_only_stdio_mcp_gets_no_plugin_tools() {
    for capabilities in [
        json!({}),
        json!({"mcpCapabilities": {}}),
        json!({"mcpCapabilities": {"http": false, "sse": true}}),
    ] {
        assert!(!takes_http_mcp(&json!({"agentCapabilities": capabilities})));
        let request = session_request(&start(true), capabilities);
        assert_eq!(request["params"]["mcpServers"], json!([]));
    }
    assert!(takes_http_mcp(
        &json!({"agentCapabilities": {"mcpCapabilities": {"http": true}}})
    ));
}

#[test]
fn the_token_goes_over_stdin_not_the_command_line() {
    let d = driver(&start(true));
    let spec = d.launch().unwrap();
    assert!(spec.args.iter().all(|a| !a.contains(TOKEN)));
    let server = mcp_server(&McpServer {
        url: URL.into(),
        token: TOKEN.into(),
    });
    assert_eq!(json!([server]), h7_server());
}

#[test]
fn a_call_named_as_claude_names_it_shows_its_h7_name() {
    let mut d = driver(&start(true));
    let mut rpc = RpcOutbox::new(true);
    let init = parse(&d.hello(&mut rpc)[0]);
    let answer = json!({"jsonrpc": "2.0", "id": init["id"],
        "result": {"protocolVersion": 1, "agentCapabilities": {"mcpCapabilities": {"http": true}}}});
    d.feed(format!("{answer}\n").as_bytes());
    let mut sent = Vec::new();
    for response in d.take_responses() {
        let request = rpc.resolve(&response).unwrap();
        let Reaction { lines, .. } = d.on_response(request, response, &mut rpc);
        sent.extend(lines.iter().map(|l| parse(l)));
    }
    let ready = json!({"jsonrpc": "2.0", "id": sent[0]["id"], "result": {"sessionId": "s-1"}});
    d.feed(format!("{ready}\n").as_bytes());
    for response in d.take_responses() {
        let request = rpc.resolve(&response).unwrap();
        d.on_response(request, response, &mut rpc);
    }
    let update = json!({"jsonrpc": "2.0", "method": "session/update", "params": {
        "sessionId": "s-1",
        "update": {"sessionUpdate": "tool_call", "toolCallId": "c1", "kind": "other",
                   "title": "mcp__h7__notes_search", "rawInput": {"query": "todo"}}}});
    let events = d.feed(format!("{update}\n").as_bytes());
    let (name, input) = events
        .iter()
        .find_map(|e| match &e.body {
            EventBody::ToolCall { name, input, .. } => Some((name.clone(), input.clone())),
            _ => None,
        })
        .expect("the tool call");
    assert_eq!(name, "mcp__h7__notes_search");
    let view = ToolView::of(&name, &input, Path::new("/w"));
    assert_eq!(view.kind, ToolKind::Mcp);
    assert_eq!(view.verb, "notes.search");
}
