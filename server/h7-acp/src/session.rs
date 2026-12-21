//! What an ACP session gets for H7's own MCP server (spec §10.1).
//!
//! ACP agents take MCP servers in `session/new` and `session/load`. Every
//! agent must take a stdio server, so no capability is checked. The token
//! goes in the server's `env`, over stdin: never on a command line, and
//! never in the agent's own environment.

use h7_backend::McpServer;
use serde_json::{Value, json};

/// The name of H7's server for the agent.
pub const SERVER_NAME: &str = "h7";

/// Whether the agent's calls to H7's MCP tools reach H7's approval gate
/// (spec §10.1, "Backends caps Mcp"). Not yet: a call is gated only when
/// the agent chooses to send `session/request_permission`, and nothing
/// confirms an agent does so for MCP tools. Until a recording shows it,
/// the driver drops `Launch.mcp`.
pub const MCP_GATED: bool = false;

/// The `mcpServers` of a session: H7's server, if the launch has one.
/// ACP wants an absolute command; the server gives its own path, which
/// is. The server makes sure its paths are UTF-8, so the lossy form never
/// changes one.
pub(crate) fn mcp_servers(server: Option<&McpServer>) -> Value {
    let Some(server) = server else {
        return json!([]);
    };
    let env: Vec<Value> = (server.env.iter())
        .map(|(name, value)| json!({"name": name, "value": value}))
        .collect();
    json!([{
        "name": SERVER_NAME,
        "command": server.command.to_string_lossy(),
        "args": server.args,
        "env": env,
    }])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn server() -> McpServer {
        McpServer {
            command: "/opt/h7/h7-server".into(),
            args: vec!["mcp".into(), "--thread".into(), "t1".into()],
            env: [
                ("H7_SOCKET".to_owned(), "/home/u/.h7/h7.sock".to_owned()),
                ("H7_MCP_TOKEN".to_owned(), "secret".to_owned()),
            ]
            .into(),
            config_file: Some("/home/u/.h7/run/mcp/t1-ab.json".into()),
        }
    }

    #[test]
    fn the_server_is_a_stdio_server_with_its_env_as_pairs() {
        assert_eq!(
            mcp_servers(Some(&server())),
            json!([{
                "name": "h7",
                "command": "/opt/h7/h7-server",
                "args": ["mcp", "--thread", "t1"],
                "env": [
                    {"name": "H7_MCP_TOKEN", "value": "secret"},
                    {"name": "H7_SOCKET", "value": "/home/u/.h7/h7.sock"},
                ],
            }])
        );
    }

    #[test]
    fn no_server_is_an_empty_list() {
        assert_eq!(mcp_servers(None), json!([]));
    }
}
