//! `h7-server mcp`: a small MCP server on stdio (spec §10.1).
//!
//! The backend starts it for one thread and talks JSON-RPC 2.0 to it, one
//! message per line. It answers `initialize`, `ping`, `tools/list` and
//! `tools/call`, and nothing else; the tools themselves come from a
//! [`ToolHost`] (the hub, through the local socket).
//!
//! - Only JSON-RPC goes to stdout. Anything else would break the stream.
//! - A notification (no `id`) never gets an answer, and neither does a
//!   response the client sends.
//! - A tool that fails is a result with `isError`, which the agent reads;
//!   a protocol error is only for a request the shim cannot run.
//! - Tools are refused until `initialize`; `ping` always answers.

use std::io::{self, BufRead, Write};

use serde_json::{Map, Value, json};

/// The MCP version this shim answers with when the client asks for one it
/// does not know.
pub const LATEST_VERSION: &str = "2025-11-25";

/// Every MCP version the shim speaks. They differ in nothing it uses.
const VERSIONS: [&str; 4] = [LATEST_VERSION, "2025-06-18", "2025-03-26", "2024-11-05"];

/// JSON-RPC 2.0 error codes.
pub const PARSE_ERROR: i64 = -32700;
pub const INVALID_REQUEST: i64 = -32600;
pub const METHOD_NOT_FOUND: i64 = -32601;
pub const INVALID_PARAMS: i64 = -32602;
pub const INTERNAL_ERROR: i64 = -32603;

/// One tool as `tools/list` shows it.
#[derive(Debug, Clone, PartialEq)]
pub struct Tool {
    pub name: String,
    pub description: String,
    /// A JSON Schema object for the input.
    pub input_schema: Value,
}

/// What a tool returned.
#[derive(Debug, Clone, PartialEq)]
pub enum CallOutput {
    Text(String),
    /// The tool failed: the agent sees this text as an `isError` result.
    Error(String),
}

/// Why a call reached no tool.
#[derive(Debug, Clone, PartialEq)]
pub enum CallError {
    /// No tool of that name: a protocol error (invalid params).
    UnknownTool,
    /// The host could not run it (for example, the server is gone): the
    /// agent sees this text as an `isError` result.
    Failed(String),
}

/// Where the tools live.
pub trait ToolHost {
    /// The tools of this thread. An error is the text the client sees.
    fn list(&mut self) -> Result<Vec<Tool>, String>;
    /// Runs one tool. `arguments` is always a JSON object.
    fn call(&mut self, name: &str, arguments: Value) -> Result<CallOutput, CallError>;
}

/// The protocol state of one connection.
pub struct Shim<H> {
    host: H,
    initialized: bool,
}

/// A request's `id`: a string or a number (JSON-RPC 2.0), or null when the
/// request could not be read.
type Id = Value;

impl<H: ToolHost> Shim<H> {
    pub fn new(host: H) -> Self {
        Self {
            host,
            initialized: false,
        }
    }

    #[cfg(test)]
    pub fn host(&self) -> &H {
        &self.host
    }

    /// Handles one line from the client; returns the line to send back,
    /// without its newline, if there is one.
    pub fn handle(&mut self, line: &str) -> Option<String> {
        let answer = match serde_json::from_str::<Value>(line) {
            Ok(message) => self.message(message)?,
            Err(e) => error(&Value::Null, PARSE_ERROR, &format!("not JSON: {e}")),
        };
        // serde_json escapes control characters in strings, so this is
        // one line.
        Some(answer.to_string())
    }

    fn message(&mut self, message: Value) -> Option<Value> {
        let Value::Object(mut message) = message else {
            return Some(error(
                &Value::Null,
                INVALID_REQUEST,
                "a message must be one JSON object",
            ));
        };
        let id = message.remove("id");
        if let Some(id) = &id
            && !(id.is_string() || id.is_number() || id.is_null())
        {
            return Some(error(&Value::Null, INVALID_REQUEST, "a bad id"));
        }
        let id_or_null = id.clone().unwrap_or(Value::Null);
        if message.get("jsonrpc").and_then(Value::as_str) != Some("2.0") {
            return Some(error(
                &id_or_null,
                INVALID_REQUEST,
                "jsonrpc must be \"2.0\"",
            ));
        }
        let method = match message.remove("method") {
            Some(Value::String(method)) => method,
            // A response to something the shim never asked: ignore it.
            None if message.contains_key("result") || message.contains_key("error") => {
                return None;
            }
            _ => return Some(error(&id_or_null, INVALID_REQUEST, "no method")),
        };
        let params = message.remove("params").unwrap_or(Value::Null);
        // A notification: run nothing that needs an answer, send none.
        let id = id?;
        Some(match self.request(&method, params) {
            Ok(result) => json!({"jsonrpc": "2.0", "id": id, "result": result}),
            Err((code, text)) => error(&id, code, &text),
        })
    }

    fn request(&mut self, method: &str, params: Value) -> Result<Value, (i64, String)> {
        match method {
            "ping" => Ok(json!({})),
            "initialize" => {
                self.initialized = true;
                Ok(initialize(&params))
            }
            "tools/list" | "tools/call" if !self.initialized => {
                Err((INVALID_REQUEST, "initialize first".to_owned()))
            }
            "tools/list" => self.list(),
            "tools/call" => self.call(params),
            _ => Err((METHOD_NOT_FOUND, format!("no method {method}"))),
        }
    }

    fn list(&mut self) -> Result<Value, (i64, String)> {
        let tools = self.host.list().map_err(|e| (INTERNAL_ERROR, e))?;
        let tools: Vec<Value> = tools
            .into_iter()
            .map(|tool| {
                json!({
                    "name": tool.name,
                    "description": tool.description,
                    "inputSchema": tool.input_schema,
                })
            })
            .collect();
        Ok(json!({ "tools": tools }))
    }

    fn call(&mut self, params: Value) -> Result<Value, (i64, String)> {
        let bad = |text: &str| (INVALID_PARAMS, text.to_owned());
        let Value::Object(mut params) = params else {
            return Err(bad("tools/call needs params"));
        };
        let Some(Value::String(name)) = params.remove("name") else {
            return Err(bad("tools/call needs a name"));
        };
        let arguments = match params.remove("arguments") {
            None | Some(Value::Null) => Value::Object(Map::new()),
            Some(arguments @ Value::Object(_)) => arguments,
            Some(_) => return Err(bad("arguments must be an object")),
        };
        match self.host.call(&name, arguments) {
            Ok(CallOutput::Text(text)) => Ok(content(&text, false)),
            Ok(CallOutput::Error(text)) | Err(CallError::Failed(text)) => Ok(content(&text, true)),
            Err(CallError::UnknownTool) => Err((INVALID_PARAMS, format!("no tool {name}"))),
        }
    }
}

/// Serves one client: reads lines from `input` until it ends, and writes
/// each answer as one line to `output`.
pub fn serve(input: impl BufRead, mut output: impl Write, host: impl ToolHost) -> io::Result<()> {
    let mut shim = Shim::new(host);
    for line in input.lines() {
        let line = line?;
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        if let Some(answer) = shim.handle(line) {
            output.write_all(answer.as_bytes())?;
            output.write_all(b"\n")?;
            output.flush()?;
        }
    }
    Ok(())
}

/// The `initialize` result: the client's version when the shim speaks it,
/// its own otherwise (the client then decides).
fn initialize(params: &Value) -> Value {
    let asked = params.get("protocolVersion").and_then(Value::as_str);
    let version = asked
        .filter(|asked| VERSIONS.contains(asked))
        .unwrap_or(LATEST_VERSION);
    json!({
        "protocolVersion": version,
        "capabilities": {"tools": {"listChanged": false}},
        "serverInfo": {"name": "h7", "version": env!("CARGO_PKG_VERSION")},
    })
}

fn content(text: &str, is_error: bool) -> Value {
    json!({"content": [{"type": "text", "text": text}], "isError": is_error})
}

fn error(id: &Id, code: i64, message: &str) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}})
}

#[cfg(test)]
mod tests;
