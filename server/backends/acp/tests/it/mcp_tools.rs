//! Plugin tools on ACP agents (plugin API v3 14.1): an agent that declares
//! HTTP MCP gets H7's endpoint in `session/new` and `session/load`; one
//! that takes only stdio gets none.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::Path;

use h7_backend_acp::{
    AcpBackend, AcpDriver, AcpParser, GEMINI, MANIFEST, OPENCODE, mcp_server, takes_http_mcp,
};
use h7_backend_contract::{
    Backend, BackendManifest, EventBody, Lines, McpTransport, PluginTools, Reach, StreamParser,
    ToolKind, ToolView, codes,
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

/// The notices the driver raises once the agent answers `initialize` with
/// `capabilities`.
fn init_notices(start: &SessionStart, capabilities: Value) -> Vec<(Option<String>, String)> {
    let mut d = driver(start);
    let mut rpc = RpcOutbox::new(true);
    let init = parse(&d.hello(&mut rpc)[0]);
    let answer = json!({"jsonrpc": "2.0", "id": init["id"],
        "result": {"protocolVersion": 1, "agentCapabilities": capabilities}});
    d.feed(format!("{answer}\n").as_bytes());
    let mut notices = Vec::new();
    for response in d.take_responses() {
        let request = rpc.resolve(&response).unwrap();
        let Reaction { events, .. } = d.on_response(request, response, &mut rpc);
        notices.extend(events.into_iter().filter_map(|e| match e.body {
            EventBody::Notice { code, text, .. } => Some((code, text)),
            _ => None,
        }));
    }
    notices
}

#[test]
fn an_agent_that_takes_only_stdio_mcp_is_said_to_have_no_plugin_tools() {
    let notices = init_notices(&start(true), json!({"mcpCapabilities": {"sse": true}}));
    assert_eq!(notices.len(), 1, "{notices:?}");
    assert_eq!(notices[0].0.as_deref(), Some(codes::UNSUPPORTED));
    assert!(notices[0].1.contains("plugin tools"), "{notices:?}");
    // HTTP, or no endpoint for this start: nothing to say.
    let http = json!({"mcpCapabilities": {"http": true}});
    assert!(init_notices(&start(true), http).is_empty());
    assert!(init_notices(&start(false), json!({})).is_empty());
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

/// The bodies `line` makes in a parser of session `s-1`.
fn feed(parser: &mut Lines<AcpParser>, line: Value) -> Vec<EventBody> {
    let events = parser.feed(format!("{line}\n").as_bytes());
    events.into_iter().map(|e| e.body).collect()
}

/// A tool call and its ask as OpenCode sends them for H7's `notes.search`
/// (`h7_<plugin>_<tool>`), and Gemini's ask (the tool in `_meta`, no
/// arguments). Both reach the gate as `mcp__h7__notes_search`, the name
/// the endpoint's call goes by, so the gate keeps the answer for it.
#[test]
fn a_plugin_tool_the_agent_calls_and_asks_about_goes_by_its_h7_name() {
    let mut parser = Lines::new(AcpParser::new(Some("s-1".into())));
    let call = json!({"jsonrpc": "2.0", "method": "session/update", "params": {
        "sessionId": "s-1",
        "update": {"sessionUpdate": "tool_call", "toolCallId": "c1", "kind": "other",
                   "name": "h7_notes_search", "title": "h7_notes_search",
                   "status": "pending", "rawInput": {"query": "todo"}}}});
    let events = feed(&mut parser, call);
    let (name, input) = events
        .iter()
        .find_map(|e| match e {
            EventBody::ToolCall { name, input, .. } => Some((name.clone(), input.clone())),
            _ => None,
        })
        .expect("the tool call");
    assert_eq!(name, "mcp__h7__notes_search");
    let view = ToolView::of(&name, &input, Path::new("/w"));
    assert_eq!(view.kind, ToolKind::Mcp);
    assert_eq!(view.verb, "notes.search");
    let options = json!([{"optionId": "once", "kind": "allow_once", "name": "Allow once"}]);
    let opencode = json!({"jsonrpc": "2.0", "id": 9, "method": "session/request_permission",
        "params": {"sessionId": "s-1", "options": options,
            "toolCall": {"toolCallId": "c1", "name": "h7_notes_search",
                "title": "h7_notes_search", "kind": "other", "status": "pending",
                "rawInput": {"query": "todo"}}}});
    let gemini = json!({"jsonrpc": "2.0", "id": 10, "method": "session/request_permission",
        "params": {"sessionId": "s-1", "options": options,
            "toolCall": {"toolCallId": "c2", "title": "notes_search(query: todo)",
                "kind": "other", "status": "pending",
                "_meta": {"gemini-cli": {"mcp": {"server_name": "h7", "tool_name": "notes_search"}}}}}});
    let asked = |events: Vec<EventBody>| {
        events
            .into_iter()
            .find_map(|e| match e {
                EventBody::ApprovalNeeded { tool, input, .. } => Some((tool, input)),
                _ => None,
            })
            .expect("an ask")
    };
    let (tool, input) = asked(feed(&mut parser, opencode));
    assert_eq!(tool, "mcp__h7__notes_search");
    assert_eq!(input, json!({"query": "todo"}), "the endpoint call's input");
    let (tool, input) = asked(feed(&mut parser, gemini));
    assert_eq!(tool, "mcp__h7__notes_search");
    assert_eq!(input, json!({}), "Gemini sends no arguments");
}
