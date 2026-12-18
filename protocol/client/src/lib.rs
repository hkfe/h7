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
use std::time::Duration;

use h7_protocol::framing::encode;
use h7_protocol::{ErrorCode, ServerMessage, transport};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, ReadHalf, WriteHalf};

pub use pipe::Io;

/// How long [`Client::request`] and [`Client::next`] wait by default.
pub const WAIT: Duration = Duration::from_secs(30);

/// What went wrong talking to the server.
#[derive(Debug)]
pub enum ServerError {
    /// The server answered the request with an error.
    Refused { code: ErrorCode, message: String },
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
            ServerError::Refused { code, message } => write!(f, "{code:?}: {message}"),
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
#[derive(Debug, Clone)]
pub struct HelloOpts {
    pub protocol: u32,
    /// The program: `h7-qa`, `h7-debug`.
    pub client: String,
    pub version: String,
    /// The home's server key: with it the server must prove it knows the
    /// key (see `transport::proof`).
    pub key: Option<String>,
}

impl HelloOpts {
    /// This build's protocol, no key.
    pub fn new(client: &str, version: &str) -> HelloOpts {
        HelloOpts {
            protocol: h7_protocol::PROTOCOL,
            client: client.into(),
            version: version.into(),
            key: None,
        }
    }

    /// The same, checking the server knows `home`'s key (made if missing,
    /// as the server would).
    pub fn key_of(mut self, home: &Path) -> io::Result<HelloOpts> {
        self.key = Some(transport::server_key(home)?);
        Ok(self)
    }
}

/// The server's `hello_ok`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HelloOk {
    pub protocol: u32,
    pub server_version: String,
    pub epoch: u64,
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
        let reply = self.request_value(hello).await?;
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
                ..
            }) => Ok(HelloOk {
                protocol,
                server_version,
                epoch,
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
    pub async fn request_value(&mut self, mut message: Value) -> Result<Value, ServerError> {
        let id = self.next_id;
        self.next_id += 1;
        let Some(fields) = message.as_object_mut() else {
            return Err(ServerError::Bad("a request is a JSON object".into()));
        };
        fields.insert("id".into(), json!(id));
        self.send(&message).await?;
        let deadline = tokio::time::Instant::now() + self.wait;
        loop {
            let left = deadline.saturating_duration_since(tokio::time::Instant::now());
            let reply = self.read(left).await?;
            if reply["id"] != json!(id) || reply["type"] == "transcript" {
                self.queue.push_back(reply);
                continue;
            }
            return match reply["type"].as_str() {
                Some("ok" | "hello_ok") => Ok(reply),
                Some("error") => Err(refused(&reply)),
                _ => {
                    self.queue.push_back(reply);
                    continue;
                }
            };
        }
    }

    /// Sends one message as it is (no id is added).
    pub async fn send(&mut self, message: &Value) -> Result<(), ServerError> {
        self.send_line(&encode(message)).await
    }

    /// Sends a raw line: `line` must end with a newline.
    pub async fn send_line(&mut self, line: &str) -> Result<(), ServerError> {
        self.writer.write_all(line.as_bytes()).await?;
        self.writer.flush().await?;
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
    /// the line for the next one (`read_until` appends to `partial`).
    async fn read(&mut self, limit: Duration) -> Result<Value, ServerError> {
        let read = tokio::time::timeout(limit, self.reader.read_until(b'\n', &mut self.partial))
            .await
            .map_err(|_| ServerError::TimedOut)??;
        if read == 0 && !self.partial.ends_with(b"\n") {
            return Err(ServerError::Closed);
        }
        let line = std::mem::take(&mut self.partial);
        serde_json::from_slice(&line)
            .map_err(|e| ServerError::Bad(format!("{e}: {}", String::from_utf8_lossy(&line))))
    }
}

/// An `error` reply as a [`ServerError`]. A code this build does not know
/// is `internal`.
fn refused(reply: &Value) -> ServerError {
    let code = serde_json::from_value(reply["code"].clone()).unwrap_or(ErrorCode::Internal);
    let message = reply["message"].as_str().unwrap_or_default().to_string();
    ServerError::Refused { code, message }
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
    async fn an_error_reply_is_refused_with_its_code_and_an_unknown_code_is_internal() {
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
        assert_eq!(later.unwrap_err().code(), Some(ErrorCode::Internal));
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
    async fn a_closed_stream_is_closed() {
        let (mut client, read, write) = pair();
        drop((read, write));
        assert!(matches!(
            client.next_value().await,
            Err(ServerError::Closed | ServerError::Io(_))
        ));
    }
}
