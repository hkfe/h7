//! AgentTunnel on the wire: `tunnel.send`, `tunnel.inbox`, `tunnel.thread`,
//! `tunnel.recent`, `tunnel.policy`, and the server-wide `tunnel.activity`
//! notification. A window always speaks as the user (`from = "user"`, hop 0):
//! it cannot send as a session or a plugin.

use h7_protocol::methods::{capability, method};
use h7_protocol::rpc::{RpcError, code};
use h7_protocol::tunnel::{
    RecentMessage, TunnelInboxParams, TunnelInboxResult, TunnelPolicyParams, TunnelPolicyResult,
    TunnelRecentParams, TunnelRecentResult, TunnelSendParams, TunnelSendResult, TunnelThreadParams,
    TunnelThreadResult, USER,
};
use serde::de::DeserializeOwned;
use serde_json::Value;
use tokio::sync::broadcast::error::RecvError;
use tracing::instrument::WithSubscriber;

use super::{Deliver, Outgoing, RECENT, TunnelError};
use crate::state::ServerState;

/// The most `tunnel.inbox` returns in one call.
const INBOX_LIMIT: usize = 200;
/// What `tunnel.recent` returns without a `limit` (the `/tunnel` overlay).
const RECENT_DEFAULT: usize = 50;

/// `Some` for a method this module owns.
pub(crate) async fn dispatch(
    state: &ServerState,
    method_name: &str,
    params: Value,
) -> Option<Result<Value, RpcError>> {
    let result = match method_name {
        method::TUNNEL_SEND => send(state, params).await,
        method::TUNNEL_INBOX => inbox(state, params),
        method::TUNNEL_THREAD => thread(state, params),
        method::TUNNEL_RECENT => recent(state, params),
        method::TUNNEL_POLICY => policy(state, params),
        _ => return None,
    };
    Some(result)
}

/// The RPC error for a tunnel failure: refusals, deadlocks and limits have
/// codes of their own.
pub(crate) fn rpc_error(error: &TunnelError) -> RpcError {
    let code = match error {
        TunnelError::Refused(_) | TunnelError::Exited(_) | TunnelError::Expired(_) => {
            code::TUNNEL_REFUSED
        }
        TunnelError::Deadlock(_) => code::TUNNEL_DEADLOCK,
        TunnelError::Limit(_) => code::TUNNEL_LIMIT,
        TunnelError::NotFound(_) => code::SESSION_NOT_FOUND,
        TunnelError::Invalid(_) => code::INVALID_PARAMS,
        TunnelError::Timeout(_) => code::INTERNAL_ERROR,
        TunnelError::ShuttingDown => code::SHUTTING_DOWN,
    };
    RpcError::new(code, error.to_string())
}

fn parse<T: DeserializeOwned>(params: Value) -> Result<T, RpcError> {
    serde_json::from_value(params)
        .map_err(|e| RpcError::new(code::INVALID_PARAMS, format!("invalid params: {e}")))
}

fn to_value<T: serde::Serialize>(value: T) -> Result<Value, RpcError> {
    serde_json::to_value(value).map_err(|e| RpcError::new(code::INTERNAL_ERROR, e.to_string()))
}

async fn send(state: &ServerState, params: Value) -> Result<Value, RpcError> {
    let params: TunnelSendParams = parse(params)?;
    let deliver = match params.deliver.as_deref() {
        None => Deliver::Turn,
        Some(text) => Deliver::parse(text).ok_or_else(|| {
            RpcError::new(
                code::INVALID_PARAMS,
                format!("deliver must be turn or inbox, not '{text}'"),
            )
        })?,
    };
    let mut outgoing = Outgoing::new(USER, params.to, params.body);
    outgoing.subject = params.subject;
    outgoing.reply_to = params.reply_to;
    outgoing.deliver = deliver;
    let sent = state
        .sessions()
        .tunnel()
        .send(outgoing)
        .await
        .map_err(|e| rpc_error(&e))?;
    to_value(TunnelSendResult {
        id: sent.id,
        correlation: sent.correlation,
        via: sent.via,
    })
}

fn inbox(state: &ServerState, params: Value) -> Result<Value, RpcError> {
    let params: TunnelInboxParams = parse(params)?;
    let limit = params.limit.unwrap_or(INBOX_LIMIT).clamp(1, INBOX_LIMIT);
    let messages = state
        .sessions()
        .tunnel()
        .inbox(
            &params.address,
            params.unread_only,
            limit,
            params.mark_read.unwrap_or(true),
        )
        .map_err(|e| rpc_error(&e))?;
    to_value(TunnelInboxResult { messages })
}

fn thread(state: &ServerState, params: Value) -> Result<Value, RpcError> {
    let params: TunnelThreadParams = parse(params)?;
    let messages = state.sessions().tunnel().thread(&params.correlation);
    to_value(TunnelThreadResult { messages })
}

fn recent(state: &ServerState, params: Value) -> Result<Value, RpcError> {
    let params: TunnelRecentParams = if params.is_null() {
        TunnelRecentParams::default()
    } else {
        parse(params)?
    };
    let limit = params.limit.unwrap_or(RECENT_DEFAULT).clamp(1, RECENT);
    let messages = state
        .sessions()
        .tunnel()
        .recent(limit)
        .into_iter()
        .map(|entry| RecentMessage {
            envelope: entry.envelope,
            status: entry.status,
            via: entry.via,
        })
        .collect();
    to_value(TunnelRecentResult { messages })
}

fn policy(state: &ServerState, params: Value) -> Result<Value, RpcError> {
    let params: TunnelPolicyParams = parse(params)?;
    let accept = state
        .sessions()
        .tunnel()
        .policy(&params.session_id, params.accept)
        .map_err(|e| rpc_error(&e))?;
    to_value(TunnelPolicyResult { accept })
}

/// Forwards every tunnel movement as `tunnel.activity` to the windows with
/// the `tunnel` capability, so a window badges sessions it does not follow.
/// Ends when the server shuts down.
pub(crate) fn spawn_activity_forwarder(state: &ServerState) {
    let mut activity = state.sessions().tunnel().activity();
    let state = state.clone();
    tokio::spawn(
        async move {
            loop {
                tokio::select! {
                    next = activity.recv() => match next {
                        Ok(moved) => {
                            if let Ok(params) = serde_json::to_value(&moved) {
                                state
                                    .notify(capability::TUNNEL, method::TUNNEL_ACTIVITY, params)
                                    .await;
                            }
                        }
                        // A window that missed some catches up with tunnel.recent.
                        Err(RecvError::Lagged(skipped)) => {
                            tracing::debug!(skipped, "tunnel.activity lagged");
                        }
                        Err(RecvError::Closed) => return,
                    },
                    () = state.wait_shutdown() => return,
                }
            }
        }
        .with_current_subscriber(),
    );
}
