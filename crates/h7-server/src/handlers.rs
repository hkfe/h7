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
            sessions: u32::try_from(state.sessions().list().len()).unwrap_or(u32::MAX),
        }),
        method::SERVER_SHUTDOWN => {
            tracing::info!(client_id = client.id, "shutdown requested");
            state.sessions().close_all().await;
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

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use h7_protocol::event::SessionState;
    use h7_protocol::methods::SessionCreateParams;
    use h7_protocol::rpc::Outcome;
    use h7_protocol::test_support::TempHome;
    use serde_json::json;
    use tokio::sync::mpsc;

    use super::*;
    use crate::backend::BackendRegistry;
    use crate::backend::fake::FakeBackend;
    use crate::bus::EventBus;
    use crate::session::SessionManager;

    #[tokio::test]
    async fn status_counts_sessions_and_shutdown_closes_them() {
        let _home = TempHome::new();
        let mut registry = BackendRegistry::new();
        registry.register(Arc::new(FakeBackend));
        let state = ServerState::new(SessionManager::new(registry, EventBus::new()));
        let (outbound, _queue) = mpsc::channel(1);
        let client = state.register_client(outbound);
        for _ in 0..2 {
            state
                .sessions()
                .create(SessionCreateParams {
                    backend: "fake".into(),
                    cwd: std::env::temp_dir(),
                    prompt: None,
                    permission_mode: None,
                })
                .await
                .unwrap();
        }

        let status = dispatch(
            &state,
            &client,
            Request::new(1, method::SERVER_STATUS, json!({})),
        )
        .await;
        let Outcome::Ok(status) = status.outcome else {
            panic!("status failed: {status:?}");
        };
        let status: ServerStatusResult = serde_json::from_value(status).unwrap();
        assert_eq!(status.sessions, 2);

        dispatch(
            &state,
            &client,
            Request::new(2, method::SERVER_SHUTDOWN, json!({})),
        )
        .await;
        let sessions = state.sessions().list();
        assert!(
            sessions.iter().all(|s| s.state == SessionState::Exited),
            "{sessions:?}"
        );
    }
}
