//! Client library for the H7 server: connect (starting the server if needed),
//! handshake, typed requests and a stream of server notifications.

pub mod autostart;

use std::collections::HashMap;
use std::future::Future;
use std::marker::PhantomData;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::task::{Context, Poll};
use std::time::Duration;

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
    /// `Client::start_request` found the write queue full: the server is
    /// not reading as fast as requests are started.
    #[error("too many requests are waiting to be sent")]
    Busy,
}

#[derive(Debug, Clone)]
pub struct ConnectOptions {
    /// Start the server if it is not running.
    pub autostart: bool,
    pub kind: ClientKind,
    /// Capabilities offered to the server in `hello`.
    pub capabilities: Vec<String>,
}

/// Requests waiting for a response. `None` once the connection is closed.
type Pending = Mutex<Option<HashMap<u64, oneshot::Sender<Outcome>>>>;

/// Serialised lines waiting for the writer task.
const WRITE_QUEUE: usize = 64;
/// How long `Client::connect` waits for the server's answer to `hello`. The
/// server answers at once; one that does not is stuck.
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);
/// Notifications buffered in the receiver handed out by `take_notifications`.
/// More wait, unbounded, behind it (see `forward_notifications`).
const NOTIFICATION_QUEUE: usize = 256;

pub struct Client {
    /// Complete, newline-terminated lines for the writer task, which writes
    /// them in the order they were queued. A line is either queued whole or
    /// not at all, and the writer task writes every queued line whole, so
    /// cancelling a request never tears a line.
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
    /// performs the `hello` handshake. A server that does not answer the
    /// `hello` within `HANDSHAKE_TIMEOUT` fails it with an `Io` error of kind
    /// `TimedOut`.
    pub async fn connect(options: ConnectOptions) -> Result<Client, ClientError> {
        Self::connect_within(options, HANDSHAKE_TIMEOUT).await
    }

    async fn connect_within(
        options: ConnectOptions,
        handshake_timeout: Duration,
    ) -> Result<Client, ClientError> {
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

        let hello = tokio::time::timeout(
            handshake_timeout,
            handshake(&mut reader, &mut write, options.kind, options.capabilities),
        )
        .await
        .map_err(|_| {
            ClientError::Io(std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                format!(
                    "the server did not answer hello within {} ms",
                    handshake_timeout.as_millis()
                ),
            ))
        })??;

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

    /// Makes a request and waits for its response.
    ///
    /// The request is queued for writing when this future is first polled,
    /// after waiting for room if the write queue is full; requests waiting
    /// for room are served first come, first served. Use `start_request`
    /// where the order of requests must not depend on how their futures are
    /// polled. Cancelling (dropping) the future is safe at any point: the
    /// request is sent whole or not at all, and a response to a request
    /// nobody waits for is discarded. A request cancelled after it was
    /// queued may still reach the server and take effect.
    ///
    /// The server answers `session.create`, `session.close` and
    /// `server.shutdown` whenever they are done, so other requests can
    /// overtake them: wait for their response before sending a request that
    /// depends on them (a `session.subscribe` to the session just created,
    /// say).
    pub async fn request<P: Serialize, R: DeserializeOwned>(
        &self,
        method: &str,
        params: P,
    ) -> Result<R, ClientError> {
        let params = to_params(params)?;
        // `reserve` is cancel-safe: dropped while waiting for room, nothing
        // is queued. It fails only once the writer task has stopped.
        let room = self
            .lines
            .reserve()
            .await
            .map_err(|_| ClientError::Closed)?;
        ResponseFuture::new(self.queue(room, method, params)).await
    }

    /// Queues a request for writing before returning, and returns the future
    /// of its response. Requests started from one task reach the server in
    /// the order of the calls, whenever, wherever and in whatever order the
    /// returned futures are polled (or if they never are).
    ///
    /// It never waits: if the write queue is full (`WRITE_QUEUE` lines the
    /// writer task has not taken yet, which means the server is not
    /// reading), or requests made with `request` are already waiting for
    /// room in it, nothing is queued and the future resolves to
    /// `ClientError::Busy`. Like any other failure to start (params that
    /// cannot be serialised, a closed connection), that is reported by the
    /// future, not here.
    ///
    /// Dropping the future abandons the response, not the request: its line
    /// is already queued and is written whole; the response is discarded.
    pub fn start_request<P: Serialize, R: DeserializeOwned>(
        &self,
        method: &str,
        params: P,
    ) -> ResponseFuture<R> {
        let queued = to_params(params).and_then(|params| {
            let room = self.lines.try_reserve().map_err(|e| match e {
                mpsc::error::TrySendError::Full(()) => ClientError::Busy,
                mpsc::error::TrySendError::Closed(()) => ClientError::Closed,
            })?;
            self.queue(room, method, params)
        });
        ResponseFuture::new(queued)
    }

    /// Puts a request's line in the place `room` holds in the write queue
    /// and registers who waits for its response. Does not wait.
    fn queue(
        &self,
        room: mpsc::Permit<'_, Vec<u8>>,
        method: &str,
        params: serde_json::Value,
    ) -> Result<Waiting, ClientError> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let mut line = serde_json::to_vec(&Message::Request(Request::new(id, method, params)))
            .map_err(|e| ClientError::Protocol(format!("cannot serialise request: {e}")))?;
        line.push(b'\n');
        let (tx, answer) = oneshot::channel();
        // Registered before the line is queued, so that the response cannot
        // arrive first.
        match lock(&self.pending).as_mut() {
            Some(map) => map.insert(id, tx),
            None => return Err(ClientError::Closed),
        };
        // From here on, every way out (cancellation, the response, a closed
        // connection) leaves the map without this entry.
        let entry = PendingEntry {
            pending: self.pending.clone(),
            id,
        };
        room.send(line);
        Ok(Waiting {
            answer,
            _entry: entry,
        })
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

fn to_params<P: Serialize>(params: P) -> Result<serde_json::Value, ClientError> {
    serde_json::to_value(params)
        .map_err(|e| ClientError::Protocol(format!("cannot serialise params: {e}")))
}

/// A queued request: where its response arrives, and its entry in the
/// pending map for as long as somebody waits.
struct Waiting {
    answer: oneshot::Receiver<Outcome>,
    _entry: PendingEntry,
}

/// The response to a request made with `Client::start_request`: resolves to
/// the result, or to the error that kept the request from being queued.
/// It borrows nothing from the client, so it can be awaited on another task.
#[must_use = "the request is already queued; this future is its response"]
pub struct ResponseFuture<R> {
    /// `None` once the future has resolved.
    state: Option<Result<Waiting, ClientError>>,
    result: PhantomData<fn() -> R>,
}

impl<R> ResponseFuture<R> {
    fn new(queued: Result<Waiting, ClientError>) -> Self {
        ResponseFuture {
            state: Some(queued),
            result: PhantomData,
        }
    }
}

impl<R: DeserializeOwned> Future for ResponseFuture<R> {
    type Output = Result<R, ClientError>;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        // Nothing in it is pinned in place: the receiver is `Unpin`.
        let this = self.get_mut();
        let outcome = match &mut this.state {
            Some(Ok(waiting)) => match Pin::new(&mut waiting.answer).poll(cx) {
                Poll::Pending => return Poll::Pending,
                Poll::Ready(outcome) => outcome,
            },
            Some(Err(_)) | None => {
                return Poll::Ready(match this.state.take() {
                    Some(Err(error)) => Err(error),
                    // Polled again after it resolved: there is no second
                    // response.
                    _ => Err(ClientError::Closed),
                });
            }
        };
        // Resolved: the pending entry goes with the state.
        this.state = None;
        Poll::Ready(match outcome {
            Ok(Outcome::Ok(value)) => serde_json::from_value(value)
                .map_err(|e| ClientError::Protocol(format!("unexpected result: {e}"))),
            Ok(Outcome::Err(e)) => Err(ClientError::Rpc(e)),
            // The connection closed before the response.
            Err(_) => Err(ClientError::Closed),
        })
    }
}

async fn handshake(
    reader: &mut MessageReader<ReadHalf<Stream>>,
    writer: &mut WriteHalf<Stream>,
    kind: ClientKind,
    capabilities: Vec<String>,
) -> Result<HelloResult, ClientError> {
    let params = hello_params(
        kind,
        std::env::current_dir().unwrap_or_default(),
        capabilities,
    );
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
fn hello_params(kind: ClientKind, cwd: PathBuf, capabilities: Vec<String>) -> HelloParams {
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
        capabilities,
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

/// Writes queued lines, each whole, until the queue closes or a write fails.
/// On a write failure, fails every waiting and future request with `Closed`.
/// Dropping the client aborts this task: lines it has not written by then
/// are not sent.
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

/// How long a client that lost its server tries to connect again (a server
/// restart takes a moment), and the waits between the tries.
pub const RECONNECT_WINDOW: Duration = Duration::from_secs(10);
const RECONNECT_FIRST: Duration = Duration::from_millis(100);
const RECONNECT_MOST: Duration = Duration::from_secs(2);

/// The waits before each try to connect again: 100 ms, doubling up to 2 s.
pub fn reconnect_delays() -> impl Iterator<Item = Duration> {
    std::iter::successors(Some(RECONNECT_FIRST), |d| {
        Some((*d * 2).min(RECONNECT_MOST))
    })
}

/// Connects again after the connection closed: waits (see
/// [`reconnect_delays`]) and tries, for `window`, then fails with the last
/// error. `options.autostart` is the caller's choice; a server that is being
/// restarted starts on its own.
pub async fn reconnect(options: ConnectOptions, window: Duration) -> Result<Client, ClientError> {
    let deadline = tokio::time::Instant::now() + window;
    let mut delays = reconnect_delays();
    loop {
        let delay = delays.next().unwrap_or(RECONNECT_MOST);
        tokio::time::sleep(delay).await;
        match Client::connect(options.clone()).await {
            Ok(client) => return Ok(client),
            Err(error) if tokio::time::Instant::now() >= deadline => return Err(error),
            Err(_) => {}
        }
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
struct PendingEntry {
    pending: Arc<Pending>,
    id: u64,
}

impl Drop for PendingEntry {
    fn drop(&mut self) {
        if let Some(map) = lock(&self.pending).as_mut() {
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
        let params = hello_params(ClientKind::Other, cwd, vec![]);
        let value = serde_json::to_value(&params).expect("hello cannot be serialised");
        let sent = value["client"]["cwd"].as_str().unwrap();
        assert!(sent.contains("caf"), "{sent}");

        // A path that is valid Unicode is sent as it is.
        let plain = std::env::temp_dir();
        let params = hello_params(ClientKind::Other, plain.clone(), vec![]);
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

    #[test]
    fn reconnect_waits_double_up_to_two_seconds() {
        let ms: Vec<u128> = reconnect_delays().take(7).map(|d| d.as_millis()).collect();
        assert_eq!(ms, [100, 200, 400, 800, 1600, 2000, 2000]);
    }

    #[tokio::test]
    async fn reconnect_finds_a_server_that_comes_back_and_gives_up_on_one_that_does_not() {
        let _home = TempHome::new();
        let options = ConnectOptions {
            autostart: false,
            kind: ClientKind::Other,
            capabilities: vec![],
        };
        let gone = reconnect(options.clone(), Duration::from_millis(250)).await;
        assert!(
            matches!(gone, Err(ClientError::NotRunning)),
            "{:?}",
            gone.err()
        );

        let trying = tokio::spawn(reconnect(options, RECONNECT_WINDOW));
        tokio::time::sleep(Duration::from_millis(250)).await;
        let server = mute_server();
        let client = within(trying).await.unwrap().unwrap();
        assert_eq!(client.hello().server_version, "test");
        drop(client);
        server.abort();
    }

    /// `future`, failing the test if it takes more than 10 s.
    async fn within<F: Future>(future: F) -> F::Output {
        tokio::time::timeout(Duration::from_secs(10), future)
            .await
            .expect("timed out")
    }

    async fn connect() -> Client {
        within(Client::connect(ConnectOptions {
            autostart: false,
            kind: ClientKind::Other,
            capabilities: vec![],
        }))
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
        let methods = within(server).await.unwrap();
        let methods = methods.unwrap();
        assert!(
            methods == ["first", "second"] || methods == ["second"],
            "unexpected requests {methods:?}"
        );
        assert_eq!(second.unwrap().unwrap(), "ok");
    }

    /// Answers the `hello`, collects `count` requests, hands their params
    /// back in the order they arrived and answers each with its own params.
    fn echo_server(
        listener: transport::Listener,
        count: usize,
    ) -> JoinHandle<Vec<serde_json::Value>> {
        tokio::spawn(async move {
            let (mut reader, mut write) = accept_hello(listener, "test", &[]).await;
            let mut requests = Vec::new();
            while requests.len() < count {
                let Ok(Some(Message::Request(req))) = reader.next().await else {
                    panic!("expected a request");
                };
                requests.push(req);
            }
            let arrived = requests.iter().map(|req| req.params.clone()).collect();
            for req in requests {
                let response = Response::ok(req.id, req.params);
                write_message(&mut write, &Message::Response(response))
                    .await
                    .unwrap();
            }
            arrived
        })
    }

    /// Polls `future` once without a task to wake.
    fn poll_once<F: Future + Unpin>(future: &mut F) -> std::task::Poll<F::Output> {
        let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
        std::pin::Pin::new(future).poll(&mut cx)
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn started_requests_reach_the_server_in_call_order_however_they_are_polled() {
        const COUNT: u64 = 40;
        let _home = TempHome::new();
        let listener = transport::bind().unwrap();
        let server = echo_server(listener, COUNT as usize);
        let client = connect().await;

        // Started in order, none polled yet.
        let mut started: Vec<(u64, ResponseFuture<u64>)> = (0..COUNT)
            .map(|n| (n, client.start_request("echo", n)))
            .collect();
        // The second half is polled here, last first; the first half is
        // awaited on tasks of its own, spawned last first.
        let mut here = started.split_off(COUNT as usize / 2);
        for (_, response) in here.iter_mut().rev() {
            assert!(poll_once(response).is_pending());
        }
        let tasks: Vec<_> = started
            .into_iter()
            .rev()
            .map(|(n, response)| tokio::spawn(async move { (n, response.await) }))
            .collect();

        let arrived = tokio::time::timeout(Duration::from_secs(10), server)
            .await
            .expect("the requests did not all arrive")
            .unwrap();
        let expected: Vec<serde_json::Value> = (0..COUNT).map(serde_json::Value::from).collect();
        assert_eq!(arrived, expected);

        // And each gets its own answer.
        for (n, response) in here.into_iter().rev() {
            let answer = tokio::time::timeout(Duration::from_secs(10), response)
                .await
                .unwrap();
            assert_eq!(answer.unwrap(), n);
        }
        for task in tasks {
            let (n, answer) = tokio::time::timeout(Duration::from_secs(10), task)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(answer.unwrap(), n);
        }
    }

    #[tokio::test]
    async fn requests_made_with_request_and_start_request_keep_their_order() {
        let _home = TempHome::new();
        let listener = transport::bind().unwrap();
        let server = echo_server(listener, 3);
        let client = connect().await;

        let first = client.start_request::<_, u64>("echo", 0u64);
        let second: u64 = tokio::time::timeout(Duration::from_secs(10), async {
            // Queued behind `first`, which nothing has polled.
            let second = client.request("echo", 1u64);
            let third = client.start_request::<_, u64>("echo", 2u64);
            let (second, third) = tokio::join!(second, third);
            assert_eq!(third.unwrap(), 2);
            second.unwrap()
        })
        .await
        .unwrap();
        assert_eq!(second, 1);
        // `request` queues when it is first polled: after `third` here.
        let arrived = within(server).await.unwrap();
        assert_eq!(arrived, [0, 2, 1].map(serde_json::Value::from));
        assert_eq!(within(first).await.unwrap(), 0);
    }

    #[tokio::test]
    async fn a_started_request_that_is_dropped_is_still_sent_whole_and_its_answer_discarded() {
        let _home = TempHome::new();
        let listener = transport::bind().unwrap();
        let server = echo_server(listener, 2);
        let client = connect().await;

        let big = "x".repeat(1024 * 1024);
        drop(client.start_request::<_, serde_json::Value>("echo", big.clone()));
        let left = lock(&client.pending).as_ref().map(HashMap::len);
        assert_eq!(left, Some(0), "the dropped request is still pending");

        let second = tokio::time::timeout(
            Duration::from_secs(10),
            client.request::<_, String>("echo", "second"),
        )
        .await
        .unwrap();
        assert_eq!(second.unwrap(), "second");
        let arrived = within(server).await.unwrap();
        assert_eq!(
            arrived,
            [serde_json::json!(big), serde_json::json!("second")]
        );
    }

    #[tokio::test]
    async fn with_the_write_queue_full_start_request_fails_and_request_waits() {
        let _home = TempHome::new();
        let listener = transport::bind().unwrap();
        // Reads nothing until told to, then answers every request.
        let (read_on, told) = oneshot::channel::<()>();
        let server = tokio::spawn(async move {
            let (mut reader, mut write) = accept_hello(listener, "test", &[]).await;
            told.await.unwrap();
            while let Ok(Some(Message::Request(req))) = reader.next().await {
                let response = Response::ok(req.id, serde_json::json!(req.method));
                if write_message(&mut write, &Message::Response(response))
                    .await
                    .is_err()
                {
                    return;
                }
            }
        });
        let client = connect().await;

        // Lines large enough to fill the transport's buffers: it takes a
        // few at most, the writer task holds one, the queue fills behind it.
        let big = serde_json::json!("x".repeat(1024 * 1024));
        let mut queued = Vec::new();
        let refused = loop {
            assert!(queued.len() <= WRITE_QUEUE * 2, "the queue never filled");
            let mut response = client.start_request::<_, String>("big", &big);
            match poll_once(&mut response) {
                std::task::Poll::Pending => queued.push(response),
                std::task::Poll::Ready(refused) => break refused,
            }
            // Lets the writer task take what it can.
            tokio::task::yield_now().await;
        };
        assert!(matches!(refused, Err(ClientError::Busy)), "{refused:?}");
        assert!(queued.len() >= WRITE_QUEUE, "{} queued", queued.len());
        // The refused request left nothing behind.
        let left = lock(&client.pending).as_ref().map(HashMap::len);
        assert_eq!(left, Some(queued.len()));

        // `request` waits for room instead.
        let mut waiting = Box::pin(client.request::<_, String>("patient", ()));
        let early = tokio::time::timeout(Duration::from_millis(50), &mut waiting).await;
        assert!(early.is_err(), "the request did not wait: {early:?}");

        read_on.send(()).unwrap();
        let answer = tokio::time::timeout(Duration::from_secs(30), waiting)
            .await
            .expect("the waiting request was never answered");
        assert_eq!(answer.unwrap(), "patient");
        for response in queued {
            let answer = tokio::time::timeout(Duration::from_secs(30), response)
                .await
                .unwrap();
            assert_eq!(answer.unwrap(), "big");
        }
        drop(client);
        server.abort();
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

        let first = within(notifications.recv()).await.unwrap();
        assert_eq!(first.method, "hi");
        let end = tokio::time::timeout(Duration::from_secs(10), notifications.recv()).await;
        assert!(
            end.unwrap().is_none(),
            "the notification stream did not end"
        );

        let later = within(client.request::<_, serde_json::Value>("d", ())).await;
        assert!(matches!(later, Err(ClientError::Closed)), "{later:?}");
        within(server).await.unwrap();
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
            let n = within(client.next_notification()).await.unwrap();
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
        let next = within(server).await.unwrap();
        assert!(
            matches!(next, Ok(Ok(None)) | Ok(Err(_))),
            "the connection stayed open: {next:?}"
        );
    }

    #[tokio::test]
    async fn capabilities_come_from_hello() {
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
        drop(client);
        server.abort();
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
        let mut taken = client.take_notifications().unwrap();
        assert!(client.take_notifications().is_none());
        assert!(client.next_notification().await.is_none());
        assert_eq!(within(taken.recv()).await.unwrap().method, "hi");
        drop(client);
        assert!(
            within(taken.recv()).await.is_none(),
            "dropping the client ends the stream"
        );
        server.abort();
    }

    /// A server that accepts the connection but never answers `hello` does
    /// not keep `connect` waiting for good.
    #[tokio::test]
    async fn a_server_that_never_answers_hello_fails_the_connect() {
        let _home = TempHome::new();
        let listener = transport::bind().unwrap();
        let server = tokio::spawn(async move {
            let stream = listener.accept().await.unwrap();
            let mut reader = MessageReader::new(stream);
            // Reads the hello and everything after it, answering nothing.
            while let Ok(Some(_)) = reader.next().await {}
        });
        let options = ConnectOptions {
            autostart: false,
            kind: ClientKind::Other,
            capabilities: vec![],
        };
        let connected = tokio::time::timeout(
            Duration::from_secs(10),
            Client::connect_within(options, Duration::from_millis(200)),
        )
        .await
        .expect("connect is still waiting for the hello");
        match connected {
            Err(ClientError::Io(error)) => {
                assert_eq!(error.kind(), ErrorKind::TimedOut, "{error}");
            }
            Err(other) => panic!("unexpected error {other:?}"),
            Ok(_) => panic!("connected without a hello"),
        }
        server.abort();
    }

    #[tokio::test]
    async fn cancelled_request_leaves_no_pending_entry() {
        let _home = TempHome::new();
        let server = mute_server();
        let client = connect().await;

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
