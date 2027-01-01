//! ACP agent sessions for the backend runtime (Plan 6B).

use std::collections::{BTreeMap, VecDeque};
use std::path::PathBuf;

use h7_backend_contract::rpc::{self, RpcId, RpcResponse};
use h7_backend_contract::{
    Approval, Backend, BackendEvent, BackendManifest, EventBody, LineBuffer, Lines, StreamParser,
    TurnStatus, Usage, codes,
};
use h7_backend_runtime::{
    CliBackend, CliDriver, DriverError, Input, LaunchSpec, McpServer, Reaction, RpcOutbox, Sent,
    SessionStart, session::BoxFuture,
};
use serde_json::{Value, json};

use crate::{AcpBackend, AcpParser, map};

/// Prompt ids live far above `RpcOutbox`'s: a prompt's answer is the
/// parser's (it ends the turn), and the driver sends the next queued prompt
/// from `feed`, where it has no outbox.
const PROMPT_IDS: i64 = 1_000_000_000;

#[derive(Debug, PartialEq)]
enum Phase {
    Starting,
    Loading,
    SettingMode,
    Ready,
    Refused,
}

pub struct AcpDriver {
    start: SessionStart,
    program: PathBuf,
    /// The manifest's install hint, the next step when the program is missing.
    hint: Option<String>,
    lines: Lines<AcpParser>,
    /// The bytes after the last newline: `lines` only ever sees whole lines,
    /// so replacing its parser never drops half a line.
    carry: Vec<u8>,
    phase: Phase,
    session_id: Option<String>,
    queued: VecDeque<Value>,
    running: bool,
    next_prompt_id: i64,
    pending_lines: Vec<String>,
    /// The catalog the session answer reported, held until `Started`.
    held: Vec<BackendEvent>,
    /// The preset's `[seed.windows]`: every parser gives models these.
    windows: BTreeMap<String, u64>,
    /// The agent declared HTTP MCP servers in `initialize`, so H7's
    /// endpoint can go in `session/new` and `session/load`.
    http_mcp: bool,
}

/// What the agent offers and the session chose: reported during a load too.
fn catalog(body: &EventBody) -> bool {
    matches!(
        body,
        EventBody::ModelsOffered { .. }
            | EventBody::CommandsOffered { .. }
            | EventBody::SelectionReported { .. }
    )
}

/// Whether an agent's `initialize` answer declares HTTP MCP servers
/// (`agentCapabilities.mcpCapabilities.http`). An agent that takes only
/// stdio gets no plugin tools.
pub fn takes_http_mcp(init: &Value) -> bool {
    init["agentCapabilities"]["mcpCapabilities"]["http"].as_bool() == Some(true)
}

/// H7's MCP endpoint as an ACP HTTP server named `h7` (plugin API v3
/// 14.1). The token goes over the agent's stdin, never on a command line.
pub fn mcp_server(mcp: &McpServer) -> Value {
    json!({
        "type": "http",
        "name": McpServer::NAME,
        "url": mcp.url,
        "headers": [{"name": "Authorization", "value": format!("Bearer {}", mcp.token)}],
    })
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

/// The turn of a message that never reached the agent.
fn unsent() -> [BackendEvent; 2] {
    [EventBody::TurnStarted, ended(TurnStatus::Failed)].map(BackendEvent::main)
}

fn interrupted() -> Vec<BackendEvent> {
    [
        EventBody::TurnStarted,
        EventBody::notice("Interrupted before it was sent.".into()),
        ended(TurnStatus::Interrupted),
    ]
    .into_iter()
    .map(BackendEvent::main)
    .collect()
}

impl AcpDriver {
    pub fn new(manifest: &BackendManifest, start: &SessionStart) -> Result<AcpDriver, DriverError> {
        // A preset (gemini, opencode) names its program in `[install]`.
        let installed = manifest.install.as_ref().map(|i| PathBuf::from(&i.program));
        let program =
            (start.program.clone())
                .or(installed)
                .ok_or_else(|| DriverError::Setting {
                    name: "program".into(),
                    why: "an ACP agent needs its command".into(),
                })?;
        // `[seed.windows]`, and the context of each listed model (a
        // plugin's model list adds them).
        let windows = manifest.windows();
        Ok(AcpDriver {
            start: start.clone(),
            program,
            hint: manifest
                .install
                .as_ref()
                .map(|i| i.hint.clone())
                .filter(|h| !h.is_empty()),
            lines: Lines::new(AcpParser::new(None).with_windows(windows.clone())),
            carry: Vec::new(),
            phase: Phase::Starting,
            session_id: None,
            queued: VecDeque::new(),
            running: false,
            next_prompt_id: PROMPT_IDS,
            pending_lines: Vec::new(),
            held: Vec::new(),
            windows,
            http_mcp: false,
        })
    }

    /// The `mcpServers` of a session: H7's endpoint when the start has one
    /// and the agent takes HTTP MCP, else none.
    fn mcp_servers(&self) -> Value {
        match (&self.start.mcp, self.http_mcp) {
            (Some(mcp), true) => json!([mcp_server(mcp)]),
            _ => json!([]),
        }
    }

    /// A fresh parser for session `session_id`, with the preset's windows.
    fn parser(&self, session_id: Option<String>) -> Lines<AcpParser> {
        Lines::new(AcpParser::new(session_id).with_windows(self.windows.clone()))
    }

    pub fn session_id(&self) -> Option<&str> {
        self.session_id.as_deref()
    }

    fn refuse(&mut self, why: String) -> Reaction {
        self.phase = Phase::Refused;
        self.held.clear();
        let mut events = vec![BackendEvent::main(EventBody::error(
            codes::BACKEND_ERROR,
            why,
        ))];
        // Nothing else would end the turns of the messages that wait.
        for _ in std::mem::take(&mut self.queued) {
            events.extend(unsent());
        }
        Reaction::events(events)
    }

    /// Sets the session's `model` or `mode` (`category`) to `value`:
    /// through the agent's config option of that category when it sent
    /// one (its answer reports every option again), else with the older
    /// `session/set_model` or `session/set_mode`.
    fn set_choice(
        &mut self,
        rpc: &mut RpcOutbox,
        session: &str,
        category: &str,
        value: &str,
        tag: &str,
    ) -> String {
        let parser = self.lines.handler_mut();
        if let Some(config) = parser.config_id(category) {
            let params = json!({"sessionId": session, "configId": config, "value": value});
            let (id, line) = rpc.request_tagged("session/set_config_option", params, tag);
            parser.config_option_requested(id);
            return line;
        }
        let (method, key) = if category == "model" {
            ("session/set_model", "modelId")
        } else {
            ("session/set_mode", "modeId")
        };
        rpc.request_tagged(method, json!({"sessionId": session, key: value}), tag)
            .1
    }

    fn new_session(&mut self, rpc: &mut RpcOutbox) -> String {
        let cwd = self.start.cwd.display().to_string();
        let params = json!({"cwd": cwd, "mcpServers": self.mcp_servers()});
        let (id, line) = rpc.request_tagged("session/new", params, "new");
        // Its answer lists the agent's models and options.
        self.lines.handler_mut().session_requested(id);
        line
    }

    /// The next queued prompt, if the session is ready and idle.
    fn next_prompt(&mut self) -> Option<String> {
        if self.phase != Phase::Ready || self.running {
            return None;
        }
        let prompt = self.queued.pop_front()?;
        self.next_prompt_id += 1;
        self.lines
            .handler_mut()
            .prompt_sent(RpcId::Num(self.next_prompt_id));
        self.running = true;
        let line = json!({
            "jsonrpc": "2.0", "id": self.next_prompt_id, "method": "session/prompt",
            "params": {"sessionId": self.session_id, "prompt": prompt},
        });
        Some(line.to_string())
    }

    fn session_ready(&mut self, result: &Value, rpc: &mut RpcOutbox) -> Reaction {
        let session_id = match self.phase {
            Phase::Loading => self.start.resume.clone(),
            _ => result["sessionId"].as_str().map(str::to_owned),
        };
        let Some(session_id) = session_id else {
            return self.refuse("the ACP agent gave no session id".into());
        };
        if self.phase == Phase::Loading {
            // A fresh parser: the replay's turn and mapper state go, and it
            // learns the id the `{}` reply does not carry. `lines` holds no
            // partial line (see `carry`), so nothing is lost. After
            // `session/new` the parser already took the id from the reply.
            self.lines = self.parser(Some(session_id.clone()));
            self.lines.handler_mut().knows_session(result);
        }
        self.session_id = Some(session_id.clone());
        // The current mode and model: the config options' when the agent
        // sends them (they replace the older `modes` and `models`).
        let options = result["configOptions"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        let current_of = |category: &str, older: &Value| {
            options
                .iter()
                .find(|o| o["category"] == category)
                .map_or(older, |o| &o["currentValue"])
                .as_str()
                .map(str::to_owned)
        };
        let current = current_of("mode", &result["modes"]["currentModeId"])
            .unwrap_or_else(|| "default".to_owned());
        let started = EventBody::Started {
            session_id: session_id.clone(),
            model: current_of("model", &result["models"]["currentModelId"]).unwrap_or_default(),
            cwd: self.start.cwd.display().to_string(),
            mode: current.clone(),
            tools: Vec::new(),
            mcp_servers: Vec::new(),
            slash_commands: Vec::new(),
            // Only `session/load` keeps the chat asked for: a new session,
            // a fork included, starts empty.
            resumed: (self.start.resume.as_ref()).map(|_| self.phase == Phase::Loading),
        };
        let mut reaction = Reaction::events(vec![BackendEvent::main(started)]);
        reaction.events.append(&mut self.held);
        if let Some(model) = self.start.model.clone().filter(|m| m != "default") {
            let line = self.set_choice(rpc, &session_id, "model", &model, "model");
            reaction.lines.push(line);
        }
        match self.start.mode.clone().filter(|m| *m != current) {
            Some(mode) => {
                // Before any prompt: a turn must not start in another mode.
                self.phase = Phase::SettingMode;
                let line = self.set_choice(rpc, &session_id, "mode", &mode, "start-mode");
                reaction.lines.push(line);
            }
            None => {
                self.phase = Phase::Ready;
                reaction.lines.extend(self.next_prompt());
            }
        }
        reaction
    }
}

impl CliDriver for AcpDriver {
    fn launch(&self) -> Result<LaunchSpec, DriverError> {
        Ok(
            LaunchSpec::from_start(self.program.clone(), self.start.args.clone(), &self.start)
                .with_hint(self.hint.clone()),
        )
    }

    fn jsonrpc_version(&self) -> bool {
        true
    }

    fn hello(&mut self, rpc: &mut RpcOutbox) -> Vec<String> {
        let params = json!({
            "protocolVersion": 1,
            "clientCapabilities": {"fs": {"readTextFile": false, "writeTextFile": false}, "terminal": false},
            "clientInfo": {"name": "h7", "title": "H7", "version": env!("CARGO_PKG_VERSION")},
        });
        vec![rpc.request_tagged("initialize", params, "initialize").1]
    }

    fn feed(&mut self, bytes: &[u8]) -> Vec<BackendEvent> {
        self.carry.extend_from_slice(bytes);
        let whole = match self.carry.iter().rposition(|b| *b == b'\n') {
            Some(at) => {
                let tail = self.carry.split_off(at + 1);
                std::mem::replace(&mut self.carry, tail)
            }
            // A line over the limit goes to `lines`, which reports it.
            None if self.carry.len() > LineBuffer::DEFAULT_MAX => std::mem::take(&mut self.carry),
            None => Vec::new(),
        };
        let mut events = if whole.is_empty() {
            Vec::new()
        } else {
            self.lines.feed(&whole)
        };
        if matches!(self.phase, Phase::Starting | Phase::Loading) {
            // The session answer's catalog follows `Started`; the replayed
            // chat of a load is dropped (H7 holds it already).
            let loading = self.phase == Phase::Loading;
            let mut passed = Vec::new();
            for event in events {
                if catalog(&event.body) {
                    self.held.push(event);
                } else if !loading || matches!(event.body, EventBody::Notice { .. }) {
                    passed.push(event);
                }
            }
            return passed;
        }
        if events
            .iter()
            .any(|e| e.agent.is_none() && matches!(e.body, EventBody::TurnEnded { .. }))
        {
            self.running = false;
            if let Some(line) = self.next_prompt() {
                self.pending_lines.push(line);
                events.extend(self.lines.turn_begins());
            }
        }
        events
    }

    fn finish(&mut self) -> Vec<BackendEvent> {
        let tail = std::mem::take(&mut self.carry);
        let mut events = self.lines.feed(&tail);
        events.extend(self.lines.finish());
        events
    }

    fn take_lines(&mut self) -> Vec<String> {
        let mut lines = self.lines.take_replies();
        lines.append(&mut self.pending_lines);
        lines
    }

    fn take_responses(&mut self) -> Vec<RpcResponse> {
        self.lines.take_responses()
    }

    fn on_response(&mut self, sent: Sent, response: RpcResponse, rpc: &mut RpcOutbox) -> Reaction {
        let tag = sent.tag.as_deref().unwrap_or_default();
        match (tag, response.result) {
            ("initialize", Ok(init)) => {
                if init["protocolVersion"].as_u64() != Some(1) {
                    return self.refuse(format!(
                        "the agent speaks ACP version {}; H7 speaks 1",
                        init["protocolVersion"]
                    ));
                }
                let can_load = init["agentCapabilities"]["loadSession"].as_bool() == Some(true);
                self.http_mcp = takes_http_mcp(&init);
                let mut reaction = match (self.start.resume.clone(), can_load && !self.start.fork) {
                    (Some(id), true) => {
                        self.phase = Phase::Loading;
                        let cwd = self.start.cwd.display().to_string();
                        let servers = self.mcp_servers();
                        let params = json!({"sessionId": id, "cwd": cwd, "mcpServers": servers});
                        let (id, line) = rpc.request_tagged("session/load", params, "load");
                        self.lines.handler_mut().session_requested(id);
                        Reaction::lines(vec![line])
                    }
                    (resume, _) => {
                        let mut reaction = Reaction::lines(vec![self.new_session(rpc)]);
                        if resume.is_some() {
                            reaction.events.push(BackendEvent::main(EventBody::warn(
                                codes::UNSUPPORTED,
                                "this agent cannot resume a chat: this is a new one.".into(),
                            )));
                        }
                        reaction
                    }
                };
                // H7's endpoint is HTTP only; there is no stdio shim yet
                // (plan task V2.2b).
                if self.start.mcp.is_some() && !self.http_mcp {
                    reaction.events.push(BackendEvent::main(
                        EventBody::warn(
                            codes::UNSUPPORTED,
                            "this agent takes only stdio MCP servers, so plugin tools are not \
                             available in this chat."
                                .into(),
                        )
                        .with_cause("its initialize answer has no mcpCapabilities.http"),
                    ));
                }
                reaction
            }
            ("initialize", Err(e)) => {
                self.refuse(format!("the ACP agent did not start: {}", e.message))
            }
            ("load" | "new", Ok(result)) => self.session_ready(&result, rpc),
            ("load", Err(e)) => {
                self.phase = Phase::Starting;
                // Drop whatever the failed load replayed.
                self.lines = self.parser(None);
                self.held.clear();
                Reaction {
                    events: vec![BackendEvent::main(EventBody::warn(
                        codes::BACKEND_ERROR,
                        format!(
                            "the agent could not resume the chat ({}): this is a new one.",
                            e.message
                        ),
                    ))],
                    lines: vec![self.new_session(rpc)],
                }
            }
            ("new", Err(e)) => {
                // ACP's error for a missing login (-32000 is also
                // "authentication required" in the reference agents).
                if e.code == -32000 || e.message.to_lowercase().contains("auth") {
                    self.refuse(format!(
                        "the ACP agent needs a login: run it once in a terminal ({})",
                        e.message
                    ))
                } else {
                    self.refuse(format!(
                        "the ACP agent could not start a session: {}",
                        e.message
                    ))
                }
            }
            ("start-mode", Ok(_)) => {
                self.phase = Phase::Ready;
                let mode = self.start.mode.clone().unwrap_or_default();
                let mut reaction =
                    Reaction::events(vec![BackendEvent::main(EventBody::ModeChanged { mode })]);
                reaction.lines.extend(self.next_prompt());
                reaction
            }
            ("start-mode", Err(e)) => {
                self.refuse(format!("the agent refused its mode: {}", e.message))
            }
            (_, Ok(_)) => Reaction::default(),
            (_, Err(e)) => Reaction::events(vec![BackendEvent::main(EventBody::warn(
                h7_backend_runtime::codes::RPC_ERROR,
                format!("ACP agent: {}: {}", sent.method, e.message),
            ))]),
        }
    }

    fn input(&mut self, input: Input, rpc: &mut RpcOutbox) -> Result<Reaction, DriverError> {
        if self.phase == Phase::Refused {
            return Err(DriverError::Unsupported(
                "input to a session that failed to start",
            ));
        }
        let mut reaction = match input {
            Input::User { text, images } => {
                let mut blocks: Vec<Value> = images
                    .iter()
                    .map(|i| json!({"type": "image", "mimeType": i.media_type, "data": i.data}))
                    .collect();
                blocks.push(json!({"type": "text", "text": text}));
                self.queued.push_back(Value::Array(blocks));
                Reaction::default()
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
                            "running a tool with changed input",
                        ));
                    }
                };
                let parser = self.lines.handler_mut();
                let (id, options) = parser
                    .pending(&request_id)
                    .cloned()
                    .ok_or_else(|| DriverError::NoRequest(request_id.clone()))?;
                let option = map::pick_option(&options, allow).ok_or(DriverError::Unsupported(
                    if allow {
                        "allowing once: the agent offers no one-time allow"
                    } else {
                        "rejecting once: the agent offers no one-time reject (interrupt instead)"
                    },
                ))?;
                parser.answered(&request_id);
                let outcome = json!({"outcome": {"outcome": "selected", "optionId": option}});
                let mut reaction = Reaction::lines(vec![rpc::response(&id, outcome, true)]);
                if let (true, Some(mode), Some(session)) = (allow, mode, self.session_id.clone()) {
                    let line = self.set_choice(rpc, &session, "mode", &mode, "mode");
                    reaction.lines.push(line);
                    reaction
                        .events
                        .push(BackendEvent::main(EventBody::ModeChanged { mode }));
                }
                reaction
            }
            Input::Answer { .. } => {
                return Err(DriverError::Unsupported(
                    "questions (ACP agents do not ask them)",
                ));
            }
            Input::Interrupt => {
                let dropped = std::mem::take(&mut self.queued).len();
                let mut reaction =
                    Reaction::events((0..dropped).flat_map(|_| interrupted()).collect());
                if let (true, Some(session)) = (self.running, &self.session_id) {
                    reaction
                        .lines
                        .push(rpc.notify("session/cancel", json!({"sessionId": session})));
                }
                reaction
            }
            Input::SetModel { model } => {
                let session = self.session_id.clone().ok_or(DriverError::Unsupported(
                    "changing the model before the session exists",
                ))?;
                let line = self.set_choice(rpc, &session, "model", &model, "model");
                Reaction {
                    events: vec![BackendEvent::main(EventBody::ModelChanged { model })],
                    lines: vec![line],
                }
            }
            Input::SetMode { mode } => {
                let session = self.session_id.clone().ok_or(DriverError::Unsupported(
                    "changing the mode before the session exists",
                ))?;
                let line = self.set_choice(rpc, &session, "mode", &mode, "mode");
                Reaction {
                    events: vec![BackendEvent::main(EventBody::ModeChanged { mode })],
                    lines: vec![line],
                }
            }
            Input::SetEffort { .. } => {
                return Err(DriverError::Unsupported("effort (ACP has none)"));
            }
            Input::ToolResult { .. } => {
                return Err(DriverError::Unsupported(
                    "tool results from H7 (the agent runs its own tools)",
                ));
            }
            // ACP asks no precheck: the answer names no request.
            Input::Precheck { request_id, .. } => return Err(DriverError::NoRequest(request_id)),
        };
        reaction.lines.extend(self.next_prompt());
        Ok(reaction)
    }
}

impl CliBackend for AcpBackend {
    fn prepare(&self, start: SessionStart) -> BoxFuture<'static, SessionStart> {
        self.fill_args(start)
    }

    fn driver(&self, start: &SessionStart) -> Result<Box<dyn CliDriver>, DriverError> {
        Ok(Box::new(AcpDriver::new(Backend::manifest(self), start)?))
    }
}
