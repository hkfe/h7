//! Client library for the H7 server: connect (starting the server if needed),
//! handshake, typed requests and a stream of server notifications.

pub mod autostart;

use std::collections::HashMap;
use std::path::PathBuf;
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

/// Serialised lines waiting for the writer task.
const WRITE_QUEUE: usize = 64;
/// Notifications buffered in the receiver handed out by `take_notifications`.
/// More wait, unbounded, behind it (see `forward_notifications`).
const NOTIFICATION_QUEUE: usize = 256;

pub struct Client {
    /// Complete, newline-terminated lines for the writer task. A line is
    /// either queued whole or not at all, and the writer task writes every
    /// queued line whole, so cancelling a request never tears a line.
    lines: mpsc::Sender<Vec<u8>>,
    pending: Arc<Pending>,
    next_id: AtomicU64,
    /// `None` once `take_notifications` has handed it out.
    notifications: Option<mpsc::Receiver<Notification>>,
    hello: HelloResult,
    reader_task: JoinHandle<()>,
    writer_task: JoinHandle<()>,
    forward_task: JoinHandle<()>,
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
        let (tx, unbounded) = mpsc::unbounded_channel();
        let reader_task = tokio::spawn(read_loop(reader, pending.clone(), tx));
        let (bounded, notifications) = mpsc::channel(NOTIFICATION_QUEUE);
        let forward_task = tokio::spawn(forward_notifications(unbounded, bounded));
        let (lines, queued) = mpsc::channel(WRITE_QUEUE);
        let writer_task = tokio::spawn(write_loop(write, queued, pending.clone()));
        Ok(Client {
            lines,
            pending,
            next_id: AtomicU64::new(2), // id 1 was the hello
            notifications: Some(notifications),
            hello,
            reader_task,
            writer_task,
            forward_task,
        })
    }

    pub fn hello(&self) -> &HelloResult {
        &self.hello
    }

    /// Whether the server advertised the capability `name` in its hello.
    pub fn has_capability(&self, name: &str) -> bool {
        self.hello.capabilities.iter().any(|c| c == name)
    }

    /// Whether the server is older than this client (a hint that
    /// `h7 server restart` would pick up the new version).
    pub fn server_is_older(&self) -> bool {
        version_is_older(&self.hello.server_version, env!("CARGO_PKG_VERSION"))
    }

    pub async fn request<P: Serialize, R: DeserializeOwned>(
        &self,
        method: &str,
        params: P,
    ) -> Result<R, ClientError> {
        let params = serde_json::to_value(params)
            .map_err(|e| ClientError::Protocol(format!("cannot serialise params: {e}")))?;
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let mut line = serde_json::to_vec(&Message::Request(Request::new(id, method, params)))
            .map_err(|e| ClientError::Protocol(format!("cannot serialise request: {e}")))?;
        line.push(b'\n');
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

        // `send` is cancel-safe: dropped while waiting for room, nothing is
        // queued. It fails only once the writer task has stopped.
        self.lines
            .send(line)
            .await
            .map_err(|_| ClientError::Closed)?;

        match rx.await {
            Ok(Outcome::Ok(value)) => serde_json::from_value(value)
                .map_err(|e| ClientError::Protocol(format!("unexpected result: {e}"))),
            Ok(Outcome::Err(e)) => Err(ClientError::Rpc(e)),
            Err(_) => Err(ClientError::Closed),
        }
    }

    /// Next server-to-client notification; `None` when the connection closes
    /// or after `take_notifications`.
    pub async fn next_notification(&mut self) -> Option<Notification> {
        match &mut self.notifications {
            Some(notifications) => notifications.recv().await,
            None => None,
        }
    }

    /// Splits the notification stream off so requests and notifications can
    /// be driven from different tasks. `None` if it was already taken. The
    /// receiver ends when the connection closes or the client is dropped.
    pub fn take_notifications(&mut self) -> Option<mpsc::Receiver<Notification>> {
        self.notifications.take()
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        self.reader_task.abort();
        self.writer_task.abort();
        self.forward_task.abort();
    }
}

async fn handshake(
    reader: &mut MessageReader<ReadHalf<Stream>>,
    writer: &mut WriteHalf<Stream>,
    kind: ClientKind,
) -> Result<HelloResult, ClientError> {
    let params = hello_params(kind, std::env::current_dir().unwrap_or_default());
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

/// `cwd` is only informational (the server logs who connected), and JSON
/// cannot carry a path that is not valid Unicode: such a path is sent with
/// the offending parts replaced rather than failing the handshake.
fn hello_params(kind: ClientKind, cwd: PathBuf) -> HelloParams {
    let cwd = match cwd.to_str() {
        Some(_) => cwd,
        None => PathBuf::from(cwd.to_string_lossy().into_owned()),
    };
    HelloParams {
        protocol_version: PROTOCOL_VERSION,
        client: ClientInfo {
            name: "h7-client".into(),
            version: env!("CARGO_PKG_VERSION").into(),
            kind,
            pid: std::process::id(),
            cwd,
        },
        capabilities: vec![],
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

/// Moves notifications from the reader's unbounded channel into the bounded
/// one the caller reads. The reader never waits on a slow notification
/// consumer, so responses keep flowing to requests (a caller may await a
/// request without draining notifications); the bounded receiver is what the
/// public API hands out. Ends when either side closes.
async fn forward_notifications(
    mut from: mpsc::UnboundedReceiver<Notification>,
    to: mpsc::Sender<Notification>,
) {
    while let Some(notification) = from.recv().await {
        if to.send(notification).await.is_err() {
            return;
        }
    }
}

/// Writes queued lines, each whole, until the client drops (closing the
/// queue) or a write fails. On a write failure, fails every waiting and
/// future request with `Closed`.
async fn write_loop(
    mut writer: WriteHalf<Stream>,
    mut lines: mpsc::Receiver<Vec<u8>>,
    pending: Arc<Pending>,
) {
    while let Some(line) = lines.recv().await {
        let written = async {
            writer.write_all(&line).await?;
            writer.flush().await
        };
        if written.await.is_err() {
            lock(&pending).take();
            return;
        }
    }
}

/// Compares dotted numeric versions (`0.9.0` < `0.10.0`); if either is not
/// one, any difference counts as older.
fn version_is_older(server: &str, client: &str) -> bool {
    fn parse(v: &str) -> Option<Vec<u64>> {
        v.split('.').map(|part| part.parse().ok()).collect()
    }
    match (parse(server), parse(client)) {
        (Some(server), Some(client)) => server < client,
        _ => server != client,
    }
}

/// Whether a failed connect means that no server is listening: the socket (or
/// pipe) does not exist, or nothing accepts on it (`transport::connect` also
/// reports a non-socket file at the socket path, `ENOTSOCK` on macOS, as
/// `ConnectionRefused`). Anything else (permissions,
/// resource limits, ...) is a real error and must not trigger auto-start.
pub fn means_not_running(error: &std::io::Error) -> bool {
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

    /// A path that is not valid Unicode, which JSON cannot carry as it is.
    #[cfg(unix)]
    fn non_unicode_path() -> PathBuf {
        use std::os::unix::ffi::OsStrExt;
        PathBuf::from(std::ffi::OsStr::from_bytes(b"/tmp/caf\xe9"))
    }

    #[cfg(windows)]
    fn non_unicode_path() -> PathBuf {
        use std::os::windows::ffi::OsStringExt;
        // Ends in an unpaired surrogate.
        let wide: Vec<u16> = "C:\\caf".encode_utf16().chain([0xd800]).collect();
        PathBuf::from(std::ffi::OsString::from_wide(&wide))
    }

    /// The hello's `cwd` is informational: a working directory whose name is
    /// not valid Unicode must not fail the handshake.
    #[test]
    fn hello_is_serialisable_from_a_non_unicode_cwd() {
        let cwd = non_unicode_path();
        assert!(cwd.to_str().is_none(), "the path is valid Unicode");
        let params = hello_params(ClientKind::Other, cwd);
        let value = serde_json::to_value(&params).expect("hello cannot be serialised");
        let sent = value["client"]["cwd"].as_str().unwrap();
        assert!(sent.contains("caf"), "{sent}");

        // A path that is valid Unicode is sent as it is.
        let plain = std::env::temp_dir();
        let params = hello_params(ClientKind::Other, plain.clone());
        assert_eq!(params.client.cwd, plain);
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

    /// Accepts one connection and answers its `hello` with `server_version` and
    /// `capabilities`; hands back the two halves for the test to script.
    async fn accept_hello(
        listener: transport::Listener,
        server_version: &str,
        capabilities: &[&str],
    ) -> (MessageReader<ReadHalf<Stream>>, WriteHalf<Stream>) {
        let stream = listener.accept().await.unwrap();
        let (read, mut write) = tokio::io::split(stream);
        let mut reader = MessageReader::new(read);
        let Ok(Some(Message::Request(hello))) = reader.next().await else {
            panic!("expected hello");
        };
        let result = HelloResult {
            protocol_version: PROTOCOL_VERSION,
            server_version: server_version.into(),
            client_id: 1,
            capabilities: capabilities.iter().map(|c| c.to_string()).collect(),
        };
        let response = Response::ok(hello.id, serde_json::to_value(result).unwrap());
        write_message(&mut write, &Message::Response(response))
            .await
            .unwrap();
        (reader, write)
    }

    async fn connect() -> Client {
        Client::connect(ConnectOptions {
            autostart: false,
            kind: ClientKind::Other,
        })
        .await
        .unwrap()
    }

    #[tokio::test]
    async fn a_cancelled_large_request_never_tears_a_line() {
        let _home = TempHome::new();
        let listener = transport::bind().unwrap();
        // Reads nothing for a while, so the 1 MiB line cannot be written in
        // one go, then parses every line until the second request arrives.
        let server = tokio::spawn(async move {
            let (mut reader, mut write) = accept_hello(listener, "test", &[]).await;
            tokio::time::sleep(Duration::from_millis(200)).await;
            let mut methods = Vec::new();
            loop {
                match reader.next().await {
                    Ok(Some(Message::Request(req))) => {
                        methods.push(req.method.clone());
                        if req.method == "second" {
                            let response = Response::ok(req.id, serde_json::json!("ok"));
                            write_message(&mut write, &Message::Response(response))
                                .await
                                .unwrap();
                            return Ok(methods);
                        }
                    }
                    Ok(Some(other)) => return Err(format!("unexpected message {other:?}")),
                    Ok(None) => return Err(format!("end of stream after {methods:?}")),
                    Err(e) => return Err(format!("torn or invalid line after {methods:?}: {e}")),
                }
            }
        });
        let client = connect().await;

        let big = "x".repeat(1024 * 1024);
        let first =
            client.request::<_, serde_json::Value>("first", serde_json::json!({ "big": big }));
        let dropped = tokio::time::timeout(Duration::from_millis(10), first).await;
        assert!(dropped.is_err(), "the first request was answered");

        let second = tokio::time::timeout(
            Duration::from_secs(10),
            client.request::<_, String>("second", serde_json::json!({})),
        )
        .await;
        let methods = server.await.unwrap();
        let methods = methods.unwrap();
        assert!(
            methods == ["first", "second"] || methods == ["second"],
            "unexpected requests {methods:?}"
        );
        assert_eq!(second.unwrap().unwrap(), "ok");
    }

    #[tokio::test]
    async fn fifty_concurrent_requests_each_get_their_own_response() {
        let _home = TempHome::new();
        let listener = transport::bind().unwrap();
        // Collects all 50 requests, then answers them in reverse order with
        // their own params.
        let server = tokio::spawn(async move {
            let (mut reader, mut write) = accept_hello(listener, "test", &[]).await;
            let mut requests = Vec::new();
            while requests.len() < 50 {
                let Ok(Some(Message::Request(req))) = reader.next().await else {
                    panic!("expected a request");
                };
                requests.push(req);
            }
            for req in requests.into_iter().rev() {
                let response = Response::ok(req.id, req.params);
                write_message(&mut write, &Message::Response(response))
                    .await
                    .unwrap();
            }
            while let Ok(Some(_)) = reader.next().await {}
        });
        let client = Arc::new(connect().await);

        let tasks: Vec<_> = (0..50u64)
            .map(|n| {
                let client = client.clone();
                tokio::spawn(async move {
                    let answer: u64 = client.request("echo", n).await.unwrap();
                    (n, answer)
                })
            })
            .collect();
        for task in tasks {
            let (n, answer) = tokio::time::timeout(Duration::from_secs(10), task)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(n, answer);
        }
        drop(client);
        server.abort();
    }

    #[tokio::test]
    async fn a_dropped_connection_fails_pending_requests_and_ends_notifications() {
        let _home = TempHome::new();
        let listener = transport::bind().unwrap();
        // Sends one notification, waits for three requests, then hangs up.
        let server = tokio::spawn(async move {
            let (mut reader, mut write) = accept_hello(listener, "test", &[]).await;
            let n = Notification::new("hi", serde_json::json!(null));
            write_message(&mut write, &Message::Notification(n))
                .await
                .unwrap();
            for _ in 0..3 {
                let Ok(Some(Message::Request(_))) = reader.next().await else {
                    panic!("expected a request");
                };
            }
        });
        let mut client = connect().await;
        let mut notifications = client.take_notifications().unwrap();

        let (a, b, c) = tokio::time::timeout(Duration::from_secs(10), async {
            tokio::join!(
                client.request::<_, serde_json::Value>("a", ()),
                client.request::<_, serde_json::Value>("b", ()),
                client.request::<_, serde_json::Value>("c", ()),
            )
        })
        .await
        .unwrap();
        for result in [a, b, c] {
            assert!(matches!(result, Err(ClientError::Closed)), "{result:?}");
        }

        let first = notifications.recv().await.unwrap();
        assert_eq!(first.method, "hi");
        let end = tokio::time::timeout(Duration::from_secs(10), notifications.recv()).await;
        assert!(
            end.unwrap().is_none(),
            "the notification stream did not end"
        );

        let later = client.request::<_, serde_json::Value>("d", ()).await;
        assert!(matches!(later, Err(ClientError::Closed)), "{later:?}");
        server.await.unwrap();
    }

    #[tokio::test]
    async fn a_request_completes_while_notifications_pile_up_unread() {
        let _home = TempHome::new();
        let listener = transport::bind().unwrap();
        // Floods far more notifications than the bounded queue holds, then
        // answers the request.
        let server = tokio::spawn(async move {
            let (mut reader, mut write) = accept_hello(listener, "test", &[]).await;
            let Ok(Some(Message::Request(req))) = reader.next().await else {
                panic!("expected a request");
            };
            for i in 0..(NOTIFICATION_QUEUE * 4) {
                let n = Notification::new("tick", serde_json::json!(i));
                write_message(&mut write, &Message::Notification(n))
                    .await
                    .unwrap();
            }
            let response = Response::ok(req.id, serde_json::json!("done"));
            write_message(&mut write, &Message::Response(response))
                .await
                .unwrap();
            while let Ok(Some(_)) = reader.next().await {}
        });
        let mut client = connect().await;

        let answer = tokio::time::timeout(
            Duration::from_secs(10),
            client.request::<_, String>("slow", ()),
        )
        .await
        .expect("the request waited on unread notifications");
        assert_eq!(answer.unwrap(), "done");
        for i in 0..(NOTIFICATION_QUEUE * 4) {
            let n = client.next_notification().await.unwrap();
            assert_eq!(n.params, serde_json::json!(i));
        }
        drop(client);
        server.abort();
    }

    #[tokio::test]
    async fn dropping_the_client_closes_the_connection() {
        let _home = TempHome::new();
        let listener = transport::bind().unwrap();
        let server = tokio::spawn(async move {
            let (mut reader, _write) = accept_hello(listener, "test", &[]).await;
            tokio::time::timeout(Duration::from_secs(10), reader.next()).await
        });
        let client = connect().await;
        drop(client);
        let next = server.await.unwrap();
        assert!(
            matches!(next, Ok(Ok(None)) | Ok(Err(_))),
            "the connection stayed open: {next:?}"
        );
    }

    #[tokio::test]
    async fn capabilities_and_server_version_come_from_hello() {
        let _home = TempHome::new();
        let listener = transport::bind().unwrap();
        let server = tokio::spawn(async move {
            let (mut reader, _write) =
                accept_hello(listener, "0.0.1", &["turns", "approvals"]).await;
            while let Ok(Some(_)) = reader.next().await {}
        });
        let client = connect().await;
        assert!(client.has_capability("turns"));
        assert!(client.has_capability("approvals"));
        assert!(!client.has_capability("unsubscribe"));
        assert!(!client.has_capability("turn"));
        assert!(client.server_is_older());
        drop(client);
        server.abort();
    }

    #[test]
    fn version_comparison() {
        assert!(version_is_older("0.0.9", "0.1.0"));
        assert!(version_is_older("0.9.0", "0.10.0"));
        assert!(!version_is_older("0.1.0", "0.1.0"));
        assert!(!version_is_older("0.2.0", "0.1.0"));
        assert!(!version_is_older("0.10.0", "0.9.0"));
        // Unparsable versions fall back to plain inequality.
        assert!(version_is_older("dev", "0.1.0"));
        assert!(!version_is_older("dev", "dev"));
    }

    #[tokio::test]
    async fn after_take_notifications_next_notification_is_none() {
        let _home = TempHome::new();
        let listener = transport::bind().unwrap();
        let server = tokio::spawn(async move {
            let (mut reader, mut write) =
                accept_hello(listener, env!("CARGO_PKG_VERSION"), &[]).await;
            let n = Notification::new("hi", serde_json::json!(null));
            write_message(&mut write, &Message::Notification(n))
                .await
                .unwrap();
            while let Ok(Some(_)) = reader.next().await {}
        });
        let mut client = connect().await;
        assert!(!client.server_is_older());
        let mut taken = client.take_notifications().unwrap();
        assert!(client.take_notifications().is_none());
        assert!(client.next_notification().await.is_none());
        assert_eq!(taken.recv().await.unwrap().method, "hi");
        drop(client);
        assert!(
            taken.recv().await.is_none(),
            "dropping the client ends the stream"
        );
        server.abort();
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
