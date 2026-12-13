//! Plugin logs and dev mode (Tasks 4 and 5): what `h7 plugin logs` and `h7 plugin dev` ask of the
//! plugin host through the server.

use std::sync::Arc;

use h7_protocol::devtools::{PluginLogLine, PluginLogsParams, PluginLogsResult};
use h7_protocol::methods::{capability, method};
use h7_protocol::rpc::{RpcError, code};
use serde_json::Value;
use tokio::sync::broadcast;
use tracing::instrument::WithSubscriber;

use crate::plugins::PluginError;
use crate::state::{ClientHandle, ServerState};

/// The forwarder key of a client's `plugin.logs { follow }`; one per client.
pub const FOLLOW_KEY: &str = "plugin.logs";

/// What the plugin host does for logs and dev mode. Implemented by the plugin manager.
pub trait DevTools: Send + Sync {
    /// The last `last` lines of `name` (all kept when `None`); `NotFound` for a plugin the host
    /// never ran.
    fn logs(&self, name: &str, last: Option<usize>) -> Result<Vec<PluginLogLine>, PluginError>;
    /// Every new line of every plugin.
    fn follow(&self) -> broadcast::Receiver<PluginLogLine>;
    /// Adds a line of H7's own to a plugin's log (dev mode's reload results).
    fn note(&self, plugin: &str, level: &str, text: &str);
}

fn devtools(state: &ServerState) -> Option<Arc<dyn DevTools>> {
    state.plugins().and_then(|host| host.devtools())
}

/// Capabilities this module adds to `hello`.
pub(crate) fn capabilities(state: &ServerState) -> Vec<&'static str> {
    if devtools(state).is_some() {
        vec![capability::PLUGIN_LOGS]
    } else {
        Vec::new()
    }
}

/// `Some` for a method this module owns.
pub(crate) async fn dispatch(
    state: &ServerState,
    client: &ClientHandle,
    method_name: &str,
    params: Value,
) -> Option<Result<Value, RpcError>> {
    match method_name {
        method::PLUGIN_LOGS => Some(plugin_logs(state, client, params).await),
        _ => None,
    }
}

fn not_available() -> RpcError {
    RpcError::new(
        code::METHOD_NOT_FOUND,
        "unknown method: this server runs without plugins",
    )
}

async fn plugin_logs(
    state: &ServerState,
    client: &ClientHandle,
    params: Value,
) -> Result<Value, RpcError> {
    let params: PluginLogsParams = serde_json::from_value(params)
        .map_err(|e| RpcError::new(code::INVALID_PARAMS, format!("invalid params: {e}")))?;
    let tools = devtools(state).ok_or_else(not_available)?;
    // Subscribed before the lines are read, so no line falls between the two.
    let mut rx = tools.follow();
    let lines = tools
        .logs(&params.name, params.last)
        .map_err(|e| RpcError::new(code::PLUGIN_NOT_FOUND, e.to_string()))?;
    let after = lines.last().map_or(0, |l| l.seq);
    client.stop_forwarder(FOLLOW_KEY).await;
    if params.follow {
        let (task_state, task_client, name) = (state.clone(), client.clone(), params.name.clone());
        let forward = async move {
            loop {
                match rx.recv().await {
                    Ok(line) if line.plugin == name && line.seq > after => {
                        if !crate::handlers::push(&task_client, method::PLUGIN_LOG, &line).await {
                            return;
                        }
                    }
                    // Another plugin's line, one already answered, or lines this follower
                    // fell too far behind to see.
                    Ok(_) | Err(broadcast::error::RecvError::Lagged(_)) => {}
                    Err(broadcast::error::RecvError::Closed) => return,
                }
            }
        };
        let disconnected = client.clone();
        let task = tokio::spawn(
            async move {
                tokio::select! {
                    biased;
                    () = task_state.wait_closing() => {}
                    () = disconnected.wait_disconnected() => {}
                    () = forward => {}
                }
            }
            .with_current_subscriber(),
        );
        client.add_forwarder(FOLLOW_KEY.to_owned(), task);
    }
    serde_json::to_value(PluginLogsResult { lines })
        .map_err(|e| RpcError::new(code::INTERNAL_ERROR, e.to_string()))
}
