//! Codex app-server sessions for the backend runtime (Plan 6B): the
//! handshake, thread start, resume and fork, turns with per-turn overrides,
//! and answers to Codex's approval requests.

use std::collections::VecDeque;
use std::path::PathBuf;

use h7_backend_contract::rpc::{self, RpcResponse};
use h7_backend_contract::{
    Approval, Backend, BackendEvent, BackendManifest, EventBody, Lines, StreamParser, TurnStatus,
    Usage, codes,
};
use h7_backend_runtime::{
    CliBackend, CliDriver, DriverError, Input, LaunchSpec, MCP_TOKEN_ENV, McpServer, Reaction,
    RpcOutbox, Sent, SessionStart,
};
use serde_json::{Map, Value, json};

use crate::{CodexBackend, CodexParser, Prompt, limits_from_read};

const REVIEWER: &str = "user";

/// The approval policy, thread sandbox and turn sandbox policy type of each
/// Codex mode, or `None` for a mode Codex does not have.
pub fn policy(mode: &str) -> Option<(&'static str, &'static str, &'static str)> {
    Some(match mode {
        "default" | "plan" => ("on-request", "read-only", "readOnly"),
        "acceptEdits" => ("on-request", "workspace-write", "workspaceWrite"),
        "bypassPermissions" => ("never", "danger-full-access", "dangerFullAccess"),
        _ => return None,
    })
}

/// Whether the sandbox Codex reports is as strict as `expected` (read-only
/// is fine for a workspace-write thread).
fn sandbox_holds(expected: &str, actual: &Value) -> bool {
    match actual["type"].as_str() {
        Some("readOnly") => {
            matches!(expected, "readOnly" | "workspaceWrite") && actual["networkAccess"] != true
        }
        kind => kind == Some(expected),
    }
}

/// How long Codex waits for one of H7's tools, in seconds. Codex's own
/// default is 60 s, but `h7.plugin_request_install` waits on the person:
/// up to 10 minutes a request, twice when they ask for the dry run, and
/// the dry runs (plugin API v3 17.5).
pub const MCP_TOOL_TIMEOUT_SECS: u64 = 1800;

/// H7's MCP endpoint as config overrides of a thread (plugin API v3
/// 14.1), given at each start, resume and fork: one streamable HTTP server
/// named `h7`, so a plugin tool is `mcp__h7__<plugin>_<tool>`. Codex reads
/// the token from [`MCP_TOKEN_ENV`], so it is never in a request.
pub fn mcp_config(start: &SessionStart) -> Option<Value> {
    let mcp = start.mcp.as_ref()?;
    let key = |field: &str| format!("mcp_servers.{}.{field}", McpServer::NAME);
    let mut config = Map::new();
    config.insert(key("url"), json!(mcp.url));
    config.insert(key("bearer_token_env_var"), json!(MCP_TOKEN_ENV));
    config.insert(key("tool_timeout_sec"), json!(MCP_TOOL_TIMEOUT_SECS));
    Some(Value::Object(config))
}

fn unknown_mode(mode: &str) -> DriverError {
    DriverError::UnknownMode {
        backend: "codex".into(),
        mode: mode.to_owned(),
    }
}

fn text(value: &Value) -> Option<String> {
    value.as_str().filter(|s| !s.is_empty()).map(str::to_owned)
}

fn ended(status: TurnStatus) -> EventBody {
    EventBody::TurnEnded {
        status,
        usage: Usage::default(),
        context_tokens: 0,
        context_window: 0,
        cost_usd: None,
        duration_ms: 0,
    }
}

fn turn_failed(why: String) -> Vec<BackendEvent> {
    [
        EventBody::TurnStarted,
        EventBody::error(codes::TURN_FAILED, why),
        ended(TurnStatus::Failed),
    ]
    .into_iter()
    .map(BackendEvent::main)
    .collect()
}

#[derive(Debug, PartialEq)]
enum Phase {
    Starting,
    Ready,
    Refused,
}

/// A `turn/start` H7 sent whose answer has not come yet. Codex can end the
/// turn before H7 reads the answer (both arrive in one chunk), so the
/// answer must not make a finished turn the running one.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Start {
    Waiting,
    /// H7 was asked to interrupt it before its id was known.
    Interrupted,
    /// Codex already ended it.
    Ended,
}

pub struct CodexDriver {
    start: SessionStart,
    program: PathBuf,
    /// The manifest's install hint, the next step when the program is missing.
    hint: Option<String>,
    lines: Lines<CodexParser>,
    phase: Phase,
    mode: String,
    thread_id: Option<String>,
    turn_id: Option<String>,
    starts: VecDeque<Start>,
    queued: Vec<Value>,
    overrides: Map<String, Value>,
    /// The model Codex marks as its default, H7's `default`, from the
    /// last whole model list the parser reported.
    default_model: Option<String>,
}

/// The turn of a message that never reached the agent.
fn unsent() -> [BackendEvent; 2] {
    [EventBody::TurnStarted, ended(TurnStatus::Failed)].map(BackendEvent::main)
}

impl CodexDriver {
    pub fn new(
        manifest: &BackendManifest,
        start: &SessionStart,
    ) -> Result<CodexDriver, DriverError> {
        let mode = start.mode.clone().unwrap_or_else(|| "default".into());
        let (approval, _, sandbox) = policy(&mode).ok_or_else(|| unknown_mode(&mode))?;
        let program = (start.program.clone())
            .or_else(|| manifest.install.as_ref().map(|i| PathBuf::from(&i.program)))
            .unwrap_or_else(|| PathBuf::from("codex"));
        let mut overrides = Map::new();
        overrides.insert("approvalPolicy".into(), json!(approval));
        overrides.insert("sandboxPolicy".into(), json!({"type": sandbox}));
        if let Some(effort) = start.effort.clone().filter(|e| e != "default") {
            overrides.insert("effort".into(), json!(effort));
        }
        // thread/resume and thread/fork take no model: it rides the first turn.
        if start.resume.is_some()
            && let Some(model) = start.model.clone().filter(|m| m != "default")
        {
            overrides.insert("model".into(), json!(model));
        }
        let mut parser = CodexParser::new(None, start.context_tokens);
        if let Some(seed) = &manifest.seed {
            parser.set_windows(seed.windows.clone());
        }
        Ok(CodexDriver {
            start: start.clone(),
            program,
            hint: (manifest.install.as_ref())
                .map(|i| i.hint.clone())
                .filter(|h| !h.is_empty()),
            lines: Lines::new(parser),
            phase: Phase::Starting,
            mode,
            thread_id: None,
            turn_id: None,
            starts: VecDeque::new(),
            queued: Vec::new(),
            overrides,
            default_model: None,
        })
    }

    pub fn args(&self) -> Vec<String> {
        let mut args = vec!["app-server".to_owned()];
        args.extend(self.start.args.iter().cloned());
        args
    }

    pub fn thread_id(&self) -> Option<&str> {
        self.thread_id.as_deref()
    }

    fn thread_params(&self) -> Value {
        let (approval, sandbox, _) =
            policy(&self.mode).unwrap_or(("on-request", "read-only", "readOnly"));
        let mut params = json!({
            "cwd": self.start.cwd.to_string_lossy(),
            "approvalPolicy": approval,
            "approvalsReviewer": REVIEWER,
            "sandbox": sandbox,
        });
        if let Some(config) = mcp_config(&self.start) {
            params["config"] = config;
        }
        params
    }

    fn new_thread(&self, rpc: &mut RpcOutbox) -> String {
        let mut params = self.thread_params();
        if let Some(model) = self.start.model.as_deref().filter(|m| *m != "default") {
            params["model"] = json!(model);
        }
        rpc.request_tagged("thread/start", params, "start").1
    }

    fn turn(&mut self, input: Value, rpc: &mut RpcOutbox) -> String {
        let mut params = self.overrides.clone();
        params.insert("threadId".into(), json!(self.thread_id));
        params.insert("input".into(), input);
        let line = rpc
            .request_tagged("turn/start", Value::Object(params), "turn")
            .1;
        self.starts.push_back(Start::Waiting);
        // Model and effort changes ride once; the mode's policy stays.
        self.overrides.remove("model");
        self.overrides.remove("effort");
        line
    }

    fn refuse(&mut self, why: String) -> Reaction {
        self.refuse_as(codes::BACKEND_ERROR, why)
    }

    fn refuse_as(&mut self, code: &str, why: String) -> Reaction {
        self.phase = Phase::Refused;
        let mut events = vec![BackendEvent::main(EventBody::error(code, why))];
        // Nothing else would end the turns of the messages that wait.
        for _ in std::mem::take(&mut self.queued) {
            events.extend(unsent());
        }
        Reaction::events(events)
    }

    /// `resumed`: whether this thread holds the chat the start asked for
    /// (unset when it asked for none).
    fn thread_ready(
        &mut self,
        result: &Value,
        resumed: Option<bool>,
        rpc: &mut RpcOutbox,
    ) -> Reaction {
        let (approval, _, expected) =
            policy(&self.mode).unwrap_or(("on-request", "read-only", "readOnly"));
        for (field, want) in [
            ("approvalPolicy", approval),
            ("approvalsReviewer", REVIEWER),
        ] {
            if result[field] != want {
                return self.refuse(format!(
                    "ending session: expected {field} {want}, got {}",
                    result[field]
                ));
            }
        }
        if !sandbox_holds(expected, &result["sandbox"]) {
            return self.refuse(format!(
                "ending session: expected sandbox {expected}, got {}",
                result["sandbox"]["type"]
            ));
        }
        let Some(id) = text(&result["thread"]["id"]) else {
            return self.refuse("codex gave no thread id".into());
        };
        self.thread_id = Some(id.clone());
        self.phase = Phase::Ready;
        let started = EventBody::Started {
            session_id: id,
            model: text(&result["model"])
                .or_else(|| self.start.model.clone())
                .unwrap_or_default(),
            cwd: text(&result["cwd"]).unwrap_or_else(|| self.start.cwd.display().to_string()),
            mode: self.mode.clone(),
            tools: Vec::new(),
            mcp_servers: Vec::new(),
            slash_commands: Vec::new(),
            resumed,
        };
        let mut lines = vec![
            rpc.request_tagged("account/rateLimits/read", Value::Null, "limits")
                .1,
            // The parser asks for the later pages and lists again when the
            // account changes; its replies come back through `take_lines`.
            self.lines.handler_mut().list_models(),
        ];
        for input in std::mem::take(&mut self.queued) {
            lines.push(self.turn(input, rpc));
        }
        Reaction {
            events: vec![BackendEvent::main(started)],
            lines,
        }
    }

    fn interrupt_line(&self, rpc: &mut RpcOutbox, turn: &str) -> String {
        rpc.request_tagged(
            "turn/interrupt",
            json!({"threadId": self.thread_id, "turnId": turn}),
            "interrupt",
        )
        .1
    }

    /// The oldest start whose answer is still to come and that Codex has not ended.
    fn open_start(&mut self) -> Option<&mut Start> {
        self.starts.iter_mut().find(|s| **s != Start::Ended)
    }

    /// Callers check the mode with [`policy`] first.
    fn set_mode(&mut self, mode: &str) -> Reaction {
        if let Some((approval, _, sandbox)) = policy(mode) {
            self.mode = mode.to_owned();
            self.overrides
                .insert("approvalPolicy".into(), json!(approval));
            self.overrides
                .insert("sandboxPolicy".into(), json!({"type": sandbox}));
        }
        Reaction::events(vec![BackendEvent::main(EventBody::ModeChanged {
            mode: mode.to_owned(),
        })])
    }
}

impl CliDriver for CodexDriver {
    fn launch(&self) -> Result<LaunchSpec, DriverError> {
        Ok(
            LaunchSpec::from_start(self.program.clone(), self.args(), &self.start)
                .with_hint(self.hint.clone()),
        )
    }

    fn hello(&mut self, rpc: &mut RpcOutbox) -> Vec<String> {
        let params = json!({
            "clientInfo": {"name": "h7", "title": "H7", "version": env!("CARGO_PKG_VERSION")},
            "capabilities": {"experimentalApi": true},
        });
        vec![rpc.request_tagged("initialize", params, "initialize").1]
    }

    fn feed(&mut self, bytes: &[u8]) -> Vec<BackendEvent> {
        let events = self.lines.feed(bytes);
        for event in &events {
            if let EventBody::ModelsOffered { models } = &event.body {
                self.default_model = models.iter().find(|m| m.is_default).map(|m| m.id.clone());
            }
            // Only the main agent's turn: mirrored children never touch it.
            if event.agent.is_none()
                && matches!(event.body, EventBody::TurnEnded { .. })
                && self.turn_id.take().is_none()
                && let Some(start) = self.open_start()
            {
                *start = Start::Ended;
            }
        }
        events
    }

    fn finish(&mut self) -> Vec<BackendEvent> {
        self.lines.finish()
    }

    fn refused(&self) -> bool {
        self.phase == Phase::Refused
    }

    fn take_lines(&mut self) -> Vec<String> {
        self.lines.take_replies()
    }

    fn take_responses(&mut self) -> Vec<RpcResponse> {
        self.lines.take_responses()
    }

    fn on_response(&mut self, sent: Sent, response: RpcResponse, rpc: &mut RpcOutbox) -> Reaction {
        let tag = sent.tag.as_deref().unwrap_or_default();
        match (tag, response.result) {
            ("initialize", Ok(_)) => {
                let initialized = rpc.notify("initialized", json!({}));
                let thread = match (&self.start.resume, self.start.fork) {
                    (Some(id), true) => {
                        let mut params = self.thread_params();
                        params["threadId"] = json!(id);
                        rpc.request_tagged("thread/fork", params, "fork").1
                    }
                    (Some(id), false) => {
                        let mut params = self.thread_params();
                        params["threadId"] = json!(id);
                        params["excludeTurns"] = json!(true);
                        rpc.request_tagged("thread/resume", params, "resume").1
                    }
                    (None, _) => self.new_thread(rpc),
                };
                Reaction::lines(vec![initialized, thread])
            }
            ("initialize", Err(e)) => self.refuse(format!("codex did not start: {}", e.message)),
            // A fork holds the chat it came from, as a resume does.
            ("resume" | "fork", Ok(result)) => self.thread_ready(&result, Some(true), rpc),
            // A new thread, also after a resume or fork that failed.
            ("start", Ok(result)) => {
                let resumed = self.start.resume.as_ref().map(|_| false);
                self.thread_ready(&result, resumed, rpc)
            }
            ("fork", Err(e)) => Reaction {
                events: vec![BackendEvent::main(EventBody::warn(
                    codes::UNSUPPORTED,
                    format!(
                        "codex cannot fork this chat ({}): this is a new one.",
                        e.message
                    ),
                ))],
                lines: vec![self.new_thread(rpc)],
            },
            ("resume", Err(e)) => Reaction {
                events: vec![BackendEvent::main(EventBody::warn(
                    codes::BACKEND_ERROR,
                    format!(
                        "codex could not resume the chat ({}): this is a new one.",
                        e.message
                    ),
                ))],
                lines: vec![self.new_thread(rpc)],
            },
            ("start", Err(e)) => {
                self.refuse(format!("codex could not start a thread: {}", e.message))
            }
            ("limits", Ok(result)) => match limits_from_read(&result) {
                Some(limits) => {
                    Reaction::events(vec![BackendEvent::main(EventBody::Limits(limits))])
                }
                None => Reaction::default(),
            },
            ("limits" | "interrupt", Err(_)) => Reaction::default(),
            ("turn", Ok(result)) => match self.starts.pop_front() {
                // Codex ended it before H7 read this answer.
                Some(Start::Ended) => Reaction::default(),
                Some(Start::Interrupted) => {
                    self.turn_id = text(&result["turn"]["id"]);
                    match self.turn_id.clone() {
                        Some(turn) => Reaction::lines(vec![self.interrupt_line(rpc, &turn)]),
                        None => Reaction::default(),
                    }
                }
                Some(Start::Waiting) | None => {
                    self.turn_id = text(&result["turn"]["id"]);
                    Reaction::default()
                }
            },
            ("turn", Err(e)) => {
                self.starts.pop_front();
                Reaction::events(turn_failed(format!(
                    "codex refused the turn: {}",
                    e.message
                )))
            }
            (_, Ok(_)) => Reaction::default(),
            (_, Err(e)) => Reaction::events(vec![BackendEvent::main(EventBody::warn(
                h7_backend_runtime::codes::RPC_ERROR,
                format!("codex: {}: {}", sent.method, e.message),
            ))]),
        }
    }

    fn input(&mut self, input: Input, rpc: &mut RpcOutbox) -> Result<Reaction, DriverError> {
        if self.phase == Phase::Refused {
            return Err(DriverError::Unsupported(
                "input to a session that failed to start",
            ));
        }
        match input {
            Input::User { text, images } => {
                let mut blocks = vec![json!({"type": "text", "text": text})];
                blocks.extend(
                    images.iter().map(|i| json!({"type": "image", "url": format!("data:{};base64,{}", i.media_type, i.data)})),
                );
                if self.thread_id.is_none() {
                    self.queued.push(Value::Array(blocks));
                    return Ok(Reaction::default());
                }
                Ok(Reaction::lines(vec![self.turn(Value::Array(blocks), rpc)]))
            }
            Input::Approval {
                request_id,
                approval,
                mode,
            } => {
                let allow = match approval {
                    Approval::Allow => true,
                    Approval::Deny(_) => false,
                    Approval::AllowEdited(_) => {
                        return Err(DriverError::Unsupported(
                            "running a command with changed input",
                        ));
                    }
                };
                if let Some(mode) = &mode
                    && policy(mode).is_none()
                {
                    return Err(unknown_mode(mode));
                }
                let mapper = self.lines.handler_mut().mapper_mut();
                let (id, prompt) = mapper
                    .pending(&request_id)
                    .cloned()
                    .ok_or_else(|| DriverError::NoRequest(request_id.clone()))?;
                let result = match prompt {
                    Prompt::Decision => {
                        json!({"decision": if allow { "accept" } else { "decline" }})
                    }
                    Prompt::Permissions(requested) => {
                        json!({"permissions": if allow { requested } else { json!({}) }, "scope": "turn"})
                    }
                    Prompt::Questions(_) if allow => {
                        return Err(DriverError::Unsupported(
                            "allowing a question (answer it instead)",
                        ));
                    }
                    Prompt::Questions(_) => json!({"answers": {}}),
                };
                mapper.answered(&request_id);
                let mut reaction = Reaction::lines(vec![rpc::response(&id, result, false)]);
                if let Some(mode) = mode.filter(|_| allow) {
                    reaction.events.extend(self.set_mode(&mode).events);
                }
                Ok(reaction)
            }
            Input::Answer {
                request_id,
                answers,
            } => {
                let mapper = self.lines.handler_mut().mapper_mut();
                let (id, prompt) = mapper
                    .pending(&request_id)
                    .cloned()
                    .ok_or_else(|| DriverError::NoRequest(request_id.clone()))?;
                let Prompt::Questions(questions) = prompt else {
                    return Err(DriverError::Unsupported(
                        "answering a request that asks no question",
                    ));
                };
                let mut by_id = Map::new();
                for (key, question) in questions {
                    if let Some(answer) = answers.get(&question) {
                        by_id.insert(key, json!({"answers": [answer]}));
                    }
                }
                mapper.answered(&request_id);
                Ok(Reaction::lines(vec![rpc::response(
                    &id,
                    json!({"answers": by_id}),
                    false,
                )]))
            }
            Input::Interrupt => {
                if self.thread_id.is_none() {
                    let dropped = std::mem::take(&mut self.queued).len();
                    let events = (0..dropped)
                        .flat_map(|_| {
                            [
                                EventBody::TurnStarted,
                                EventBody::notice("Interrupted before it was sent.".into()),
                                ended(TurnStatus::Interrupted),
                            ]
                        })
                        .map(BackendEvent::main)
                        .collect();
                    return Ok(Reaction::events(events));
                }
                if let Some(turn) = self.turn_id.clone() {
                    return Ok(Reaction::lines(vec![self.interrupt_line(rpc, &turn)]));
                }
                // The turn's id comes with the answer to its start: interrupt then.
                if let Some(start) = self.starts.iter_mut().find(|s| **s == Start::Waiting) {
                    *start = Start::Interrupted;
                }
                Ok(Reaction::default())
            }
            Input::SetModel { model } => {
                let model = if model == "default" {
                    self.default_model
                        .clone()
                        .ok_or_else(|| DriverError::Setting {
                            name: "model".into(),
                            why: "Codex has not said which model is its default: name one".into(),
                        })?
                } else {
                    model
                };
                self.overrides.insert("model".into(), json!(model));
                Ok(Reaction::events(vec![BackendEvent::main(
                    EventBody::ModelChanged { model },
                )]))
            }
            Input::SetEffort { effort } => {
                if effort == "default" {
                    self.overrides.remove("effort");
                } else {
                    self.overrides.insert("effort".into(), json!(effort));
                }
                Ok(Reaction::default())
            }
            Input::SetMode { mode } => {
                if policy(&mode).is_none() {
                    return Err(unknown_mode(&mode));
                }
                Ok(self.set_mode(&mode))
            }
            Input::ToolResult { .. } => Err(DriverError::Unsupported(
                "tool results from H7 (Codex runs its own tools)",
            )),
            // Codex asks no precheck: the answer names no request.
            Input::Precheck { request_id, .. } => Err(DriverError::NoRequest(request_id)),
        }
    }
}

impl CliBackend for CodexBackend {
    fn driver(&self, start: &SessionStart) -> Result<Box<dyn CliDriver>, DriverError> {
        Ok(Box::new(CodexDriver::new(Backend::manifest(self), start)?))
    }
}
