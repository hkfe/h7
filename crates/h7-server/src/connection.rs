//! Per-client read and write loops and the handshake gate.

use std::time::Duration;

use h7_protocol::codec::{CodecError, MessageReader, write_message};
use h7_protocol::methods::method;
use h7_protocol::rpc::{Message, Outcome, Response, RpcError, code};
use h7_protocol::transport::Stream;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::sync::mpsc;
use tokio::task::AbortHandle;

use crate::handlers::{self, Dispatched};
use crate::state::{ClientHandle, ServerState};

/// Bound of each client's outbound queue. A client whose queue stays full for
/// `state::SLOW_CLIENT_TIMEOUT` is disconnected.
const OUTBOUND_QUEUE: usize = 256;
/// How long a closing connection waits for its writer to flush queued messages.
const WRITER_FLUSH_TIMEOUT: Duration = Duration::from_secs(5);
/// How long a new connection may take to complete the `hello` handshake.
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);

/// Serves one client until it disconnects, fails the handshake gate (or does
/// not say `hello` within `HANDSHAKE_TIMEOUT`), stalls, or the server shuts
/// down. Returns after every queued message has been written, unless the
/// client stalled: then whatever is queued is dropped.
pub async fn handle(state: ServerState, stream: Stream) {
    handle_with(state, stream, HANDSHAKE_TIMEOUT).await;
}

async fn handle_with(state: ServerState, stream: Stream, handshake_timeout: Duration) {
    let (reader, writer) = tokio::io::split(stream);
    let (outbound, queue) = mpsc::channel(OUTBOUND_QUEUE);
    let client = state.register_client(outbound);
    let client_id = client.id;
    // Unregisters on every way out of this task, panics and aborts included,
    // so forwarders always see the disconnect and release the client.
    let registration = Registration {
        state: state.clone(),
        client_id,
    };
    tracing::info!(client_id, "client connected");

    let mut writer_task = tokio::spawn(write_loop(writer, queue));
    // Aborts the writer if this task is dropped or aborted, or we give up waiting.
    let _writer_guard = AbortOnDrop(writer_task.abort_handle());
    read_loop(&state, &client, reader, handshake_timeout).await;
    let evicted = client.is_evicted();

    // Dropping the registry entry and our handle closes the queue, so the
    // writer drains what is left and finishes.
    drop(registration);
    drop(client);
    if evicted {
        // The client is not reading: flushing would only wait for nothing.
        writer_task.abort();
    } else if tokio::time::timeout(WRITER_FLUSH_TIMEOUT, &mut writer_task)
        .await
        .is_err()
    {
        tracing::warn!(client_id, "writer did not flush in time");
    }
    tracing::info!(client_id, "client disconnected");
}

/// Unregisters the client when dropped.
struct Registration {
    state: ServerState,
    client_id: u64,
}

impl Drop for Registration {
    fn drop(&mut self) {
        self.state.unregister_client(self.client_id);
    }
}

/// Aborts the wrapped task when dropped.
struct AbortOnDrop(AbortHandle);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

async fn write_loop<W: AsyncWrite + Unpin>(mut writer: W, mut queue: mpsc::Receiver<Message>) {
    while let Some(message) = queue.recv().await {
        if write_message(&mut writer, &message).await.is_err() {
            break;
        }
    }
}

async fn read_loop<R: AsyncRead + Unpin>(
    state: &ServerState,
    client: &ClientHandle,
    reader: R,
    handshake_timeout: Duration,
) {
    let mut reader = MessageReader::new(reader);
    let mut greeted = false;
    let handshake_deadline = tokio::time::Instant::now() + handshake_timeout;
    loop {
        let next = tokio::select! {
            next = reader.next() => next,
            () = state.wait_shutdown() => break,
            () = client.wait_evicted() => break,
            () = tokio::time::sleep_until(handshake_deadline), if !greeted => {
                tracing::warn!(client_id = client.id, "no hello in time; disconnecting");
                break;
            }
        };
        match next {
            Ok(None) | Err(CodecError::Io(_)) => break,
            Ok(Some(Message::Request(request))) => {
                let is_hello = request.method == method::HELLO;
                if !greeted && !is_hello {
                    let error = RpcError::new(
                        code::NOT_INITIALIZED,
                        "the first message on a connection must be `hello`",
                    );
                    send(state, client, Response::err(request.id, error)).await;
                    break;
                }
                let dispatched = if greeted && is_hello {
                    let error = RpcError::new(code::INVALID_REQUEST, "already initialized");
                    Dispatched::reply(Response::err(request.id, error))
                } else {
                    let dispatched = handlers::dispatch(state, client, request).await;
                    greeted |= is_hello && matches!(dispatched.response.outcome, Outcome::Ok(_));
                    dispatched
                };
                if !send(state, client, dispatched.response).await {
                    break;
                }
                // Only now may notifications that belong after the response flow.
                if let Some(go) = dispatched.after_response {
                    let _ = go.send(());
                }
            }
            // Clients have no business sending responses or notifications; ignore them.
            Ok(Some(_)) => {}
            Err(error) => {
                let error = RpcError::new(code::PARSE_ERROR, error.to_string());
                if !send(state, client, Response::err(0, error)).await {
                    break;
                }
            }
        }
    }
}

/// False if the client's writer is gone, if the queue stays full long enough
/// for the client to be evicted, or if it stays full until the server shuts
/// down (a client that stopped reading must not hold this loop).
async fn send(state: &ServerState, client: &ClientHandle, response: Response) -> bool {
    tokio::select! {
        // Biased so that a response with room in the queue (such as the reply
        // to `server.shutdown` itself) is still queued after shutdown.
        biased;
        sent = client.send(Message::Response(response)) => sent,
        () = state.wait_shutdown() => false,
    }
}

#[cfg(test)]
mod tests {
    use h7_protocol::PROTOCOL_VERSION;
    use h7_protocol::methods::{ClientInfo, ClientKind, HelloParams};
    use h7_protocol::rpc::{Notification, Request};
    use h7_protocol::test_support::TempHome;
    use serde_json::json;

    use super::*;
    use crate::backend::BackendRegistry;
    use crate::bus::EventBus;
    use crate::session::SessionManager;

    /// An aborted connection task must still unregister its client, or
    /// `wait_disconnected` never fires for the forwarders holding it.
    #[tokio::test]
    async fn aborted_connection_unregisters_its_client() {
        let _home = TempHome::new();
        let state = ServerState::new(SessionManager::new(BackendRegistry::new(), EventBus::new()));
        let listener = h7_protocol::transport::bind().unwrap();
        let (client_end, server_end) =
            tokio::join!(h7_protocol::transport::connect(), listener.accept());
        let (_client_end, server_end) = (client_end.unwrap(), server_end.unwrap());

        let task = tokio::spawn(handle(state.clone(), server_end));
        let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
        while state.client_count() != 1 {
            assert!(tokio::time::Instant::now() < deadline, "never registered");
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        task.abort();
        let _ = task.await;
        assert_eq!(state.client_count(), 0);
    }

    /// A client that connects and never says `hello` is disconnected once the
    /// handshake timeout runs out.
    #[tokio::test]
    async fn silent_client_is_dropped_after_the_handshake_timeout() {
        let _home = TempHome::new();
        let state = ServerState::new(SessionManager::new(BackendRegistry::new(), EventBus::new()));
        let listener = h7_protocol::transport::bind().unwrap();
        let (client_end, server_end) =
            tokio::join!(h7_protocol::transport::connect(), listener.accept());
        let (client_end, server_end) = (client_end.unwrap(), server_end.unwrap());

        let task = tokio::spawn(handle_with(
            state.clone(),
            server_end,
            Duration::from_millis(200),
        ));
        let mut reader = MessageReader::new(client_end);
        let end = tokio::time::timeout(Duration::from_secs(3), reader.next())
            .await
            .expect("the silent client was never disconnected");
        assert!(matches!(end, Ok(None) | Err(_)), "{end:?}");
        tokio::time::timeout(Duration::from_secs(3), task)
            .await
            .expect("the connection task did not finish")
            .unwrap();
        assert_eq!(state.client_count(), 0);
    }

    /// A client that stops reading lets its outbound queue fill up; a request
    /// it sends then must not hold its read loop past shutdown.
    #[tokio::test]
    async fn blocked_response_does_not_outlive_shutdown() {
        let _home = TempHome::new();
        let state = ServerState::new(SessionManager::new(BackendRegistry::new(), EventBus::new()));
        // A queue of one, already full, that nobody drains.
        let (outbound, _queue) = mpsc::channel(1);
        let client = state.register_client(outbound);
        client
            .outbound
            .send(Message::Notification(Notification::new(
                "filler",
                json!({}),
            )))
            .await
            .unwrap();

        let hello = HelloParams {
            protocol_version: PROTOCOL_VERSION,
            client: ClientInfo {
                name: "test".into(),
                version: "0".into(),
                kind: ClientKind::Other,
                pid: std::process::id(),
                cwd: std::env::temp_dir(),
            },
            capabilities: vec![],
        };
        let request = Request::new(1, method::HELLO, serde_json::to_value(hello).unwrap());
        let (mut input, reader) = tokio::io::duplex(4096);
        write_message(&mut input, &Message::Request(request))
            .await
            .unwrap();

        let loop_state = state.clone();
        let task = tokio::spawn(async move {
            read_loop(&loop_state, &client, reader, HANDSHAKE_TIMEOUT).await;
        });
        // Long enough for the loop to read the hello and block on its response.
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert!(!task.is_finished(), "the read loop should be blocked");
        state.request_shutdown();
        tokio::time::timeout(Duration::from_secs(2), task)
            .await
            .expect("read loop stayed blocked on a full queue after shutdown")
            .unwrap();
        drop(input);
    }
}
