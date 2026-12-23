//! What a Codex launch adds for H7's own MCP server (spec §10.1).
//!
//! Codex takes MCP servers through its config. H7 sends its server as a
//! config override (`mcp_servers.h7`, as `-c` would) in `thread/start`
//! and `thread/resume`, over stdin. So the launch's token is never on a
//! command line, and never in Codex's own environment, where its shell
//! commands could read it.

use h7_backend::McpServer;
use serde_json::{Value, json};

/// The name of H7's server in Codex's config.
pub const SERVER_NAME: &str = "h7";

/// Whether Codex's calls to H7's MCP tools reach H7's approval gate
/// (spec §10.1, "Backends caps Mcp"). Not yet: the driver answers only
/// command and file approvals and refuses every other request, so an MCP
/// tool approval never reaches the gate or its card. Until a recording
/// shows the calls are gated, the driver drops `Launch.mcp`.
pub const MCP_GATED: bool = false;

/// The `config` overrides that add `server`, or `None` without one. The
/// server makes sure its paths are UTF-8, so the lossy form never changes
/// one.
pub(crate) fn mcp_config(server: Option<&McpServer>) -> Option<Value> {
    let server = server?;
    Some(json!({ format!("mcp_servers.{SERVER_NAME}"): {
        "command": server.command.to_string_lossy(),
        "args": server.args,
        "env": server.env,
    }}))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn server() -> McpServer {
        McpServer {
            command: "/opt/h7/h7-server".into(),
            args: vec!["mcp".into(), "--thread".into(), "t1".into()],
            env: [
                ("H7_MCP_TOKEN".to_owned(), "secret".to_owned()),
                ("H7_SOCKET".to_owned(), "/home/u/.h7/h7.sock".to_owned()),
            ]
            .into(),
            config_file: Some("/home/u/.h7/run/mcp/t1-ab.json".into()),
        }
    }

    #[test]
    fn the_server_is_one_config_override() {
        assert_eq!(
            mcp_config(Some(&server())),
            Some(json!({"mcp_servers.h7": {
                "command": "/opt/h7/h7-server",
                "args": ["mcp", "--thread", "t1"],
                "env": {"H7_MCP_TOKEN": "secret", "H7_SOCKET": "/home/u/.h7/h7.sock"},
            }}))
        );
    }

    #[test]
    fn no_server_adds_nothing() {
        assert_eq!(mcp_config(None), None);
    }
}
