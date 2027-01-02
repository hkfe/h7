//! Plugin tools on Codex (plugin API v3 14.1): each thread start, resume
//! and fork gets H7's MCP endpoint as `mcp_servers` config overrides, the
//! token in the environment, and a plugin tool call shows its H7 name.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::Path;

use h7_backend_codex::{CodexBackend, CodexDriver, Mapper, mcp_config};
use h7_backend_contract::{
    Backend, EventBody, McpTransport, PluginTools, Reach, ToolKind, ToolView,
};
use h7_backend_runtime::{CliDriver, MCP_TOKEN_ENV, McpServer, Reaction, RpcOutbox, SessionStart};
use serde_json::{Value, json};

const TOKEN: &str = "0123456789abcdef-session-token";

fn with_mcp() -> SessionStart {
    let mut start = SessionStart::new("codex", "/w");
    start.mcp = Some(McpServer {
        url: "http://127.0.0.1:4000/mcp/k1".into(),
        token: TOKEN.into(),
    });
    start
}

fn driver(start: &SessionStart) -> CodexDriver {
    CodexDriver::new(CodexBackend::new().unwrap().manifest(), start).unwrap()
}

fn parse(line: &str) -> Value {
    serde_json::from_str(line).unwrap()
}

/// The thread request the driver sends once Codex answers `initialize`.
fn thread_request(start: &SessionStart) -> Value {
    let mut d = driver(start);
    let mut rpc = RpcOutbox::new(false);
    let init = parse(&d.hello(&mut rpc)[0]);
    let line = format!("{}\n", json!({"id": init["id"], "result": {}}));
    d.feed(line.as_bytes());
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
                .is_some_and(|m| m.starts_with("thread/"))
        })
        .expect("a thread request")
}

#[test]
fn the_manifest_takes_plugin_tools_over_http_mcp_and_the_endpoint_gates_the_calls() {
    let backend = CodexBackend::new().unwrap();
    let m = backend.manifest();
    assert_eq!(m.tools.plugin_tools, PluginTools::Mcp);
    assert_eq!(m.tools.transport, McpTransport::Http);
    // Codex may run an MCP tool without asking, so the endpoint gates it.
    assert_eq!(m.hooks.tool_check, Reach::Asked);
}

#[test]
fn a_new_resumed_or_forked_thread_gets_the_endpoint() {
    let want = json!({
        "mcp_servers.h7.url": "http://127.0.0.1:4000/mcp/k1",
        "mcp_servers.h7.bearer_token_env_var": MCP_TOKEN_ENV,
        // An install request waits on the person far past Codex's 60 s.
        "mcp_servers.h7.tool_timeout_sec": 1800,
    });
    let fresh = with_mcp();
    let mut resumed = with_mcp();
    resumed.resume = Some("t-old".into());
    let mut forked = resumed.clone();
    forked.fork = true;
    for (start, method) in [
        (fresh, "thread/start"),
        (resumed, "thread/resume"),
        (forked, "thread/fork"),
    ] {
        let request = thread_request(&start);
        assert_eq!(request["method"], method);
        assert_eq!(request["params"]["config"], want, "{method}");
        assert!(
            !request.to_string().contains(TOKEN),
            "the token is never in a request"
        );
    }
    assert_eq!(mcp_config(&with_mcp()), Some(want));
}

#[test]
fn the_token_is_in_the_environment_and_nowhere_else() {
    let d = driver(&with_mcp());
    let spec = d.launch().unwrap();
    assert_eq!(spec.env.get(MCP_TOKEN_ENV), Some(&Some(TOKEN.to_owned())));
    assert!(spec.args.iter().all(|a| !a.contains(TOKEN)));
}

#[test]
fn without_the_endpoint_a_thread_gets_no_config() {
    let plain = SessionStart::new("codex", "/w");
    let request = thread_request(&plain);
    assert_eq!(request["method"], "thread/start");
    assert_eq!(request["params"].get("config"), None);
    assert_eq!(
        driver(&plain).launch().unwrap().env.get(MCP_TOKEN_ENV),
        None
    );
}

#[test]
fn a_plugin_tool_call_shows_its_h7_name() {
    let mut mapper = Mapper::new();
    let item = json!({
        "type": "mcpToolCall", "id": "m1", "server": "h7", "tool": "notes_search",
        "arguments": {"query": "todo"}, "status": "inProgress",
    });
    let events = mapper.notification("item/started", &json!({"item": item}));
    let Some(EventBody::ToolCall { name, input, .. }) = events.first() else {
        panic!("{events:?}");
    };
    // The same name Claude gives it, so a rule made on one holds on the
    // other; the row says the H7 name.
    assert_eq!(name, "mcp__h7__notes_search");
    let view = ToolView::of(name, input, Path::new("/w"));
    assert_eq!(view.kind, ToolKind::Mcp);
    assert_eq!(view.verb, "notes.search");
}
