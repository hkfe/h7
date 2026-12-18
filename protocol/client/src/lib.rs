//! A Rust client for `h7-server`: connects to a home's pipe or socket, says
//! `hello` (checking the server's proof when it knows the home's key), sends
//! requests and hands out the rest of what the server sends as events.
//!
//! It depends only on `h7-protocol` (`scripts/check-deps.py`, rule R2), so
//! any client or devtool can use it; the QA client is built on it.
//!
//! ```no_run
//! # async fn run() -> Result<(), h7_client::ClientError> {
//! use h7_client::{Client, Hello};
//! use h7_protocol::{transport, ClientMessage};
//!
//! let home = transport::canonical_home(&transport::resolve_home()).map_err(h7_client::ClientError::Connect)?;
//! let key = transport::server_key(&home).ok();
//! let address = transport::endpoint(&home);
//! let mut client = Client::connect(&address.to_string_lossy(), Hello::new("my-tool", "0.1.0", key)).await?;
//! let sessions = client.request(ClientMessage::SessionsList { id: 0 }).await?;
//! println!("{sessions}");
//! client.close().await
//! # }
//! ```

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use h7_protocol::framing::{MAX_LINE, encode};
use h7_protocol::{ClientMessage, ErrorCode, PROTOCOL, ServerMessage, transport};
use serde_json::Value;
use tokio::io::{
    AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader, WriteHalf,
};
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle;

/// What a client says in `hello`.
#[derive(Debug, Clone)]
pub struct Hello {
    /// Who the client is: `h7-tui`, `h7-qa`, ...
    pub client: String,
    pub version: String,
    /// The protocol the client speaks: [`h7_protocol::PROTOCOL`].
    pub protocol: u32,
    /// The home's server key ([`transport::server_key`]). With it, the
    /// client sends a nonce and checks the server's proof, so it knows it
    /// reached its own server and not a program that took the pipe's name.
    pub key: Option<String>,
}

impl Hello {
    /// A hello for this crate's protocol.
    pub fn new(
        client: impl Into<String>,
        version: impl Into<String>,
        key: Option<String>,
    ) -> Hello {
        Hello {
            client: client.into(),
            version: version.into(),
            protocol: PROTOCOL,
            key,
        }
    }
}

#[derive(Debug)]
pub enum ClientError {
    /// The pipe or socket could not be opened, or broke.
    Connect(std::io::Error),
    /// The server speaks another protocol.
    Protocol { ours: u32, message: String },
    /// The server's proof does not match the home's key.
    Proof,
    /// The server answered the request with an error.
    Reply { code: String, message: String },
    /// The connection closed before the reply came.
    Closed,
}

impl std::fmt::Display for ClientError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ClientError::Connect(e) => write!(f, "cannot reach h7-server: {e}"),
            ClientError::Protocol { ours, message } => {
                write!(
                    f,
                    "protocol mismatch (this client speaks {ours}): {message}"
                )
            }
            ClientError::Proof => write!(
                f,
                "the server's proof does not match this home's key: another program holds the pipe"
            ),
            ClientError::Reply { code, message } => write!(f, "{code}: {message}"),
            ClientError::Closed => write!(f, "the server closed the connection"),
        }
    }
}

impl std::error::Error for ClientError {}

trait Io: AsyncRead + AsyncWrite + Send + Unpin {}
impl<T: AsyncRead + AsyncWrite + Send + Unpin> Io for T {}

/// The requests waiting for their reply, and whether the reader has
/// stopped (then no reply can come).
#[derive(Default)]
struct Waiting {
    replies: HashMap<u64, oneshot::Sender<ServerMessage>>,
    closed: bool,
}

type Pending = Arc<Mutex<Waiting>>;

/// A connection to `h7-server`.
pub struct Client {
    writer: WriteHalf<Box<dyn Io>>,
    pending: Pending,
    events: Option<mpsc::UnboundedReceiver<ServerMessage>>,
    reader: JoinHandle<()>,
    next_id: u64,
    /// A write was cut short (its future dropped): the stream may hold half
    /// a line, so the connection is not used again.
    broken: bool,
    /// What the server said in `hello_ok`.
    pub server_version: String,
    pub epoch: u64,
}

impl Client {
    /// Opens `address` (a pipe name on Windows, a socket path elsewhere:
    /// [`transport::endpoint`]) and says hello.
    pub async fn connect(address: &str, hello: Hello) -> Result<Client, ClientError> {
        let io = open(address).await.map_err(ClientError::Connect)?;
        let (read, writer) = tokio::io::split(io);
        let pending: Pending = Arc::default();
        let (tx, rx) = mpsc::unbounded_channel();
        let reader = tokio::spawn(read_loop(BufReader::new(read), Arc::clone(&pending), tx));
        let mut client = Client {
            writer,
            pending,
            events: Some(rx),
            reader,
            next_id: 1,
            broken: false,
            server_version: String::new(),
            epoch: 0,
        };
        let nonce = match &hello.key {
            Some(_) => random_hex(16)?,
            None => String::new(),
        };
        let reply = client
            .exchange(ClientMessage::Hello {
                id: 0,
                protocol: hello.protocol,
                client: hello.client.clone(),
                version: hello.version.clone(),
                nonce: nonce.clone(),
            })
            .await;
        let reply = match reply {
            Err(ClientError::Reply { code, message }) if code == "protocol_mismatch" => {
                return Err(ClientError::Protocol {
                    ours: hello.protocol,
                    message,
                });
            }
            other => other?,
        };
        match reply {
            ServerMessage::HelloOk {
                protocol,
                server_version,
                epoch,
                proof,
                ..
            } => {
                if protocol != hello.protocol {
                    return Err(ClientError::Protocol {
                        ours: hello.protocol,
                        message: format!("the server speaks protocol {protocol}"),
                    });
                }
                if let Some(key) = &hello.key
                    && proof != transport::proof(key, &nonce)
                {
                    return Err(ClientError::Proof);
                }
                client.server_version = server_version;
                client.epoch = epoch;
                Ok(client)
            }
            _ => Err(ClientError::Closed),
        }
    }

    /// Sends a request and waits for its reply: the `ok` result. The
    /// message's own `id` is replaced by the client's next one.
    pub async fn request(&mut self, msg: ClientMessage) -> Result<Value, ClientError> {
        match self.exchange(msg).await? {
            ServerMessage::Ok { result, .. } => Ok(result),
            other => serde_json::to_value(&other).map_err(|_| ClientError::Closed),
        }
    }

    /// Everything the server sends that is not a reply: events, UI,
    /// `sessions_changed`, `transcript` parts, `server_stopping`. They
    /// queue until read (a reply is never held up behind them). The first
    /// call takes the stream; later calls get one that is closed.
    pub fn events(&mut self) -> mpsc::UnboundedReceiver<ServerMessage> {
        self.events
            .take()
            .unwrap_or_else(|| mpsc::unbounded_channel().1)
    }

    /// Closes the connection.
    pub async fn close(mut self) -> Result<(), ClientError> {
        let done = self.writer.shutdown().await;
        self.reader.abort();
        match done {
            Ok(()) => Ok(()),
            // The server may have closed first (after `server.stop`).
            Err(e) if e.kind() == std::io::ErrorKind::BrokenPipe => Ok(()),
            Err(e) => Err(ClientError::Connect(e)),
        }
    }

    /// Sends `msg` with a fresh id; the `ok`, `hello_ok` or error for it.
    /// One request is in flight at a time (`&mut self`).
    async fn exchange(&mut self, msg: ClientMessage) -> Result<ServerMessage, ClientError> {
        if self.broken {
            return Err(ClientError::Closed);
        }
        let id = self.next_id;
        self.next_id += 1;
        let mut value = serde_json::to_value(&msg).map_err(|_| ClientError::Closed)?;
        value["id"] = Value::from(id);
        let line = encode(&value);
        if line.len() - 1 > MAX_LINE {
            // The server would skip it and could not say which request.
            return Err(ClientError::Reply {
                code: "bad_request".into(),
                message: format!(
                    "the request is {} bytes, over the {MAX_LINE}-byte line limit",
                    line.len() - 1
                ),
            });
        }
        let (tx, rx) = oneshot::channel();
        {
            let mut waiting = self.pending.lock().unwrap_or_else(|e| e.into_inner());
            if waiting.closed {
                return Err(ClientError::Closed);
            }
            waiting.replies.insert(id, tx);
        }
        self.broken = true;
        let sent = async {
            self.writer.write_all(line.as_bytes()).await?;
            self.writer.flush().await
        }
        .await;
        self.broken = false;
        if let Err(e) = sent {
            self.pending
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .replies
                .remove(&id);
            return Err(ClientError::Connect(e));
        }
        match rx.await.map_err(|_| ClientError::Closed)? {
            ServerMessage::Error { code, message, .. } => Err(ClientError::Reply {
                code: code_name(code),
                message,
            }),
            reply => Ok(reply),
        }
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        self.reader.abort();
    }
}

/// Reads lines until the connection closes: replies go to their waiting
/// request, everything else to the events channel.
async fn read_loop<R: AsyncRead + Unpin>(
    mut reader: BufReader<R>,
    pending: Pending,
    events: mpsc::UnboundedSender<ServerMessage>,
) {
    let mut line = Vec::new();
    loop {
        line.clear();
        // At most a line and its `\r\n`: a longer one is never buffered whole.
        let mut limited = (&mut reader).take(MAX_LINE as u64 + 2);
        match limited.read_until(b'\n', &mut line).await {
            Ok(0) | Err(_) => break,
            Ok(_) => {}
        }
        if line.last() != Some(&b'\n') || trim(&line).len() > MAX_LINE {
            break; // Over-long line, or the end mid-line: the client closes.
        }
        let Ok(message) = serde_json::from_slice::<ServerMessage>(trim(&line)) else {
            continue;
        };
        let reply_to = match &message {
            ServerMessage::HelloOk { id, .. } | ServerMessage::Ok { id, .. } => Some(*id),
            ServerMessage::Error { id, .. } => *id,
            _ => None,
        };
        let waiting = {
            let mut waiting = pending.lock().unwrap_or_else(|e| e.into_inner());
            match reply_to {
                Some(id) => waiting.replies.remove(&id),
                // An error without an id: the server could not read a line.
                // Only one request is ever in flight, so it is that one's.
                None if matches!(message, ServerMessage::Error { .. })
                    && waiting.replies.len() == 1 =>
                {
                    let id = waiting.replies.keys().next().copied();
                    id.and_then(|id| waiting.replies.remove(&id))
                }
                None => None,
            }
        };
        if let Some(tx) = waiting {
            let _ = tx.send(message);
            continue;
        }
        // Nobody may listen for events: replies are still served.
        let _ = events.send(message);
    }
    // Waiting requests see `Closed`, and so do later ones.
    let mut waiting = pending.lock().unwrap_or_else(|e| e.into_inner());
    waiting.closed = true;
    waiting.replies.clear();
}

fn trim(line: &[u8]) -> &[u8] {
    let line = line.strip_suffix(b"\n").unwrap_or(line);
    line.strip_suffix(b"\r").unwrap_or(line)
}

fn code_name(code: ErrorCode) -> String {
    serde_json::to_value(code)
        .ok()
        .and_then(|v| v.as_str().map(str::to_string))
        .unwrap_or_else(|| format!("{code:?}"))
}

fn random_hex(bytes: usize) -> Result<String, ClientError> {
    let mut buf = vec![0u8; bytes];
    getrandom::fill(&mut buf)
        .map_err(|e| ClientError::Connect(std::io::Error::other(e.to_string())))?;
    Ok(buf.iter().map(|b| format!("{b:02x}")).collect())
}

#[cfg(windows)]
async fn open(address: &str) -> std::io::Result<Box<dyn Io>> {
    let pipe = tokio::net::windows::named_pipe::ClientOptions::new().open(address)?;
    Ok(Box::new(pipe))
}

#[cfg(unix)]
async fn open(address: &str) -> std::io::Result<Box<dyn Io>> {
    Ok(Box::new(tokio::net::UnixStream::connect(address).await?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trims_the_line_end() {
        assert_eq!(trim(b"{}\r\n"), b"{}");
        assert_eq!(trim(b"{}\n"), b"{}");
        assert_eq!(trim(b"{}"), b"{}");
    }

    #[test]
    fn error_codes_have_their_wire_names() {
        assert_eq!(code_name(ErrorCode::ProtocolMismatch), "protocol_mismatch");
        assert_eq!(code_name(ErrorCode::NotFound), "not_found");
    }

    #[test]
    fn nonces_are_hex() {
        let nonce = random_hex(16).ok().unwrap_or_default();
        assert_eq!(nonce.len(), 32);
        assert!(nonce.bytes().all(|b| b.is_ascii_hexdigit()));
    }
}
