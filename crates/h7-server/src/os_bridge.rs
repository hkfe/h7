//! OS actions for plugins (`h7.os`), done where the user is.
//!
//! The target is the window that last sent a user action (a message, a command, an approval, an
//! interrupt) and listed capability `os` in its hello; else the most recently connected window
//! with `os`. That window runs in the user's desktop session, and it can write terminal escapes
//! that reach the user's own machine over SSH. A server auto-started by an earlier window, or
//! running over SSH or headless, has neither.
//!
//! With no such window, the server itself shows a notification or writes the clipboard if its
//! fallback is on (`OsFallback::Native` in the real server, only when it sees a desktop session).
//! It never reads the clipboard for a plugin: with no window open, nobody would see it happen.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::Duration;

use h7_os::{Notification, OsBackend, OsError};
use h7_protocol::methods::{Empty, capability, method};
use h7_protocol::os::{OsOp, OsRequestParams, OsRespondParams, OsResult, reason};
use h7_protocol::rpc::{Message, Notification as RpcNotification, RpcError, code};
use serde_json::Value;
use tokio::sync::oneshot;

use crate::state::{ClientHandle, ServerState};

/// How long a window has to answer an `os.request`.
pub const OS_REQUEST_TIMEOUT: Duration = Duration::from_secs(5);

/// What the server does when no window can do an OS action.
#[derive(Default)]
pub enum OsFallback {
    /// Nothing: `no_window`. The default, so that no test reaches the real desktop.
    #[default]
    Off,
    /// This OS's native backend, if the server runs in a desktop session (the `h7` server).
    Native,
    /// A given backend (tests: `h7_os::FakeOs`).
    Backend(Arc<dyn OsBackend>),
}

struct Pending {
    /// The only client whose answer counts.
    client: u64,
    reply: oneshot::Sender<OsResult>,
}

#[derive(Default)]
pub struct OsRouter {
    next_id: AtomicU64,
    pending: Mutex<HashMap<u64, Pending>>,
    /// The client that last did a user action; 0: none yet.
    last_active: AtomicU64,
    fallback: OnceLock<Arc<dyn OsBackend>>,
}

impl OsRouter {
    fn pending(&self) -> MutexGuard<'_, HashMap<u64, Pending>> {
        self.pending.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Applies the server's configuration; called once, at start.
    pub(crate) fn configure(&self, fallback: OsFallback) {
        let backend = match fallback {
            OsFallback::Off => return,
            OsFallback::Native if h7_os::session() == h7_os::Session::Desktop => h7_os::native(),
            OsFallback::Native => return,
            OsFallback::Backend(backend) => backend,
        };
        let _ = self.fallback.set(backend);
    }

    /// `client` did something the user asked for.
    pub(crate) fn note_active(&self, client: &ClientHandle) {
        if client.has_capability(capability::OS) {
            self.last_active.store(client.id, Ordering::Relaxed);
        }
    }

    /// A client is gone: its unanswered requests end as `no_window`.
    pub(crate) fn forget_client(&self, client: u64) {
        let mut pending = self.pending();
        let gone: Vec<u64> = pending
            .iter()
            .filter(|(_, p)| p.client == client)
            .map(|(id, _)| *id)
            .collect();
        for id in gone {
            if let Some(p) = pending.remove(&id) {
                let _ = p.reply.send(OsResult::fail(reason::NO_WINDOW));
            }
        }
    }

    fn target(&self, state: &ServerState) -> Option<ClientHandle> {
        let last = self.last_active.load(Ordering::Relaxed);
        let windows = state.clients_with(capability::OS);
        windows
            .iter()
            .find(|c| c.id == last)
            .or_else(|| windows.iter().max_by_key(|c| c.id))
            .cloned()
    }

    /// Does `op` for `plugin`: in a window, else on the server, else `no_window`.
    pub async fn request(&self, state: &ServerState, plugin: &str, op: OsOp) -> OsResult {
        let Some(window) = self.target(state) else {
            return self.on_server(op).await;
        };
        let id = self.next_id.fetch_add(1, Ordering::Relaxed) + 1;
        let (reply, answer) = oneshot::channel();
        self.pending().insert(
            id,
            Pending {
                client: window.id,
                reply,
            },
        );
        let params = OsRequestParams {
            id,
            plugin: plugin.to_owned(),
            op,
        };
        let note = match serde_json::to_value(&params) {
            Ok(value) => RpcNotification::new(method::OS_REQUEST, value),
            Err(_) => {
                self.pending().remove(&id);
                return OsResult::fail(reason::FAILED);
            }
        };
        // One deadline for delivering the request and getting the answer; a window that leaves
        // at any point (also before `forget_client` could see this request) is `no_window`.
        let deadline = tokio::time::Instant::now() + OS_REQUEST_TIMEOUT;
        let exchange = async {
            if !window.send(Message::Notification(note)).await {
                return OsResult::fail(reason::NO_WINDOW);
            }
            answer
                .await
                .unwrap_or_else(|_| OsResult::fail(reason::NO_WINDOW))
        };
        let result = tokio::select! {
            done = tokio::time::timeout_at(deadline, exchange) => {
                done.unwrap_or_else(|_| OsResult::fail(reason::TIMEOUT))
            }
            () = window.wait_disconnected() => OsResult::fail(reason::NO_WINDOW),
        };
        self.pending().remove(&id);
        result
    }

    async fn on_server(&self, op: OsOp) -> OsResult {
        if op == OsOp::ClipboardGet {
            return OsResult::fail(reason::NO_WINDOW);
        }
        let Some(backend) = self.fallback.get().cloned() else {
            return OsResult::fail(reason::NO_WINDOW);
        };
        let done = tokio::task::spawn_blocking(move || match op {
            OsOp::Notify { title, body } => backend.notify(&Notification { title, body }),
            OsOp::ClipboardSet { text } => backend.clipboard_set(&text),
            OsOp::ClipboardGet => Err(OsError::Unsupported("no window".into())),
        })
        .await;
        match done {
            Ok(Ok(())) => OsResult::done(),
            Ok(Err(error)) => {
                tracing::debug!(%error, "OS action on the server failed");
                OsResult::fail(error.reason())
            }
            Err(_) => OsResult::fail(reason::FAILED),
        }
    }

    fn respond(&self, client: u64, params: OsRespondParams) -> Result<(), RpcError> {
        let mut pending = self.pending();
        match pending.get(&params.id) {
            Some(p) if p.client == client => {}
            _ => {
                return Err(RpcError::new(
                    code::INVALID_PARAMS,
                    format!("no OS request {} is waiting for this client", params.id),
                ));
            }
        }
        if let Some(p) = pending.remove(&params.id) {
            let _ = p.reply.send(params.result);
        }
        Ok(())
    }
}

/// Every server can route OS actions; whether one is done depends on the windows attached.
pub(crate) fn capabilities(_state: &ServerState) -> Vec<&'static str> {
    vec![capability::OS]
}

/// `Some` for a method this module owns.
pub(crate) async fn dispatch(
    state: &ServerState,
    client: &ClientHandle,
    method: &str,
    params: Value,
) -> Option<Result<Value, RpcError>> {
    if method != method::OS_RESPOND {
        return None;
    }
    let result = crate::handlers::parse::<OsRespondParams>(params)
        .and_then(|params| state.os().respond(client.id, params))
        .and_then(|()| crate::handlers::to_value(Empty {}));
    Some(result)
}
