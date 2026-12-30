//! The traits a backend implements, and the helpers that make a line
//! parser a stream parser.

use crate::rpc::RpcResponse;
use crate::{BackendEvent, EventBody, Line, LineBuffer, codes};

/// What a parser needs to know about the session it reads.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ParserOptions {
    /// How full the resumed chat's context was: reported until the backend
    /// says otherwise.
    pub context_tokens: u64,
    /// The time to use instead of the wall clock (Unix ms), for tests.
    pub now_ms: Option<u64>,
    /// The backend's own id of the session being resumed (a thread or
    /// session id), when known before the stream says it.
    pub session_id: Option<String>,
}

/// Bytes from a backend in, normalized events out.
pub trait StreamParser: Send {
    /// Events from the next bytes of the backend's output, however split.
    fn feed(&mut self, bytes: &[u8]) -> Vec<BackendEvent>;
    /// The output ended: events of a last line without a newline.
    fn finish(&mut self) -> Vec<BackendEvent>;
    /// Lines the parser must have written back to the backend since the
    /// last call (answers it makes itself, such as refusals).
    fn take_replies(&mut self) -> Vec<String> {
        Vec::new()
    }
    /// Replies to H7's own JSON-RPC requests read since the last call, in
    /// order, for Plan 6B to match to what it sent. None is dropped.
    fn take_responses(&mut self) -> Vec<RpcResponse> {
        Vec::new()
    }
}

/// A parser of whole lines; [`Lines`] makes it a [`StreamParser`].
pub trait LineHandler: Send {
    fn line(&mut self, line: &str) -> Vec<BackendEvent>;
    /// The stream ended.
    fn end(&mut self) -> Vec<BackendEvent> {
        Vec::new()
    }
    fn take_replies(&mut self) -> Vec<String> {
        Vec::new()
    }
    fn take_responses(&mut self) -> Vec<RpcResponse> {
        Vec::new()
    }
}

/// Whether `body`, of the main agent with no turn open, starts a turn. A
/// notice that says why a turn failed or stopped does too: it belongs
/// inside the turn it ends, even a turn with no content.
pub fn opens_turn(body: &EventBody) -> bool {
    matches!(
        body,
        EventBody::TextDelta { .. }
            | EventBody::Text { .. }
            | EventBody::ThinkingStarted
            | EventBody::ThinkingDelta { .. }
            | EventBody::Thinking { .. }
            | EventBody::ToolCall { .. }
            | EventBody::ToolOutput { .. }
            | EventBody::ToolResult { .. }
            | EventBody::Usage { .. }
            | EventBody::ApprovalNeeded { .. }
            | EventBody::Question { .. }
            | EventBody::TurnEnded { .. }
    ) || matches!(
        body,
        EventBody::Notice { code: Some(code), .. }
            if code == codes::TURN_FAILED || code == codes::TURN_STOPPED
    )
}

/// Adds a `TurnStarted` before the first main-agent event of each turn
/// (backends rarely say a turn began) and drops a second one.
#[derive(Debug, Default)]
pub struct TurnGate {
    open: bool,
}

impl TurnGate {
    pub fn is_open(&self) -> bool {
        self.open
    }

    pub fn pass(&mut self, events: Vec<BackendEvent>) -> Vec<BackendEvent> {
        let mut out = Vec::with_capacity(events.len() + 1);
        for event in events {
            if event.agent.is_none() {
                if matches!(event.body, EventBody::TurnStarted) {
                    if !self.open {
                        self.open = true;
                        out.push(event);
                    }
                    continue;
                }
                if !self.open && opens_turn(&event.body) {
                    self.open = true;
                    out.push(BackendEvent::main(EventBody::TurnStarted));
                }
                if matches!(event.body, EventBody::TurnEnded { .. }) {
                    self.open = false;
                }
            }
            out.push(event);
        }
        out
    }
}

/// A [`LineHandler`] as a [`StreamParser`]: frames lines, reports an
/// oversized line as a coded warning and adds turn starts.
#[derive(Debug)]
pub struct Lines<H> {
    buf: LineBuffer,
    gate: TurnGate,
    handler: H,
}

impl<H: LineHandler> Lines<H> {
    pub fn new(handler: H) -> Lines<H> {
        Lines::with_max(handler, LineBuffer::DEFAULT_MAX)
    }

    pub fn with_max(handler: H, max_line: usize) -> Lines<H> {
        Lines {
            buf: LineBuffer::new(max_line),
            gate: TurnGate::default(),
            handler,
        }
    }

    pub fn handler(&self) -> &H {
        &self.handler
    }

    pub fn handler_mut(&mut self) -> &mut H {
        &mut self.handler
    }

    /// The backend was given the next prompt, so a turn begins, whenever it
    /// says something.
    pub fn turn_begins(&mut self) -> Vec<BackendEvent> {
        self.gate
            .pass(vec![BackendEvent::main(EventBody::TurnStarted)])
    }

    fn one(&mut self, line: Line) -> Vec<BackendEvent> {
        match line {
            Line::Text(text) => self.handler.line(&text),
            Line::TooLong { len } => vec![BackendEvent::main(EventBody::warn(
                codes::BAD_LINE,
                format!("skipped a line of {len} bytes from the backend: over the line limit"),
            ))],
        }
    }
}

impl<H: LineHandler> StreamParser for Lines<H> {
    fn feed(&mut self, bytes: &[u8]) -> Vec<BackendEvent> {
        let mut events = Vec::new();
        for line in self.buf.push(bytes) {
            events.extend(self.one(line));
        }
        self.gate.pass(events)
    }

    fn finish(&mut self) -> Vec<BackendEvent> {
        let mut events = Vec::new();
        if let Some(line) = self.buf.finish() {
            events.extend(self.one(line));
        }
        events.extend(self.handler.end());
        self.gate.pass(events)
    }

    fn take_replies(&mut self) -> Vec<String> {
        self.handler.take_replies()
    }

    fn take_responses(&mut self) -> Vec<RpcResponse> {
        self.handler.take_responses()
    }
}

/// One backend: what its backend.toml declares and how its output is
/// parsed. Plan 6B adds how it runs.
pub trait Backend: Send + Sync {
    fn manifest(&self) -> &crate::BackendManifest;
    fn id(&self) -> &str {
        &self.manifest().backend.id
    }
    /// A parser for one session's output; `None` for a backend whose
    /// events come from an SDK stream instead of bytes (the API backend).
    fn parser(&self, options: &ParserOptions) -> Option<Box<dyn StreamParser>>;
}

/// Feeds `bytes` to `parser` in pieces of `chunk` bytes, then ends it.
pub fn replay(parser: &mut dyn StreamParser, bytes: &[u8], chunk: usize) -> Vec<BackendEvent> {
    let mut events = Vec::new();
    for piece in bytes.chunks(chunk.max(1)) {
        events.extend(parser.feed(piece));
    }
    events.extend(parser.finish());
    events
}
