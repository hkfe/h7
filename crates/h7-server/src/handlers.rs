//! Method dispatch. Later tasks add the session methods here.

use h7_protocol::PROTOCOL_VERSION;
use h7_protocol::methods::{Empty, HelloParams, HelloResult, ServerStatusResult, method};
use h7_protocol::rpc::{Request, Response, RpcError, code};
use serde_json::Value;

use crate::state::{ClientHandle, ServerState};

const SERVER_VERSION: &str = env!("CARGO_PKG_VERSION");

pub async fn dispatch(state: &ServerState, client: &ClientHandle, request: Request) -> Response {
    let id = request.id;
    let result = match request.method.as_str() {
        method::HELLO => hello(client, request.params),
        method::SERVER_STATUS => to_value(ServerStatusResult {
            server_version: SERVER_VERSION.to_string(),
            protocol_version: PROTOCOL_VERSION,
            pid: std::process::id(),
            uptime_ms: state.uptime_ms(),
            clients: state.client_count(),
            sessions: 0,
        }),
        method::SERVER_SHUTDOWN => {
            tracing::info!(client_id = client.id, "shutdown requested");
            state.request_shutdown();
            to_value(Empty {})
        }
        other => Err(RpcError::new(
            code::METHOD_NOT_FOUND,
            format!("unknown method: {other}"),
        )),
    };
    match result {
        Ok(value) => Response::ok(id, value),
        Err(error) => Response::err(id, error),
    }
}

fn to_value<T: serde::Serialize>(value: T) -> Result<Value, RpcError> {
    serde_json::to_value(value).map_err(|e| RpcError::new(code::INTERNAL_ERROR, e.to_string()))
}

fn hello(client: &ClientHandle, params: Value) -> Result<Value, RpcError> {
    let params: HelloParams = serde_json::from_value(params)
        .map_err(|e| RpcError::new(code::INVALID_PARAMS, format!("invalid hello params: {e}")))?;
    if params.protocol_version != PROTOCOL_VERSION {
        return Err(RpcError::new(
            code::VERSION_MISMATCH,
            format!(
                "protocol version mismatch: client speaks {}, server speaks {PROTOCOL_VERSION}; \
                 run `h7 server restart` to replace the running server",
                params.protocol_version
            ),
        ));
    }
    tracing::info!(
        client_id = client.id,
        name = %params.client.name,
        version = %params.client.version,
        pid = params.client.pid,
        "hello"
    );
    to_value(HelloResult {
        protocol_version: PROTOCOL_VERSION,
        server_version: SERVER_VERSION.to_string(),
        client_id: client.id,
        capabilities: Vec::new(),
    })
}
