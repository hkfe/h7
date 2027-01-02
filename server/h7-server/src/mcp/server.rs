//! The HTTP side of the MCP endpoint: streamable HTTP (MCP 2025-06-18)
//! on loopback, HTTP/1.1 with keep-alive.
//!
//! - A POST carries one JSON-RPC message, or a batch. Requests are
//!   answered as `application/json`; a body of only notifications gets
//!   `202 Accepted`. H7 sends no requests of its own, so there is no event
//!   stream: a GET is `405`.
//! - Before anything is read: the `Host` and any `Origin` must be this
//!   endpoint (no DNS rebinding), then the bearer token must be good for
//!   the thread the path names ([`super::auth`]).
//! - `tools/list` lists the thread's plugin tools as `<plugin>_<tool>`
//!   (the MCP server is `h7`, so Claude shows `mcp__h7__<plugin>_<tool>`),
//!   and H7's core and context tools as `h7_<tool>` (`super::core_tools`,
//!   `super::context_tools`).
//!   `tools/call` passes the gate when the session's backend lets H7 see
//!   only the calls it asks about, then runs the tool through `svc/tools`.

use std::sync::Arc;
use std::time::Duration;

use h7_backend_contract::Reach;
use h7_errors::Coded;
use h7_kernel::Address;
use h7_threads::msg::Gated;
use serde_json::{Map, Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

use super::auth::{Grant, Refused, Sessions};
use super::{McpError, ToolGate, ToolSource};

/// The protocol versions the endpoint speaks, newest first.
pub const VERSIONS: [&str; 3] = ["2025-06-18", "2025-03-26", "2024-11-05"];

/// Bytes of a request's line and headers.
const MAX_HEAD: usize = 16 * 1024;
/// Bytes of a request's body.
const MAX_BODY: usize = 4 * 1024 * 1024;
/// How long a connection may sit without a whole request.
const IDLE: Duration = Duration::from_secs(60);

const PARSE_ERROR: i64 = -32700;
const INVALID_REQUEST: i64 = -32600;
const METHOD_NOT_FOUND: i64 = -32601;
const INVALID_PARAMS: i64 = -32602;
const INTERNAL_ERROR: i64 = -32603;

/// What every connection shares.
pub(crate) struct State {
    pub port: u16,
    pub sessions: Sessions,
    pub tools: Arc<dyn ToolSource>,
    pub gate: Arc<dyn ToolGate>,
}

/// Takes connections until the task is aborted.
pub(crate) async fn serve(listener: TcpListener, state: Arc<State>) {
    loop {
        match listener.accept().await {
            Ok((stream, _)) => {
                tokio::spawn(connection(stream, state.clone()));
            }
            Err(e) => {
                // Out of file handles, most likely: wait a little.
                tracing::warn!(error = %e, "the MCP endpoint could not take a connection");
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        }
    }
}

struct Request {
    method: String,
    path: String,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl Request {
    fn header(&self, name: &str) -> Option<&str> {
        (self.headers.iter())
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }
}

struct Response {
    status: u16,
    content_type: Option<&'static str>,
    headers: Vec<(&'static str, &'static str)>,
    body: Vec<u8>,
}

impl Response {
    fn text(status: u16, text: &str) -> Response {
        Response {
            status,
            content_type: Some("text/plain; charset=utf-8"),
            headers: Vec::new(),
            body: text.as_bytes().to_vec(),
        }
    }

    fn json(status: u16, value: &Value) -> Response {
        Response {
            status,
            content_type: Some("application/json"),
            headers: Vec::new(),
            body: serde_json::to_vec(value).unwrap_or_default(),
        }
    }

    fn accepted() -> Response {
        Response {
            status: 202,
            content_type: None,
            headers: Vec::new(),
            body: Vec::new(),
        }
    }

    fn with(mut self, name: &'static str, value: &'static str) -> Response {
        self.headers.push((name, value));
        self
    }
}

fn reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        202 => "Accepted",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        411 => "Length Required",
        413 => "Payload Too Large",
        431 => "Request Header Fields Too Large",
        _ => "Error",
    }
}

/// One connection: requests one after another until it closes, asks to
/// close, or sits idle past [`IDLE`].
async fn connection(mut stream: TcpStream, state: Arc<State>) {
    let mut buf = Vec::new();
    loop {
        let req = match tokio::time::timeout(IDLE, read_request(&mut stream, &mut buf)).await {
            Err(_) | Ok(Ok(None)) => return,
            Ok(Err((status, why))) => {
                let _ = write(&mut stream, &Response::text(status, why), true).await;
                return;
            }
            Ok(Ok(Some(req))) => req,
        };
        let close = (req.header("connection")).is_some_and(|v| v.eq_ignore_ascii_case("close"));
        let res = handle(&state, req).await;
        if write(&mut stream, &res, close).await.is_err() || close {
            return;
        }
    }
}

/// The next request on `stream`; `None` when it closed between requests.
/// Bytes past the request stay in `buf` for the next one.
async fn read_request(
    stream: &mut TcpStream,
    buf: &mut Vec<u8>,
) -> Result<Option<Request>, (u16, &'static str)> {
    let mut chunk = [0u8; 8192];
    let end = loop {
        if let Some(at) = find(buf, b"\r\n\r\n") {
            break at;
        }
        if buf.len() > MAX_HEAD {
            return Err((431, "the request's headers are too long"));
        }
        let n = stream
            .read(&mut chunk)
            .await
            .map_err(|_| (400, "read failed"))?;
        if n == 0 {
            if buf.is_empty() {
                return Ok(None);
            }
            return Err((400, "the request ended early"));
        }
        buf.extend_from_slice(&chunk[..n]);
    };
    let head = std::str::from_utf8(&buf[..end]).map_err(|_| (400, "the headers are not UTF-8"))?;
    let mut lines = head.split("\r\n");
    let mut first = lines.next().unwrap_or_default().split(' ');
    let (Some(method), Some(path)) = (first.next(), first.next()) else {
        return Err((400, "not an HTTP request"));
    };
    let (method, path) = (method.to_owned(), path.to_owned());
    let mut headers = Vec::new();
    for line in lines {
        let Some((name, value)) = line.split_once(':') else {
            return Err((400, "a header without a colon"));
        };
        headers.push((name.trim().to_owned(), value.trim().to_owned()));
    }
    let req = Request {
        method,
        path,
        headers,
        body: Vec::new(),
    };
    if req.header("transfer-encoding").is_some() {
        return Err((411, "send the body with a content-length"));
    }
    let length = match req.header("content-length") {
        Some(v) => v
            .parse::<usize>()
            .map_err(|_| (400, "a bad content-length"))?,
        None => 0,
    };
    if length > MAX_BODY {
        return Err((413, "the body is too long"));
    }
    let total = end + 4 + length;
    while buf.len() < total {
        let n = stream
            .read(&mut chunk)
            .await
            .map_err(|_| (400, "read failed"))?;
        if n == 0 {
            return Err((400, "the body ended early"));
        }
        buf.extend_from_slice(&chunk[..n]);
    }
    let body = buf[end + 4..total].to_vec();
    buf.drain(..total);
    Ok(Some(Request { body, ..req }))
}

fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).position(|w| w == needle)
}

async fn write(stream: &mut TcpStream, res: &Response, close: bool) -> std::io::Result<()> {
    let mut head = format!(
        "HTTP/1.1 {} {}\r\ncontent-length: {}\r\n",
        res.status,
        reason(res.status),
        res.body.len()
    );
    if let Some(kind) = res.content_type {
        head.push_str(&format!("content-type: {kind}\r\n"));
    }
    for (name, value) in &res.headers {
        head.push_str(&format!("{name}: {value}\r\n"));
    }
    if close {
        head.push_str("connection: close\r\n");
    }
    head.push_str("\r\n");
    stream.write_all(head.as_bytes()).await?;
    stream.write_all(&res.body).await?;
    stream.flush().await
}

/// `value` names this endpoint: `127.0.0.1:<port>` or `localhost:<port>`,
/// after `prefix`.
fn is_local(value: &str, prefix: &str, port: u16) -> bool {
    let Some(rest) = value.strip_prefix(prefix) else {
        return false;
    };
    [format!("127.0.0.1:{port}"), format!("localhost:{port}")]
        .iter()
        .any(|h| rest.eq_ignore_ascii_case(h))
}

async fn handle(state: &State, req: Request) -> Response {
    let port = state.port;
    if !req.header("host").is_some_and(|h| is_local(h, "", port)) {
        return Response::text(403, "the Host is not this endpoint");
    }
    if let Some(origin) = req.header("origin")
        && !is_local(origin, "http://", port)
    {
        return Response::text(403, "the Origin is not this endpoint");
    }
    let path = req.path.split('?').next().unwrap_or_default();
    let Some(key) = path.strip_prefix("/mcp/") else {
        return Response::text(404, "not an MCP endpoint");
    };
    let grant = match state.sessions.check(req.header("authorization"), key) {
        Ok(grant) => grant,
        Err(Refused::OtherThread) => {
            return Response::text(403, "the token is for another thread");
        }
        Err(Refused::NoToken | Refused::BadToken) => {
            return Response::text(401, "a good bearer token is needed")
                .with("www-authenticate", "Bearer");
        }
    };
    if req.method != "POST" {
        return Response::text(405, "only POST").with("allow", "POST");
    }
    let Ok(msg) = serde_json::from_slice::<Value>(&req.body) else {
        return Response::json(
            400,
            &error(Value::Null, PARSE_ERROR, "the body is not JSON"),
        );
    };
    match msg {
        Value::Array(list) if list.is_empty() => {
            Response::json(400, &error(Value::Null, INVALID_REQUEST, "an empty batch"))
        }
        Value::Array(list) => {
            let mut out = Vec::new();
            for m in list {
                out.extend(message(state, &grant, m).await);
            }
            if out.is_empty() {
                Response::accepted()
            } else {
                Response::json(200, &Value::Array(out))
            }
        }
        m => match message(state, &grant, m).await {
            Some(answer) => Response::json(200, &answer),
            None => Response::accepted(),
        },
    }
}

fn error(id: Value, code: i64, message: &str) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}})
}

/// The answer to one JSON-RPC message; `None` for a notification, and for
/// a response (H7 sends no requests, so it has none to match).
async fn message(state: &State, grant: &Grant, m: Value) -> Option<Value> {
    let Value::Object(mut m) = m else {
        let why = "a message is a JSON object";
        return Some(error(Value::Null, INVALID_REQUEST, why));
    };
    let method = m.get("method").and_then(Value::as_str)?.to_owned();
    let id = m.remove("id").filter(|id| !id.is_null())?;
    let params = m.remove("params").unwrap_or(Value::Null);
    Some(match call(state, grant, &method, &params).await {
        Ok(result) => json!({"jsonrpc": "2.0", "id": id, "result": result}),
        Err((code, why)) => error(id, code, &why),
    })
}

type Answer = Result<Value, (i64, String)>;

async fn call(state: &State, grant: &Grant, method: &str, params: &Value) -> Answer {
    match method {
        "initialize" => Ok(initialize(params)),
        "ping" => Ok(json!({})),
        "tools/list" => {
            let tools = listed(state, Some(&grant.thread)).await?;
            let described: Vec<Value> = tools.iter().map(Listed::describe).collect();
            Ok(json!({"tools": described}))
        }
        "tools/call" => tools_call(state, grant, params).await,
        other => Err((METHOD_NOT_FOUND, format!("no method {other}"))),
    }
}

/// The client's protocol version when the endpoint speaks it, else the
/// newest it speaks.
fn initialize(params: &Value) -> Value {
    let asked = params.get("protocolVersion").and_then(Value::as_str);
    let version = asked
        .filter(|v| VERSIONS.contains(v))
        .unwrap_or(VERSIONS[0]);
    json!({
        "protocolVersion": version,
        "capabilities": {"tools": {"listChanged": false}},
        "serverInfo": {"name": "h7", "version": crate::BUILD_VERSION},
    })
}

/// A plugin tool as the endpoint serves it.
struct Listed {
    /// `<plugin>_<tool>`.
    mcp: String,
    /// `<plugin>.<tool>`.
    h7: String,
    description: String,
    schema: Value,
}

impl Listed {
    fn describe(&self) -> Value {
        json!({
            "name": self.mcp,
            "description": self.description,
            "inputSchema": self.schema,
        })
    }
}

/// `<plugin>.<tool>` as MCP names it, `<plugin>_<tool>`. A plugin's name
/// has no `_`, so the name reads back. A tool without a dot is no plugin
/// tool: `None`.
pub fn mcp_name(h7: &str) -> Option<String> {
    let (plugin, tool) = h7.split_once('.')?;
    (!plugin.is_empty() && !plugin.contains('_') && !tool.is_empty())
        .then(|| format!("{plugin}_{tool}"))
}

/// The thread's plugin tools: every `<plugin>.<tool>` the source lists
/// for `thread`, H7's core and context tools among them when it is a
/// `WithCore` or a `WithContext`. Without a thread the tools are listed
/// as [`super::ToolSource::list`] gives them: the same names, read with
/// no call to another service, which is all a call needs.
async fn listed(state: &State, thread: Option<&Address>) -> Result<Vec<Listed>, (i64, String)> {
    let listed = match thread {
        Some(thread) => state.tools.list_for(thread).await,
        None => state.tools.list().await,
    };
    let tools = listed.map_err(|e| (INTERNAL_ERROR, said(&e)))?;
    Ok(tools
        .into_iter()
        .filter_map(|t| {
            let mcp = mcp_name(&t.name)?;
            let schema = serde_json::from_str::<Value>(&t.input_schema_json)
                .ok()
                .filter(Value::is_object)
                .unwrap_or_else(|| json!({"type": "object"}));
            Some(Listed {
                mcp,
                description: t.model_doc.unwrap_or(t.description),
                h7: t.name,
                schema,
            })
        })
        .collect())
}

/// The keys under which a backend's request names the tool call it makes
/// (`_meta`), first found wins. Claude Code sends the first.
const CALL_KEYS: [&str; 3] = ["claudecode/toolUseId", "toolUseId", "tool_use_id"];

/// The backend's id for the call, when the request carries one.
fn call_id(params: &Value) -> Option<String> {
    let meta = params.get("_meta")?;
    CALL_KEYS
        .iter()
        .find_map(|k| meta.get(*k).and_then(Value::as_str))
        .map(str::to_owned)
}

/// How the client, and so the model, is told of `e`: its text and code.
fn said(e: &McpError) -> String {
    format!("{e}: {}", e.code())
}

fn result(text: String, is_error: bool) -> Value {
    json!({"content": [{"type": "text", "text": text}], "isError": is_error})
}

async fn tools_call(state: &State, grant: &Grant, params: &Value) -> Answer {
    let Some(name) = params.get("name").and_then(Value::as_str) else {
        return Err((INVALID_PARAMS, String::from("tools/call needs a name")));
    };
    let input = match params.get("arguments") {
        None | Some(Value::Null) => Value::Object(Map::new()),
        Some(v @ Value::Object(_)) => v.clone(),
        Some(_) => {
            return Err((INVALID_PARAMS, String::from("arguments is a JSON object")));
        }
    };
    // Only the name is looked up: the descriptions, which read the
    // context sources, are for `tools/list`.
    let tools = listed(state, None).await?;
    let Some(tool) = tools.into_iter().find(|t| t.mcp == name) else {
        return Err((INVALID_PARAMS, format!("no tool {name}")));
    };
    // On a backend whose own request already reached the gate (`all`),
    // the call was decided there: it is not asked twice.
    let input = match grant.reach {
        Reach::All => input,
        Reach::Asked => {
            let call = call_id(params);
            let gated = state
                .gate
                .check(&grant.thread, &tool.h7, &input, call.as_deref());
            match gated.await {
                Gated::Allow {
                    input: Some(edited),
                } => edited,
                Gated::Allow { input: None } => input,
                Gated::Deny { why } => return Ok(result(why, true)),
            }
        }
    };
    let text = input.to_string();
    Ok(
        match state.tools.invoke(&tool.h7, &text, &grant.thread).await {
            Ok((output, is_error)) => result(output, is_error),
            Err(e) => result(said(&e), true),
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_plugin_tools_get_an_mcp_name() {
        assert_eq!(mcp_name("notes.search").as_deref(), Some("notes_search"));
        assert_eq!(
            mcp_name("notes.search_all").as_deref(),
            Some("notes_search_all")
        );
        for none in ["search", "notes.", ".search", "my_notes.search"] {
            assert_eq!(mcp_name(none), None, "{none}");
        }
    }

    #[test]
    fn the_host_and_origin_must_be_this_endpoint() {
        assert!(is_local("127.0.0.1:4100", "", 4100));
        assert!(is_local("LOCALHOST:4100", "", 4100));
        assert!(is_local("http://localhost:4100", "http://", 4100));
        for bad in ["127.0.0.1:4101", "evil.example:4100", "127.0.0.1", ""] {
            assert!(!is_local(bad, "", 4100), "{bad}");
        }
        assert!(!is_local("https://evil.example", "http://", 4100));
    }

    #[test]
    fn the_call_id_comes_from_meta() {
        let p = json!({"name": "x", "_meta": {"claudecode/toolUseId": "toolu_1"}});
        assert_eq!(call_id(&p).as_deref(), Some("toolu_1"));
        assert_eq!(call_id(&json!({"name": "x"})), None);
    }
}
