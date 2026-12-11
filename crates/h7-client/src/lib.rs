//! Client library for the H7 server: connect (starting the server if needed),
//! handshake, typed requests and a stream of server notifications.

pub mod autostart;

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use h7_protocol::PROTOCOL_VERSION;
use h7_protocol::codec::{CodecError, MessageReader, write_message};
use h7_protocol::methods::{ClientInfo, ClientKind, HelloParams, HelloResult, method};
use h7_protocol::rpc::{Message, Notification, Outcome, Request, RpcError};
use h7_protocol::transport::{self, Stream};
use serde::Serialize;
use serde::de::DeserializeOwned;
use tokio::io::{AsyncWriteExt, ReadHalf, WriteHalf};
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle;

#[derive(Debug, thiserror::Error)]
pub enum ClientError {
    #[error("server not running")]
    NotRunning,
    #[error("could not start the server: {0}")]
    StartFailed(String),
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error(transparent)]
    Rpc(RpcError),
    #[error("protocol error: {0}")]
    Protocol(String),
    #[error("connection closed")]
    Closed,
}

#[derive(Debug, Clone)]
pub struct ConnectOptions {
    /// Start the server if it is not running.
    pub autostart: bool,
    pub kind: ClientKind,
}

/// Requests waiting for a response. `None` once the connection is closed.
type Pending = Mutex<Option<HashMap<u64, oneshot::Sender<Outcome>>>>;

pub struct Client {
    writer: tokio::sync::Mutex<WriteHalf<Stream>>,
    pending: Arc<Pending>,
    next_id: AtomicU64,
    notifications: mpsc::UnboundedReceiver<Notification>,
    hello: HelloResult,
    reader_task: JoinHandle<()>,
}

fn lock(pending: &Pending) -> MutexGuard<'_, Option<HashMap<u64, oneshot::Sender<Outcome>>>> {
    pending.lock().unwrap_or_else(|e| e.into_inner())
}

impl Client {
    /// Connects, starting the server first when `options.autostart` is set, and
    /// performs the `hello` handshake.
    pub async fn connect(options: ConnectOptions) -> Result<Client, ClientError> {
        let stream = match transport::connect().await {
            Ok(stream) => stream,
            Err(e) if !means_not_running(&e) => return Err(ClientError::Io(e)),
            Err(_) if !options.autostart => return Err(ClientError::NotRunning),
            Err(_) => {
                autostart::ensure_running().await?;
                transport::connect().await?
            }
        };
        let (read, mut write) = tokio::io::split(stream);
        let mut reader = MessageReader::new(read);

        let hello = handshake(&mut reader, &mut write, options.kind).await?;

        let pending: Arc<Pending> = Arc::new(Mutex::new(Some(HashMap::new())));
        let (tx, notifications) = mpsc::unbounded_channel();
        let reader_task = tokio::spawn(read_loop(reader, pending.clone(), tx));
        Ok(Client {
            writer: tokio::sync::Mutex::new(write),
            pending,
            next_id: AtomicU64::new(2), // id 1 was the hello
            notifications,
            hello,
            reader_task,
        })
    }

    pub fn hello(&self) -> &HelloResult {
        &self.hello
    }

    pub async fn request<P: Serialize, R: DeserializeOwned>(
        &self,
        method: &str,
        params: P,
    ) -> Result<R, ClientError> {
        let params = serde_json::to_value(params)
            .map_err(|e| ClientError::Protocol(format!("cannot serialise params: {e}")))?;
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = oneshot::channel();
        match lock(&self.pending).as_mut() {
            Some(map) => map.insert(id, tx),
            None => return Err(ClientError::Closed),
        };
        // From here on, every way out (a write error, cancellation, the
        // response) leaves the map without this entry.
        let _entry = PendingEntry {
            pending: &self.pending,
            id,
        };

        let sent = {
            let mut writer = self.writer.lock().await;
            write_message(
                &mut *writer,
                &Message::Request(Request::new(id, method, params)),
            )
            .await
        };
        sent?;

        match rx.await {
            Ok(Outcome::Ok(value)) => serde_json::from_value(value)
                .map_err(|e| ClientError::Protocol(format!("unexpected result: {e}"))),
            Ok(Outcome::Err(e)) => Err(ClientError::Rpc(e)),
            Err(_) => Err(ClientError::Closed),
        }
    }

    /// Next server-to-client notification; `None` when the connection closes.
    pub async fn next_notification(&mut self) -> Option<Notification> {
        self.notifications.recv().await
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        self.reader_task.abort();
    }
}

async fn handshake(
    reader: &mut MessageReader<ReadHalf<Stream>>,
    writer: &mut WriteHalf<Stream>,
    kind: ClientKind,
) -> Result<HelloResult, ClientError> {
    let params = HelloParams {
        protocol_version: PROTOCOL_VERSION,
        client: ClientInfo {
            name: "h7-client".into(),
            version: env!("CARGO_PKG_VERSION").into(),
            kind,
            pid: std::process::id(),
            cwd: std::env::current_dir().unwrap_or_default(),
        },
        capabilities: vec![],
    };
    let params = serde_json::to_value(params)
        .map_err(|e| ClientError::Protocol(format!("cannot serialise hello: {e}")))?;
    write_message(
        writer,
        &Message::Request(Request::new(1, method::HELLO, params)),
    )
    .await?;
    writer.flush().await?;
    loop {
        match reader.next().await.map_err(codec_error)? {
            Some(Message::Response(resp)) if resp.id == 1 => {
                return match resp.outcome {
                    Outcome::Ok(value) => serde_json::from_value(value)
                        .map_err(|e| ClientError::Protocol(format!("bad hello result: {e}"))),
                    Outcome::Err(e) => Err(ClientError::Rpc(e)),
                };
            }
            Some(_) => {} // nothing else is expected before the hello result
            None => return Err(ClientError::Closed),
        }
    }
}

fn codec_error(e: CodecError) -> ClientError {
    match e {
        CodecError::Io(e) => ClientError::Io(e),
        other => ClientError::Protocol(other.to_string()),
    }
}

/// Routes responses to waiting requests and notifications to the channel.
/// On exit, fails every waiting and future request with `Closed`.
async fn read_loop(
    mut reader: MessageReader<ReadHalf<Stream>>,
    pending: Arc<Pending>,
    notifications: mpsc::UnboundedSender<Notification>,
) {
    loop {
        match reader.next().await {
            Ok(Some(Message::Response(resp))) => {
                let waiter = lock(&pending).as_mut().and_then(|m| m.remove(&resp.id));
                if let Some(waiter) = waiter {
                    let _ = waiter.send(resp.outcome);
                }
            }
            Ok(Some(Message::Notification(n))) => {
                let _ = notifications.send(n);
            }
            Ok(Some(Message::Request(_))) => {} // servers do not send requests
            Ok(None) | Err(_) => break,
        }
    }
    // Dropping the senders wakes every waiter with an error.
    lock(&pending).take();
}

/// Whether a failed connect means that no server is listening: the socket (or
/// pipe) does not exist, or nothing accepts on it (`transport::connect` also
/// reports a non-socket file at the socket path, `ENOTSOCK` on macOS, as
/// `ConnectionRefused`). Anything else (permissions,
/// resource limits, ...) is a real error and must not trigger auto-start.
fn means_not_running(error: &std::io::Error) -> bool {
    matches!(
        error.kind(),
        std::io::ErrorKind::NotFound | std::io::ErrorKind::ConnectionRefused
    )
}

/// Removes a request's entry from the pending map when dropped, so a request
/// future that is cancelled (dropped before its response) leaves nothing behind.
struct PendingEntry<'a> {
    pending: &'a Pending,
    id: u64,
}

impl Drop for PendingEntry<'_> {
    fn drop(&mut self) {
        if let Some(map) = lock(self.pending).as_mut() {
            map.remove(&self.id);
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use std::io::{Error, ErrorKind};
    use std::time::Duration;

    use h7_protocol::rpc::Response;
    use h7_protocol::test_support::TempHome;

    use super::*;

    #[test]
    fn only_a_missing_or_refused_socket_means_not_running() {
        assert!(means_not_running(&Error::from(ErrorKind::NotFound)));
        assert!(means_not_running(&Error::from(
            ErrorKind::ConnectionRefused
        )));
        assert!(!means_not_running(&Error::from(
            ErrorKind::PermissionDenied
        )));
        assert!(!means_not_running(&Error::from(ErrorKind::WouldBlock)));
        assert!(!means_not_running(&Error::other("boom")));
    }

    /// Accepts one connection, answers its `hello`, then reads every later
    /// request without ever answering it.
    fn mute_server() -> JoinHandle<()> {
        let listener = transport::bind().unwrap();
        tokio::spawn(async move {
            let stream = listener.accept().await.unwrap();
            let (read, mut write) = tokio::io::split(stream);
            let mut reader = MessageReader::new(read);
            let Ok(Some(Message::Request(hello))) = reader.next().await else {
                panic!("expected hello");
            };
            let result = HelloResult {
                protocol_version: PROTOCOL_VERSION,
                server_version: "test".into(),
                client_id: 1,
                capabilities: vec![],
            };
            let response = Response::ok(hello.id, serde_json::to_value(result).unwrap());
            write_message(&mut write, &Message::Response(response))
                .await
                .unwrap();
            while let Ok(Some(_)) = reader.next().await {}
        })
    }

    #[tokio::test]
    async fn cancelled_request_leaves_no_pending_entry() {
        let _home = TempHome::new();
        let server = mute_server();
        let client = Client::connect(ConnectOptions {
            autostart: false,
            kind: ClientKind::Other,
        })
        .await
        .unwrap();

        let request =
            client.request::<_, serde_json::Value>("never.answered", serde_json::json!({}));
        let cancelled = tokio::time::timeout(Duration::from_millis(200), request).await;
        assert!(cancelled.is_err(), "the mute server answered");
        let left = lock(&client.pending).as_ref().map(HashMap::len);
        assert_eq!(left, Some(0), "the cancelled request is still pending");

        drop(client);
        server.abort();
    }
}
