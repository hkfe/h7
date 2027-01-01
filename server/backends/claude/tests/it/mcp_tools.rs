//! Plugin tools on Claude Code (plugin API v3 14.1): the session gets H7's
//! MCP endpoint with `--mcp-config`, the token in its environment, and a
//! plugin tool call shows its H7 name in the transcript and on the card.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::Path;

use h7_backend_claude::{ClaudeBackend, ClaudeDriver, mcp_config};
use h7_backend_contract::{
    Backend, EventBody, McpTransport, PluginTools, Reach, ToolKind, ToolView,
};
use h7_backend_runtime::{CliDriver, MCP_TOKEN_ENV, McpServer, SessionStart};
use serde_json::{Value, json};

const TOKEN: &str = "0123456789abcdef-session-token";

fn with_mcp() -> SessionStart {
    let mut start = SessionStart::new("claude", "/w");
    start.mcp = Some(McpServer {
        url: "http://127.0.0.1:4000/mcp/k1".into(),
        token: TOKEN.into(),
    });
    start
}

fn driver(start: &SessionStart) -> ClaudeDriver {
    ClaudeDriver::new(ClaudeBackend::new().unwrap().manifest(), start).unwrap()
}

fn after(args: &[String], flag: &str) -> Option<String> {
    let at = args.iter().position(|a| a == flag)?;
    args.get(at + 1).cloned()
}

#[test]
fn the_manifest_takes_plugin_tools_over_http_mcp_and_every_call_reaches_the_gate() {
    let backend = ClaudeBackend::new().unwrap();
    let m = backend.manifest();
    assert_eq!(m.tools.plugin_tools, PluginTools::Mcp);
    assert_eq!(m.tools.transport, McpTransport::Http);
    // So the endpoint does not gate a call the CLI already asked about.
    assert_eq!(m.hooks.tool_check, Reach::All);
}

#[test]
fn the_endpoint_goes_in_mcp_config_and_the_token_only_in_the_environment() {
    let d = driver(&with_mcp());
    let args = d.args();
    let config: Value = serde_json::from_str(&after(&args, "--mcp-config").unwrap()).unwrap();
    let h7 = &config["mcpServers"]["h7"];
    assert_eq!(h7["type"], "http");
    assert_eq!(h7["url"], "http://127.0.0.1:4000/mcp/k1");
    assert_eq!(h7["headers"]["Authorization"], "Bearer ${H7_MCP_TOKEN}");
    assert!(
        args.iter().all(|a| !a.contains(TOKEN)),
        "the token is never on the command line"
    );
    let spec = d.launch().unwrap();
    assert_eq!(spec.env.get(MCP_TOKEN_ENV), Some(&Some(TOKEN.to_owned())));
    assert_eq!(
        mcp_config(&with_mcp()).unwrap(),
        after(&args, "--mcp-config").unwrap()
    );
}

#[test]
fn without_the_endpoint_there_is_no_mcp_config() {
    let plain = SessionStart::new("claude", "/w");
    let d = driver(&plain);
    assert_eq!(after(&d.args(), "--mcp-config"), None);
    assert_eq!(d.launch().unwrap().env.get(MCP_TOKEN_ENV), None);
    assert_eq!(mcp_config(&plain), None);
}

#[test]
fn the_fallback_launch_keeps_the_endpoint() {
    let mut start = with_mcp();
    start.resume = Some("gone".into());
    let d = driver(&start);
    let spec = d.fallback().unwrap();
    assert!(after(&spec.args, "--mcp-config").is_some());
    assert_eq!(after(&spec.args, "--resume"), None);
    assert_eq!(spec.env.get(MCP_TOKEN_ENV), Some(&Some(TOKEN.to_owned())));
}

#[test]
fn a_plugin_tool_call_shows_its_h7_name_in_the_transcript_and_on_the_card() {
    let mut d = driver(&with_mcp());
    let init = r#"{"type":"system","subtype":"init","cwd":"/w","session_id":"s","tools":["mcp__h7__notes_search"],"mcp_servers":[{"name":"h7","status":"connected"}],"model":"m","permissionMode":"default","slash_commands":[]}"#;
    let call = r#"{"type":"assistant","message":{"model":"m","id":"a1","type":"message","role":"assistant","content":[{"type":"tool_use","id":"toolu_p1","name":"mcp__h7__notes_search","input":{"query":"todo"}}],"usage":{"input_tokens":1,"output_tokens":1}},"parent_tool_use_id":null,"session_id":"s"}"#;
    let ask = r#"{"type":"control_request","request_id":"req-p1","request":{"subtype":"can_use_tool","tool_name":"mcp__h7__notes_search","input":{"query":"todo"},"tool_use_id":"toolu_p1"}}"#;
    let events = d.feed(format!("{init}\n{call}\n{ask}\n").as_bytes());
    let called = events
        .iter()
        .find_map(|e| match &e.body {
            EventBody::ToolCall { name, input, .. } => Some((name.clone(), input.clone())),
            _ => None,
        })
        .expect("the tool call");
    let asked = events
        .iter()
        .find_map(|e| match &e.body {
            EventBody::ApprovalNeeded { tool, input, .. } => Some((tool.clone(), input.clone())),
            _ => None,
        })
        .expect("the approval request");
    for (name, input) in [called, asked] {
        // The rules and the gate key on the agent's name; the rows say
        // the H7 name.
        assert_eq!(name, "mcp__h7__notes_search");
        assert_eq!(input, json!({"query": "todo"}));
        let view = ToolView::of(&name, &input, Path::new("/w"));
        assert_eq!(view.kind, ToolKind::Mcp);
        assert_eq!(view.verb, "notes.search");
        assert!(
            view.summary.starts_with("notes.search "),
            "{}",
            view.summary
        );
    }
}
