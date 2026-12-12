//! OS actions for plugins, done by a window or the server (Task 22).

use serde_json::Value;

use h7_protocol::rpc::RpcError;

use crate::state::{ClientHandle, ServerState};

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
