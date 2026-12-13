//! Plugin logs and dev mode (Tasks 4 and 5): what `h7 plugin logs` and `h7 plugin dev` ask of the
//! plugin host through the server.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use h7_protocol::devtools::{PluginDevParams, PluginLogLine, PluginLogsParams, PluginLogsResult};
use h7_protocol::methods::{capability, method};
use h7_protocol::plugin::{PluginInfo, PluginState, is_plugin_name};
use h7_protocol::rpc::{RpcError, code};
use serde_json::Value;
use tokio::sync::broadcast;
use tracing::instrument::WithSubscriber;

use crate::plugins::PluginError;
use crate::state::{ClientHandle, ServerState};
use crate::watch::{DEFAULT_IGNORES, WatchRequest, Watcher};

/// The forwarder key of a client's `plugin.logs { follow }`; one per client.
pub const FOLLOW_KEY: &str = "plugin.logs";

/// How long a dev folder must be quiet before the plugin is reloaded.
pub const DEV_DEBOUNCE: Duration = Duration::from_millis(200);

/// What the plugin host does for logs and dev mode. Implemented by the plugin manager.
#[async_trait::async_trait]
pub trait DevTools: Send + Sync {
    /// The last `last` lines of `name` (all kept when `None`); `NotFound` for a plugin the host
    /// never ran.
    fn logs(&self, name: &str, last: Option<usize>) -> Result<Vec<PluginLogLine>, PluginError>;
    /// Every new line of every plugin.
    fn follow(&self) -> broadcast::Receiver<PluginLogLine>;
    /// Adds a line of H7's own to a plugin's log (dev mode's reload results).
    fn note(&self, plugin: &str, level: &str, text: &str);
    /// Loads (or reloads) the plugin in `dir` under `name`, outside `plugins/`. A load error is
    /// not an `Err`: the plugin is `failed` with its detail, and a later save reloads it.
    async fn dev_load(&self, name: &str, dir: PathBuf) -> Result<PluginInfo, PluginError>;
    /// Stops and forgets the dev plugin `name`, if it is still the one loaded from `dir`.
    async fn dev_unload(&self, name: &str, dir: &Path);
    /// Whether an installed plugin (in `plugins/`) holds `name`.
    fn installed(&self, name: &str) -> bool;
    /// The folder the dev plugin `name` is loaded from, if it is one.
    fn dev_dir(&self, name: &str) -> Option<PathBuf>;
}

fn devtools(state: &ServerState) -> Option<Arc<dyn DevTools>> {
    state.plugins().and_then(|host| host.devtools())
}

/// Capabilities this module adds to `hello`.
pub(crate) fn capabilities(state: &ServerState) -> Vec<&'static str> {
    if devtools(state).is_some() {
        vec![capability::PLUGIN_LOGS, capability::PLUGIN_DEV]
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
        method::PLUGIN_DEV => Some(plugin_dev(state, client, params).await),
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
    let tools = devtools(state).ok_or_else(not_available)?;
    let params: PluginLogsParams = serde_json::from_value(params)
        .map_err(|e| RpcError::new(code::INVALID_PARAMS, format!("invalid params: {e}")))?;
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

fn invalid(message: String) -> RpcError {
    RpcError::new(code::PLUGIN_DEV_INVALID, message)
}

/// Unloads the dev plugin however its task ends (an aborted forwarder never runs past its loop).
struct DevGuard {
    tools: Arc<dyn DevTools>,
    name: String,
    dir: PathBuf,
}

impl Drop for DevGuard {
    fn drop(&mut self) {
        let tools = Arc::clone(&self.tools);
        let (name, dir) = (
            std::mem::take(&mut self.name),
            std::mem::take(&mut self.dir),
        );
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            runtime.spawn(async move { tools.dev_unload(&name, &dir).await });
        }
    }
}

async fn plugin_dev(
    state: &ServerState,
    client: &ClientHandle,
    params: Value,
) -> Result<Value, RpcError> {
    let tools = devtools(state).ok_or_else(not_available)?;
    let host = state.plugins().cloned().ok_or_else(not_available)?;
    let params: PluginDevParams = serde_json::from_value(params)
        .map_err(|e| RpcError::new(code::INVALID_PARAMS, format!("invalid params: {e}")))?;
    // The server's working folder is not the client's: only an absolute path means one folder.
    let dir: PathBuf = params.dir;
    if !dir.is_absolute() {
        return Err(invalid(format!(
            "{} is not an absolute path",
            dir.display()
        )));
    }
    if !dir.join("init.luau").is_file() {
        return Err(invalid(format!("{} has no init.luau", dir.display())));
    }
    let name = dir
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    if !is_plugin_name(&name) {
        return Err(invalid(format!(
            "{name:?} is not a plugin name (lower case letters, digits, - and _)"
        )));
    }
    if tools.installed(&name) {
        return Err(invalid(format!(
            "an installed plugin is named {name}; rename the folder"
        )));
    }
    if let Some(other) = tools.dev_dir(&name) {
        return Err(invalid(format!(
            "{name} is already in dev mode from {}",
            other.display()
        )));
    }
    // Watching starts before the load, so a save made while it loads is not missed.
    let (watch, mut batches) = Watcher::start(WatchRequest {
        root: dir.clone(),
        recursive: true,
        ignore: DEFAULT_IGNORES.iter().map(|s| (*s).to_owned()).collect(),
        debounce: DEV_DEBOUNCE,
        // A dev reload needs to know only that something changed.
        max_batch: 100,
    })
    .map_err(|e| {
        RpcError::new(
            code::INTERNAL_ERROR,
            format!("cannot watch the folder: {e}"),
        )
    })?;
    // Guarded from here: an error below, or the client leaving, unloads the plugin.
    let guard = DevGuard {
        tools: Arc::clone(&tools),
        name: name.clone(),
        dir: dir.clone(),
    };
    let info = tools
        .dev_load(&name, dir)
        .await
        .map_err(|e| RpcError::new(code::PLUGIN_FAILED, e.to_string()))?;
    let (owner, dev_name) = (client.clone(), name.clone());
    let task = tokio::spawn(
        async move {
            let _guard = guard;
            let _watch = watch; // dropped with the task: the watcher stops
            loop {
                tokio::select! {
                    batch = batches.recv() => {
                        if batch.is_none() {
                            break;
                        }
                        match host.reload(Some(&dev_name)).await {
                            Ok(list) => {
                                let state = list
                                    .iter()
                                    .find(|i| i.name == dev_name)
                                    .map_or(PluginState::Unknown, |i| i.state);
                                tools.note(&dev_name, "info", &format!("reloaded ({})", state_text(state)));
                            }
                            Err(error) => {
                                tools.note(&dev_name, "error", &format!("reload failed: {error}"));
                            }
                        }
                    }
                    () = owner.wait_disconnected() => break,
                }
            }
        }
        .with_current_subscriber(),
    );
    client.add_forwarder(format!("plugin.dev/{name}"), task);
    serde_json::to_value(info).map_err(|e| RpcError::new(code::INTERNAL_ERROR, e.to_string()))
}

fn state_text(state: PluginState) -> &'static str {
    match state {
        PluginState::Loaded => "loaded",
        PluginState::Disabled => "disabled",
        PluginState::Failed => "failed",
        PluginState::NeedsApproval => "needs approval",
        PluginState::Blocked => "blocked",
        PluginState::Unknown => "unknown",
    }
}
