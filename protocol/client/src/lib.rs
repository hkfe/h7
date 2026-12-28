//! A Rust client for `h7-server`: connect to a home's pipe, say hello,
//! send requests matched to their replies by id, and read everything else
//! the server sends, in order.
//!
//! `h7-qa`, `h7 debug` and the server's own tests use it. It depends only
//! on `h7-protocol`, tokio and serde.
//!
//! ```no_run
//! # async fn demo(home: &std::path::Path) -> Result<(), h7_client::ServerError> {
//! use h7_client::{Client, HelloOpts};
//! let mut client = Client::connect_home(home).await?;
//! let hello = client.hello(HelloOpts::new("h7-qa", "0.3.0").key_of(home)?).await?;
//! let list: h7_protocol::SessionsListResult =
//!     client.request(serde_json::json!({"type": "sessions.list"})).await?;
//! # Ok(()) }
//! ```

mod pipe;

use std::collections::VecDeque;
use std::fmt;
use std::io;
use std::path::Path;
use std::sync::OnceLock;
use std::time::Duration;

use h7_protocol::framing::{MAX_LINE, encode};
use h7_protocol::{
    ClientDeclaration, ClientKind, ErrorCode, Platform, ServerMessage, caps, transport,
};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, ReadHalf, WriteHalf};
use tokio::time::Instant;

pub use pipe::Io;

/// How long [`Client::request`] and [`Client::next`] wait by default.
pub const WAIT: Duration = Duration::from_secs(30);

/// The most messages kept unread: past it the connection is given up, so a
/// client that never reads cannot grow without end.
pub const MAX_QUEUED: usize = 100_000;

/// What went wrong talking to the server.
#[derive(Debug)]
pub enum ServerError {
    /// The server answered the request with an error.
    Refused {
        code: ErrorCode,
        message: String,
        /// `errors.v2`: the same request may work if sent again.
        retry: bool,
        /// `errors.v2`: how long to wait before sending it again.
        after_ms: Option<u64>,
        /// `errors.v2`: what the code is about (a limit, both protocol
        /// ranges).
        details: Option<Value>,
    },
    /// The connection closed.
    Closed,
    /// Nothing came in time.
    TimedOut,
    /// The pipe failed.
    Io(io::Error),
    /// A line that is not a message this client knows, or a reply that is
    /// not the shape asked for.
    Bad(String),
    /// The server did not prove it knows the home's key: another program
    /// may have taken the pipe's name.
    NotOurServer,
}

impl ServerError {
    /// The server's error code, if the server refused the request.
    pub fn code(&self) -> Option<ErrorCode> {
        match self {
            ServerError::Refused { code, .. } => Some(*code),
            _ => None,
        }
    }
}

impl fmt::Display for ServerError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ServerError::Refused { code, message, .. } => write!(f, "{code:?}: {message}"),
            ServerError::Closed => write!(f, "the server closed the connection"),
            ServerError::TimedOut => write!(f, "no answer from the server in time"),
            ServerError::Io(e) => write!(f, "{e}"),
            ServerError::Bad(why) => write!(f, "{why}"),
            ServerError::NotOurServer => {
                write!(f, "the server on this pipe does not know the home's key")
            }
        }
    }
}

impl std::error::Error for ServerError {}

impl From<io::Error> for ServerError {
    fn from(e: io::Error) -> Self {
        ServerError::Io(e)
    }
}

/// What a client says in its `hello`.
#[derive(Clone)]
pub struct HelloOpts {
    /// The newest protocol the client speaks.
    pub protocol: u32,
    /// The oldest it speaks (protocol 7 on): the server picks the newest
    /// both speak.
    pub min_protocol: Option<u32>,
    /// The program: `h7-qa`, `h7-debug`.
    pub client: String,
    pub version: String,
    /// The home's server key: with it the server must prove it knows the
    /// key (see `transport::proof`).
    pub key: Option<String>,
    /// Who the client is, sent from protocol 7 on.
    pub declaration: Option<ClientDeclaration>,
}

impl HelloOpts {
    /// This build's protocols (`MIN_PROTOCOL` to `PROTOCOL`), no key, and
    /// a declaration of a `cli` client with every capability.
    pub fn new(client: &str, version: &str) -> HelloOpts {
        HelloOpts {
            protocol: h7_protocol::PROTOCOL,
            min_protocol: Some(h7_protocol::MIN_PROTOCOL),
            client: client.into(),
            version: version.into(),
            key: None,
            declaration: Some(declaration(ClientKind::Cli, client, version)),
        }
    }

    /// The same, as a client of `kind`.
    pub fn kind(mut self, kind: ClientKind) -> HelloOpts {
        if let Some(declaration) = &mut self.declaration {
            declaration.kind = kind;
        }
        self
    }

    /// The same, with a label (a QA client's name in its scenario).
    pub fn label(mut self, label: &str) -> HelloOpts {
        if let Some(declaration) = &mut self.declaration {
            declaration.label = Some(label.into());
        }
        self
    }

    /// The same, speaking only protocol `protocol`, as an older client
    /// would (no declaration before protocol 7).
    pub fn only(mut self, protocol: u32) -> HelloOpts {
        self.protocol = protocol;
        self.min_protocol = (protocol >= 7).then_some(protocol);
        if protocol < 7 {
            self.declaration = None;
        }
        self
    }

    /// The same, checking the server knows `home`'s key (made if missing,
    /// as the server would).
    pub fn key_of(mut self, home: &Path) -> io::Result<HelloOpts> {
        self.key = Some(transport::server_key(home)?);
        Ok(self)
    }
}

// By hand: the key is a secret and must not reach a log.
impl fmt::Debug for HelloOpts {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HelloOpts")
            .field("protocol", &self.protocol)
            .field("min_protocol", &self.min_protocol)
            .field("client", &self.client)
            .field("version", &self.version)
            .field("key", &self.key.as_ref().map(|_| "<hidden>"))
            .field("declaration", &self.declaration)
            .finish()
    }
}

/// A declaration of this process: its platform, `rust`, every capability
/// this build knows but `view` (it draws no views), and one instance id
/// for the whole process.
pub fn declaration(kind: ClientKind, name: &str, version: &str) -> ClientDeclaration {
    static INSTANCE: OnceLock<String> = OnceLock::new();
    let instance = INSTANCE.get_or_init(|| {
        transport::nonce().unwrap_or_else(|_| format!("{:08x}", std::process::id()))
    });
    ClientDeclaration {
        kind,
        name: name.into(),
        version: version.into(),
        platform: Platform {
            os: std::env::consts::OS.into(),
            arch: std::env::consts::ARCH.into(),
            runtime: Some("rust".into()),
            terminal: None,
        },
        caps: (caps::ALL.iter())
            .filter(|c| **c != caps::VIEW)
            .map(|c| c.to_string())
            .collect(),
        instance: instance.clone(),
        pid: Some(std::process::id()),
        label: None,
        view: None,
    }
}

/// The server's `hello_ok`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HelloOk {
    /// The protocol the connection speaks.
    pub protocol: u32,
    pub server_version: String,
    pub epoch: u64,
    /// Protocol 7: the connection's number in the server's log.
    pub conn: Option<u64>,
    /// Protocol 7: the capabilities granted.
    pub caps: Vec<String>,
}

/// One connection to a server.
pub struct Client {
    reader: BufReader<ReadHalf<Box<dyn Io>>>,
    writer: WriteHalf<Box<dyn Io>>,
    next_id: u64,
    /// Messages read while waiting for a reply, oldest first.
    queue: VecDeque<Value>,
    /// What came of a line a timed-out read had begun.
    partial: Vec<u8>,
    wait: Duration,
    /// A write timed out part-way or a line was too long: the stream is
    /// out of step and every call fails with [`ServerError::Closed`].
    broken: bool,
}

impl Client {
    /// Connects to `endpoint` (see `transport::endpoint`), once.
    pub async fn connect(endpoint: &Path) -> io::Result<Client> {
        Ok(Client::over(pipe::open(endpoint).await?))
    }

    /// Connects, trying again for up to `limit`: the server may still be
    /// starting.
    pub async fn connect_within(endpoint: &Path, limit: Duration) -> io::Result<Client> {
        let deadline = tokio::time::Instant::now() + limit;
        loop {
            match pipe::open(endpoint).await {
                Ok(io) => return Ok(Client::over(io)),
                Err(e) if tokio::time::Instant::now() >= deadline => return Err(e),
                Err(_) => tokio::time::sleep(Duration::from_millis(20)).await,
            }
        }
    }

    /// Connects to the server of `home` (a path `transport::canonical_home`
    /// gives the same pipe for).
    pub async fn connect_home(home: &Path) -> io::Result<Client> {
        let home = transport::canonical_home(home)?;
        Client::connect(&transport::endpoint(&home)).await
    }

    /// A client over any stream: a pipe, or one end of a
    /// `tokio::io::duplex` in tests.
    pub fn over(io: Box<dyn Io>) -> Client {
        let (read, writer) = tokio::io::split(io);
        Client {
            reader: BufReader::new(read),
            writer,
            next_id: 1,
            queue: VecDeque::new(),
            partial: Vec::new(),
            wait: WAIT,
            broken: false,
        }
    }

    /// How long a request or a read waits from now on.
    pub fn set_wait(&mut self, wait: Duration) {
        self.wait = wait;
    }

    /// Says hello. With a key, checks the server's proof.
    pub async fn hello(&mut self, opts: HelloOpts) -> Result<HelloOk, ServerError> {
        let nonce = match &opts.key {
            Some(_) => transport::nonce().map_err(ServerError::Io)?,
            None => String::new(),
        };
        let mut hello = json!({
            "type": "hello",
            "protocol": opts.protocol,
            "client": opts.client,
            "version": opts.version,
        });
        if !nonce.is_empty() {
            hello["nonce"] = json!(nonce);
        }
        if let Some(min) = opts.min_protocol {
            hello["min_protocol"] = json!(min);
        }
        if let Some(declaration) = &opts.declaration
            && opts.protocol >= 7
        {
            hello["declaration"] = json!(declaration);
        }
        // Nothing but the answer may come before `hello_ok`.
        let reply = self.exchange(hello, true).await?;
        let proof = reply["proof"].as_str().unwrap_or_default();
        if let Some(key) = &opts.key
            && proof != transport::proof(key, &nonce)
        {
            return Err(ServerError::NotOurServer);
        }
        match serde_json::from_value::<ServerMessage>(reply) {
            Ok(ServerMessage::HelloOk {
                protocol,
                server_version,
                epoch,
                conn,
                caps,
                ..
            }) => Ok(HelloOk {
                protocol,
                server_version,
                epoch,
                conn,
                caps,
            }),
            Ok(other) => Err(ServerError::Bad(format!("not a hello_ok: {other:?}"))),
            Err(e) => Err(ServerError::Bad(format!("not a hello_ok: {e}"))),
        }
    }

    /// Sends `message` with the next id and returns its reply's `result`
    /// as `T`. What comes before the reply is kept for [`Client::next`].
    pub async fn request<T: DeserializeOwned>(&mut self, message: Value) -> Result<T, ServerError> {
        let reply = self.request_value(message).await?;
        let result = match reply["type"].as_str() {
            Some("ok") => reply["result"].clone(),
            _ => reply,
        };
        serde_json::from_value(result).map_err(|e| ServerError::Bad(format!("a reply: {e}")))
    }

    /// [`Client::request`] as JSON: the `ok` or `hello_ok` message whole.
    pub async fn request_value(&mut self, message: Value) -> Result<Value, ServerError> {
        self.exchange(message, false).await
    }

    /// Sends `message` with the next id and waits for its reply, all within
    /// the wait. `only_reply`: anything else first is an error (the hello).
    async fn exchange(
        &mut self,
        mut message: Value,
        only_reply: bool,
    ) -> Result<Value, ServerError> {
        let id = self.next_id;
        self.next_id += 1;
        let Some(fields) = message.as_object_mut() else {
            return Err(ServerError::Bad("a request is a JSON object".into()));
        };
        fields.insert("id".into(), json!(id));
        let line = encode(&message);
        if line.len() > MAX_LINE {
            return Err(ServerError::Bad(format!(
                "a request of {} bytes is over the {MAX_LINE}-byte limit",
                line.len()
            )));
        }
        let deadline = Instant::now() + self.wait;
        self.write(&line, deadline).await?;
        loop {
            if Instant::now() >= deadline {
                return Err(ServerError::TimedOut);
            }
            let reply = self
                .read(deadline.saturating_duration_since(Instant::now()))
                .await?;
            let mine = reply["id"] == json!(id);
            // An error with no id answers the one request out: the server
            // sends that for a line it could not read the id of.
            let no_id = reply.get("id").is_none_or(Value::is_null);
            match reply["type"].as_str() {
                Some("ok" | "hello_ok") if mine => return Ok(reply),
                Some("error") if mine || no_id => return Err(refused(&reply)),
                _ if only_reply => {
                    return Err(ServerError::Bad(format!(
                        "a {} before the reply",
                        reply["type"].as_str().unwrap_or("message")
                    )));
                }
                _ => self.keep(reply)?,
            }
        }
    }

    /// Sends one message as it is (no id is added). A numeric `id` in it is
    /// skipped by the ids [`Client::request`] picks, so replies cannot mix.
    pub async fn send(&mut self, message: &Value) -> Result<(), ServerError> {
        if let Some(id) = message["id"].as_u64()
            && id >= self.next_id
        {
            self.next_id = id + 1;
        }
        self.send_line(&encode(message)).await
    }

    /// Sends a raw line: `line` must end with a newline.
    pub async fn send_line(&mut self, line: &str) -> Result<(), ServerError> {
        self.write(line, Instant::now() + self.wait).await
    }

    /// Writes `line` by `deadline`. One that does not finish in time leaves
    /// half a line on the stream: the connection is given up.
    async fn write(&mut self, line: &str, deadline: Instant) -> Result<(), ServerError> {
        if self.broken {
            return Err(ServerError::Closed);
        }
        let writing = async {
            self.writer.write_all(line.as_bytes()).await?;
            self.writer.flush().await
        };
        match tokio::time::timeout_at(deadline, writing).await {
            Ok(done) => Ok(done?),
            Err(_) => {
                self.broken = true;
                Err(ServerError::TimedOut)
            }
        }
    }

    /// Keeps a message for [`Client::next`].
    fn keep(&mut self, message: Value) -> Result<(), ServerError> {
        if self.queue.len() >= MAX_QUEUED {
            self.broken = true;
            return Err(ServerError::Bad(format!(
                "more than {MAX_QUEUED} messages unread"
            )));
        }
        self.queue.push_back(message);
        Ok(())
    }

    /// The next message that was not a reply, in the order it came.
    pub async fn next(&mut self) -> Result<ServerMessage, ServerError> {
        let value = self.next_value().await?;
        serde_json::from_value(value).map_err(|e| ServerError::Bad(format!("a message: {e}")))
    }

    /// [`Client::next`] as JSON, which also takes messages from a newer
    /// server this build does not know.
    pub async fn next_value(&mut self) -> Result<Value, ServerError> {
        self.next_value_within(self.wait).await
    }

    /// [`Client::next_value`], waiting up to `limit`.
    pub async fn next_value_within(&mut self, limit: Duration) -> Result<Value, ServerError> {
        match self.queue.pop_front() {
            Some(value) => Ok(value),
            None => self.read(limit).await,
        }
    }

    /// The messages read so far that no one has taken, oldest first.
    pub fn queued(&self) -> impl Iterator<Item = &Value> {
        self.queue.iter()
    }

    /// The next line as JSON. A read that times out keeps what it got of
    /// the line in `partial` for the next one. A line over [`MAX_LINE`]
    /// gives the connection up.
    async fn read(&mut self, limit: Duration) -> Result<Value, ServerError> {
        if self.broken {
            return Err(ServerError::Closed);
        }
        match tokio::time::timeout(limit, self.read_line()).await {
            Ok(Ok(())) => {}
            Ok(Err(e)) => return Err(e),
            Err(_) => return Err(ServerError::TimedOut),
        }
        let line = std::mem::take(&mut self.partial);
        // Only the length: the line may hold a transcript or control
        // characters.
        serde_json::from_slice(&line)
            .map_err(|e| ServerError::Bad(format!("a line of {} bytes: {e}", line.len())))
    }

    /// Reads up to a newline into `partial`. Cancel-safe: bytes move from
    /// the reader's buffer to `partial` with no await in between.
    async fn read_line(&mut self) -> Result<(), ServerError> {
        loop {
            let buf = self.reader.fill_buf().await?;
            if buf.is_empty() {
                return Err(ServerError::Closed);
            }
            let (take, done) = match buf.iter().position(|b| *b == b'\n') {
                Some(at) => (at + 1, true),
                None => (buf.len(), false),
            };
            // The newline does not count.
            let size = self.partial.len() + take - usize::from(done);
            if size > MAX_LINE {
                self.broken = true;
                return Err(ServerError::Bad(format!(
                    "a line over the {MAX_LINE}-byte limit"
                )));
            }
            self.partial.extend_from_slice(&buf[..take]);
            self.reader.consume(take);
            if done {
                return Ok(());
            }
        }
    }
}

/// An `error` reply as a [`ServerError`]. A code this build does not know
/// is [`ErrorCode::Unknown`].
fn refused(reply: &Value) -> ServerError {
    let code = serde_json::from_value(reply["code"].clone()).unwrap_or(ErrorCode::Internal);
    let message = reply["message"].as_str().unwrap_or_default().to_string();
    ServerError::Refused {
        code,
        message,
        retry: reply["retry"].as_bool().unwrap_or(false),
        after_ms: reply["after_ms"].as_u64(),
        details: reply.get("details").filter(|d| !d.is_null()).cloned(),
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    /// A client and the far end of its stream, as lines.
    fn pair() -> (
        Client,
        BufReader<tokio::io::ReadHalf<tokio::io::DuplexStream>>,
        tokio::io::WriteHalf<tokio::io::DuplexStream>,
    ) {
        let (near, far) = tokio::io::duplex(1 << 16);
        let (read, write) = tokio::io::split(far);
        (Client::over(Box::new(near)), BufReader::new(read), write)
    }

    #[test]
    fn the_declaration_asks_no_view_as_it_draws_none() {
        let declared = declaration(ClientKind::Cli, "h7", "0");
        assert!(declared.view.is_none());
        assert!(!declared.caps.iter().any(|c| c == caps::VIEW));
        assert_eq!(declared.caps.len(), caps::ALL.len() - 1);
    }

    async fn line(read: &mut BufReader<tokio::io::ReadHalf<tokio::io::DuplexStream>>) -> Value {
        let mut line = String::new();
        read.read_line(&mut line).await.unwrap();
        serde_json::from_str(&line).unwrap()
    }

    #[tokio::test]
    async fn a_reply_is_matched_by_id_and_the_rest_waits_in_order() {
        let (mut client, mut read, mut write) = pair();
        let server = async move {
            let request = line(&mut read).await;
            assert_eq!(request["type"], "sessions.list");
            let id = request["id"].as_u64().unwrap();
            write
                .write_all(b"{\"type\":\"sessions_changed\",\"sessions\":[]}\n")
                .await
                .unwrap();
            write
                .write_all(b"{\"type\":\"server_stopping\"}\n")
                .await
                .unwrap();
            let reply = json!({"type":"ok","id":id,"result":{"sessions":[]}});
            write.write_all(encode(&reply).as_bytes()).await.unwrap();
            write
        };
        let (listed, _write) = tokio::join!(
            client.request::<h7_protocol::SessionsListResult>(json!({"type":"sessions.list"})),
            server
        );
        assert!(listed.unwrap().sessions.is_empty());
        let first = client.next_value().await.unwrap();
        assert_eq!(first["type"], "sessions_changed");
        assert!(matches!(
            client.next().await.unwrap(),
            ServerMessage::ServerStopping {}
        ));
    }

    #[tokio::test]
    async fn an_error_reply_is_refused_with_its_code_and_an_unknown_code_decodes() {
        let (mut client, mut read, mut write) = pair();
        let server = async move {
            for code in ["busy", "a_code_from_later"] {
                let id = line(&mut read).await["id"].as_u64().unwrap();
                let reply = json!({"type":"error","id":id,"code":code,"message":"no"});
                write.write_all(encode(&reply).as_bytes()).await.unwrap();
            }
            write
        };
        let asks = async {
            let busy = client.request_value(json!({"type":"sessions.list"})).await;
            let later = client.request_value(json!({"type":"sessions.list"})).await;
            (busy, later)
        };
        let ((busy, later), _write) = tokio::join!(asks, server);
        assert_eq!(busy.unwrap_err().code(), Some(ErrorCode::Busy));
        assert_eq!(later.unwrap_err().code(), Some(ErrorCode::Unknown));
    }

    #[tokio::test]
    async fn an_error_keeps_its_retry_hints() {
        let (mut client, mut read, mut write) = pair();
        let server = async move {
            let id = line(&mut read).await["id"].as_u64().unwrap();
            let reply = json!({"type":"error","id":id,"code":"overloaded","message":"later",
                               "retry":true,"after_ms":200,"details":{"limit":64}});
            write.write_all(encode(&reply).as_bytes()).await.unwrap();
            write
        };
        let ask = client.request_value(json!({"type":"sessions.list"}));
        let (refused, _write) = tokio::join!(ask, server);
        match refused.unwrap_err() {
            ServerError::Refused {
                code,
                retry,
                after_ms,
                details,
                ..
            } => {
                assert_eq!(code, ErrorCode::Overloaded);
                assert!(retry);
                assert_eq!(after_ms, Some(200));
                assert_eq!(details, Some(json!({"limit":64})));
            }
            other => panic!("not refused: {other}"),
        }
    }

    #[tokio::test]
    async fn a_proof_that_does_not_match_the_key_is_not_our_server() {
        let (mut client, mut read, mut write) = pair();
        let key = "ab".repeat(32);
        let server = async move {
            let hello = line(&mut read).await;
            assert_eq!(hello["type"], "hello");
            assert!(hello["nonce"].as_str().is_some_and(|n| !n.is_empty()));
            let reply = json!({"type":"hello_ok","id":hello["id"],"protocol":h7_protocol::PROTOCOL,
                               "server_version":"0","epoch":1,"proof":"wrong"});
            write.write_all(encode(&reply).as_bytes()).await.unwrap();
            write
        };
        let mut opts = HelloOpts::new("test", "0");
        opts.key = Some(key);
        let (hello, _write) = tokio::join!(client.hello(opts), server);
        assert!(matches!(hello, Err(ServerError::NotOurServer)));
    }

    #[tokio::test]
    async fn an_error_without_an_id_answers_the_request_out() {
        let (mut client, mut read, mut write) = pair();
        let server = async move {
            line(&mut read).await;
            let reply = json!({"type":"error","code":"bad_request","message":"too long"});
            write.write_all(encode(&reply).as_bytes()).await.unwrap();
            write
        };
        let (asked, _write) = tokio::join!(client.request_value(json!({"type":"x"})), server);
        assert_eq!(asked.unwrap_err().code(), Some(ErrorCode::BadRequest));
    }

    #[tokio::test]
    async fn a_reply_with_another_id_is_not_taken_for_this_one() {
        let (mut client, mut read, mut write) = pair();
        let server = async move {
            let raw = line(&mut read).await;
            let mine = line(&mut read).await;
            assert_ne!(raw["id"], mine["id"]);
            let other = json!({"type":"ok","id":raw["id"],"result":{}});
            write.write_all(encode(&other).as_bytes()).await.unwrap();
            let reply = json!({"type":"error","id":mine["id"],"code":"not_found","message":"no"});
            write.write_all(encode(&reply).as_bytes()).await.unwrap();
            write
        };
        let asks = async {
            client
                .send(&json!({"type":"sessions.list","id":1}))
                .await
                .unwrap();
            client.request_value(json!({"type":"session.close"})).await
        };
        let (closed, _write) = tokio::join!(asks, server);
        assert_eq!(closed.unwrap_err().code(), Some(ErrorCode::NotFound));
        assert_eq!(client.next_value().await.unwrap()["type"], "ok");
    }

    #[tokio::test]
    async fn a_line_split_across_a_timeout_is_read_once_whole() {
        let (mut client, _read, mut write) = pair();
        write.write_all(b"{\"type\":\"server_").await.unwrap();
        let first = client.next_value_within(Duration::from_millis(50)).await;
        assert!(matches!(first, Err(ServerError::TimedOut)));
        write.write_all(b"stopping\"}\n").await.unwrap();
        let whole = client
            .next_value_within(Duration::from_secs(5))
            .await
            .unwrap();
        assert_eq!(whole["type"], "server_stopping");
    }

    #[tokio::test]
    async fn a_line_over_the_limit_gives_the_connection_up() {
        let (near, far) = tokio::io::duplex(1 << 20);
        let mut client = Client::over(Box::new(near));
        let (_read, mut write) = tokio::io::split(far);
        let feed = async move {
            let chunk = vec![b'x'; 1 << 16];
            for _ in 0..=(MAX_LINE >> 16) {
                if write.write_all(&chunk).await.is_err() {
                    break;
                }
            }
            write
        };
        // The feed blocks once the client stops reading: it is left behind.
        let _feed = tokio::spawn(feed);
        let got = client.next_value_within(Duration::from_secs(30)).await;
        assert!(matches!(got, Err(ServerError::Bad(_))), "{got:?}");
        assert!(matches!(
            client.next_value().await,
            Err(ServerError::Closed)
        ));
    }

    #[tokio::test]
    async fn a_write_nobody_reads_times_out_and_the_connection_is_given_up() {
        let (near, _far) = tokio::io::duplex(1);
        let mut client = Client::over(Box::new(near));
        client.set_wait(Duration::from_millis(50));
        let asked = client.request_value(json!({"type":"sessions.list"})).await;
        assert!(matches!(asked, Err(ServerError::TimedOut)), "{asked:?}");
        let again = client.request_value(json!({"type":"sessions.list"})).await;
        assert!(matches!(again, Err(ServerError::Closed)), "{again:?}");
    }

    #[tokio::test]
    async fn a_message_before_hello_ok_fails_the_hello() {
        let (mut client, mut read, mut write) = pair();
        let server = async move {
            line(&mut read).await;
            write
                .write_all(b"{\"type\":\"server_stopping\"}\n")
                .await
                .unwrap();
            write
        };
        let (hello, _write) = tokio::join!(client.hello(HelloOpts::new("test", "0")), server);
        assert!(matches!(hello, Err(ServerError::Bad(_))), "{hello:?}");
    }

    #[test]
    fn the_key_is_not_in_debug_output() {
        let mut opts = HelloOpts::new("test", "0");
        opts.key = Some("secret-key-value".into());
        let shown = format!("{opts:?}");
        assert!(!shown.contains("secret-key-value"), "{shown}");
    }

    #[tokio::test]
    async fn a_closed_stream_is_closed() {
        let (mut client, read, write) = pair();
        drop((read, write));
        assert!(matches!(
            client.next_value().await,
            Err(ServerError::Closed | ServerError::Io(_))
        ));
    }
}
