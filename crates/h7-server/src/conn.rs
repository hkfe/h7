//! One client connection: the handshake, then requests one at a time.
//! Everything the server sends goes through the connection's outbox, so
//! replies and events leave in the order they were queued.

use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use h7_protocol::framing::{MAX_LINE, encode, too_long};
use h7_protocol::{ClientMessage, ErrorCode, Event, PROTOCOL, ServerMessage, SessionInfo};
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
    /// A `session.open` or `session.attach` reply, cut into lines that fit.
    Attach(Box<Attach>),
    /// Answered once everything queued before it is written.
    Flush(oneshot::Sender<()>),
}

/// The reply to `session.open` or `session.attach`: request `id`, the
/// session's record and its whole transcript.
pub struct Attach {
    pub id: u64,
    pub session_id: String,
    pub session: SessionInfo,
    pub transcript: Vec<Event>,
}

/// The most the transcript in a reply, or in one `transcript` message,
/// takes as JSON (plus one event, at most [`crate::events::MAX_ASK`]); lines stay
/// under [`MAX_LINE`].
const PART: usize = 4 * 1024 * 1024;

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

    /// Replies with a session's record and transcript: the transcript is
    /// turned into lines by the connection's writer, not by the caller.
    pub fn attach(&self, attach: Attach) {
        let _ = self.outbox.send(Outgoing::Attach(Box::new(attach)));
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
                let line = fitting(&message);
                if write.write_all(line.as_bytes()).await.is_err() {
                    return;
                }
            }
            Outgoing::Attach(attach) => {
                // Turning a long transcript into JSON takes a while.
                let lines = tokio::task::spawn_blocking(move || attach_lines(*attach))
                    .await
                    .unwrap_or_default();
                for line in lines {
                    if write.write_all(line.as_bytes()).await.is_err() {
                        return;
                    }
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

/// `message` as a line. One over [`MAX_LINE`] never goes out, as the client
/// would drop the connection: a reply becomes an error, anything else is
/// left out.
fn fitting(message: &ServerMessage) -> String {
    let line = encode(message);
    if line.len() <= MAX_LINE {
        return line;
    }
    log::write(format!(
        "a message of {} bytes was too long to send",
        line.len()
    ));
    match message {
        ServerMessage::Ok { id, .. } => encode(&ServerMessage::Error {
            id: Some(*id),
            code: ErrorCode::Internal,
            message: "the reply is too long to send".into(),
        }),
        _ => String::new(),
    }
}

/// The lines of a session reply: the reply with the transcript's latest
/// events, at most [`PART`] of them, then, if there were more, the earlier
/// ones in `transcript` messages of at most [`PART`] each, oldest first.
fn attach_lines(attach: Attach) -> Vec<String> {
    let Attach {
        id,
        session_id,
        session,
        transcript,
    } = attach;
    let events: Vec<String> = (transcript.iter())
        .map(|e| serde_json::to_string(e).unwrap_or_else(|_| "null".into()))
        .collect();
    // From the end: the reply's part, then the earlier parts.
    let mut parts: Vec<&[String]> = Vec::new();
    let mut end = events.len();
    while end > 0 || parts.is_empty() {
        let mut start = end;
        let mut size = 0;
        while start > 0 && (start == end || size + events[start - 1].len() <= PART) {
            start -= 1;
            size += events[start].len() + 1;
        }
        parts.push(&events[start..end]);
        end = start;
    }
    let list = |part: &[String]| format!("[{}]", part.join(","));
    let session = serde_json::to_string(&session).unwrap_or_else(|_| "{}".into());
    let more = parts.len() > 1;
    let mut lines = vec![format!(
        "{{\"type\":\"ok\",\"id\":{id},\"result\":{{\"session\":{session},\"transcript\":{},\"more\":{more}}}}}\n",
        list(parts[0])
    )];
    let session_id = serde_json::to_string(&session_id).unwrap_or_default();
    let earlier = &parts[1..];
    for (i, part) in earlier.iter().rev().enumerate() {
        let last = i + 1 == earlier.len();
        lines.push(format!(
            "{{\"type\":\"transcript\",\"id\":{id},\"session_id\":{session_id},\"events\":{},\"last\":{last}}}\n",
            list(part)
        ));
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::events;

    fn text(n: usize) -> Event {
        Event::Text {
            text: "x".repeat(n),
        }
    }

    #[test]
    fn a_long_transcript_comes_in_parts_that_fit_and_add_up() {
        let transcript: Vec<Event> = (0..40).map(|_| text(PART / 8)).collect();
        let lines = attach_lines(Attach {
            id: 7,
            session_id: "s1".into(),
            session: SessionInfo::default(),
            transcript: transcript.clone(),
        });
        assert!(lines.len() > 2, "{}", lines.len());
        let mut parts: Vec<ServerMessage> = lines
            .iter()
            .map(|l| {
                assert!(l.len() < MAX_LINE && l.ends_with('\n'));
                serde_json::from_str(l).unwrap()
            })
            .collect();
        let ServerMessage::Ok { id: 7, result } = parts.remove(0) else {
            panic!("not the reply")
        };
        let reply: h7_protocol::SessionResult = serde_json::from_value(result).unwrap();
        assert!(reply.more);
        let mut whole = Vec::new();
        for (i, part) in parts.iter().enumerate() {
            let ServerMessage::Transcript {
                id: 7,
                session_id,
                events,
                last,
            } = part
            else {
                panic!("not a part")
            };
            assert_eq!(session_id, "s1");
            assert_eq!(*last, i + 1 == parts.len());
            whole.extend(events.iter().cloned());
        }
        whole.extend(reply.transcript);
        assert_eq!(whole, transcript);
    }

    #[test]
    fn a_short_transcript_is_one_reply() {
        let lines = attach_lines(Attach {
            id: 1,
            session_id: "s1".into(),
            session: SessionInfo::default(),
            transcript: vec![text(10)],
        });
        assert_eq!(lines.len(), 1);
        let message: ServerMessage = serde_json::from_str(&lines[0]).unwrap();
        let ServerMessage::Ok { result, .. } = message else {
            panic!()
        };
        assert_eq!(result["more"], false);
        assert_eq!(result["transcript"][0]["text"], "x".repeat(10));
        let empty = attach_lines(Attach {
            id: 2,
            session_id: "s1".into(),
            session: SessionInfo::default(),
            transcript: Vec::new(),
        });
        assert_eq!(empty.len(), 1);
    }

    #[test]
    fn a_huge_event_is_cut_to_fit() {
        let huge = Event::ToolResult {
            id: "t1".into(),
            output: "y".repeat(20 * 1024 * 1024),
            is_error: false,
        };
        let cut = events::fit(huge);
        assert!(events::size(&cut) <= events::MAX_EVENT);
        let Event::ToolResult { output, .. } = cut else {
            panic!("{cut:?}")
        };
        assert!(output.starts_with("yyy") && output.ends_with("more bytes cut]"));
        let small = text(5);
        assert_eq!(events::fit(small.clone()), small);
    }
}
