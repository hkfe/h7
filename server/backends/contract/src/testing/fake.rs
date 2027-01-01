//! `fake_backend`: a backend whose output is scripted, and the [`Script`]
//! builder and [`FakeAgent`] that write that output.

use std::collections::{BTreeMap, VecDeque};

use serde_json::{Value, json};

use crate::rpc::{self, RpcId, RpcMessage, RpcParseError, RpcResponse};
use crate::{
    AgentId, Backend, BackendEvent, BackendInfo, BackendKind, BackendManifest, Capabilities,
    EventBody, HooksSpec, LineBuffer, LineHandler, Lines, ParserOptions, Question, QuestionOption,
    StreamParser, SubagentKind, SubagentStatus, ToolsSpec, TurnStatus, Usage, codes, opens_turn,
};

/// The fake backend, with the default line limit.
pub fn fake_backend() -> FakeBackend {
    FakeBackend {
        manifest: fake_manifest(),
        max_line: LineBuffer::DEFAULT_MAX,
    }
}

/// The fake's `backend.toml`: id `fake`, a CLI backend with protocol
/// `fake-jsonl`, no capabilities, models, modes, install or settings.
fn fake_manifest() -> BackendManifest {
    BackendManifest {
        backend: BackendInfo {
            id: "fake".into(),
            name: "Fake".into(),
            kind: BackendKind::Cli,
            protocol: "fake-jsonl".into(),
        },
        capabilities: Capabilities::default(),
        models: Vec::new(),
        modes: Vec::new(),
        install: None,
        accounts: None,
        settings: BTreeMap::new(),
        seed: None,
        hooks: HooksSpec::default(),
        tools: ToolsSpec::default(),
    }
}

/// A [`Backend`] whose output is the lines a [`Script`] writes. Its id is
/// `fake`; its parser is [`Lines`] over a [`FakeHandler`].
#[derive(Debug, Clone)]
pub struct FakeBackend {
    manifest: BackendManifest,
    max_line: usize,
}

impl FakeBackend {
    /// The same backend with another line limit (to test oversized lines).
    pub fn with_max_line(mut self, max_line: usize) -> FakeBackend {
        self.max_line = max_line;
        self
    }

    /// Its parser as a concrete type (what [`Backend::parser`] boxes).
    pub fn lines(&self) -> Lines<FakeHandler> {
        Lines::with_max(FakeHandler::default(), self.max_line)
    }
}

impl Backend for FakeBackend {
    fn manifest(&self) -> &BackendManifest {
        &self.manifest
    }

    fn parser(&self, _options: &ParserOptions) -> Option<Box<dyn StreamParser>> {
        Some(Box::new(self.lines()))
    }
}

/// Reads the fake's lines. Each line is one of:
/// - a serialized [`BackendEvent`], given back as is;
/// - `{"reply":"<line>"}`: `<line>` is queued for `take_replies`;
/// - `{"response":{..}}`: a JSON-RPC reply to one of H7's requests, queued
///   for `take_responses`.
///
/// Blank and whitespace-only lines are skipped. Any other line is one
/// [`codes::BAD_LINE`] warning. When the output ends
/// with a main-agent turn open, `end` fails it: a [`codes::TURN_FAILED`]
/// error notice, then `TurnEnded` with status `Failed`.
#[derive(Debug, Default)]
pub struct FakeHandler {
    open: bool,
    replies: Vec<String>,
    responses: Vec<RpcResponse>,
}

/// Why a line is not a fake line (the cause of its `BAD_LINE` warning).
#[derive(Debug, thiserror::Error)]
enum NotFakeLine {
    #[error("not an event: {0}")]
    Json(#[from] serde_json::Error),
    #[error("`reply` is not a string")]
    ReplyNotText,
    #[error("`response` is not a JSON-RPC reply")]
    NotAReply,
    #[error("`response`: {0}")]
    Rpc(#[from] RpcParseError),
}

impl FakeHandler {
    fn read(&mut self, line: &str) -> Result<Option<BackendEvent>, NotFakeLine> {
        let value: Value = serde_json::from_str(line)?;
        if let Value::Object(map) = &value
            && map.len() == 1
        {
            if let Some(reply) = map.get("reply") {
                let reply = reply.as_str().ok_or(NotFakeLine::ReplyNotText)?;
                self.replies.push(reply.to_owned());
                return Ok(None);
            }
            if let Some(response) = map.get("response") {
                return match rpc::parse(&response.to_string())? {
                    RpcMessage::Response { id, result } => {
                        self.responses.push(RpcResponse { id, result });
                        Ok(None)
                    }
                    _ => Err(NotFakeLine::NotAReply),
                };
            }
        }
        Ok(Some(serde_json::from_value(value)?))
    }

    fn track(&mut self, event: &BackendEvent) {
        if event.agent.is_some() {
            return;
        }
        match event.body {
            EventBody::TurnEnded { .. } => self.open = false,
            EventBody::TurnStarted => self.open = true,
            ref body if opens_turn(body) => self.open = true,
            _ => {}
        }
    }
}

impl LineHandler for FakeHandler {
    fn line(&mut self, line: &str) -> Vec<BackendEvent> {
        if line.trim().is_empty() {
            return Vec::new();
        }
        match self.read(line) {
            Ok(Some(event)) => {
                self.track(&event);
                vec![event]
            }
            Ok(None) => Vec::new(),
            Err(why) => vec![BackendEvent::main(
                EventBody::warn(
                    codes::BAD_LINE,
                    "skipped a line from the fake backend that is not a fake line".into(),
                )
                .with_cause(why.to_string()),
            )],
        }
    }

    fn end(&mut self) -> Vec<BackendEvent> {
        if !self.open {
            return Vec::new();
        }
        self.open = false;
        vec![
            BackendEvent::main(EventBody::error(
                codes::TURN_FAILED,
                "the fake backend's output ended mid-turn".into(),
            )),
            BackendEvent::main(turn_ended(TurnStatus::Failed)),
        ]
    }

    fn take_replies(&mut self) -> Vec<String> {
        std::mem::take(&mut self.replies)
    }

    fn take_responses(&mut self) -> Vec<RpcResponse> {
        std::mem::take(&mut self.responses)
    }
}

fn turn_ended(status: TurnStatus) -> EventBody {
    EventBody::TurnEnded {
        status,
        usage: Usage::default(),
        context_tokens: 0,
        context_window: 0,
        cost_usd: None,
        duration_ms: 0,
    }
}

/// A line that is not a fake line: one `BAD_LINE` warning.
pub const JUNK: &str = "this is not a fake line";

#[derive(Debug, Clone, PartialEq)]
enum Entry {
    Event(BackendEvent),
    Raw(String),
}

/// What the fake backend writes, built line by line. Events are the main
/// agent's unless nested in [`Script::subagent`]. `TurnStarted` need not be
/// written: [`Lines`] adds it before a turn's first event.
///
/// ```ignore
/// let bytes = Script::new()
///     .text("reading")
///     .tool_call("t1", "Read", json!({"path": "a"}))
///     .tool_result("t1", "done", false)
///     .subagent("a1", Script::new().text("hi from the child"))
///     .turn_end(TurnStatus::Completed)
///     .bytes();
/// ```
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Script {
    entries: Vec<Entry>,
}

impl Script {
    pub fn new() -> Script {
        Script::default()
    }

    /// Any event body, of the main agent.
    pub fn event(self, body: EventBody) -> Script {
        self.push(BackendEvent::main(body))
    }

    /// Any event, with its agent as given.
    pub fn agent_event(mut self, event: BackendEvent) -> Script {
        self.entries.push(Entry::Event(event));
        self
    }

    /// A finished block of text.
    pub fn text(self, text: &str) -> Script {
        self.event(EventBody::Text { text: text.into() })
    }

    /// A thinking block: its start, its text, its end.
    pub fn thinking(self, text: &str) -> Script {
        self.event(EventBody::ThinkingStarted)
            .event(EventBody::ThinkingDelta { text: text.into() })
            .event(EventBody::Thinking { text: text.into() })
    }

    pub fn tool_call(self, id: &str, name: &str, input: Value) -> Script {
        self.event(EventBody::ToolCall {
            id: id.into(),
            name: name.into(),
            input,
        })
    }

    pub fn tool_result(self, id: &str, output: &str, is_error: bool) -> Script {
        self.event(EventBody::ToolResult {
            id: id.into(),
            output: output.into(),
            is_error,
        })
    }

    /// The backend asks whether it may run `tool`.
    pub fn approval(self, request_id: &str, tool: &str, input: Value) -> Script {
        self.event(EventBody::ApprovalNeeded {
            request_id: request_id.into(),
            tool: tool.into(),
            input,
            tool_use_id: None,
        })
    }

    /// The backend asks one yes-or-no question.
    pub fn question(self, request_id: &str, question: &str) -> Script {
        let option = |label: &str| QuestionOption {
            label: label.into(),
            description: String::new(),
        };
        self.event(EventBody::Question {
            request_id: request_id.into(),
            questions: vec![Question {
                question: question.into(),
                header: String::new(),
                multi_select: false,
                options: vec![option("yes"), option("no")],
            }],
            input: Value::Null,
            tool_use_id: None,
        })
    }

    /// A subagent `id` of this script's agent: its spawn, `nested` as its
    /// events (subagents of `nested` stay its own), and its finish. Leave
    /// turn starts and ends out of `nested`: turns are the main agent's.
    pub fn subagent(mut self, id: &str, nested: Script) -> Script {
        let child = AgentId::new(id);
        self = self.event(EventBody::SubagentSpawned {
            id: child.clone(),
            kind: SubagentKind::Task,
            description: format!("subagent {id}"),
            subagent_type: None,
            background: false,
            implicit: false,
        });
        for entry in nested.entries {
            self.entries.push(match entry {
                Entry::Event(BackendEvent { agent: None, body }) => {
                    Entry::Event(BackendEvent::sub(child.clone(), body))
                }
                other => other,
            });
        }
        self.event(EventBody::SubagentFinished {
            id: child,
            status: SubagentStatus::Completed,
            result: String::new(),
        })
    }

    /// Usage of subagent `id` of this script's agent (written after its
    /// spawn, for example after [`Script::subagent`]).
    pub fn subagent_usage(self, id: &str, total_tokens: u64, duration_ms: u64) -> Script {
        self.event(EventBody::SubagentUsage {
            id: AgentId::new(id),
            total_tokens,
            duration_ms,
        })
    }

    /// Output tokens of one model message.
    pub fn usage(self, output_tokens: u64) -> Script {
        self.event(EventBody::Usage { output_tokens })
    }

    /// The turn ends with `status` (no usage, no cost).
    pub fn turn_end(self, status: TurnStatus) -> Script {
        self.event(turn_ended(status))
    }

    /// A line that is not a fake line ([`JUNK`]).
    pub fn junk(self) -> Script {
        self.raw(JUNK)
    }

    /// A line written as is (no newline in it).
    pub fn raw(mut self, line: &str) -> Script {
        self.entries.push(Entry::Raw(line.into()));
        self
    }

    /// A line the parser must write back to the backend.
    pub fn reply(self, line: &str) -> Script {
        let line = json!({ "reply": line }).to_string();
        self.raw(&line)
    }

    /// The backend's success reply to H7's request `id`.
    pub fn response_ok(self, id: RpcId, result: Value) -> Script {
        let line = json!({ "response": { "id": id, "result": result } }).to_string();
        self.raw(&line)
    }

    /// The backend's error reply to H7's request `id`.
    pub fn response_err(self, id: RpcId, code: i64, message: &str) -> Script {
        let line = json!({
            "response": { "id": id, "error": { "code": code, "message": message } }
        })
        .to_string();
        self.raw(&line)
    }

    fn push(mut self, event: BackendEvent) -> Script {
        self.entries.push(Entry::Event(event));
        self
    }

    /// The events written, in order, without the raw lines (what the fake
    /// gives back, before [`Lines`] adds turn starts).
    pub fn events(&self) -> Vec<BackendEvent> {
        self.entries
            .iter()
            .filter_map(|entry| match entry {
                Entry::Event(event) => Some(event.clone()),
                Entry::Raw(_) => None,
            })
            .collect()
    }

    /// The lines, without newlines.
    pub fn lines(&self) -> Vec<String> {
        self.entries
            .iter()
            .map(|entry| match entry {
                Entry::Event(event) => match serde_json::to_string(event) {
                    Ok(line) => line,
                    Err(error) => panic!("a scripted event does not serialize: {error}"),
                },
                Entry::Raw(line) => line.clone(),
            })
            .collect()
    }

    /// The output: each line and a `\n`.
    pub fn bytes(&self) -> Vec<u8> {
        let mut bytes = Vec::new();
        for line in self.lines() {
            bytes.extend_from_slice(line.as_bytes());
            bytes.push(b'\n');
        }
        bytes
    }
}

/// A scripted agent: it answers each user input with the next turn's
/// output, and keeps the inputs it was given.
#[derive(Debug, Clone, Default)]
pub struct FakeAgent {
    turns: VecDeque<Script>,
    inputs: Vec<String>,
}

impl FakeAgent {
    pub fn new(turns: impl IntoIterator<Item = Script>) -> FakeAgent {
        FakeAgent {
            turns: turns.into_iter().collect(),
            inputs: Vec::new(),
        }
    }

    /// The next turn's bytes; nothing once the script has run out.
    pub fn answer(&mut self, input: &str) -> Vec<u8> {
        self.inputs.push(input.to_owned());
        self.turns
            .pop_front()
            .map(|turn| turn.bytes())
            .unwrap_or_default()
    }

    /// The inputs answered so far, in order.
    pub fn inputs(&self) -> &[String] {
        &self.inputs
    }

    /// How many scripted turns are left.
    pub fn turns_left(&self) -> usize {
        self.turns.len()
    }
}
