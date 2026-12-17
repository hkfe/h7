//! One client connection: the handshake, then requests one at a time.
//! Everything the server sends goes through the connection's outbox, so
//! replies and events leave in the order they were queued.

use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use h7_protocol::framing::{MAX_LINE, encode, too_long};
use h7_protocol::{ClientMessage, ErrorCode, PROTOCOL, ServerMessage};
use serde::Serialize;
use serde_json::Value;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::sync::{Notify, mpsc, oneshot};

use crate::hub::Hub;
use crate::log;
use crate::requests::{self, Flow};

static NEXT_ID: AtomicU64 = AtomicU64::new(1);

enum Outgoing {
    Message(Box<ServerMessage>),
    /// Answered once everything queued before it is written.
    Flush(oneshot::Sender<()>),
}

/// A handle to send to one client. Clones share the connection.
#[derive(Clone)]
pub struct Conn {
    pub id: u64,
    outbox: mpsc::UnboundedSender<Outgoing>,
}

impl Conn {
    pub fn send(&self, message: ServerMessage) {
        let _ = self.outbox.send(Outgoing::Message(Box::new(message)));
    }

    pub fn ok(&self, id: u64, result: impl Serialize) {
        let result = serde_json::to_value(result).unwrap_or(Value::Null);
        self.send(ServerMessage::Ok { id, result });
    }

    pub fn error(&self, id: Option<u64>, code: ErrorCode, message: impl Into<String>) {
        self.send(ServerMessage::Error {
            id,
            code,
            message: message.into(),
        });
    }

    async fn flush(&self) {
        let (done, wait) = oneshot::channel();
        if self.outbox.send(Outgoing::Flush(done)).is_ok() {
            let _ = wait.await;
        }
    }
}

/// Serves one client until it disconnects (or asks the server to stop).
pub async fn serve<S>(stream: S, hub: Arc<Hub>, stop: Arc<Notify>)
where
    S: AsyncRead + AsyncWrite + Send + 'static,
{
    let (read, write) = tokio::io::split(stream);
    let (outbox, queue) = mpsc::unbounded_channel();
    let conn = Conn {
        id: NEXT_ID.fetch_add(1, Ordering::Relaxed),
        outbox,
    };
    let writer = tokio::spawn(write_all(write, queue));
    hub.connect(&conn);
    log::write(format!("client {} connected", conn.id));
    let stopping = read_all(read, &conn, &hub).await;
    conn.flush().await;
    let hub_for_disconnect = Arc::clone(&hub);
    let id = conn.id;
    let _ = tokio::task::spawn_blocking(move || hub_for_disconnect.disconnect(id)).await;
    drop(conn);
    let _ = writer.await;
    log::write(format!("client {id} disconnected"));
    if stopping {
        stop.notify_one();
    }
}

/// Reads requests until the client goes. True if it asked to stop.
async fn read_all(read: impl AsyncRead + Unpin, conn: &Conn, hub: &Arc<Hub>) -> bool {
    let mut reader = BufReader::new(read);
    let mut greeted = false;
    loop {
        let line = match read_line(&mut reader).await {
            Ok(Some(line)) => line,
            Ok(None) => return false,
            Err(e) => {
                log::write(format!("client {}: {e}", conn.id));
                return false;
            }
        };
        if line.trim().is_empty() {
            continue;
        }
        let message = match parse(&line) {
            Ok(message) => message,
            Err((id, why)) => {
                conn.error(id, ErrorCode::BadRequest, why);
                continue;
            }
        };
        if let ClientMessage::Hello { id, protocol, .. } = message {
            if protocol != PROTOCOL {
                let why = format!("the server speaks protocol {PROTOCOL}, not {protocol}");
                conn.error(Some(id), ErrorCode::ProtocolMismatch, why);
                return false;
            }
            greeted = true;
            conn.send(ServerMessage::HelloOk {
                id,
                protocol: PROTOCOL,
                server_version: env!("CARGO_PKG_VERSION").into(),
            });
            continue;
        }
        if !greeted {
            conn.error(
                Some(message.id()),
                ErrorCode::BadRequest,
                "send hello first",
            );
            continue;
        }
        let (hub, request_conn) = (Arc::clone(hub), conn.clone());
        let flow =
            tokio::task::spawn_blocking(move || requests::handle(&hub, &request_conn, message))
                .await
                .unwrap_or(Flow::Continue);
        if flow == Flow::Stop {
            return true;
        }
    }
}

/// A request, or the `id` (if any) and what is wrong with it.
fn parse(line: &str) -> Result<ClientMessage, (Option<u64>, String)> {
    let value: Value = serde_json::from_str(line).map_err(|e| (None, format!("not JSON: {e}")))?;
    let id = value.get("id").and_then(Value::as_u64);
    serde_json::from_value(value).map_err(|e| (id, format!("not a request: {e}")))
}

async fn read_line(
    reader: &mut (impl tokio::io::AsyncBufRead + Unpin),
) -> io::Result<Option<String>> {
    let mut bytes = Vec::new();
    let read = reader
        .take(MAX_LINE as u64 + 1)
        .read_until(b'\n', &mut bytes)
        .await?;
    if read == 0 {
        return Ok(None);
    }
    if bytes.last() == Some(&b'\n') {
        bytes.pop();
    } else if bytes.len() > MAX_LINE {
        return Err(too_long());
    }
    String::from_utf8(bytes)
        .map(Some)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
}

async fn write_all(
    mut write: impl AsyncWrite + Unpin,
    mut queue: mpsc::UnboundedReceiver<Outgoing>,
) {
    while let Some(outgoing) = queue.recv().await {
        match outgoing {
            Outgoing::Message(message) => {
                if write.write_all(encode(&message).as_bytes()).await.is_err() {
                    return;
                }
            }
            Outgoing::Flush(done) => {
                let _ = write.flush().await;
                let _ = done.send(());
            }
        }
    }
    let _ = write.flush().await;
}
