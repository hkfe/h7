//! Plugin logs and dev mode (Tasks 4 and 5).

use serde_json::Value;

use h7_protocol::rpc::RpcError;

use crate::state::{ClientHandle, ServerState};

/// Plugin logs and dev mode, as the plugin host provides them. Implemented by the plugin manager (Tasks 4 and 5).
pub trait DevTools: Send + Sync {}

/// Capabilities this module adds to `hello`.
pub(crate) fn capabilities(_state: &ServerState) -> Vec<&'static str> {
    Vec::new()
}

/// `Some` for a method this module owns.
pub(crate) async fn dispatch(
    _state: &ServerState,
    _client: &ClientHandle,
    _method: &str,
    _params: Value,
) -> Option<Result<Value, RpcError>> {
    None
}
