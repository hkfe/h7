//! One MCP endpoint per thread, over local HTTP (plugin API v3 14.1).
//!
//! - **Where.** One streamable HTTP MCP server per H7 server, on
//!   `127.0.0.1` at a port the system picks. Each thread has its own
//!   URL, `http://127.0.0.1:<port>/mcp/<key>` ([`auth::thread_key`]).
//!   There is no shim process, so nothing can open a console window.
//! - **Who.** Each backend session gets its own bearer token
//!   ([`Endpoint::open`]), bound to the thread. A request without it, or
//!   with it on another thread's URL, is refused ([`auth`]).
//! - **What.** `tools/list` serves the tools of the plugins running for
//!   the thread, every `<plugin>.<tool>` in `svc/tools`; `tools/call`
//!   runs one through `svc/tools` ([`ToolSource`]). H7's own agent tools
//!   (`h7.plugin_new` and the rest) are listed and run beside them
//!   ([`core_tools`]), and so are its context tools (`h7.context_search`
//!   and the rest, [`context_tools`]).
//! - **Approval.** On a backend whose `tool_check` coverage is `asked`,
//!   every call passes the thread's gate as a tool call of the thread
//!   ([`ToolGate`]), which reuses the decision when the backend asked
//!   first. On a backend whose coverage is `all`, the backend's own
//!   request already reached the gate, so the call is not gated again.
//!
//! The backend host opens a session for each backend session and closes
//! it when that session ends, through the threads system's `McpSlot`
//! (its `McpSessions`). Each backend's driver hands the URL and token to
//! its CLI.

pub mod auth;
pub mod context_tools;
pub mod core_tools;
pub mod server;

use std::net::Ipv4Addr;
use std::sync::Arc;
use std::time::Duration;

use h7_backend_contract::Reach;
use h7_errors::{Code, Coded, codes};
use h7_kernel::store::BoxFuture;
use h7_kernel::{Address, Body, Grant};
use h7_services_api::pb;
use h7_services_api::pb::tools as t;
use h7_threads::msg::{GateTool, ThreadReply};
use h7_threads::system::{Caller, SystemError};
use prost::Message;
use serde_json::Value;
use tokio::net::TcpListener;

use crate::error::ServerError;

pub use h7_threads::msg::Gated;

/// Why the endpoint could not start, open a session, or list or run a
/// tool. Each is coded; the model sees one as the text of a failed call.
#[derive(Debug, thiserror::Error)]
pub enum McpError {
    /// The letter to `svc/tools` was refused or got no reply in time.
    #[error(transparent)]
    Call(#[from] SystemError),
    /// `svc/tools`, `svc/context` or the thread answered with its own
    /// coded error.
    #[error("{message}")]
    Tools { code: String, message: String },
    /// `svc/tools` gave an answer that is empty or does not decode.
    #[error("the tools service gave {what}")]
    BadReply {
        what: &'static str,
        #[source]
        source: Option<prost::DecodeError>,
    },
    /// The node's address has no `system/mcp`, `svc/tools` or
    /// `svc/context` under it.
    #[error("the MCP endpoint has no address on this node")]
    NoAddress,
    /// The OS gave no random bytes for a session token.
    #[error("no random bytes for an MCP session token")]
    Entropy,
    /// No port on `127.0.0.1`.
    #[error("the MCP endpoint could not listen on 127.0.0.1")]
    Listen(#[from] std::io::Error),
    /// The endpoint's grant could not be made.
    #[error(transparent)]
    Server(#[from] ServerError),
}

impl McpError {
    fn bad_reply(what: &'static str) -> McpError {
        McpError::BadReply { what, source: None }
    }

    fn undecoded(source: prost::DecodeError) -> McpError {
        let what = "an answer that does not decode";
        McpError::BadReply {
            what,
            source: Some(source),
        }
    }
}

impl Coded for McpError {
    fn code(&self) -> Code {
        match self {
            McpError::Call(e) => Coded::code(e),
            // A code the registry does not know is still a failed tool.
            McpError::Tools { code, .. } => h7_errors::global()
                .by_text(code)
                .map_or(codes::TOOLS_FAILED, |spec| spec.code),
            McpError::BadReply { .. } => codes::SERVER_MCP_BAD_REPLY,
            McpError::NoAddress | McpError::Listen(_) => codes::SERVER_START,
            McpError::Entropy => codes::WIRE_ENTROPY,
            McpError::Server(e) => e.code(),
        }
    }

    fn next_step(&self) -> Option<String> {
        match self {
            McpError::Call(e) => e.next_step(),
            McpError::Server(e) => e.next_step(),
            _ => None,
        }
    }
}

/// The tools the endpoint serves and runs: `svc/tools` in the server.
pub trait ToolSource: Send + Sync + 'static {
    /// Every registered tool; an error is said to the client.
    fn list(&self) -> BoxFuture<'_, Result<Vec<t::ToolInfo>, McpError>>;
    /// The tools as listed for `thread`: [`ToolSource::list`] unless a
    /// source describes its tools by what the thread can reach.
    fn list_for<'a>(
        &'a self,
        _thread: &'a Address,
    ) -> BoxFuture<'a, Result<Vec<t::ToolInfo>, McpError>> {
        self.list()
    }
    /// Runs `name` (`<plugin>.<tool>`) with `input_json` for `thread`:
    /// the output and whether it is an error.
    fn invoke<'a>(
        &'a self,
        name: &'a str,
        input_json: &'a str,
        thread: &'a Address,
    ) -> BoxFuture<'a, Result<(String, bool), McpError>>;
}

/// The thread's approval gate, for a plugin tool call the backend may not
/// have asked about.
pub trait ToolGate: Send + Sync + 'static {
    /// The gate's decision on `thread` calling `tool` (`<plugin>.<tool>`)
    /// with `input`; `call` is the backend's id for the call, when known.
    fn check<'a>(
        &'a self,
        thread: &'a Address,
        tool: &'a str,
        input: &'a Value,
        call: Option<&'a str>,
    ) -> BoxFuture<'a, Gated>;
}

/// What a backend session is given: its thread's URL and its own token.
/// No `Debug`: the token is a secret.
#[derive(Clone, PartialEq, Eq)]
pub struct Session {
    pub url: String,
    pub token: String,
}

/// The running endpoint. Dropping it stops taking connections and ends
/// every session.
pub struct Endpoint {
    state: Arc<server::State>,
    task: tokio::task::JoinHandle<()>,
}

impl Endpoint {
    /// Listens on `127.0.0.1` at a port the system picks. Must run inside
    /// a tokio runtime.
    pub async fn start(
        tools: Arc<dyn ToolSource>,
        gate: Arc<dyn ToolGate>,
    ) -> Result<Endpoint, McpError> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
        let port = listener.local_addr()?.port();
        let state = Arc::new(server::State {
            port,
            sessions: auth::Sessions::default(),
            tools,
            gate,
        });
        let task = tokio::spawn(server::serve(listener, state.clone()));
        Ok(Endpoint { state, task })
    }

    pub fn port(&self) -> u16 {
        self.state.port
    }

    /// `thread`'s URL.
    pub fn url(&self, thread: &Address) -> String {
        let key = auth::thread_key(thread);
        format!("http://127.0.0.1:{}/mcp/{key}", self.state.port)
    }

    /// A session for a backend session of `thread`, on a backend whose
    /// `tool_check` coverage is `reach`.
    pub fn open(&self, thread: &Address, reach: Reach) -> Result<Session, McpError> {
        let token = self.state.sessions.open(thread, reach)?;
        Ok(Session {
            url: self.url(thread),
            token,
        })
    }

    /// Ends the session holding `token`. False when none did.
    pub fn close(&self, token: &str) -> bool {
        self.state.sessions.close(token)
    }

    /// Ends every session of `thread`.
    pub fn close_thread(&self, thread: &Address) {
        self.state.sessions.close_thread(thread);
    }
}

impl Drop for Endpoint {
    fn drop(&mut self) {
        self.task.abort();
        self.state.sessions.clear();
    }
}

/// Where the endpoint's letters come from on `node`: `system/mcp`. The
/// server admits a thread's [`GateTool`] only from here.
pub fn caller_address(node: &Address) -> Option<Address> {
    node.node_address().child("system", "mcp").ok()
}

/// How long a tool call may run through `svc/tools`. The tools service
/// holds each tool to its own `timeout_ms`; this only bounds the wait.
const INVOKE_WAIT: Duration = Duration::from_secs(15 * 60);

/// How long a list or a gate's first answer may take.
const CALL_WAIT: Duration = Duration::from_secs(30);

/// `svc/tools` through the kernel, with the endpoint's own grant
/// (`tools:read`, `tools:invoke`).
pub struct NodeTools {
    pub caller: Arc<Caller>,
    /// `svc/tools`.
    pub at: Address,
    pub grant: Grant,
}

impl NodeTools {
    async fn call(&self, method: &str, args: Vec<u8>, wait: Duration) -> Result<Vec<u8>, McpError> {
        service_call(&self.caller, &self.at, &self.grant, method, args, wait).await
    }
}

/// Calls `method` of the service at `at` with `args`: the answer's bytes,
/// or the service's coded error.
pub(crate) async fn service_call(
    caller: &Caller,
    at: &Address,
    grant: &Grant,
    method: &str,
    args: Vec<u8>,
    wait: Duration,
) -> Result<Vec<u8>, McpError> {
    let call = pb::common::Call {
        target: Some(pb::common::call::Target::Method(method.to_owned())),
        args,
    };
    let body = Body::wire(call.encode_to_vec());
    let got = caller.call(at, body, grant.clone(), wait);
    let got = got.await?;
    let reply = match got.take::<pb::common::Reply>() {
        Ok(reply) => reply,
        Err(body) => {
            let bytes = body
                .as_wire()
                .ok_or_else(|| McpError::bad_reply("no answer"))?;
            pb::common::Reply::decode(bytes.as_ref()).map_err(McpError::undecoded)?
        }
    };
    match reply.result {
        Some(pb::common::reply::Result::Ok(bytes)) => Ok(bytes),
        Some(pb::common::reply::Result::Error(e)) => Err(McpError::Tools {
            code: e.code,
            message: e.message,
        }),
        None => Err(McpError::bad_reply("an empty answer")),
    }
}

impl ToolSource for NodeTools {
    fn list(&self) -> BoxFuture<'_, Result<Vec<t::ToolInfo>, McpError>> {
        Box::pin(async move {
            let bytes = self
                .call("list", t::ListRequest::default().encode_to_vec(), CALL_WAIT)
                .await?;
            let reply = t::ListReply::decode(bytes.as_slice()).map_err(McpError::undecoded)?;
            Ok(reply.tools)
        })
    }

    fn invoke<'a>(
        &'a self,
        name: &'a str,
        input_json: &'a str,
        thread: &'a Address,
    ) -> BoxFuture<'a, Result<(String, bool), McpError>> {
        Box::pin(async move {
            let req = t::InvokeRequest {
                name: name.to_owned(),
                input_json: input_json.to_owned(),
                thread: Some(thread.to_string()),
            };
            let bytes = self
                .call("invoke", req.encode_to_vec(), INVOKE_WAIT)
                .await?;
            let reply = t::InvokeReply::decode(bytes.as_slice()).map_err(McpError::undecoded)?;
            Ok((reply.output, reply.is_error))
        })
    }
}

/// The thread actor's gate, through the kernel ([`GateTool`]).
pub struct NodeGate {
    pub caller: Arc<Caller>,
    pub grant: Grant,
    /// How long a decision may take: an open card waits for the person
    /// up to `[approvals]`'s prompt timeout.
    pub wait: Duration,
}

impl ToolGate for NodeGate {
    fn check<'a>(
        &'a self,
        thread: &'a Address,
        tool: &'a str,
        input: &'a Value,
        call: Option<&'a str>,
    ) -> BoxFuture<'a, Gated> {
        Box::pin(async move {
            let deny = |why: String| Gated::Deny { why };
            let (msg, decided) =
                GateTool::new(tool.to_owned(), input.clone(), call.map(str::to_owned));
            let body = Body::local(msg);
            let got = self
                .caller
                .call(thread, body, self.grant.clone(), CALL_WAIT)
                .await;
            match got.map(|b| b.take::<ThreadReply>()) {
                Ok(Ok(ThreadReply::Accepted)) => {}
                Ok(Ok(ThreadReply::Failed { code, message })) => {
                    return deny(format!("{message}: {code}"));
                }
                Ok(_) => return deny(format!("{thread} gave no gate answer")),
                Err(e) => return deny(format!("{e}: {}", e.code())),
            }
            match tokio::time::timeout(self.wait, decided).await {
                Ok(Ok(gated)) => gated,
                Ok(Err(_)) => deny("the session ended before the call was decided".into()),
                Err(_) => deny("nobody decided on the call in time".into()),
            }
        })
    }
}
