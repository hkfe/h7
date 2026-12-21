//! JSON-RPC over an agent's stdin and stdout, one message per line.
//! Either side can make a request while waiting for a reply.

use std::collections::HashMap;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::sync::mpsc::{self, Receiver, Sender, SyncSender, TrySendError};
use std::sync::{Arc, Mutex, Weak};
use std::thread;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// The agent's requests and notifications. Replies go straight to the
/// receiver returned by [`Peer::request`].
#[derive(Debug, Clone, PartialEq)]
pub enum Incoming {
    Request {
        id: Id,
        method: String,
        params: Value,
    },
    Notification {
        method: String,
        params: Value,
    },
}

/// A request id, echoed unchanged in the reply.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Id {
    Num(i64),
    Str(String),
}

/// A failed request.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct RpcError {
    pub code: i64,
    pub message: String,
    pub data: Option<Value>,
}

impl RpcError {
    fn closed() -> Self {
        Self {
            code: -32000,
            message: "connection closed".into(),
            data: None,
        }
    }
}

/// The wire format and buffer limits for a connection.
#[derive(Debug, Clone, Copy)]
pub struct Options {
    /// Codex leaves out `jsonrpc`. Both forms are always read.
    pub omit_version: bool,
    /// How many bytes to keep per input line, excluding the line ending.
    pub max_line: usize,
    /// How many messages may wait for the writer.
    pub queue: usize,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            omit_version: false,
            max_line: 16 * 1024 * 1024,
            queue: 64,
        }
    }
}

type Reply = Result<Value, RpcError>;

#[derive(Default)]
struct Pending {
    last_id: i64,
    replies: HashMap<i64, Sender<Reply>>,
}

/// A handle to both sides of the connection. Only these handles keep the
/// writer open, so dropping the last one closes the agent's stdin.
/// Sends return [`io::ErrorKind::WouldBlock`] if the writer's queue is full.
#[derive(Clone)]
pub struct Peer {
    outgoing: Arc<Mutex<Option<SyncSender<Value>>>>,
    /// Taken when the reader stops or the writer fails.
    pending: Arc<Mutex<Option<Pending>>>,
    /// When the writer began the message it is writing now, if any.
    writing: Arc<Mutex<Option<Instant>>>,
}

/// Workers keep pending replies alive without keeping the writer open.
#[derive(Clone)]
struct WeakPeer {
    outgoing: Weak<Mutex<Option<SyncSender<Value>>>>,
    pending: Arc<Mutex<Option<Pending>>>,
    writing: Arc<Mutex<Option<Instant>>>,
}

impl WeakPeer {
    fn upgrade(&self) -> Option<Peer> {
        Some(Peer {
            outgoing: self.outgoing.upgrade()?,
            pending: Arc::clone(&self.pending),
            writing: Arc::clone(&self.writing),
        })
    }

    fn disconnect(&self) {
        let waiting = {
            // Use the same lock order as request so a caller that sees a
            // closed connection can no longer enqueue messages either.
            let mut pending = self.pending.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(peer) = self.upgrade() {
                peer.close();
            }
            pending.take()
        };
        if let Some(waiting) = waiting {
            for reply in waiting.replies.into_values() {
                let _ = reply.send(Err(RpcError::closed()));
            }
        }
    }
}

impl Peer {
    /// Starts a reader and a writer, usually on a child's stdout and stdin.
    /// The driver must drain the unbounded [`Incoming`] channel.
    /// Dropping a request's reply receiver leaves the request registered
    /// until the agent answers or the connection closes.
    pub fn start<R: Read + Send + 'static, W: Write + Send + 'static>(
        reader: R,
        writer: W,
        options: Options,
    ) -> (Self, Receiver<Incoming>) {
        let (outgoing, queue) = mpsc::sync_channel(options.queue);
        let (incoming, receiver) = mpsc::channel();
        let peer = Self {
            outgoing: Arc::new(Mutex::new(Some(outgoing))),
            pending: Arc::new(Mutex::new(Some(Pending::default()))),
            writing: Arc::new(Mutex::new(None)),
        };
        let read_peer = WeakPeer {
            outgoing: Arc::downgrade(&peer.outgoing),
            pending: Arc::clone(&peer.pending),
            writing: Arc::clone(&peer.writing),
        };
        let write_peer = read_peer.clone();
        thread::spawn(move || write_messages(writer, queue, options.omit_version, &write_peer));
        thread::spawn(move || {
            let _ = read_messages(reader, options.max_line, &incoming, &read_peer);
            read_peer.disconnect();
        });
        (peer, receiver)
    }

    /// Queues a request without waiting for the agent to read or answer it.
    /// Once the reader stops or the writer fails, the receiver already
    /// holds a connection error.
    pub fn request(&self, method: &str, params: Value) -> io::Result<Receiver<Reply>> {
        let (reply, receiver) = mpsc::channel();
        let mut pending = self.pending.lock().unwrap_or_else(|e| e.into_inner());
        let Some(pending) = pending.as_mut() else {
            let _ = reply.send(Err(RpcError::closed()));
            return Ok(receiver);
        };
        let id = pending
            .last_id
            .checked_add(1)
            .ok_or_else(|| io::Error::other("out of request ids"))?;
        let mut message = call(method, params);
        message["id"] = id.into();
        // An immediate reply or a writer failure waits for registration
        // under the same lock. A failed send leaves nothing pending.
        self.send(message)?;
        pending.last_id = id;
        pending.replies.insert(id, reply);
        Ok(receiver)
    }

    /// Sends a message that needs no reply.
    pub fn notify(&self, method: &str, params: Value) -> io::Result<()> {
        self.send(call(method, params))
    }

    /// Answers the agent's request.
    pub fn respond(&self, id: &Id, result: Value) -> io::Result<()> {
        let mut message = json!({"id": id});
        message["result"] = result;
        self.send(message)
    }

    /// Answers the agent's request with an error.
    pub fn respond_error(&self, id: &Id, code: i64, message: &str) -> io::Result<()> {
        self.send(json!({"id": id, "error": {"code": code, "message": message}}))
    }

    /// Closes the writer for all handles once it has sent the queued messages.
    /// Replies can still arrive.
    pub fn close(&self) {
        *self.outgoing.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }

    /// How long the writer has been waiting for the agent to take the
    /// message it is writing, or `None` while it is idle. An agent that
    /// stopped reading its input leaves this growing once its pipe is full.
    pub fn writing_for(&self) -> Option<Duration> {
        self.writing
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .map(|since| since.elapsed())
    }

    fn send(&self, message: Value) -> io::Result<()> {
        let closed = || io::Error::new(io::ErrorKind::BrokenPipe, "writer closed");
        let outgoing = self.outgoing.lock().unwrap_or_else(|e| e.into_inner());
        match outgoing.as_ref().ok_or_else(closed)?.try_send(message) {
            Ok(()) => Ok(()),
            Err(TrySendError::Disconnected(_)) => Err(closed()),
            Err(TrySendError::Full(_)) => Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "writer queue full",
            )),
        }
    }
}

fn call(method: &str, params: Value) -> Value {
    let mut message = json!({"method": method});
    message["params"] = params;
    message
}

fn write_messages(
    mut writer: impl Write,
    queue: Receiver<Value>,
    omit_version: bool,
    peer: &WeakPeer,
) {
    for mut message in queue {
        if !omit_version && let Value::Object(fields) = &mut message {
            fields.insert("jsonrpc".into(), "2.0".into());
            if fields.get("params").is_some_and(Value::is_null) {
                fields.remove("params");
            }
        }
        let mut line = message.to_string();
        line.push('\n');
        let writing = |since| *peer.writing.lock().unwrap_or_else(|e| e.into_inner()) = since;
        writing(Some(Instant::now()));
        let written = writer.write_all(line.as_bytes()).is_ok() && writer.flush().is_ok();
        writing(None);
        if !written {
            peer.disconnect();
            return;
        }
    }
}

fn read_messages(
    reader: impl Read,
    max_line: usize,
    incoming: &Sender<Incoming>,
    peer: &WeakPeer,
) -> io::Result<()> {
    let mut reader = BufReader::new(reader);
    let mut bytes = Vec::new();
    // Leave room for CRLF. Discard the rest of a long line without storing it.
    let limit = (max_line as u64).saturating_add(2);
    loop {
        bytes.clear();
        let n = reader.by_ref().take(limit).read_until(b'\n', &mut bytes)?;
        if n == 0 {
            return Ok(());
        }
        if bytes.ends_with(b"\n") {
            bytes.pop();
        } else if n as u64 == limit {
            reader.skip_until(b'\n')?;
            continue;
        }
        if bytes.ends_with(b"\r") {
            bytes.pop();
        }
        if bytes.is_empty() || bytes.len() > max_line {
            continue;
        }
        match parse(&bytes) {
            Some(Message::Incoming(message)) => {
                if let Err(mpsc::SendError(Incoming::Request { id, .. })) = incoming.send(message)
                    && let Some(peer) = peer.upgrade()
                {
                    let _ = peer.respond_error(&id, -32601, "no handler");
                }
            }
            Some(Message::Response(id, reply)) => {
                let sender = peer
                    .pending
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .as_mut()
                    .and_then(|p| p.replies.remove(&id));
                if let Some(sender) = sender {
                    let _ = sender.send(reply);
                }
            }
            None => {}
        }
    }
}

enum Message {
    Incoming(Incoming),
    Response(i64, Reply),
}

fn parse(bytes: &[u8]) -> Option<Message> {
    let Value::Object(mut fields) = serde_json::from_str(&String::from_utf8_lossy(bytes)).ok()?
    else {
        return None;
    };
    if let Some(method) = fields.remove("method") {
        let Value::String(method) = method else {
            return None;
        };
        let params = fields.remove("params").unwrap_or_default();
        let incoming = match fields.remove("id") {
            Some(id) => Incoming::Request {
                id: serde_json::from_value(id).ok()?,
                method,
                params,
            },
            None => Incoming::Notification { method, params },
        };
        return Some(Message::Incoming(incoming));
    }
    // Only our own requests get replies, and their ids are always numbers.
    let id = fields.get("id")?.as_i64()?;
    let reply = match fields.remove("error") {
        // A malformed error still answers the request.
        Some(error) => Err(RpcError::deserialize(&error).unwrap_or_else(|_| RpcError {
            code: -32603,
            message: error.to_string(),
            data: None,
        })),
        None => Ok(fields.remove("result")?),
    };
    Some(Message::Response(id, reply))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;
    use std::sync::Condvar;
    use std::sync::mpsc::RecvTimeoutError;
    use std::time::Duration;

    const WAIT: Duration = Duration::from_secs(3);

    fn receive<T>(receiver: &Receiver<T>) -> T {
        receiver.recv_timeout(WAIT).unwrap()
    }

    #[derive(Default)]
    struct Buffer {
        bytes: VecDeque<u8>,
        closed: bool,
    }

    #[derive(Default)]
    struct Pipe {
        buffer: Mutex<Buffer>,
        ready: Condvar,
    }

    struct PipeReader(Arc<Pipe>);
    struct PipeWriter(Arc<Pipe>);

    fn pipe() -> (PipeReader, PipeWriter) {
        let pipe = Arc::new(Pipe::default());
        (PipeReader(Arc::clone(&pipe)), PipeWriter(pipe))
    }

    impl Read for PipeReader {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            let pipe = &self.0;
            let buffer = pipe.buffer.lock().unwrap();
            let mut buffer = pipe
                .ready
                .wait_while(buffer, |b| b.bytes.is_empty() && !b.closed)
                .unwrap();
            buffer.bytes.read(buf)
        }
    }

    impl Write for PipeWriter {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.0.buffer.lock().unwrap().bytes.extend(buf);
            self.0.ready.notify_one();
            Ok(buf.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    impl Drop for PipeWriter {
        fn drop(&mut self) {
            self.0.buffer.lock().unwrap().closed = true;
            self.0.ready.notify_one();
        }
    }

    impl PipeWriter {
        fn send(&mut self, message: Value) {
            writeln!(self, "{message}").unwrap();
        }
    }

    /// Read the peer's output on a thread so the test can time out.
    fn start(options: Options) -> (Peer, Receiver<Incoming>, PipeWriter, Receiver<Value>) {
        let (reader, input) = pipe();
        let (output, writer) = pipe();
        let (peer, incoming) = Peer::start(reader, writer, options);
        let (tx, written) = mpsc::channel();
        thread::spawn(move || {
            for line in BufReader::new(output).lines() {
                let message = serde_json::from_str(&line.unwrap()).unwrap();
                if tx.send(message).is_err() {
                    break;
                }
            }
        });
        (peer, incoming, input, written)
    }

    #[test]
    fn both_wire_formats_accept_replies_with_or_without_a_version() {
        for omit_version in [false, true] {
            let (peer, _, mut input, written) = start(Options {
                omit_version,
                ..Options::default()
            });
            let first = peer.request("init", json!({"name": "h7"})).unwrap();
            let second = peer.clone().request("list", Value::Null).unwrap();
            peer.notify("ready", json!({})).unwrap();
            peer.respond(&Id::Str("a".into()), json!(true)).unwrap();
            peer.respond_error(&Id::Num(7), -32601, "unknown").unwrap();
            for mut expected in [
                json!({"id": 1, "method": "init", "params": {"name": "h7"}}),
                if omit_version {
                    json!({"id": 2, "method": "list", "params": null})
                } else {
                    json!({"id": 2, "method": "list"})
                },
                json!({"method": "ready", "params": {}}),
                json!({"id": "a", "result": true}),
                json!({"id": 7, "error": {"code": -32601, "message": "unknown"}}),
            ] {
                if !omit_version {
                    expected["jsonrpc"] = "2.0".into();
                }
                assert_eq!(receive(&written), expected);
            }
            input.send(json!({"jsonrpc": "2.0", "id": 2, "result": []}));
            input.send(json!({"id": 1, "result": null}));
            assert_eq!(receive(&first), Ok(Value::Null));
            assert_eq!(receive(&second), Ok(json!([])));
        }
    }

    #[test]
    fn versioned_notifications_omit_null_params() {
        let (peer, _, _input, written) = start(Options::default());
        peer.notify("ready", Value::Null).unwrap();
        assert_eq!(
            receive(&written),
            json!({"jsonrpc": "2.0", "method": "ready"})
        );
    }

    #[test]
    fn requests_get_a_no_handler_error_when_incoming_is_dropped() {
        let (_peer, incoming, mut input, written) = start(Options::default());
        drop(incoming);
        input.send(json!({"method": "log"}));
        input.send(json!({"id": "a", "method": "approve"}));
        assert_eq!(
            receive(&written),
            json!({
                "jsonrpc": "2.0",
                "id": "a",
                "error": {"code": -32601, "message": "no handler"}
            })
        );
    }

    #[test]
    fn the_agent_can_ask_a_question_while_our_request_is_pending() {
        let (peer, incoming, mut input, written) = start(Options::default());
        let reply = peer.request("run", json!({})).unwrap();
        assert_eq!(receive(&written)["id"], 1);
        // The same id can be in use in both directions.
        input.send(json!({"id": 1, "method": "approve", "params": ["edit"]}));
        let Incoming::Request { id, method, params } = receive(&incoming) else {
            panic!("expected a request");
        };
        assert_eq!(id, Id::Num(1));
        assert_eq!(method, "approve");
        assert_eq!(params, json!(["edit"]));
        peer.respond(&id, json!(true)).unwrap();
        assert_eq!(
            receive(&written),
            json!({"jsonrpc": "2.0", "id": 1, "result": true})
        );
        input.send(json!({"id": 1, "result": "done"}));
        assert_eq!(receive(&reply), Ok(json!("done")));
    }

    #[test]
    fn unknown_ids_are_ignored_and_errors_keep_their_data() {
        let (peer, incoming, mut input, _) = start(Options::default());
        let reply = peer.request("run", Value::Null).unwrap();
        input.send(json!({"id": 99, "result": "unknown"}));
        input.send(json!({"id": "1", "result": "different id"}));
        input.send(json!({"id": 1, "error": {"code": -1, "message": "busy", "data": [5]}}));
        assert_eq!(
            receive(&reply),
            Err(RpcError {
                code: -1,
                message: "busy".into(),
                data: Some(json!([5])),
            })
        );
        drop(input);
        assert_eq!(
            incoming.recv_timeout(WAIT),
            Err(RecvTimeoutError::Disconnected)
        );
    }

    #[test]
    fn skips_bad_lines_and_batches_then_reads_a_line_at_the_limit() {
        let (reader, mut input) = pipe();
        let options = Options {
            max_line: br#"{"method":"next"}"#.len(),
            ..Options::default()
        };
        let (_peer, incoming) = Peer::start(reader, io::sink(), options);
        input
            .write_all(b"\n\r\njunk\n[{\"method\":\"x\"}]\n")
            .unwrap();
        input.write_all(&[b' '; 32 * 1024]).unwrap();
        input.write_all(b"{\"method\":\"tail\"}\n").unwrap();
        input.write_all(b"{\"method\":\"large\"}\n").unwrap();
        input.write_all(b"{\"method\":\"next\"}\r\n").unwrap();
        assert_eq!(
            receive(&incoming),
            Incoming::Notification {
                method: "next".into(),
                params: Value::Null,
            }
        );
    }

    #[test]
    fn bad_utf8_is_replaced_in_the_message() {
        let (reader, mut input) = pipe();
        let (_peer, incoming) = Peer::start(reader, io::sink(), Options::default());
        input
            .write_all(b"{\"id\":\"a\",\"method\":\"log\",\"params\":\"bad\xff\"}\n")
            .unwrap();
        assert_eq!(
            receive(&incoming),
            Incoming::Request {
                id: Id::Str("a".into()),
                method: "log".into(),
                params: json!("bad\u{fffd}"),
            }
        );
    }

    #[test]
    fn eof_fails_pending_and_later_requests() {
        let (reader, input) = pipe();
        let (peer, incoming) = Peer::start(reader, io::sink(), Options::default());
        let first = peer.request("first", Value::Null).unwrap();
        let second = peer.request("second", Value::Null).unwrap();
        drop(input);
        assert_eq!(
            incoming.recv_timeout(WAIT),
            Err(RecvTimeoutError::Disconnected)
        );
        let later = peer.request("later", Value::Null).unwrap();
        for reply in [first, second, later] {
            assert_eq!(
                reply.try_recv().unwrap(),
                Err(RpcError {
                    code: -32000,
                    message: "connection closed".into(),
                    data: None,
                })
            );
        }
        assert_eq!(
            peer.notify("late", Value::Null).unwrap_err().kind(),
            io::ErrorKind::BrokenPipe
        );
    }

    #[test]
    fn a_read_error_also_fails_pending_requests() {
        struct Broken;
        impl Read for Broken {
            fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
                Err(io::ErrorKind::ConnectionReset.into())
            }
        }

        let (reader, input) = pipe();
        let (peer, incoming) = Peer::start(reader.chain(Broken), io::sink(), Options::default());
        let reply = peer.request("run", Value::Null).unwrap();
        drop(input);
        assert_eq!(receive(&reply), Err(RpcError::closed()));
        assert_eq!(
            incoming.recv_timeout(WAIT),
            Err(RecvTimeoutError::Disconnected)
        );
    }

    #[test]
    fn writer_failure_fails_pending_and_later_requests_while_stdout_is_open() {
        struct BrokenAfterFirst {
            flushed: bool,
            fail_on_flush: bool,
        }

        impl Write for BrokenAfterFirst {
            fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
                if self.flushed && !self.fail_on_flush {
                    return Err(io::ErrorKind::BrokenPipe.into());
                }
                Ok(buf.len())
            }

            fn flush(&mut self) -> io::Result<()> {
                if self.flushed && self.fail_on_flush {
                    return Err(io::ErrorKind::BrokenPipe.into());
                }
                self.flushed = true;
                Ok(())
            }
        }

        for fail_on_flush in [false, true] {
            let (reader, _input) = pipe();
            let writer = BrokenAfterFirst {
                flushed: false,
                fail_on_flush,
            };
            let (peer, _) = Peer::start(reader, writer, Options::default());
            let first = peer.request("first", Value::Null).unwrap();
            let second = peer.request("second", Value::Null).unwrap();
            assert_eq!(receive(&first), Err(RpcError::closed()));
            assert_eq!(receive(&second), Err(RpcError::closed()));
            let later = peer.request("later", Value::Null).unwrap();
            assert_eq!(later.try_recv().unwrap(), Err(RpcError::closed()));
            assert_eq!(
                peer.notify("late", Value::Null).unwrap_err().kind(),
                io::ErrorKind::BrokenPipe
            );
        }
    }

    #[test]
    fn dropping_the_last_peer_closes_the_writer_but_keeps_pending_replies() {
        let (peer, _, mut input, written) = start(Options::default());
        let reply = peer.request("last", Value::Null).unwrap();
        drop(peer);
        assert_eq!(receive(&written)["id"], 1);
        assert_eq!(
            written.recv_timeout(WAIT),
            Err(RecvTimeoutError::Disconnected)
        );
        input.send(json!({"id": 1, "result": 42}));
        assert_eq!(receive(&reply), Ok(json!(42)));
    }

    #[test]
    fn close_drains_the_writer_and_keeps_reading_replies() {
        let (peer, _, mut input, written) = start(Options::default());
        let reply = peer.request("last", Value::Null).unwrap();
        peer.clone().close();
        assert_eq!(receive(&written)["id"], 1);
        assert_eq!(
            written.recv_timeout(WAIT),
            Err(RecvTimeoutError::Disconnected)
        );
        assert_eq!(
            peer.notify("late", Value::Null).unwrap_err().kind(),
            io::ErrorKind::BrokenPipe
        );
        input.send(json!({"id": 1, "result": 42}));
        assert_eq!(receive(&reply), Ok(json!(42)));
    }

    struct StalledWriter {
        started: Sender<()>,
        release: Receiver<()>,
    }

    impl Write for StalledWriter {
        fn write(&mut self, _: &[u8]) -> io::Result<usize> {
            self.started.send(()).unwrap();
            let _ = self.release.recv_timeout(WAIT);
            Err(io::ErrorKind::BrokenPipe.into())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn a_full_queue_never_waits_for_the_writer() {
        let (reader, _input) = pipe();
        let (started, writing) = mpsc::channel();
        let (resume, release) = mpsc::channel();
        let options = Options {
            queue: 1,
            ..Options::default()
        };
        let (peer, _) = Peer::start(reader, StalledWriter { started, release }, options);
        peer.notify("writing", Value::Null).unwrap();
        receive(&writing);
        peer.notify("queued", Value::Null).unwrap();
        let id = Id::Num(1);
        for error in [
            peer.request("run", Value::Null).unwrap_err(),
            peer.notify("ready", Value::Null).unwrap_err(),
            peer.respond(&id, Value::Null).unwrap_err(),
            peer.respond_error(&id, -1, "busy").unwrap_err(),
        ] {
            assert_eq!(error.kind(), io::ErrorKind::WouldBlock);
        }
        let pending = peer.pending.lock().unwrap();
        assert!(pending.as_ref().unwrap().replies.is_empty());
        drop(resume);
    }

    #[test]
    fn writing_for_measures_only_a_write_in_progress() {
        let (reader, _input) = pipe();
        let (started, writing) = mpsc::channel();
        let (resume, release) = mpsc::channel();
        let (peer, _) = Peer::start(
            reader,
            StalledWriter { started, release },
            Options::default(),
        );
        assert_eq!(peer.writing_for(), None);
        peer.notify("stuck", Value::Null).unwrap();
        receive(&writing);
        thread::sleep(Duration::from_millis(50));
        assert!(peer.writing_for().unwrap() >= Duration::from_millis(50));
        // The write fails once released, and the writer is idle again.
        drop(resume);
        idle(&peer);

        let (peer, _, _input, written) = start(Options::default());
        peer.notify("quick", Value::Null).unwrap();
        receive(&written);
        idle(&peer);
    }

    fn idle(peer: &Peer) {
        let since = Instant::now();
        while peer.writing_for().is_some() {
            assert!(since.elapsed() < WAIT, "the writer never went idle");
            thread::sleep(Duration::from_millis(5));
        }
    }
}
