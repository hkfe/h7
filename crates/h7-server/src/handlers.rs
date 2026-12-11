//! Method dispatch: the server, handshake and session methods, and the
//! forwarder that turns a session's updates into notifications.

use h7_protocol::PROTOCOL_VERSION;
use h7_protocol::methods::{
    Empty, HelloParams, HelloResult, ServerStatusResult, SessionCreateParams, SessionCreateResult,
    SessionEventParams, SessionIdParams, SessionListResult, SessionSendParams, SessionSendResult,
    SessionStateParams, SessionSubscribeParams, SessionSubscribeResult, capability, method,
};
use h7_protocol::rpc::{Message, Notification, Request, Response, RpcError, code};
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::Value;
use tokio::sync::{broadcast, oneshot};
use tracing::instrument::WithSubscriber;

use crate::session::{SessionError, SessionUpdate, Subscription};
use crate::state::{ClientHandle, ServerState};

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

pub async fn dispatch(state: &ServerState, client: &ClientHandle, request: Request) -> Dispatched {
    let id = request.id;
    let mut after_response = None;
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
            // Forwarders stop first: subscribers see their connection close,
            // not their sessions exit (the session logs still record the exit).
            state.begin_shutdown();
            state.sessions().close_all().await;
            state.request_shutdown();
            to_value(Empty {})
        }
        method::SESSION_CREATE => session_create(state, request.params).await,
        method::SESSION_LIST => to_value(SessionListResult {
            sessions: state.sessions().list(),
        }),
        method::SESSION_SUBSCRIBE => match session_subscribe(state, client, request.params) {
            Ok((result, go)) => {
                after_response = Some(go);
                Ok(result)
            }
            Err(error) => Err(error),
        },
        method::SESSION_SEND => session_send(state, request.params).await,
        method::SESSION_INTERRUPT => session_interrupt(state, request.params).await,
        method::SESSION_CLOSE => session_close(state, request.params).await,
        other => Err(RpcError::new(
            code::METHOD_NOT_FOUND,
            format!("unknown method: {other}"),
        )),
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

fn parse<T: DeserializeOwned>(params: Value) -> Result<T, RpcError> {
    serde_json::from_value(params)
        .map_err(|e| RpcError::new(code::INVALID_PARAMS, format!("invalid params: {e}")))
}

fn session_error(error: SessionError) -> RpcError {
    let code = match &error {
        SessionError::NotFound(_) => code::SESSION_NOT_FOUND,
        SessionError::UnknownBackend(_) => code::UNKNOWN_BACKEND,
        SessionError::Backend(_) | SessionError::Exited(_) => code::BACKEND_FAILED,
    };
    RpcError::new(code, error.to_string())
}

async fn session_create(state: &ServerState, params: Value) -> Result<Value, RpcError> {
    let params: SessionCreateParams = parse(params)?;
    let created: SessionCreateResult = state
        .sessions()
        .create(params)
        .await
        .map_err(session_error)?;
    to_value(created)
}

async fn session_send(state: &ServerState, params: Value) -> Result<Value, RpcError> {
    let params: SessionSendParams = parse(params)?;
    let turn = state
        .sessions()
        .send(&params.session_id, params.text)
        .await
        .map_err(session_error)?;
    to_value(SessionSendResult { turn: Some(turn) })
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
/// before it queues anything, so the response goes out first.
fn session_subscribe(
    state: &ServerState,
    client: &ClientHandle,
    params: Value,
) -> Result<(Value, oneshot::Sender<()>), RpcError> {
    let params: SessionSubscribeParams = parse(params)?;
    let subscription = state
        .sessions()
        .subscribe(&params.session_id, params.from_seq)
        .map_err(session_error)?;
    let result = to_value(SessionSubscribeResult {
        last_seq: subscription.last_seq,
    })?;

    let (go, go_rx) = oneshot::channel();
    let forwarder = forward(
        state.clone(),
        client.clone(),
        params.session_id,
        params.from_seq,
        subscription,
        go_rx,
    );
    let client = client.clone();
    let state = state.clone();
    tokio::spawn(
        async move {
            // Dropping `forwarder` on disconnect releases its `ClientHandle`
            // clone, without which the client's writer would never finish.
            // Biased: once shutdown has begun, an update that wakes the
            // forwarder (such as the `SessionExited` that closing the session
            // produces) must not be pushed.
            tokio::select! {
                biased;
                () = state.wait_closing() => {}
                () = client.wait_disconnected() => {}
                () = forwarder => {}
            }
        }
        .with_current_subscriber(),
    );
    Ok((result, go))
}

/// Queues a notification; false if the client's writer is gone, if the client
/// stalled and was evicted (see `ClientHandle::send`), or if the notification
/// cannot be serialised: skipping it would leave a gap the client cannot
/// detect, so the forwarder stops instead.
async fn push<P: Serialize>(client: &ClientHandle, method: &str, params: P) -> bool {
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
    let mut last_seq = from_seq;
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
                Err(broadcast::error::RecvError::Lagged(missed)) => {
                    tracing::warn!(session_id = %session_id, missed, last_seq, "subscriber lagged; resubscribing");
                    break;
                }
                Err(broadcast::error::RecvError::Closed) => return,
            }
        }
        subscription = match state.sessions().subscribe(&session_id, last_seq) {
            Ok(subscription) => subscription,
            Err(_) => return,
        };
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
        capabilities: vec![capability::TURNS.to_string()],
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
        .await
        .response;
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
        let (outbound, mut queue) = mpsc::channel(1);
        let client = state.register_client(outbound);
        let id = state
            .sessions()
            .create(SessionCreateParams {
                backend: "fake".into(),
                cwd: std::env::temp_dir(),
                prompt: None,
                permission_mode: None,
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
}
