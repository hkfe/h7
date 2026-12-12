//! Input-box hooks: completion items, mention providers and the pre-send chain (Task 13).

use serde_json::Value;

use h7_protocol::rpc::RpcError;

use crate::state::{ClientHandle, ServerState};

/// What the plugin host does for the input box. Implemented by the plugin manager (Task 14).
pub trait InputHooks: Send + Sync {}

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
