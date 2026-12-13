//! `h7 mcp-bridge`: started by an agent CLI from the MCP configuration H7
//! passes; serves plugin tools over MCP (JSON-RPC 2.0, one message per line
//! on stdin/stdout) by asking the server (`tool.list`, `tool.call`). Nothing
//! else is ever written to stdout.
//!
//! `H7_BRIDGE_TOKEN`, set by the server when it starts the agent, is the
//! secret the server knows the agent's session by; every `tool.call` carries
//! it, so the server can ask for approval in that session before it runs the
//! tool. The server never trusts a session id a caller claims. Without a
//! token (a bridge started by hand, or from a shell the agent runs) the
//! bridge still lists the tools, but the server refuses every call.

use std::process::ExitCode;
use std::sync::Arc;

use h7_client::{Client, ConnectOptions};
use h7_protocol::methods::{ClientKind, Empty, method};
use h7_protocol::plugin::{ToolCallParams, ToolCallResult, ToolInfo, ToolListResult};
use h7_server::backend::BRIDGE_TOKEN_ENV;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::sync::mpsc;
use tokio::task::JoinSet;

#[async_trait::async_trait]
pub trait Tools: Send + Sync {
    async fn list(&self) -> anyhow::Result<Vec<ToolInfo>>;
    /// `token` is the bridge token of the calling agent's session, when known.
    async fn call(
        &self,
        token: Option<&str>,
        name: &str,
        input: Value,
    ) -> anyhow::Result<ToolCallResult>;
}

const VERSIONS: [&str; 3] = ["2025-06-18", "2025-03-26", "2024-11-05"];

pub async fn relay<R, W>(
    tools: Arc<dyn Tools>,
    token: Option<String>,
    input: R,
    output: W,
) -> anyhow::Result<()>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin + Send + 'static,
{
    let (tx, mut rx) = mpsc::unbounded_channel::<Value>();
    let writer = tokio::spawn(async move {
        let mut output = output;
        while let Some(message) = rx.recv().await {
            let mut line = serde_json::to_vec(&message)?;
            line.push(b'\n');
            output.write_all(&line).await?;
            output.flush().await?;
        }
        anyhow::Ok(())
    });
    let mut lines = BufReader::new(input).lines();
    let mut tasks = JoinSet::new();
    while let Some(line) = lines.next_line().await? {
        if line.trim().is_empty() {
            continue;
        }
        let message: Value = match serde_json::from_str(&line) {
            Ok(message) => message,
            Err(error) => {
                let _ = tx.send(error_reply(
                    Value::Null,
                    -32700,
                    &format!("parse error: {error}"),
                ));
                continue;
            }
        };
        let Some(id) = message.get("id").cloned() else {
            continue; // a notification
        };
        let (tools, tx, token) = (Arc::clone(&tools), tx.clone(), token.clone());
        tasks.spawn(async move {
            let _ = tx.send(answer(tools.as_ref(), token.as_deref(), id, &message).await);
        });
    }
    while tasks.join_next().await.is_some() {}
    drop(tx);
    writer.await??;
    Ok(())
}

async fn answer(tools: &dyn Tools, token: Option<&str>, id: Value, message: &Value) -> Value {
    let params = message.get("params").cloned().unwrap_or(Value::Null);
    match message.get("method").and_then(Value::as_str).unwrap_or("") {
        "initialize" => {
            let asked = params
                .get("protocolVersion")
                .and_then(Value::as_str)
                .unwrap_or("");
            let version = if VERSIONS.contains(&asked) {
                asked
            } else {
                VERSIONS[0]
            };
            ok_reply(
                id,
                json!({"protocolVersion": version, "capabilities": {"tools": {}},
                    "serverInfo": {"name": "h7", "version": env!("CARGO_PKG_VERSION")}}),
            )
        }
        "ping" => ok_reply(id, json!({})),
        "tools/list" => match tools.list().await {
            Ok(mut list) => {
                // The server lists H7's own `h7_*` tools first, in their
                // order; the plugin tools after them are sorted by name.
                let own = list
                    .iter()
                    .take_while(|t| t.name.starts_with("h7_"))
                    .count();
                list[own..].sort_by(|a, b| a.name.cmp(&b.name));
                let tools: Vec<Value> = list
                    .into_iter()
                    .map(|t| {
                        // H7 cannot know what a plugin tool does, so it tells the
                        // client to treat every one as able to change things.
                        // Clients that decide from annotations whether to ask
                        // (Codex in `on-request`) then ask before each call.
                        json!({"name": t.name, "description": t.description, "inputSchema": t.input_schema,
                            "annotations": {"readOnlyHint": false, "destructiveHint": true, "openWorldHint": true}})
                    })
                    .collect();
                ok_reply(id, json!({"tools": tools}))
            }
            Err(error) => error_reply(id, -32603, &format!("{error:#}")),
        },
        "tools/call" => {
            let name = params
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let input = params
                .get("arguments")
                .cloned()
                .unwrap_or_else(|| json!({}));
            match tools.call(token, &name, input).await {
                Ok(result) => ok_reply(
                    id,
                    json!({"content": [{"type": "text", "text": result.text}], "isError": result.is_error}),
                ),
                Err(error) => error_reply(id, -32603, &format!("{error:#}")),
            }
        }
        other => error_reply(id, -32601, &format!("method not found: {other}")),
    }
}

fn ok_reply(id: Value, result: Value) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "result": result})
}

fn error_reply(id: Value, code: i32, message: &str) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}})
}

/// The token in `H7_BRIDGE_TOKEN`'s value; unset or empty: none.
fn token_from(value: Option<std::ffi::OsString>) -> Option<String> {
    value
        .and_then(|v| v.into_string().ok())
        .filter(|v| !v.is_empty())
}

struct ServerTools {
    client: Client,
}

#[async_trait::async_trait]
impl Tools for ServerTools {
    async fn list(&self) -> anyhow::Result<Vec<ToolInfo>> {
        let result: ToolListResult = self.client.request(method::TOOL_LIST, Empty {}).await?;
        Ok(result.tools)
    }
    async fn call(
        &self,
        token: Option<&str>,
        name: &str,
        input: Value,
    ) -> anyhow::Result<ToolCallResult> {
        Ok(self
            .client
            .request(
                method::TOOL_CALL,
                ToolCallParams {
                    name: name.into(),
                    input,
                    session_id: None,
                    bridge_token: token.map(str::to_string),
                },
            )
            .await?)
    }
}

pub fn run() -> anyhow::Result<ExitCode> {
    crate::cmd::runtime()?.block_on(async {
        // Never auto-start: the agent that started us was started by a running server.
        let client = match Client::connect(ConnectOptions {
            autostart: false,
            kind: ClientKind::Other,
            capabilities: vec![],
        })
        .await
        {
            Ok(client) => client,
            Err(error) => {
                eprintln!("h7 mcp-bridge: cannot reach the H7 server: {error}");
                return Ok(ExitCode::FAILURE);
            }
        };
        let token = token_from(std::env::var_os(BRIDGE_TOKEN_ENV));
        relay(
            Arc::new(ServerTools { client }),
            token,
            tokio::io::stdin(),
            tokio::io::stdout(),
        )
        .await?;
        Ok(ExitCode::SUCCESS)
    })
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use tokio::io::{AsyncReadExt, duplex};

    use super::*;

    /// Echoes the token of a `whoami` call, the text of any other.
    struct StubTools;
    #[async_trait::async_trait]
    impl Tools for StubTools {
        async fn list(&self) -> anyhow::Result<Vec<ToolInfo>> {
            Ok(vec![
                ToolInfo {
                    name: "h7_send".into(),
                    description: "t".into(),
                    input_schema: json!({"type":"object"}),
                },
                ToolInfo {
                    name: "h7_ask".into(),
                    description: "t".into(),
                    input_schema: json!({"type":"object"}),
                },
                ToolInfo {
                    name: "slow".into(),
                    description: "s".into(),
                    input_schema: json!({"type":"object"}),
                },
                ToolInfo {
                    name: "echo".into(),
                    description: "e".into(),
                    input_schema: json!({"type":"object"}),
                },
            ])
        }
        async fn call(
            &self,
            token: Option<&str>,
            name: &str,
            input: Value,
        ) -> anyhow::Result<ToolCallResult> {
            if name == "slow" {
                tokio::time::sleep(Duration::from_millis(300)).await;
            }
            let text = if name == "whoami" {
                token.unwrap_or("none").to_string()
            } else {
                input["text"].as_str().unwrap_or("").into()
            };
            Ok(ToolCallResult {
                text,
                is_error: false,
            })
        }
    }

    /// Feeds `lines` to the relay and returns every output line, parsed.
    async fn exchange(lines: &[&str]) -> Vec<Value> {
        exchange_as(None, lines).await
    }

    async fn exchange_as(token: Option<&str>, lines: &[&str]) -> Vec<Value> {
        let (mut in_w, in_r) = duplex(64 * 1024);
        let (out_w, mut out_r) = duplex(64 * 1024);
        let relay = tokio::spawn(relay(
            Arc::new(StubTools),
            token.map(str::to_string),
            in_r,
            out_w,
        ));
        for line in lines {
            in_w.write_all(line.as_bytes()).await.unwrap();
            in_w.write_all(b"\n").await.unwrap();
        }
        drop(in_w);
        let mut text = String::new();
        out_r.read_to_string(&mut text).await.unwrap();
        relay.await.unwrap().unwrap();
        text.lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect()
    }

    fn init(version: &str) -> String {
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":version}})
            .to_string()
    }

    #[tokio::test]
    async fn initialize_echoes_a_known_version() {
        let out = exchange(&[&init("2024-11-05")]).await;
        assert_eq!(
            out,
            vec![json!({"jsonrpc":"2.0","id":1,"result":{
                "protocolVersion":"2024-11-05","capabilities":{"tools":{}},
                "serverInfo":{"name":"h7","version":env!("CARGO_PKG_VERSION")}}})]
        );
    }

    #[tokio::test]
    async fn an_unknown_version_gets_the_newest() {
        let out = exchange(&[&init("1999-01-01")]).await;
        assert_eq!(out[0]["result"]["protocolVersion"], "2025-06-18");
    }

    #[tokio::test]
    async fn initialize_without_a_version_gets_the_newest() {
        let out =
            exchange(&[r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}"#]).await;
        assert_eq!(out[0]["result"]["protocolVersion"], "2025-06-18");
    }

    #[tokio::test]
    async fn tools_are_listed_h7_first_then_sorted() {
        let out = exchange(&[r#"{"jsonrpc":"2.0","id":3,"method":"tools/list"}"#]).await;
        let names: Vec<&str> = out[0]["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["name"].as_str().unwrap())
            .collect();
        assert_eq!(names, ["h7_send", "h7_ask", "echo", "slow"]);
        assert_eq!(
            out[0]["result"]["tools"][2]["inputSchema"],
            json!({"type":"object"})
        );
    }

    #[tokio::test]
    async fn tools_are_listed_as_destructive_so_clients_ask_first() {
        let out = exchange(&[r#"{"jsonrpc":"2.0","id":3,"method":"tools/list"}"#]).await;
        for tool in out[0]["result"]["tools"].as_array().unwrap() {
            assert_eq!(
                tool["annotations"],
                json!({"readOnlyHint": false, "destructiveHint": true, "openWorldHint": true}),
                "{tool}"
            );
        }
    }

    #[tokio::test]
    async fn a_call_returns_text_content() {
        let out = exchange(&[
            r#"{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"echo","arguments":{"text":"hi"}}}"#,
        ])
        .await;
        assert_eq!(
            out[0]["result"],
            json!({"content":[{"type":"text","text":"hi"}],"isError":false})
        );
    }

    #[tokio::test]
    async fn a_call_carries_the_token_of_the_bridge() {
        let call = r#"{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"whoami","arguments":{}}}"#;
        let out = exchange_as(Some("s9"), &[call]).await;
        assert_eq!(out[0]["result"]["content"][0]["text"], "s9");
        let out = exchange(&[call]).await;
        assert_eq!(out[0]["result"]["content"][0]["text"], "none");
    }

    #[tokio::test]
    async fn notifications_get_no_answer() {
        let out = exchange(&[r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#]).await;
        assert!(out.is_empty());
    }

    #[tokio::test]
    async fn requests_run_concurrently() {
        let out = exchange(&[
            r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"slow","arguments":{}}}"#,
            r#"{"jsonrpc":"2.0","id":2,"method":"ping"}"#,
        ])
        .await;
        assert_eq!(out[0]["id"], 2);
        assert_eq!(out[1]["id"], 1);
    }

    #[tokio::test]
    async fn garbage_is_a_parse_error_and_the_relay_goes_on() {
        let out = exchange(&["nope", r#"{"jsonrpc":"2.0","id":2,"method":"ping"}"#]).await;
        assert_eq!(out[0]["id"], Value::Null);
        assert_eq!(out[0]["error"]["code"], -32700);
        assert_eq!(out[1]["result"], json!({}));
    }

    #[tokio::test]
    async fn unknown_methods_are_refused() {
        let out = exchange(&[r#"{"jsonrpc":"2.0","id":5,"method":"resources/list"}"#]).await;
        assert_eq!(out[0]["error"]["code"], -32601);
    }

    #[test]
    fn the_token_comes_from_a_non_empty_h7_bridge_token() {
        assert_eq!(token_from(None), None);
        assert_eq!(token_from(Some("".into())), None);
        assert_eq!(token_from(Some("ab12".into())).as_deref(), Some("ab12"));
    }

    #[tokio::test]
    async fn it_ends_when_stdin_closes() {
        assert!(exchange(&[]).await.is_empty());
    }
}
