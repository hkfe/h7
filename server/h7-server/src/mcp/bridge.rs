//! The link between `h7-server mcp` and the hub, over the server's local
//! pipe (design spec 10.1): the shim asks, the hub's tools answer.
//!
//! One JSON object per line, both ways:
//!
//! - First line, shim to hub: `{"h7_mcp": 1, "thread": "<id>", "token":
//!   "<launch token>"}`. The hub answers `{"h7_mcp": 1, "ok": true}`, or
//!   `{"h7_mcp": 1, "ok": false}` and closes: the token was not one of a
//!   running launch of that thread. A connection is bound to its thread
//!   by its token, never by what it asks later.
//! - Then requests: `{"id": n, "op": "list"}` or `{"id": n, "op": "call",
//!   "name": "<plugin>_<tool>", "arguments": {...}}`, any number at once.
//! - Answers, in any order, matched by `id`: `{"id": n, "tools": [...]}`
//!   (each `{name, description, inputSchema}`), `{"id": n, "text": ...}`,
//!   `{"id": n, "error": ...}` (the tool failed: the agent reads it),
//!   `{"id": n, "unknown": true}` (no such tool for this thread) or
//!   `{"id": n, "failed": ...}` (the hub could not run it).
//!
//! The hello never reaches the wire tap or the log with its token, and a
//! call on a launch that has ended is refused.

use std::collections::HashMap;
use std::io;
use std::path::Path;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError, mpsc};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

use super::auth::Binding;
use super::shim::{CallError, CallOutput, Tool, ToolHost};
use crate::conn::{self, Conn, Line};
use crate::hub::Hub;
use crate::log;
use crate::plugins_v2::VmTools;
use crate::services::tools::ThreadTools;

/// The key a hello carries, and its version.
const HELLO_KEY: &str = "h7_mcp";
const VERSION: u64 = 1;

/// Calls one connection may have running at once; more are refused.
pub const MAX_RUNNING: usize = 64;

/// How long the shim waits for the hub's answer to a hello or a list.
const QUICK: Duration = Duration::from_secs(30);
/// How long the shim waits for a call: past the longest tool budget, as
/// the hub answers every call by then.
const CALL_WAIT: Duration = Duration::from_millis(
    crate::services::tools::MAX_TIMEOUT_MS + crate::services::tools::ANSWER_SLACK_MS + 30_000,
);

#[derive(Debug, Serialize, Deserialize)]
struct Hello {
    h7_mcp: u64,
    thread: String,
    token: String,
}

#[derive(Debug, Serialize, Deserialize, PartialEq)]
#[serde(tag = "op", rename_all = "lowercase")]
enum Op {
    List,
    Call {
        name: String,
        #[serde(default)]
        arguments: Value,
    },
}

#[derive(Debug, Serialize, Deserialize, PartialEq)]
struct Request {
    id: u64,
    #[serde(flatten)]
    op: Op,
}

/// Whether `line` is a shim's hello rather than a client's request. It is
/// checked before anything else reads the line, so its token is never
/// tapped or logged.
pub fn is_hello(line: &str) -> bool {
    line.contains(HELLO_KEY)
        && serde_json::from_str::<Value>(line).is_ok_and(|v| v.get(HELLO_KEY).is_some())
}

// ---------------------------------------------------------------- hub side

/// Serves one shim's connection whose first line is `hello`, until it
/// goes. Answers go through `conn`, so the connection's writer and its
/// backlog limits are the same as for any client.
pub(crate) async fn serve(
    reader: &mut (impl tokio::io::AsyncBufRead + Unpin),
    conn: &Conn,
    hub: &Arc<Hub>,
    hello: &str,
) {
    let accepted = {
        let hub = Arc::clone(hub);
        let hello = hello.to_owned();
        tokio::task::spawn_blocking(move || accept(&hub, &hello)).await
    };
    let host = match accepted.unwrap_or_else(|_| Err("the hub failed".to_owned())) {
        Ok(host) => Arc::new(host),
        Err(why) => {
            log::write(format!("client {}: MCP connection refused: {why}", conn.id));
            send(conn, &json!({HELLO_KEY: VERSION, "ok": false}));
            return;
        }
    };
    log::write(format!(
        "client {}: MCP connection for thread {}",
        conn.id,
        host.binding.thread()
    ));
    send(conn, &json!({HELLO_KEY: VERSION, "ok": true}));
    let running = Arc::new(AtomicUsize::new(0));
    loop {
        let line = match conn::read_line(reader).await {
            Ok(Some(Line::Text(line))) => line,
            Ok(Some(Line::TooLong(_))) => {
                log::write(format!("client {}: MCP request over 16 MiB", conn.id));
                continue;
            }
            Ok(None) => return,
            Err(e) => {
                log::write(format!("client {}: {e}", conn.id));
                return;
            }
        };
        if line.trim().is_empty() {
            continue;
        }
        let request: Request = match serde_json::from_str(&line) {
            Ok(request) => request,
            Err(e) => {
                log::write(format!("client {}: bad MCP request: {e}", conn.id));
                continue;
            }
        };
        if running.fetch_add(1, Ordering::SeqCst) >= MAX_RUNNING {
            running.fetch_sub(1, Ordering::SeqCst);
            let busy = format!("too many tool calls at once (at most {MAX_RUNNING})");
            send(conn, &json!({"id": request.id, "failed": busy}));
            continue;
        }
        let (host, conn, running) = (Arc::clone(&host), conn.clone(), Arc::clone(&running));
        tokio::task::spawn_blocking(move || {
            let answer = crate::crash::guarded(|| host.answer(request.id, request.op))
                .unwrap_or_else(|_| json!({"id": request.id, "failed": "the hub failed"}));
            running.fetch_sub(1, Ordering::SeqCst);
            send(&conn, &answer);
        });
    }
}

/// Queues `answer` as one line on the connection's writer.
fn send(conn: &Conn, answer: &Value) {
    conn.send_line(format!("{answer}\n").into());
}

/// The thread's tools, for a connection whose token was good.
struct Bound<H> {
    binding: Binding,
    tools: H,
}

/// Binds a connection by its hello, or says why not (never the token).
fn accept(hub: &Hub, hello: &str) -> Result<Bound<ThreadTools<VmTools>>, String> {
    let hello: Hello = serde_json::from_str(hello).map_err(|_| "a malformed hello".to_owned())?;
    if hello.h7_mcp != VERSION {
        return Err(format!("version {} of the link", hello.h7_mcp));
    }
    let binding = (hub.mcp.tokens())
        .bind(&hello.token, &hello.thread)
        .map_err(|refused| format!("{refused:?} token for thread {}", hello.thread))?;
    let cwd =
        (hub.thread_cwd(&hello.thread)).ok_or_else(|| format!("no thread {}", hello.thread))?;
    let tools = hub.plugins_v2.thread_tools(&hello.thread, &cwd);
    Ok(Bound { binding, tools })
}

impl<H: ToolHost> Bound<H> {
    fn answer(&self, id: u64, op: Op) -> Value {
        if !self.binding.is_live() {
            return json!({"id": id, "failed": "this launch of the agent has ended"});
        }
        match op {
            Op::List => match self.tools.list() {
                Ok(tools) => {
                    json!({"id": id, "tools": tools.iter().map(tool_json).collect::<Vec<_>>()})
                }
                Err(why) => json!({"id": id, "failed": why}),
            },
            Op::Call { name, arguments } => {
                let arguments = match arguments {
                    Value::Object(_) => arguments,
                    _ => Value::Object(serde_json::Map::new()),
                };
                match self.tools.call(&name, arguments) {
                    Ok(CallOutput::Text(text)) => json!({"id": id, "text": text}),
                    Ok(CallOutput::Error(text)) => json!({"id": id, "error": text}),
                    Err(CallError::UnknownTool) => json!({"id": id, "unknown": true}),
                    Err(CallError::Failed(text)) => json!({"id": id, "failed": text}),
                }
            }
        }
    }
}

fn tool_json(tool: &Tool) -> Value {
    json!({"name": tool.name, "description": tool.description, "inputSchema": tool.input_schema})
}

// --------------------------------------------------------------- shim side

type Waiting = Arc<Mutex<Option<HashMap<u64, mpsc::Sender<Value>>>>>;

/// The hub's tools, as `h7-server mcp` reaches them over the local pipe.
/// Calls from many threads share one connection; each waits for the
/// answer with its id.
pub struct HubTools {
    send: tokio::sync::mpsc::UnboundedSender<String>,
    /// The calls waiting for an answer; `None` once the hub is gone.
    waiting: Waiting,
    next: AtomicU64,
    _runtime: tokio::runtime::Runtime,
}

impl HubTools {
    /// Connects to the hub at `socket` for `thread`, with the launch's
    /// `token`. An error says why, never with the token.
    pub fn connect(socket: &str, thread: &str, token: &str) -> io::Result<HubTools> {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()?;
        let hello = serde_json::to_string(&Hello {
            h7_mcp: VERSION,
            thread: thread.to_owned(),
            token: token.to_owned(),
        })?;
        let stream = runtime.block_on(async {
            let mut stream = crate::debug_cmd::open(Path::new(socket)).await?;
            stream.write_all(format!("{hello}\n").as_bytes()).await?;
            stream.flush().await?;
            let mut stream = BufReader::new(stream);
            let mut answer = String::new();
            let read = tokio::time::timeout(QUICK, stream.read_line(&mut answer)).await;
            match read {
                Ok(Ok(n)) if n > 0 => {}
                Ok(Err(e)) => return Err(e),
                _ => return Err(io::Error::other("H7's server did not answer")),
            }
            let answer: Value = serde_json::from_str(answer.trim())
                .map_err(|_| io::Error::other("H7's server answered something unreadable"))?;
            if answer.get("ok") != Some(&Value::Bool(true)) {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "H7's server refused this launch's token",
                ));
            }
            Ok(stream)
        })?;
        let (read, mut write) = tokio::io::split(stream);
        let (send, mut outbox) = tokio::sync::mpsc::unbounded_channel::<String>();
        let waiting: Waiting = Arc::new(Mutex::new(Some(HashMap::new())));
        runtime.spawn(async move {
            while let Some(line) = outbox.recv().await {
                if write.write_all(line.as_bytes()).await.is_err() || write.flush().await.is_err() {
                    return;
                }
            }
        });
        let answers = Arc::clone(&waiting);
        runtime.spawn(async move {
            let mut lines = BufReader::new(read).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                let Ok(answer) = serde_json::from_str::<Value>(&line) else {
                    continue;
                };
                let Some(id) = answer.get("id").and_then(Value::as_u64) else {
                    continue;
                };
                let waiter = lock(&answers).as_mut().and_then(|w| w.remove(&id));
                if let Some(waiter) = waiter {
                    let _ = waiter.send(answer);
                }
            }
            // The hub is gone: every call waiting hears it now.
            lock(&answers).take();
        });
        Ok(HubTools {
            send,
            waiting,
            next: AtomicU64::new(0),
            _runtime: runtime,
        })
    }

    /// Sends `op` and waits up to `wait` for its answer.
    fn ask(&self, op: Op, wait: Duration) -> Result<Value, String> {
        let id = self.next.fetch_add(1, Ordering::Relaxed) + 1;
        let (tx, rx) = mpsc::channel();
        match lock(&self.waiting).as_mut() {
            Some(waiting) => waiting.insert(id, tx),
            None => return Err(GONE.to_owned()),
        };
        let line = serde_json::to_string(&Request { id, op }).map_err(|e| e.to_string())? + "\n";
        if self.send.send(line).is_err() {
            return Err(GONE.to_owned());
        }
        let answer = rx.recv_timeout(wait);
        if let Some(waiting) = lock(&self.waiting).as_mut() {
            waiting.remove(&id);
        }
        answer.map_err(|e| match e {
            mpsc::RecvTimeoutError::Timeout => "H7's server did not answer in time".to_owned(),
            mpsc::RecvTimeoutError::Disconnected => GONE.to_owned(),
        })
    }
}

const GONE: &str = "H7's server is gone; the agent gets its tools again at its next start";

impl ToolHost for HubTools {
    fn list(&self) -> Result<Vec<Tool>, String> {
        let answer = self.ask(Op::List, QUICK)?;
        if let Some(why) = answer.get("failed").and_then(Value::as_str) {
            return Err(why.to_owned());
        }
        let tools = answer
            .get("tools")
            .and_then(Value::as_array)
            .ok_or("H7's server answered no tools")?;
        Ok(tools
            .iter()
            .map(|tool| Tool {
                name: str_of(tool, "name"),
                description: str_of(tool, "description"),
                input_schema: tool.get("inputSchema").cloned().unwrap_or(Value::Null),
            })
            .collect())
    }

    fn call(&self, name: &str, arguments: Value) -> Result<CallOutput, CallError> {
        let op = Op::Call {
            name: name.to_owned(),
            arguments,
        };
        let answer = self.ask(op, CALL_WAIT).map_err(CallError::Failed)?;
        if let Some(text) = answer.get("text").and_then(Value::as_str) {
            return Ok(CallOutput::Text(text.to_owned()));
        }
        if let Some(text) = answer.get("error").and_then(Value::as_str) {
            return Ok(CallOutput::Error(text.to_owned()));
        }
        if answer.get("unknown") == Some(&Value::Bool(true)) {
            return Err(CallError::UnknownTool);
        }
        let why = answer.get("failed").and_then(Value::as_str);
        Err(CallError::Failed(
            why.unwrap_or("H7's server answered something unreadable")
                .to_owned(),
        ))
    }
}

fn str_of(value: &Value, key: &str) -> String {
    value
        .get(key)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned()
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
mod tests;
