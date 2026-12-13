//! Method dispatch: the server, handshake and session methods, and the
//! forwarder that turns a session's updates into notifications.

use h7_protocol::PROTOCOL_VERSION;
use h7_protocol::methods::{
    Empty, HelloParams, HelloResult, ServerShutdownParams, ServerStatusResult, SessionAnswerParams,
    SessionApproveParams, SessionCreateParams, SessionCreateResult, SessionEventParams,
    SessionIdParams, SessionListResult, SessionLiveParams, SessionResumeResult, SessionSendParams,
    SessionSendResult, SessionStateParams, SessionSubscribeParams, SessionSubscribeResult,
    capability, method,
};
use h7_protocol::plugin::{
    CommandCompleteParams, CommandCompleteResult, CommandListResult, CommandRunParams, ConfigEntry,
    ConfigGetParams, ConfigListResult, ConfigSetParams, PluginApprovalNeededParams,
    PluginApproveParams, PluginJobCancelParams, PluginJobsParams, PluginJobsResult,
    PluginListResult, PluginNameParams, PluginReloadParams, PluginState, SettingInfo,
    StatusSegment, StatusUpdatedParams, ToolCallParams, ToolCallResult, ToolListResult,
};
use h7_protocol::rpc::{Message, Notification, Request, Response, RpcError, code};
use h7_protocol::ui::{UiEvent, UiEventKind, UiEventParams, UiFocusParams};
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::Value;
use std::sync::Arc;
use tokio::sync::{broadcast, oneshot};
use tracing::instrument::WithSubscriber;

use crate::args::{ArgCx, Completion, complete, parse_args};
use crate::commands::{builtin_commands, complete_builtin, is_builtin, run_builtin};
use crate::config;
use crate::plugins::{CommandArgs, Origin, PluginError, PluginHost, ReloadMode};
use crate::session::{SessionError, SessionUpdate, Subscription};
use crate::state::{ClientHandle, ServerState};
use crate::ui;

const SERVER_VERSION: &str = env!("CARGO_PKG_VERSION");

/// A response, plus a signal to fire once it has been queued for the client.
/// `session.subscribe` uses it so that its replay follows its response on the
/// client's single outbound queue.
pub struct Dispatched {
    pub response: Response,
    pub after_response: Option<oneshot::Sender<()>>,
}

impl Dispatched {
    pub fn reply(response: Response) -> Self {
        Self {
            response,
            after_response: None,
        }
    }
}

/// True for the requests that can wait a long time, for a backend to start
/// or to stop. A connection runs them off its read loop (see
/// [`dispatch_long`]) so that its other requests are not held up.
pub fn is_long_running(method: &str) -> bool {
    matches!(
        method,
        method::SESSION_CREATE
            | method::SESSION_CLOSE
            | method::SERVER_SHUTDOWN
            | method::COMMAND_RUN
            | method::PLUGIN_RELOAD
            | method::PLUGIN_JOBS
            | method::PLUGIN_JOB_CANCEL
            | method::PLUGIN_ENABLE
            | method::PLUGIN_DISABLE
            | method::PLUGIN_APPROVE
            | method::TOOL_CALL
            | method::UI_EVENT
            | method::SESSION_SEND
            | method::SESSION_RESUME
    )
}

/// Handles a request for which [`is_long_running`] is true. It takes no
/// `ClientHandle`, so a task running it holds nothing of the connection and
/// can finish after the client has gone.
pub async fn dispatch_long(state: ServerState, client_id: u64, request: Request) -> Response {
    match long_running(&state, client_id, &request.method, request.params).await {
        Ok(value) => Response::ok(request.id, value),
        Err(error) => Response::err(request.id, error),
    }
}

async fn long_running(
    state: &ServerState,
    client_id: u64,
    name: &str,
    params: Value,
) -> Result<Value, RpcError> {
    match name {
        method::SERVER_SHUTDOWN => {
            // Older clients send `{}` (or nothing): suspend.
            let params: ServerShutdownParams = if params.is_null() {
                ServerShutdownParams::default()
            } else {
                parse(params)?
            };
            tracing::info!(
                client_id,
                close = params.close_sessions,
                "shutdown requested"
            );
            shut_down(state, params.close_sessions).await;
            to_value(Empty {})
        }
        method::SESSION_RESUME => {
            let params: SessionIdParams = parse(params)?;
            state
                .sessions()
                .resume(&params.session_id)
                .await
                .map_err(session_error)?;
            to_value(SessionResumeResult { resumed: true })
        }
        method::SESSION_CREATE => session_create(state, params).await,
        method::SESSION_CLOSE => session_close(state, params).await,
        method::SESSION_SEND => session_send(state, params).await,
        method::COMMAND_RUN => command_run(state, client_id, params).await,
        method::UI_EVENT => ui_event(state, client_id, params).await,
        method::PLUGIN_RELOAD => plugin_reload(state, params).await,
        method::PLUGIN_JOBS => plugin_jobs(state, params),
        method::PLUGIN_JOB_CANCEL => plugin_job_cancel(state, params),
        method::PLUGIN_ENABLE => plugin_set_enabled(state, params, true).await,
        method::PLUGIN_DISABLE => plugin_set_enabled(state, params, false).await,
        method::PLUGIN_APPROVE => plugin_approve(state, params).await,
        method::TOOL_CALL => tool_call(state, params).await,
        other => Err(RpcError::new(
            code::INTERNAL_ERROR,
            format!("{other} is not a long-running request"),
        )),
    }
}

/// Shuts the server down: what `server.shutdown` does, and what a signal
/// does. New sessions are refused from the start; forwarders stop before
/// sessions are suspended (or, with `close_sessions`, closed), so subscribers
/// see their connection close, not their sessions end; then connections and
/// the accept loop stop. A suspended session comes back with the next server.
pub async fn shut_down(state: &ServerState, close_sessions: bool) {
    state.begin_shutdown();
    if close_sessions {
        state.sessions().close_all().await;
    } else {
        state.sessions().suspend_all("server_stop").await;
    }
    if let Some(plugins) = state.plugins() {
        plugins.stop().await;
    }
    state.request_shutdown();
}

pub async fn dispatch(state: &ServerState, client: &ClientHandle, request: Request) -> Dispatched {
    let id = request.id;
    let mut after_response = None;
    let result = match request.method.as_str() {
        long if is_long_running(long) => long_running(state, client.id, long, request.params).await,
        method::HELLO => {
            let result = hello(state, client, request.params);
            if result.is_ok() {
                after_response = pending_approvals(state, client);
            }
            result
        }
        method::SERVER_STATUS => to_value(ServerStatusResult {
            server_version: SERVER_VERSION.to_string(),
            protocol_version: PROTOCOL_VERSION,
            pid: std::process::id(),
            uptime_ms: state.uptime_ms(),
            clients: state.client_count(),
            sessions: u32::try_from(state.sessions().list().len()).unwrap_or(u32::MAX),
        }),
        method::SESSION_LIST => to_value(SessionListResult {
            sessions: state.sessions().list(),
        }),
        method::SESSION_SUBSCRIBE => match session_subscribe(state, client, request.params).await {
            Ok((result, go)) => {
                after_response = Some(go);
                Ok(result)
            }
            Err(error) => Err(error),
        },
        method::UI_ATTACH => match ui_attach(state, client).await {
            Ok((result, go)) => {
                after_response = Some(go);
                Ok(result)
            }
            Err(error) => Err(error),
        },
        method::UI_FOCUS => ui_focus(state, client.id, request.params),
        method::SESSION_UNSUBSCRIBE => session_unsubscribe(client, request.params).await,
        method::SESSION_INTERRUPT => session_interrupt(state, request.params).await,
        method::SESSION_APPROVE => session_approve(state, request.params).await,
        method::SESSION_ANSWER => session_answer(state, request.params).await,
        method::COMMAND_LIST => command_list(state).await,
        method::COMMAND_COMPLETE => command_complete(state, request.params).await,
        method::PLUGIN_LIST => plugin_list(state).await,
        method::TOOL_LIST => tool_list(state).await,
        method::CONFIG_LIST => config_list(state).await,
        method::CONFIG_GET => config_get(state, request.params).await,
        method::CONFIG_SET => config_set(state, request.params).await,
        other => match ext_dispatch(state, client, other, request.params).await {
            Some(result) => result,
            None => Err(RpcError::new(
                code::METHOD_NOT_FOUND,
                format!("unknown method: {other}"),
            )),
        },
    };
    match result {
        Ok(value) => Dispatched {
            response: Response::ok(id, value),
            after_response,
        },
        // `after_response` is dropped here, which ends a waiting forwarder.
        Err(error) => Dispatched::reply(Response::err(id, error)),
    }
}

/// The M10 modules' own methods.
async fn ext_dispatch(
    state: &ServerState,
    client: &ClientHandle,
    method: &str,
    params: Value,
) -> Option<Result<Value, RpcError>> {
    if let Some(result) = crate::tunnel::methods::dispatch(state, method, params.clone()).await {
        return Some(result);
    }
    if let Some(result) = crate::input::dispatch(state, client, method, params.clone()).await {
        return Some(result);
    }
    if let Some(result) = crate::os_bridge::dispatch(state, client, method, params.clone()).await {
        return Some(result);
    }
    crate::devtools::dispatch(state, client, method, params).await
}

pub(crate) fn parse<T: DeserializeOwned>(params: Value) -> Result<T, RpcError> {
    serde_json::from_value(params)
        .map_err(|e| RpcError::new(code::INVALID_PARAMS, format!("invalid params: {e}")))
}

fn plugins(state: &ServerState) -> Result<&Arc<dyn PluginHost>, RpcError> {
    state.plugins().ok_or_else(|| {
        RpcError::new(
            code::METHOD_NOT_FOUND,
            "unknown method: this server runs without plugins",
        )
    })
}

/// The plugin host, once its initial load is over (see [`SessionManager::wait_ready`]):
/// before it, its commands, tools and settings are not all there yet.
///
/// [`SessionManager::wait_ready`]: crate::session::SessionManager::wait_ready
async fn loaded_plugins(state: &ServerState) -> Result<&Arc<dyn PluginHost>, RpcError> {
    let host = plugins(state)?;
    state.sessions().wait_ready().await;
    Ok(host)
}

fn plugin_error(error: PluginError) -> RpcError {
    let code = match &error {
        PluginError::UnknownCommand(_) => code::UNKNOWN_COMMAND,
        PluginError::NotFound(_) => code::PLUGIN_NOT_FOUND,
        PluginError::Failed(_) => code::PLUGIN_FAILED,
        PluginError::Stale(_) => code::APPROVAL_STALE,
        PluginError::Busy { running, .. } => {
            let data = serde_json::json!({ "tasks": running });
            let mut rpc = RpcError::new(code::PLUGIN_BUSY, error.to_string());
            rpc.data = Some(data);
            return rpc;
        }
    };
    RpcError::new(code, error.to_string())
}

async fn command_list(state: &ServerState) -> Result<Value, RpcError> {
    let mut commands = builtin_commands();
    let mut keys = Vec::new();
    if let Some(host) = state.plugins() {
        state.sessions().wait_ready().await;
        // A plugin cannot take a built-in's name; this is a defence in depth.
        commands.extend(host.commands().into_iter().filter(|c| !is_builtin(&c.name)));
        keys = host.keys();
    }
    let mentions = crate::input::hooks(state)
        .map(|hooks| hooks.mentions())
        .unwrap_or_default();
    to_value(CommandListResult {
        commands,
        keys,
        mentions,
    })
}

async fn plugin_list(state: &ServerState) -> Result<Value, RpcError> {
    to_value(PluginListResult {
        plugins: loaded_plugins(state).await?.list(),
    })
}

/// H7's built-in tools (AgentTunnel's `h7_*`) first, then the plugins'.
async fn tool_list(state: &ServerState) -> Result<Value, RpcError> {
    let mut tools = crate::tunnel::tools::builtin_tools();
    if state.plugins().is_some() {
        tools.extend(loaded_plugins(state).await?.tools());
    }
    to_value(ToolListResult { tools })
}

fn invalid_setting(message: String) -> RpcError {
    RpcError::new(code::INVALID_SETTING, message)
}

/// The declared setting named by a `plugins.<plugin>.<key>` key.
fn find_setting(host: &Arc<dyn PluginHost>, key: &str) -> Result<SettingInfo, RpcError> {
    host.settings()
        .into_iter()
        .find(|s| format!("plugins.{}.{}", s.plugin, s.key) == key)
        .ok_or_else(|| invalid_setting(format!("unknown setting {key} (is its plugin loaded?)")))
}

fn config_entry(state: &ServerState, setting: SettingInfo) -> ConfigEntry {
    let stored = state
        .config()
        .plugin_value(&setting.plugin, &setting.key)
        .filter(|value| config::fits(&setting, value));
    ConfigEntry {
        key: format!("plugins.{}.{}", setting.plugin, setting.key),
        is_set: stored.is_some(),
        value: stored.unwrap_or_else(|| setting.default.clone()),
        setting,
    }
}

async fn config_list(state: &ServerState) -> Result<Value, RpcError> {
    let mut entries: Vec<ConfigEntry> = loaded_plugins(state)
        .await?
        .settings()
        .into_iter()
        .map(|setting| config_entry(state, setting))
        .collect();
    entries.sort_by(|a, b| a.key.cmp(&b.key));
    to_value(ConfigListResult { entries })
}

async fn config_get(state: &ServerState, params: Value) -> Result<Value, RpcError> {
    let params: ConfigGetParams = parse(params)?;
    let setting = find_setting(loaded_plugins(state).await?, &params.key)?;
    to_value(config_entry(state, setting))
}

async fn config_set(state: &ServerState, params: Value) -> Result<Value, RpcError> {
    let params: ConfigSetParams = parse(params)?;
    let setting = find_setting(loaded_plugins(state).await?, &params.key)?;
    let value = match &params.value {
        None => None,
        Some(text) => Some(
            config::parse_setting(&setting, text)
                .map_err(|reason| invalid_setting(format!("{}: {reason}", params.key)))?,
        ),
    };
    state
        .config()
        .set_plugin_value(&setting.plugin, &setting.key, value)
        .map_err(|error| invalid_setting(error.to_string()))?;
    to_value(Empty {})
}

/// The session ids and cwd a command's arguments are parsed against.
fn session_facts(
    state: &ServerState,
    session_id: &str,
) -> Result<(Vec<String>, std::path::PathBuf), RpcError> {
    let list = state.sessions().list();
    let cwd = list
        .iter()
        .find(|s| s.id == session_id)
        .map(|s| s.cwd.clone())
        .ok_or_else(|| session_error(SessionError::NotFound(session_id.to_string())))?;
    Ok((list.into_iter().map(|s| s.id).collect(), cwd))
}

/// `ui.focus`: notes whether the window has the user's focus and what it shows.
fn ui_focus(state: &ServerState, client_id: u64, params: Value) -> Result<Value, RpcError> {
    let params: UiFocusParams = parse(params)?;
    plugins(state)?;
    state
        .ui()
        .set_focus(client_id, params.focused, params.session_id);
    to_value(Empty {})
}

async fn ui_event(state: &ServerState, client_id: u64, params: Value) -> Result<Value, RpcError> {
    let params: UiEventParams = parse(params)?;
    let host = plugins(state)?;
    let not_found = || {
        RpcError::new(
            code::UI_PANEL_NOT_FOUND,
            format!("no panel {}", params.panel),
        )
    };
    let panel = state.ui().get(&params.panel).ok_or_else(not_found)?;
    if panel.client.is_some_and(|c| c != client_id) {
        return Err(not_found());
    }
    // An overlay or an inline picker closes on submit and cancel, whatever its handler does.
    if panel.region.closes_on_answer()
        && matches!(params.event, UiEvent::Submit { .. } | UiEvent::Cancel)
    {
        state.ui().remove(&panel.id);
    }
    let kind = match &params.event {
        UiEvent::Select { .. } => UiEventKind::Select,
        UiEvent::Submit { .. } => UiEventKind::Submit,
        UiEvent::Cancel => UiEventKind::Cancel,
    };
    if panel.events.contains(&kind) {
        let origin = Origin {
            client: Some(client_id),
            session: params.session_id.clone(),
        };
        host.ui_event(&origin, &panel, params.event)
            .await
            .map_err(plugin_error)?;
    }
    to_value(Empty {})
}

async fn command_run(
    state: &ServerState,
    client_id: u64,
    params: Value,
) -> Result<Value, RpcError> {
    let params: CommandRunParams = parse(params)?;
    // An unknown session is the caller's mistake, whatever the command.
    let (ids, cwd) = session_facts(state, &params.session_id)?;
    if is_builtin(&params.name) {
        run_builtin(
            state.sessions(),
            &params.session_id,
            &params.name,
            &params.args,
        )
        .await?;
        return to_value(Empty {});
    }
    let host = state.plugins().ok_or_else(|| {
        RpcError::new(
            code::UNKNOWN_COMMAND,
            format!("unknown command: /{}", params.name),
        )
    })?;
    // A name the host does not list still goes to it, which answers `UnknownCommand`.
    let info = host.commands().into_iter().find(|c| c.name == params.name);
    let args = match info.filter(|c| !c.args.is_empty()) {
        // The text of a plain command reaches the plugin trimmed, as the TUI's `parse_command` leaves it.
        None => CommandArgs::Text(params.args.trim().to_owned()),
        Some(info) => {
            let cx = ArgCx {
                cwd: &cwd,
                sessions: &ids,
                enum_values: &|_| Vec::new(),
            };
            CommandArgs::Declared(
                parse_args(&params.name, &info.args, &params.args, &cx)
                    .map_err(|usage| RpcError::new(code::INVALID_PARAMS, usage))?,
            )
        }
    };
    host.run_command(&params.session_id, &params.name, args, Some(client_id))
        .await
        .map_err(plugin_error)?;
    to_value(Empty {})
}

async fn command_complete(state: &ServerState, params: Value) -> Result<Value, RpcError> {
    let params: CommandCompleteParams = parse(params)?;
    let (ids, cwd) = session_facts(state, &params.session_id)?;
    let mut items = Vec::new();
    let candidates = if is_builtin(&params.name) {
        complete_builtin(
            state.sessions(),
            &params.session_id,
            &params.name,
            &params.args,
        )?
    } else if let Some(host) = state.plugins() {
        match host.commands().into_iter().find(|c| c.name == params.name) {
            None => Vec::new(),
            Some(info) => {
                let cx = ArgCx {
                    cwd: &cwd,
                    sessions: &ids,
                    enum_values: &|_| Vec::new(),
                };
                match complete(&info.args, &params.args, &cx) {
                    Completion::Done(list) => list,
                    Completion::Ask { arg, prefix } => match crate::input::hooks(state) {
                        Some(hooks) => {
                            items = hooks
                                .complete_items(&params.session_id, &params.name, &arg, &prefix)
                                .await;
                            items.iter().map(|item| item.value.clone()).collect()
                        }
                        None => {
                            host.complete(&params.session_id, &params.name, &arg, &prefix)
                                .await
                        }
                    },
                }
            }
        }
    } else {
        Vec::new()
    };
    to_value(CommandCompleteResult { candidates, items })
}

async fn plugin_reload(state: &ServerState, params: Value) -> Result<Value, RpcError> {
    let params: PluginReloadParams = parse(params)?;
    let host = plugins(state)?;
    let mode = if params.force {
        ReloadMode::Force
    } else {
        ReloadMode::Refuse
    };
    let plugins = host
        .reload_with(params.name.as_deref(), mode)
        .await
        .map_err(plugin_error)?;
    to_value(PluginListResult { plugins })
}

fn plugin_jobs(state: &ServerState, params: Value) -> Result<Value, RpcError> {
    let host = plugins(state)?;
    let params: PluginJobsParams = parse(params)?;
    // A name is a known plugin or one with a job store; anything else (a typo) is not found.
    if let Some(name) = &params.plugin
        && !host.list().iter().any(|p| p.name == *name)
        && !crate::jobs::plugins_with_jobs().contains(name)
    {
        return Err(RpcError::new(
            code::PLUGIN_NOT_FOUND,
            format!("no plugin named {name}"),
        ));
    }
    let jobs = crate::jobs::all_jobs(params.plugin.as_deref())
        .into_iter()
        .map(|j| j.info)
        .collect();
    to_value(PluginJobsResult { jobs })
}

/// Asks job `id` to end cancelled: its plugin ends it at its next checkpoint
/// or progress (and checks every second); a job whose plugin is not running
/// ends cancelled at once.
fn plugin_job_cancel(state: &ServerState, params: Value) -> Result<Value, RpcError> {
    use h7_protocol::plugin::JobStatus;
    let host = plugins(state)?;
    let params: PluginJobCancelParams = parse(params)?;
    let job = crate::jobs::all_jobs(None)
        .into_iter()
        .find(|j| j.info.id == params.id)
        .ok_or_else(|| RpcError::new(code::INVALID_PARAMS, format!("no job {}", params.id)))?;
    let store = crate::jobs::JobStore::for_plugin(&job.info.plugin);
    if job.info.status.is_final() {
        return to_value(job.info);
    }
    let running = host
        .list()
        .iter()
        .any(|p| p.name == job.info.plugin && p.state == PluginState::Loaded);
    let written = if running {
        store.update(&params.id, |j| {
            j.cancel_requested = true;
            Ok(())
        })
    } else {
        store.finish(&params.id, JobStatus::Cancelled, Value::Null, None)
    }
    .map_err(|e| RpcError::new(code::INTERNAL_ERROR, e.to_string()))?;
    to_value(written.info)
}

async fn plugin_set_enabled(
    state: &ServerState,
    params: Value,
    enabled: bool,
) -> Result<Value, RpcError> {
    let params: PluginNameParams = parse(params)?;
    let host = plugins(state)?;
    let info = host
        .set_enabled(&params.name, enabled)
        .await
        .map_err(plugin_error)?;
    to_value(info)
}

async fn plugin_approve(state: &ServerState, params: Value) -> Result<Value, RpcError> {
    let params: PluginApproveParams = parse(params)?;
    let host = plugins(state)?;
    let info = host
        .approve(
            &params.name,
            &params.permissions.normalized(),
            params.approved,
        )
        .await
        .map_err(plugin_error)?;
    to_value(info)
}

/// A client that says hello with `plugin_approvals` learns, after the response, of the plugins
/// already waiting (it was not there when they were announced).
fn pending_approvals(state: &ServerState, client: &ClientHandle) -> Option<oneshot::Sender<()>> {
    if !client.has_capability(capability::PLUGIN_APPROVALS) {
        return None;
    }
    let waiting: Vec<_> = state
        .plugins()?
        .list()
        .into_iter()
        .filter(|info| info.state == PluginState::NeedsApproval)
        .collect();
    if waiting.is_empty() {
        return None;
    }
    let (go, gone) = oneshot::channel();
    let client = client.clone();
    tokio::spawn(
        async move {
            if gone.await.is_err() {
                return;
            }
            for plugin in waiting {
                let params = PluginApprovalNeededParams { plugin };
                let Ok(params) = serde_json::to_value(params) else {
                    continue;
                };
                client
                    .send(Message::Notification(Notification::new(
                        method::PLUGIN_APPROVAL_NEEDED,
                        params,
                    )))
                    .await;
            }
        }
        .with_current_subscriber(),
    );
    Some(go)
}

/// Runs a plugin tool for the agent of the session whose bridge token the
/// call presents (the bridge reads it from `H7_BRIDGE_TOKEN`). The session
/// comes from the token only: a claimed `session_id` is never trusted, and a
/// call that names a session without a live token is refused, as is a call
/// with no session at all: plugin tools run only for a session's agent,
/// through its gate. The call runs only once the session allows it: for a
/// backend that gates tools, that is after an approval of kind `plugin` in
/// the session (see "Plugin tool gate" in `session.rs`). A denied call does
/// not run; the agent gets an error result saying so. A call for an unknown
/// tool is answered by the host without asking.
async fn tool_call(state: &ServerState, params: Value) -> Result<Value, RpcError> {
    let params: ToolCallParams = parse(params)?;
    let session_id = match (&params.bridge_token, &params.session_id) {
        (Some(token), _) => state.sessions().session_for_token(token).ok_or_else(|| {
            RpcError::new(
                code::INVALID_PARAMS,
                "tool.call: the bridge token is not valid (its session may have ended)",
            )
        })?,
        (None, Some(_)) => {
            return Err(RpcError::new(
                code::INVALID_PARAMS,
                "tool.call names a session but has no bridge token: \
                 only the bridge H7 started for a session may call for it",
            ));
        }
        (None, None) => {
            return Err(RpcError::new(
                code::INVALID_PARAMS,
                "tool.call needs a session's bridge token: plugin tools run only for a session's agent",
            ));
        }
    };
    let session_id = &session_id;
    if crate::tunnel::tools::is_builtin(&params.name) {
        // AgentTunnel's own tools: gated like a plugin tool (kind `tunnel`),
        // run by the router for the session of the token.
        let allowed = state
            .sessions()
            .authorize_tool(session_id, &params.name, params.input.clone())
            .await
            .map_err(session_error)?;
        if !allowed {
            return to_value(ToolCallResult {
                text: format!("not approved: {} did not run", params.name),
                is_error: true,
            });
        }
        return to_value(
            state
                .sessions()
                .tunnel()
                .call_tool(session_id, &params.name, params.input)
                .await,
        );
    }
    let host = loaded_plugins(state).await?;
    if host.tools().iter().any(|t| t.name == params.name) {
        let allowed = state
            .sessions()
            .authorize_tool(session_id, &params.name, params.input.clone())
            .await
            .map_err(session_error)?;
        if !allowed {
            return to_value(ToolCallResult {
                text: format!("not approved: the plugin tool {} did not run", params.name),
                is_error: true,
            });
        }
    }
    to_value(
        host.call_tool(Some(session_id), &params.name, params.input)
            .await,
    )
}

pub(crate) fn session_error(error: SessionError) -> RpcError {
    let code = match &error {
        SessionError::NotFound(_) => code::SESSION_NOT_FOUND,
        SessionError::UnknownBackend(_) => code::UNKNOWN_BACKEND,
        SessionError::Backend(_) | SessionError::Exited(_) => code::BACKEND_FAILED,
        SessionError::Timeout => code::PLUGIN_FAILED,
        SessionError::ShuttingDown => code::SHUTTING_DOWN,
        SessionError::ApprovalNotPending(_) => code::APPROVAL_NOT_PENDING,
        SessionError::Unsupported(_)
        | SessionError::TooLarge(_)
        | SessionError::HopLimit { .. }
        | SessionError::InvalidLabel(_)
        | SessionError::NothingToRetry(_) => code::INVALID_PARAMS,
        SessionError::NotResumable(_) => code::NOT_RESUMABLE,
    };
    RpcError::new(code, error.to_string())
}

/// Refused once shutdown has begun. The session manager checks again when it
/// registers the session, for a create that was already under way.
async fn session_create(state: &ServerState, params: Value) -> Result<Value, RpcError> {
    let mut params: SessionCreateParams = parse(params)?;
    if state.is_closing() {
        return Err(session_error(SessionError::ShuttingDown));
    }
    let mut rewritten_by = None;
    if let Some(prompt) = params.prompt.take() {
        // No session yet: the hooks get a ctx without one. A refusal creates nothing.
        let prepared = crate::input::prepare(state, None, prompt).await?;
        params.prompt = Some(prepared.text);
        rewritten_by = prepared.rewritten_by;
    }
    let created: SessionCreateResult = state
        .sessions()
        .create(params)
        .await
        .map_err(session_error)?;
    if let Some(by) = rewritten_by {
        // After the prompt: the session did not exist before it.
        crate::input::note_rewrite(state, &created.session_id, &by);
    }
    to_value(created)
}

/// Long-running, so that a slow pre-send hook never holds the connection; the
/// connection keeps its sends in order (`input::SendOrder`).
async fn session_send(state: &ServerState, params: Value) -> Result<Value, RpcError> {
    let params: SessionSendParams = parse(params)?;
    // An unknown session fails before any plugin sees the text.
    state
        .sessions()
        .backend_info(&params.session_id)
        .map_err(session_error)?;
    let prepared = crate::input::prepare(state, Some(&params.session_id), params.text).await?;
    if let Some(by) = &prepared.rewritten_by {
        crate::input::note_rewrite(state, &params.session_id, by);
    }
    crate::input::attach_mentions(state, &params.session_id, &params.mentions).await;
    let turn = state
        .sessions()
        .send(&params.session_id, prepared.text)
        .await
        .map_err(session_error)?;
    to_value(SessionSendResult {
        turn: Some(turn),
        rewritten_by: prepared.rewritten_by,
    })
}

async fn session_interrupt(state: &ServerState, params: Value) -> Result<Value, RpcError> {
    let params: SessionIdParams = parse(params)?;
    state
        .sessions()
        .interrupt(&params.session_id)
        .await
        .map_err(session_error)?;
    to_value(Empty {})
}

async fn session_approve(state: &ServerState, params: Value) -> Result<Value, RpcError> {
    let params: SessionApproveParams = parse(params)?;
    state
        .sessions()
        .approve(&params.session_id, params.approval_id, params.approved)
        .await
        .map_err(session_error)?;
    to_value(Empty {})
}

async fn session_answer(state: &ServerState, params: Value) -> Result<Value, RpcError> {
    let params: SessionAnswerParams = parse(params)?;
    state
        .sessions()
        .answer(&params.session_id, params.approval_id, params.answers)
        .await
        .map_err(session_error)?;
    to_value(Empty {})
}

async fn session_close(state: &ServerState, params: Value) -> Result<Value, RpcError> {
    let params: SessionIdParams = parse(params)?;
    state
        .sessions()
        .close(&params.session_id)
        .await
        .map_err(session_error)?;
    to_value(Empty {})
}

/// Subscribes and starts the forwarder, which waits on the returned signal
/// before it queues anything, so the response goes out first. A forwarder
/// this client already has for the session is stopped first: the new one
/// replaces it, replaying from the new `from_seq`.
async fn session_subscribe(
    state: &ServerState,
    client: &ClientHandle,
    params: Value,
) -> Result<(Value, oneshot::Sender<()>), RpcError> {
    let params: SessionSubscribeParams = parse(params)?;
    let subscription = state
        .sessions()
        .subscribe(&params.session_id, params.from_seq)
        .map_err(session_error)?;
    // The live tail only for a client that knows live events.
    let live = if client.has_capability(capability::LIVE_EVENTS) {
        subscription.live_tail.clone()
    } else {
        Vec::new()
    };
    let result = to_value(SessionSubscribeResult {
        last_seq: subscription.last_seq,
        live,
    })?;
    client.stop_forwarder(&params.session_id).await;

    let (go, go_rx) = oneshot::channel();
    let forwarder = forward(
        state.clone(),
        client.clone(),
        params.session_id.clone(),
        params.from_seq,
        subscription,
        go_rx,
    );
    let (task_state, task_client) = (state.clone(), client.clone());
    let task = tokio::spawn(
        async move {
            // Dropping `forwarder` on disconnect releases its `ClientHandle`
            // clone, without which the client's writer would never finish.
            // Biased: once shutdown has begun, an update that wakes the
            // forwarder (such as the `SessionExited` that closing the session
            // produces) must not be pushed.
            tokio::select! {
                biased;
                () = task_state.wait_closing() => {}
                () = task_client.wait_disconnected() => {}
                () = forwarder => {}
            }
        }
        .with_current_subscriber(),
    );
    client.add_forwarder(params.session_id, task);
    Ok((result, go))
}

/// Starts this client's UI forwarder (replacing any) and answers with the snapshot.
async fn ui_attach(
    state: &ServerState,
    client: &ClientHandle,
) -> Result<(Value, oneshot::Sender<()>), RpcError> {
    plugins(state)?;
    client.stop_forwarder(ui::FORWARDER_KEY).await;
    let hub = state.ui().clone();
    hub.attach(client.id);
    if client.has_capability(capability::UI_TEXT) {
        hub.attach_text(client.id);
    }
    hub.attach_caps(client.id, client.capabilities());
    // Unregistered meanwhile: `unregister_client` may already have detached it.
    if client.is_disconnected() {
        hub.remove_client(client.id);
    }
    // Subscribe before the snapshot: a change in between is seen by the forwarder.
    let (revs, directed) = hub.subscribe();
    let snapshot = hub.snapshot(client.id);
    let sent = snapshot
        .panels
        .iter()
        .map(|p| (p.id.clone(), p.clone()))
        .collect();
    let result = to_value(snapshot)?;
    let (go, go_rx) = oneshot::channel();
    let forwarder = ui::forward(hub.clone(), client.clone(), sent, revs, directed, go_rx);
    let (task_state, task_client) = (state.clone(), client.clone());
    let task = tokio::spawn(
        async move {
            tokio::select! {
                biased;
                () = task_state.wait_closing() => {}
                // `unregister_client` drops the client's overlays.
                () = task_client.wait_disconnected() => {}
                () = forwarder => {}
            }
        }
        .with_current_subscriber(),
    );
    client.add_forwarder(ui::FORWARDER_KEY.to_owned(), task);
    Ok((result, go))
}

/// Stops this client's forwarder for the session, if it has one. Succeeds
/// either way; once the response is queued, no further notification for the
/// session follows it.
async fn session_unsubscribe(client: &ClientHandle, params: Value) -> Result<Value, RpcError> {
    let params: SessionIdParams = parse(params)?;
    client.stop_forwarder(&params.session_id).await;
    to_value(Empty {})
}

/// Queues a notification; false if the client's writer is gone, if the client
/// stalled and was evicted (see `ClientHandle::send`), or if the notification
/// cannot be serialised: skipping it would leave a gap the client cannot
/// detect, so the forwarder stops instead.
pub(crate) async fn push<P: Serialize>(client: &ClientHandle, method: &str, params: P) -> bool {
    let params = match serde_json::to_value(params) {
        Ok(params) => params,
        Err(error) => {
            tracing::error!(client_id = client.id, method, %error, "cannot serialise a notification; ending the forwarder");
            return false;
        }
    };
    client
        .send(Message::Notification(Notification::new(method, params)))
        .await
}

async fn push_event(
    client: &ClientHandle,
    session_id: &str,
    seq: u64,
    event: h7_protocol::event::AgentEvent,
) -> bool {
    let params = SessionEventParams {
        session_id: session_id.to_string(),
        seq,
        event,
    };
    push(client, method::SESSION_EVENT, params).await
}

async fn push_state(
    client: &ClientHandle,
    session_id: &str,
    state: h7_protocol::event::SessionState,
) -> bool {
    let params = SessionStateParams {
        session_id: session_id.to_string(),
        state,
    };
    push(client, method::SESSION_STATE, params).await
}

async fn push_status(
    client: &ClientHandle,
    session_id: &str,
    segments: Vec<StatusSegment>,
) -> bool {
    // Only clients that listed `commands` know `status.updated`.
    if !client.has_capability(capability::COMMANDS) {
        return true;
    }
    let params = StatusUpdatedParams {
        session_id: session_id.to_string(),
        segments,
    };
    push(client, method::STATUS_UPDATED, params).await
}

/// Pushes a live event to a client that listed `live_events`; others never get it.
async fn push_live(
    client: &ClientHandle,
    session_id: &str,
    event: h7_protocol::event::AgentEvent,
) -> bool {
    if !client.has_capability(capability::LIVE_EVENTS) {
        return true;
    }
    let params = SessionLiveParams {
        session_id: session_id.to_string(),
        event,
    };
    push(client, method::SESSION_LIVE, params).await
}

/// Delivers the replay, the state at subscription time and then every live
/// update to the client. If the broadcast receiver lags, subscribes again from
/// the last seq delivered, so the stream has no gap and no duplicate.
async fn forward(
    state: ServerState,
    client: ClientHandle,
    session_id: String,
    from_seq: u64,
    mut subscription: Subscription,
    go: oneshot::Receiver<()>,
) {
    // The response was not sent (an error, or the connection is closing).
    if go.await.is_err() {
        return;
    }
    // Never past the session's last seq: a `from_seq` from the future would
    // otherwise be the cursor of a resubscription that happens before any
    // live event arrives, and everything up to it would be skipped.
    let mut last_seq = from_seq.min(subscription.last_seq);
    loop {
        for (seq, event) in std::mem::take(&mut subscription.replay) {
            if !push_event(&client, &session_id, seq, event).await {
                return;
            }
            last_seq = seq;
        }
        if !push_state(&client, &session_id, subscription.state).await {
            return;
        }
        if !subscription.status.is_empty()
            && !push_status(&client, &session_id, subscription.status.clone()).await
        {
            return;
        }
        loop {
            match subscription.live.recv().await {
                Ok(SessionUpdate::Event { seq, event }) => {
                    if !push_event(&client, &session_id, seq, event).await {
                        return;
                    }
                    last_seq = seq;
                }
                Ok(SessionUpdate::State(session_state)) => {
                    if !push_state(&client, &session_id, session_state).await {
                        return;
                    }
                }
                Ok(SessionUpdate::Status(segments)) => {
                    if !push_status(&client, &session_id, segments).await {
                        return;
                    }
                }
                Ok(SessionUpdate::Live(event)) => {
                    if !push_live(&client, &session_id, event).await {
                        return;
                    }
                }
                Err(broadcast::error::RecvError::Lagged(missed)) => {
                    tracing::warn!(session_id = %session_id, missed, last_seq, "subscriber lagged; resubscribing");
                    break;
                }
                Err(broadcast::error::RecvError::Closed) => return,
            }
        }
        subscription = match state.sessions().subscribe(&session_id, last_seq) {
            Ok(subscription) => subscription,
            // Only an exited session is forgotten (see "Exited sessions" in
            // `session.rs`): this subscriber misses the rest of its log,
            // which `session.subscribe` cannot replay either any more.
            Err(error) => {
                tracing::warn!(session_id = %session_id, last_seq, %error, "cannot resubscribe a lagging subscriber; its stream ends here");
                return;
            }
        };
    }
}

pub(crate) fn to_value<T: serde::Serialize>(value: T) -> Result<Value, RpcError> {
    serde_json::to_value(value).map_err(|e| RpcError::new(code::INTERNAL_ERROR, e.to_string()))
}

fn hello(state: &ServerState, client: &ClientHandle, params: Value) -> Result<Value, RpcError> {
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
    client.set_capabilities(params.capabilities.clone());
    tracing::info!(
        client_id = client.id,
        name = %params.client.name,
        version = %params.client.version,
        pid = params.client.pid,
        "hello"
    );
    let mut capabilities = vec![
        capability::TURNS.to_string(),
        capability::APPROVALS.to_string(),
        capability::UNSUBSCRIBE.to_string(),
        capability::COMMANDS.to_string(),
        capability::COMPLETION.to_string(),
        capability::QUESTIONS.to_string(),
        capability::LIVE_EVENTS.to_string(),
        capability::TUNNEL.to_string(),
        capability::RESUME.to_string(),
        capability::SESSION_MODEL.to_string(),
        capability::CONTEXT_USAGE.to_string(),
    ];
    if state.plugins().is_some() {
        capabilities.push(capability::PLUGINS.to_string());
        capabilities.push(capability::PLUGIN_APPROVALS.to_string());
        capabilities.push(capability::CONFIG.to_string());
        capabilities.push(capability::UI.to_string());
        capabilities.push(capability::UI_CHROME.to_string());
        capabilities.push(capability::UI_DIFF.to_string());
        capabilities.push(capability::UI_ACTIONS.to_string());
        capabilities.push(capability::UI_FOCUS.to_string());
        capabilities.push(capability::UI_THEME.to_string());
        capabilities.push(capability::BRIDGE_TOKEN.to_string());
    }
    for extra in crate::input::capabilities(state)
        .into_iter()
        .chain(crate::os_bridge::capabilities(state))
        .chain(crate::devtools::capabilities(state))
    {
        capabilities.push(extra.to_string());
    }
    to_value(HelloResult {
        protocol_version: PROTOCOL_VERSION,
        server_version: SERVER_VERSION.to_string(),
        client_id: client.id,
        capabilities,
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

    const WAIT: std::time::Duration = std::time::Duration::from_secs(5);

    /// A server with the fake backend, the stub plugin host and a bridge, so
    /// that every session it creates gets a bridge token.
    fn bridged_state() -> ServerState {
        let mut registry = BackendRegistry::new();
        registry.register(Arc::new(FakeBackend));
        let host = crate::backend::stub_host();
        let options = crate::session::SessionOptions {
            plugins: Some(Arc::clone(&host)),
            bridge: Some(crate::backend::McpLaunch::bridge(std::path::PathBuf::from(
                "/bin/h7",
            ))),
            ..Default::default()
        };
        ServerState::with_plugins(
            SessionManager::with_options(registry, EventBus::new(), options),
            Some(host),
        )
    }

    async fn new_session(state: &ServerState) -> String {
        state
            .sessions()
            .create(SessionCreateParams {
                backend: "fake".into(),
                cwd: std::env::temp_dir(),
                prompt: None,
                permission_mode: None,
                model: None,
            })
            .await
            .unwrap()
            .session_id
    }

    async fn whoami(state: &ServerState, params: Value) -> Result<String, RpcError> {
        let mut params = params;
        params["name"] = json!("whoami");
        let result: ToolCallResult =
            serde_json::from_value(tool_call(state, params).await?).unwrap();
        Ok(result.text)
    }

    #[tokio::test]
    async fn the_builtin_tools_are_listed_first_even_without_plugins() {
        let _home = TempHome::new();
        let names = |value: Value| -> Vec<String> {
            serde_json::from_value::<ToolListResult>(value)
                .unwrap()
                .tools
                .into_iter()
                .map(|t| t.name)
                .collect()
        };
        let bare = ServerState::new(SessionManager::new(BackendRegistry::new(), EventBus::new()));
        let builtins = [
            "h7_sessions",
            "h7_send",
            "h7_ask",
            "h7_reply",
            "h7_wait",
            "h7_inbox",
        ];
        assert_eq!(names(tool_list(&bare).await.unwrap()), builtins);
        let listed = names(tool_list(&bridged_state()).await.unwrap());
        assert_eq!(listed[..6], builtins);
        assert_eq!(listed[6..], ["echo", "whoami"]);
    }

    #[tokio::test]
    async fn a_builtin_tool_call_runs_for_the_session_of_its_token() {
        let _home = TempHome::new();
        let state = bridged_state();
        let a = new_session(&state).await;
        let token = state.sessions().bridge_token_of(&a).expect("a token");
        let result: ToolCallResult = serde_json::from_value(
            tool_call(
                &state,
                json!({"name": "h7_sessions", "input": {}, "bridge_token": token}),
            )
            .await
            .unwrap(),
        )
        .unwrap();
        assert!(!result.is_error, "{}", result.text);
        let list: Value = serde_json::from_str(&result.text).unwrap();
        assert_eq!(list[0]["id"], a.as_str());
        assert_eq!(list[0]["is_you"], true);
    }

    #[tokio::test]
    async fn a_tool_call_runs_for_the_session_of_its_bridge_token() {
        let _home = TempHome::new();
        let state = bridged_state();
        let a = new_session(&state).await;
        let b = new_session(&state).await;
        let token = state.sessions().bridge_token_of(&a).expect("a token");
        assert_eq!(
            whoami(&state, json!({"bridge_token": token}))
                .await
                .unwrap(),
            a
        );
        // A claimed session is ignored: the token decides.
        let claimed = json!({"bridge_token": token, "session_id": b});
        assert_eq!(whoami(&state, claimed).await.unwrap(), a);
    }

    #[tokio::test]
    async fn a_forged_session_id_is_refused() {
        let _home = TempHome::new();
        let state = bridged_state();
        let id = new_session(&state).await;
        for params in [
            json!({"session_id": id}),
            json!({"session_id": id, "bridge_token": "0".repeat(64)}),
            json!({"session_id": id, "bridge_token": ""}),
            json!({}),
        ] {
            let error = whoami(&state, params.clone()).await.unwrap_err();
            assert_eq!(error.code, code::INVALID_PARAMS, "{params}: {error:?}");
        }
    }

    #[tokio::test]
    async fn a_bridge_token_is_dead_once_its_session_ends() {
        let _home = TempHome::new();
        let state = bridged_state();
        let id = new_session(&state).await;
        let token = state.sessions().bridge_token_of(&id).expect("a token");
        state.sessions().close(&id).await.unwrap();
        let error = whoami(&state, json!({"bridge_token": token}))
            .await
            .unwrap_err();
        assert_eq!(error.code, code::INVALID_PARAMS, "{error:?}");
    }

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
                    model: None,
                })
                .await
                .unwrap();
        }

        let status = dispatch(
            &state,
            &client,
            Request::new(1, method::SERVER_STATUS, json!({})),
        )
        .await
        .response;
        let Outcome::Ok(status) = status.outcome else {
            panic!("status failed: {status:?}");
        };
        let status: ServerStatusResult = serde_json::from_value(status).unwrap();
        assert_eq!(status.sessions, 2);

        // A plain shutdown suspends the sessions, to come back after a restart.
        dispatch(
            &state,
            &client,
            Request::new(2, method::SERVER_SHUTDOWN, json!({})),
        )
        .await;
        let sessions = state.sessions().list();
        assert!(sessions.iter().all(|s| s.suspended), "{sessions:?}");

        // `close_sessions` closes them for good.
        dispatch(
            &state,
            &client,
            Request::new(3, method::SERVER_SHUTDOWN, json!({"close_sessions": true})),
        )
        .await;
        let sessions = state.sessions().list();
        assert!(
            sessions.iter().all(|s| s.state == SessionState::Exited),
            "{sessions:?}"
        );
    }

    /// A forwarder must not keep a client's outbound queue open once the client
    /// has disconnected, or the client's writer would never finish.
    #[tokio::test]
    async fn forwarder_releases_the_client_when_it_disconnects() {
        let _home = TempHome::new();
        let mut registry = BackendRegistry::new();
        registry.register(Arc::new(FakeBackend));
        let state = ServerState::new(SessionManager::new(registry, EventBus::new()));
        let (outbound, mut queue) = mpsc::channel(16);
        let client = state.register_client(outbound);
        let id = state
            .sessions()
            .create(SessionCreateParams {
                backend: "fake".into(),
                cwd: std::env::temp_dir(),
                prompt: None,
                permission_mode: None,
                model: None,
            })
            .await
            .unwrap()
            .session_id;
        let subscribe = Request::new(
            1,
            method::SESSION_SUBSCRIBE,
            json!({"session_id": id, "from_seq": 0}),
        );
        let dispatched = dispatch(&state, &client, subscribe).await;
        dispatched.after_response.unwrap().send(()).unwrap();
        // The forwarder is running: it delivers the state at subscription time.
        let first = tokio::time::timeout(WAIT, queue.recv())
            .await
            .expect("the forwarder never pushed anything");
        assert!(first.is_some());

        // The session stays open, so only the disconnect can end the forwarder.
        state.unregister_client(client.id);
        drop(client);
        let closed = async { while queue.recv().await.is_some() {} };
        tokio::time::timeout(WAIT, closed)
            .await
            .expect("a forwarder kept the disconnected client's queue open");
    }

    /// A `from_seq` past the session's last seq must not become the cursor a
    /// lagging forwarder resubscribes from: nothing has that seq yet, so
    /// every event up to it would be skipped.
    #[tokio::test]
    async fn a_from_seq_past_the_end_skips_nothing_when_the_subscriber_lags() {
        use h7_protocol::methods::{SessionEventParams, SessionSubscribeResult};
        use h7_protocol::rpc::Message;

        let _home = TempHome::new();
        let mut registry = BackendRegistry::new();
        registry.register(Arc::new(FakeBackend));
        let state = ServerState::new(SessionManager::new(registry, EventBus::new()));
        // A full queue of one: the forwarder stalls on its very first push,
        // before it has received a single live update.
        let (outbound, mut queue) = mpsc::channel(1);
        let client = state.register_client_with(outbound, std::time::Duration::from_secs(600));
        client
            .outbound()
            .send(Message::Notification(Notification::new(
                "filler",
                json!({}),
            )))
            .await
            .unwrap();
        let id = state
            .sessions()
            .create(SessionCreateParams {
                backend: "fake".into(),
                cwd: std::env::temp_dir(),
                prompt: None,
                permission_mode: None,
                model: None,
            })
            .await
            .unwrap()
            .session_id;
        let subscribe = Request::new(
            1,
            method::SESSION_SUBSCRIBE,
            json!({"session_id": id, "from_seq": 1_000_000_000u64}),
        );
        let dispatched = dispatch(&state, &client, subscribe).await;
        let Outcome::Ok(result) = dispatched.response.outcome else {
            panic!("subscribe failed");
        };
        let subscribed: SessionSubscribeResult = serde_json::from_value(result).unwrap();
        dispatched.after_response.unwrap().send(()).unwrap();

        let turns = crate::session::LIVE_CAPACITY / 6 + 100;
        for _ in 0..turns {
            state.sessions().send(&id, "x".into()).await.unwrap();
        }
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
        let last_seq = loop {
            let info = state.sessions().list().remove(0);
            if info.state == SessionState::Idle
                && info.last_seq > crate::session::LIVE_CAPACITY as u64
            {
                break info.last_seq;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "session never went idle"
            );
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        };

        let mut seqs = Vec::new();
        while seqs.last() != Some(&last_seq) {
            let message = tokio::time::timeout(WAIT, queue.recv())
                .await
                .unwrap_or_else(|_| panic!("events were skipped: got {} of them", seqs.len()))
                .expect("queue closed");
            if let Message::Notification(n) = message
                && n.method == method::SESSION_EVENT
            {
                let p: SessionEventParams = serde_json::from_value(n.params).unwrap();
                seqs.push(p.seq);
            }
        }
        let expected: Vec<u64> = (subscribed.last_seq + 1..=last_seq).collect();
        assert_eq!(seqs, expected);
    }

    #[tokio::test]
    async fn lagging_subscriber_gets_every_event_once_in_order() {
        use h7_protocol::methods::SessionEventParams;
        use h7_protocol::rpc::Message;

        let _home = TempHome::new();
        let mut registry = BackendRegistry::new();
        registry.register(Arc::new(FakeBackend));
        let state = ServerState::new(SessionManager::new(registry, EventBus::new()));
        // A queue of one that nobody reads stalls the forwarder at once, so the
        // broadcast receiver falls far behind while the session keeps producing.
        // Nothing reads it until the session is idle, which on a slow machine
        // may take longer than the default slow-client timeout.
        let (outbound, mut queue) = mpsc::channel(1);
        let client = state.register_client_with(outbound, std::time::Duration::from_secs(600));
        let id = state
            .sessions()
            .create(SessionCreateParams {
                backend: "fake".into(),
                cwd: std::env::temp_dir(),
                prompt: None,
                permission_mode: None,
                model: None,
            })
            .await
            .unwrap()
            .session_id;
        let subscribe = Request::new(
            1,
            method::SESSION_SUBSCRIBE,
            json!({"session_id": id, "from_seq": 0}),
        );
        let dispatched = dispatch(&state, &client, subscribe).await;
        dispatched.after_response.unwrap().send(()).unwrap();

        // Six events per message: well over LIVE_CAPACITY in total.
        let turns = crate::session::LIVE_CAPACITY / 6 + 100;
        for _ in 0..turns {
            state.sessions().send(&id, "x".into()).await.unwrap();
        }
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
        let last_seq = loop {
            let info = state.sessions().list().remove(0);
            if info.state == SessionState::Idle
                && info.last_seq > crate::session::LIVE_CAPACITY as u64
            {
                break info.last_seq;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "session never went idle"
            );
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        };

        let mut seqs = Vec::new();
        while seqs.last() != Some(&last_seq) {
            let message = tokio::time::timeout(std::time::Duration::from_secs(10), queue.recv())
                .await
                .expect("timed out waiting for events")
                .expect("queue closed");
            if let Message::Notification(n) = message
                && n.method == method::SESSION_EVENT
            {
                let p: SessionEventParams = serde_json::from_value(n.params).unwrap();
                seqs.push(p.seq);
            }
        }
        assert_eq!(seqs, (1..=last_seq).collect::<Vec<_>>());
    }

    /// A turn far longer than a client's queue, followed by a client that
    /// does not read: its queue fills (it is bounded, so the forwarder waits
    /// for room while the rest stays in the session's log), and once the
    /// client reads, it gets every event once, in order.
    #[tokio::test]
    async fn a_client_that_reads_only_after_a_long_turn_gets_every_event_in_order() {
        use h7_protocol::methods::SessionEventParams;
        use h7_protocol::rpc::Message;

        use crate::connection::OUTBOUND_QUEUE;

        const TEXTS: u64 = 20_000;
        const LIMIT: std::time::Duration = std::time::Duration::from_secs(30);

        let _home = TempHome::new();
        let mut registry = BackendRegistry::new();
        registry.register(Arc::new(FakeBackend));
        let state = ServerState::new(SessionManager::new(registry, EventBus::new()));
        // The queue every connection gets. Nothing reads it until the turn
        // is over, which must not get the client evicted meanwhile.
        let (outbound, mut queue) = mpsc::channel(OUTBOUND_QUEUE);
        let client = state.register_client_with(outbound, std::time::Duration::from_secs(600));
        let id = state
            .sessions()
            .create(SessionCreateParams {
                backend: "fake".into(),
                cwd: std::env::temp_dir(),
                prompt: None,
                permission_mode: None,
                model: None,
            })
            .await
            .unwrap()
            .session_id;
        let subscribe = Request::new(
            1,
            method::SESSION_SUBSCRIBE,
            json!({"session_id": id, "from_seq": 0}),
        );
        let dispatched = dispatch(&state, &client, subscribe).await;
        dispatched.after_response.unwrap().send(()).unwrap();

        state
            .sessions()
            .send(&id, format!("burst {TEXTS}"))
            .await
            .unwrap();
        let deadline = tokio::time::Instant::now() + LIMIT;
        let last_seq = loop {
            let info = state.sessions().list().remove(0);
            // The turn is over and the forwarder has queued all it can.
            if info.state == SessionState::Idle
                && info.last_seq > TEXTS
                && queue.len() == OUTBOUND_QUEUE
            {
                break info.last_seq;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "the turn did not end with a full queue: {info:?}, {} queued",
                queue.len()
            );
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        };

        let mut seqs = Vec::new();
        while seqs.last() != Some(&last_seq) {
            let message = tokio::time::timeout(LIMIT, queue.recv())
                .await
                .unwrap_or_else(|_| panic!("events were lost: got {} of them", seqs.len()))
                .expect("queue closed");
            if let Message::Notification(n) = message
                && n.method == method::SESSION_EVENT
            {
                let p: SessionEventParams = serde_json::from_value(n.params).unwrap();
                seqs.push(p.seq);
            }
        }
        assert_eq!(seqs.len() as u64, last_seq);
        assert!(seqs.iter().copied().eq(1..=last_seq), "out of order");
    }
}
