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
//! - `tools/list` and `tools/call` run on their own threads, so a slow
//!   tool never holds up `ping` or other calls. Answers may come out of
//!   order; the client matches them by id. A cancelled call still runs to
//!   the end and still answers, and the client drops that answer. A call
//!   whose host panics, or whose thread cannot start, answers an internal
//!   error.

use std::io::{self, BufRead, Write};
use std::panic::{self, AssertUnwindSafe};
use std::sync::{Mutex, PoisonError};
use std::thread;

use serde_json::{Map, Value, json};

/// The MCP version this shim answers with when the client asks for one it
/// does not know.
pub const LATEST_VERSION: &str = "2025-11-25";

/// Every MCP version the shim speaks. They differ in nothing it uses.
/// 2025-03-26 is left out on purpose: it requires JSON-RPC batches, which
/// the shim refuses, so a client asking for it gets [`LATEST_VERSION`].
const VERSIONS: [&str; 3] = [LATEST_VERSION, "2025-06-18", "2024-11-05"];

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

/// Where the tools live. [`serve`] runs several calls at once, each on its
/// own thread, so a host takes `&self` and must be `Sync`.
pub trait ToolHost {
    /// The tools of this thread. An error is the text the client sees.
    fn list(&self) -> Result<Vec<Tool>, String>;
    /// Runs one tool. `arguments` is always a JSON object.
    fn call(&self, name: &str, arguments: Value) -> Result<CallOutput, CallError>;
}

/// What to do with one line from the client.
#[derive(Debug, PartialEq)]
pub enum Step {
    /// Send nothing.
    Quiet,
    /// Send this answer now.
    Answer(Value),
    /// Ask the host, then send what [`Job::run`] returns.
    Run(Job),
}

/// A request that needs the host.
#[derive(Debug, PartialEq)]
pub struct Job {
    id: Value,
    work: Work,
}

#[derive(Debug, PartialEq)]
enum Work {
    List,
    Call { name: String, arguments: Value },
}

impl Job {
    /// Asks the host and returns the answer to send.
    pub fn run(self, host: &impl ToolHost) -> Value {
        let result = match self.work {
            Work::List => list(host),
            Work::Call { name, arguments } => call(host, &name, arguments),
        };
        reply(&self.id, result)
    }

    /// Like [`Job::run`], but a host that panics answers an internal
    /// error instead of leaving the request unanswered.
    fn run_caught(self, host: &impl ToolHost) -> Value {
        let id = self.id.clone();
        panic::catch_unwind(AssertUnwindSafe(|| self.run(host)))
            .unwrap_or_else(|_| error(&id, INTERNAL_ERROR, "the tool host failed"))
    }
}

/// The protocol state of one connection.
#[derive(Debug, Default)]
pub struct Shim {
    initialized: bool,
}

impl Shim {
    pub fn new() -> Self {
        Self::default()
    }

    /// Reads one line from the client, without or with its line end.
    pub fn read(&mut self, line: &[u8]) -> Step {
        let Ok(line) = std::str::from_utf8(line) else {
            return Step::Answer(error(&Value::Null, PARSE_ERROR, "not UTF-8"));
        };
        let line = line.trim();
        if line.is_empty() {
            return Step::Quiet;
        }
        match serde_json::from_str::<Value>(line) {
            Ok(message) => self.message(message),
            Err(e) => Step::Answer(error(&Value::Null, PARSE_ERROR, &format!("not JSON: {e}"))),
        }
    }

    /// Handles one line and runs its job, if any, right away; returns the
    /// line to send back, without its newline, if there is one.
    pub fn handle(&mut self, host: &impl ToolHost, line: &str) -> Option<String> {
        // serde_json escapes control characters in strings, so an answer
        // is one line.
        match self.read(line.as_bytes()) {
            Step::Quiet => None,
            Step::Answer(answer) => Some(answer.to_string()),
            Step::Run(job) => Some(job.run(host).to_string()),
        }
    }

    fn message(&mut self, message: Value) -> Step {
        let Value::Object(mut message) = message else {
            return Step::Answer(error(
                &Value::Null,
                INVALID_REQUEST,
                "a message must be one JSON object",
            ));
        };
        // A response to something the shim never asked: ignore it.
        if !message.contains_key("method")
            && (message.contains_key("result") || message.contains_key("error"))
        {
            return Step::Quiet;
        }
        let id = message.remove("id");
        // MCP ids are a string or an integer, never null.
        if let Some(id) = &id
            && !(id.is_string() || id.is_i64() || id.is_u64())
        {
            return Step::Answer(error(
                &Value::Null,
                INVALID_REQUEST,
                "an id must be a string or an integer",
            ));
        }
        let id_or_null = id.clone().unwrap_or(Value::Null);
        if message.get("jsonrpc").and_then(Value::as_str) != Some("2.0") {
            return Step::Answer(error(
                &id_or_null,
                INVALID_REQUEST,
                "jsonrpc must be \"2.0\"",
            ));
        }
        let Some(Value::String(method)) = message.remove("method") else {
            return Step::Answer(error(&id_or_null, INVALID_REQUEST, "no method"));
        };
        let params = message.remove("params").unwrap_or(Value::Null);
        // A notification: run nothing that needs an answer, send none.
        let Some(id) = id else {
            return Step::Quiet;
        };
        self.request(id, &method, params)
    }

    fn request(&mut self, id: Value, method: &str, params: Value) -> Step {
        let result = match method {
            "ping" => Ok(json!({})),
            "initialize" => {
                self.initialized = true;
                Ok(initialize(&params))
            }
            "tools/list" | "tools/call" if !self.initialized => {
                Err((INVALID_REQUEST, "initialize first".to_owned()))
            }
            "tools/list" => {
                return Step::Run(Job {
                    id,
                    work: Work::List,
                });
            }
            "tools/call" => match call_params(params) {
                Ok(work) => return Step::Run(Job { id, work }),
                Err(e) => Err(e),
            },
            _ => Err((METHOD_NOT_FOUND, format!("no method {method}"))),
        };
        Step::Answer(reply(&id, result))
    }
}

/// Serves one client: reads lines from `input` until it ends, and writes
/// each answer as one line to `output`. Host requests run on their own
/// threads; it returns once input has ended and every one has answered.
pub fn serve<W, H>(mut input: impl BufRead, output: W, host: H) -> io::Result<()>
where
    W: Write + Send,
    H: ToolHost + Sync,
{
    let mut shim = Shim::new();
    let output = Mutex::new(output);
    let broken: Mutex<Option<io::Error>> = Mutex::new(None);
    let (host, output_ref, broken_ref) = (&host, &output, &broken);
    let read = thread::scope(|scope| -> io::Result<()> {
        let mut line = Vec::new();
        loop {
            line.clear();
            if input.read_until(b'\n', &mut line)? == 0 {
                return Ok(());
            }
            match shim.read(&line) {
                Step::Quiet => {}
                Step::Answer(answer) => send(output_ref, &answer)?,
                Step::Run(job) => {
                    let id = job.id.clone();
                    let spawned = thread::Builder::new()
                        .name("h7-mcp-call".into())
                        .spawn_scoped(scope, move || {
                            if let Err(e) = send(output_ref, &job.run_caught(host)) {
                                *lock(broken_ref) = Some(e);
                            }
                        });
                    // No thread for this call: answer it and keep serving.
                    if spawned.is_err() {
                        let answer = error(&id, INTERNAL_ERROR, "could not start the call");
                        send(output_ref, &answer)?;
                    }
                }
            }
            if let Some(e) = lock(broken_ref).take() {
                return Err(e);
            }
        }
    });
    read?;
    match lock(&broken).take() {
        Some(e) => Err(e),
        None => Ok(()),
    }
}

/// Writes one answer and its newline in one go, so answers from different
/// threads never mix.
fn send(output: &Mutex<impl Write>, answer: &Value) -> io::Result<()> {
    let mut line = answer.to_string().into_bytes();
    line.push(b'\n');
    let mut output = lock(output);
    output.write_all(&line)?;
    output.flush()
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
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

fn call_params(params: Value) -> Result<Work, (i64, String)> {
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
    Ok(Work::Call { name, arguments })
}

fn list(host: &impl ToolHost) -> Result<Value, (i64, String)> {
    let tools = host.list().map_err(|e| (INTERNAL_ERROR, e))?;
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

fn call(host: &impl ToolHost, name: &str, arguments: Value) -> Result<Value, (i64, String)> {
    match host.call(name, arguments) {
        Ok(CallOutput::Text(text)) => Ok(content(&text, false)),
        Ok(CallOutput::Error(text)) | Err(CallError::Failed(text)) => Ok(content(&text, true)),
        Err(CallError::UnknownTool) => Err((INVALID_PARAMS, format!("no tool {name}"))),
    }
}

fn content(text: &str, is_error: bool) -> Value {
    json!({"content": [{"type": "text", "text": text}], "isError": is_error})
}

fn reply(id: &Value, result: Result<Value, (i64, String)>) -> Value {
    match result {
        Ok(result) => json!({"jsonrpc": "2.0", "id": id, "result": result}),
        Err((code, text)) => error(id, code, &text),
    }
}

fn error(id: &Value, code: i64, message: &str) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}})
}

#[cfg(test)]
mod tests;
