//! Claude Code sessions for the backend runtime (Plan 6B): launch flags,
//! the initialize handshake, and inputs as stream-json lines.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::Arc;

use h7_backend_contract::rpc::RpcResponse;
use h7_backend_contract::{
    Backend, BackendEvent, BackendManifest, EventBody, Lines, ParserOptions, StreamParser, codes,
};
use h7_backend_runtime::{
    CliBackend, CliDriver, DriverError, Input, LaunchSpec, MCP_TOKEN_ENV, McpServer, Reaction,
    RpcOutbox, Sent, SessionStart, TaintPolicy, taint,
};
use serde_json::{Value, json};

use crate::cost::TurnCosts;
use crate::keyed::AgentKeys;
use crate::parse::TURN_FAILED;
use crate::{ClaudeBackend, Parser, wire};

/// The flags every session starts with: stream-json both ways, partial
/// messages, and permission prompts over stdio.
const FIXED_ARGS: [&str; 9] = [
    "-p",
    "--input-format",
    "stream-json",
    "--output-format",
    "stream-json",
    "--verbose",
    "--include-partial-messages",
    "--permission-prompt-tool",
    "stdio",
];

pub struct ClaudeDriver {
    start: SessionStart,
    program: PathBuf,
    /// The manifest's install hint, the next step when the program is missing.
    hint: Option<String>,
    /// The manifest's mode ids, to refuse an unknown mode.
    modes: Vec<String>,
    /// Ids of the manifest's bypass modes: Claude refuses them unless launched
    /// with `--dangerously-skip-permissions`.
    bypass: Vec<String>,
    /// The manifest's backend id, for `UnknownMode`.
    backend: String,
    lines: Lines<TurnCosts<AgentKeys<Parser>>>,
    /// The parser's options, for a fresh parser after a relaunch.
    options: ParserOptions,
    /// Approvals and questions the CLI is waiting on: request id to tool input.
    asks: BTreeMap<String, Value>,
    /// `PreToolUse` callbacks the CLI is waiting on: their request ids.
    prechecks: BTreeSet<String>,
    next_control: u64,
    /// It opened its chat: what it says of a missing one is no longer news.
    opened: bool,
    /// It said that it lacks the chat, and H7 passed that on.
    told_lost: bool,
    /// The chat to resume is gone: the fallback launch, a new chat, is due.
    lost: bool,
    /// This is the fallback launch, without `--resume`.
    relaunched: bool,
    /// Lines of inputs written before the chat to resume opened: the
    /// fallback launch gets them again.
    unsent: Vec<String>,
}

impl ClaudeDriver {
    pub fn new(
        manifest: &BackendManifest,
        start: &SessionStart,
    ) -> Result<ClaudeDriver, DriverError> {
        let modes: Vec<String> = manifest.modes.iter().map(|m| m.id.clone()).collect();
        let backend = manifest.backend.id.clone();
        if let Some(mode) = &start.mode {
            check_mode(&backend, &modes, mode)?;
        }
        let program = start
            .program
            .clone()
            .or_else(|| manifest.install.as_ref().map(|i| PathBuf::from(&i.program)))
            .unwrap_or_else(|| PathBuf::from("claude"));
        let options = ParserOptions {
            context_tokens: start.context_tokens,
            session_id: start.resume.clone(),
            ..ParserOptions::default()
        };
        Ok(ClaudeDriver {
            start: start.clone(),
            program,
            hint: manifest.install.as_ref().map(|i| i.hint.clone()),
            bypass: manifest
                .modes
                .iter()
                .filter(|m| m.bypass)
                .map(|m| m.id.clone())
                .collect(),
            modes,
            backend,
            lines: lines(&options),
            options,
            asks: BTreeMap::new(),
            prechecks: BTreeSet::new(),
            next_control: 0,
            opened: false,
            told_lost: false,
            lost: false,
            relaunched: false,
            unsent: Vec::new(),
        })
    }

    /// The chat this launch resumes: none for the fallback launch.
    fn resume(&self) -> Option<&String> {
        self.start.resume.as_ref().filter(|_| !self.relaunched)
    }

    pub fn args(&self) -> Vec<String> {
        self.args_with(self.resume().cloned())
    }

    fn args_with(&self, resume: Option<String>) -> Vec<String> {
        let mut args: Vec<String> = FIXED_ARGS.map(String::from).into();
        // `--mcp-config` takes every value up to the next flag, so it goes
        // before the flags, never just before `args`.
        if let Some(config) = mcp_config(&self.start) {
            args.extend(["--mcp-config".to_owned(), config]);
        }
        let not_default = |v: &Option<String>| v.clone().filter(|v| v != "default");
        for (flag, value) in [
            ("--resume", resume.clone()),
            ("--model", not_default(&self.start.model)),
            ("--permission-mode", self.start.mode.clone()),
            ("--effort", not_default(&self.start.effort)),
        ] {
            if let Some(value) = value {
                args.extend([flag.to_owned(), value]);
            }
        }
        if self.start.fork && resume.is_some() {
            args.push("--fork-session".into());
        }
        if self
            .start
            .mode
            .as_ref()
            .is_some_and(|mode| self.bypass.contains(mode))
        {
            args.push("--dangerously-skip-permissions".into());
        }
        args.extend(self.start.args.iter().cloned());
        args
    }

    fn control(&mut self, request: Value) -> Reaction {
        self.next_control += 1;
        Reaction::lines(vec![wire::control_request(
            &format!("h7-ctl-{}", self.next_control),
            request,
        )])
    }

    fn ask(&mut self, request_id: &str) -> Result<Value, DriverError> {
        self.asks
            .remove(request_id)
            .ok_or_else(|| DriverError::NoRequest(request_id.to_owned()))
    }

    /// Whether the CLI says that it does not have the chat to resume. Any
    /// other failure (a login, a folder) keeps the chat.
    fn lacks_chat(&self, said: &str) -> bool {
        let Some(id) = self.resume().filter(|_| !self.opened) else {
            return false;
        };
        let words = format!("No conversation found with session ID: {id}");
        said.split(['\n', ';']).any(|part| part.trim() == words)
    }

    /// Reads what the CLI said of its chat. `Started` says whether it
    /// resumed the one asked for. A turn that failed for want of that chat
    /// goes, and a coded warning says that a new chat follows.
    fn read_chat(&mut self, events: Vec<BackendEvent>) -> Vec<BackendEvent> {
        let mut out = Vec::with_capacity(events.len());
        for mut event in events {
            let main = event.agent.is_none();
            match &mut event.body {
                EventBody::Started { resumed, .. } => {
                    self.opened = true;
                    self.unsent.clear();
                    // A fork holds the chat it came from, as a resume does.
                    *resumed = self.start.resume.as_ref().map(|_| !self.relaunched);
                }
                EventBody::Notice {
                    code: Some(code),
                    text,
                    ..
                } if code.as_str() == codes::TURN_FAILED
                    && text
                        .strip_prefix(TURN_FAILED)
                        .is_some_and(|said| self.lacks_chat(said)) =>
                {
                    let said = text.strip_prefix(TURN_FAILED).unwrap_or_default();
                    let notice = self.lost_chat(said);
                    out.retain(|e: &BackendEvent| {
                        e.agent.is_some() || !matches!(e.body, EventBody::TurnStarted)
                    });
                    out.push(notice);
                    continue;
                }
                // The end of the turn that failed for want of the chat.
                EventBody::TurnEnded { .. } if main && self.lost && !self.opened => continue,
                _ => {}
            }
            out.push(event);
        }
        out
    }

    /// The chat to resume is gone: a new one is due.
    fn lost_chat(&mut self, said: &str) -> BackendEvent {
        self.lost = true;
        self.told_lost = true;
        let said = (said.lines().map(str::trim)).rfind(|l| !l.is_empty());
        BackendEvent::main(EventBody::warn(
            codes::SESSION_NOT_FOUND,
            format!(
                "claude could not resume the chat ({}): this is a new one.",
                said.unwrap_or_default()
            ),
        ))
    }

    /// Remembers what the CLI asks so an answer can echo its input, and forgets
    /// what it cancels.
    fn track(&mut self, events: &[BackendEvent]) {
        for event in events {
            match &event.body {
                EventBody::ApprovalNeeded {
                    request_id, input, ..
                }
                | EventBody::Question {
                    request_id, input, ..
                } => {
                    self.asks.insert(request_id.clone(), input.clone());
                }
                EventBody::ApprovalCancelled { request_id } => {
                    self.asks.remove(request_id);
                }
                EventBody::ToolPrecheck { request_id, .. } => {
                    self.prechecks.insert(request_id.clone());
                }
                _ => {}
            }
        }
    }

    /// The lines for an input.
    fn reaction(&mut self, input: Input) -> Result<Reaction, DriverError> {
        match input {
            Input::User { text, images } => Ok(Reaction::lines(vec![wire::user_message_with(
                &text, &images,
            )])),
            Input::Approval {
                request_id,
                approval,
                mode,
            } => {
                let ask = self.ask(&request_id)?;
                Ok(Reaction::lines(vec![wire::approval_setting_mode(
                    &request_id,
                    &ask,
                    &approval,
                    mode.as_deref(),
                )]))
            }
            Input::Answer {
                request_id,
                answers,
            } => {
                let ask = self.ask(&request_id)?;
                Ok(Reaction::lines(vec![wire::answer(
                    &request_id,
                    &ask,
                    &answers,
                )]))
            }
            Input::Precheck {
                request_id,
                precheck,
            } => {
                if !self.prechecks.remove(&request_id) {
                    return Err(DriverError::NoRequest(request_id));
                }
                Ok(Reaction::lines(vec![wire::precheck_answer(
                    &request_id,
                    &precheck,
                )]))
            }
            Input::Interrupt => Ok(self.control(json!({"subtype": "interrupt"}))),
            Input::SetModel { model } => {
                Ok(self.control(json!({"subtype": "set_model", "model": model})))
            }
            Input::SetMode { mode } => {
                check_mode(&self.backend, &self.modes, &mode)?;
                Ok(self.control(json!({"subtype": "set_permission_mode", "mode": mode})))
            }
            Input::SetEffort { .. } => Err(DriverError::Unsupported(
                "changing effort in a running Claude session",
            )),
            Input::ToolResult { .. } => Err(DriverError::Unsupported(
                "tool results from H7 (Claude runs its own tools)",
            )),
        }
    }
}

/// `--mcp-config` for H7's MCP endpoint (plugin API v3 14.1): one HTTP
/// server named `h7`, so a plugin tool is `mcp__h7__<plugin>_<tool>`. The
/// token stays out of the command line: Claude reads it from
/// [`MCP_TOKEN_ENV`] when it expands the header.
pub fn mcp_config(start: &SessionStart) -> Option<String> {
    let mcp = start.mcp.as_ref()?;
    let server = json!({
        "type": "http",
        "url": mcp.url,
        "headers": {"Authorization": format!("Bearer ${{{MCP_TOKEN_ENV}}}")},
    });
    let mut servers = serde_json::Map::new();
    servers.insert(McpServer::NAME.to_owned(), server);
    Some(json!({"mcpServers": servers}).to_string())
}

/// The stream parser of a session.
fn lines(options: &ParserOptions) -> Lines<TurnCosts<AgentKeys<Parser>>> {
    Lines::new(TurnCosts::new(AgentKeys::new(Parser::with_options(
        options,
    ))))
}

fn check_mode(backend: &str, modes: &[String], mode: &str) -> Result<(), DriverError> {
    if modes.is_empty() || modes.iter().any(|m| m == mode) {
        Ok(())
    } else {
        Err(DriverError::UnknownMode {
            backend: backend.to_owned(),
            mode: mode.to_owned(),
        })
    }
}

impl CliDriver for ClaudeDriver {
    fn launch(&self) -> Result<LaunchSpec, DriverError> {
        Ok(
            LaunchSpec::from_start(self.program.clone(), self.args(), &self.start)
                .with_hint(self.hint.clone()),
        )
    }

    /// Registers `PreToolUse` only: H7's hooks see every tool call
    /// before Claude decides (plugin API v3 8.6).
    fn hello(&mut self, _rpc: &mut RpcOutbox) -> Vec<String> {
        let mut lines = vec![
            self.lines
                .handler_mut()
                .inner_mut()
                .inner_mut()
                .initialize(&[wire::HookEvent::PreToolUse]),
        ];
        // The fallback launch: the inputs the lost chat never read.
        lines.append(&mut self.unsent);
        lines
    }

    fn feed(&mut self, bytes: &[u8]) -> Vec<BackendEvent> {
        let events = self.lines.feed(bytes);
        let events = self.read_chat(events);
        self.track(&events);
        events
    }

    fn finish(&mut self) -> Vec<BackendEvent> {
        let events = self.lines.finish();
        let events = self.read_chat(events);
        self.track(&events);
        events
    }

    fn exited(&mut self, stderr_tail: &str) -> Vec<BackendEvent> {
        if self.told_lost || !self.lacks_chat(stderr_tail) {
            return Vec::new();
        }
        vec![self.lost_chat(stderr_tail)]
    }

    /// A new chat, launched once when the one to resume is gone.
    fn fallback(&self) -> Option<LaunchSpec> {
        self.start.resume.as_ref()?;
        let spec = LaunchSpec::from_start(self.program.clone(), self.args_with(None), &self.start);
        Some(spec.with_hint(self.hint.clone()))
    }

    fn relaunch_due(&self) -> bool {
        self.lost && !self.relaunched
    }

    fn relaunched(&mut self) {
        self.relaunched = true;
        self.lost = false;
        self.opened = false;
        self.asks.clear();
        self.prechecks.clear();
        // A new chat: nothing of the lost one's context or ids.
        self.options.context_tokens = 0;
        self.options.session_id = None;
        self.lines = lines(&self.options);
    }

    fn take_lines(&mut self) -> Vec<String> {
        self.lines.take_replies()
    }

    fn take_responses(&mut self) -> Vec<RpcResponse> {
        self.lines.take_responses()
    }

    /// Claude answers H7's control requests in its stream; the parser reads
    /// them (the initialize answer becomes the offered models).
    fn on_response(
        &mut self,
        _sent: Sent,
        _response: RpcResponse,
        _rpc: &mut RpcOutbox,
    ) -> Reaction {
        Reaction::default()
    }

    fn input(&mut self, input: Input, _rpc: &mut RpcOutbox) -> Result<Reaction, DriverError> {
        // Kept until the chat opens, for a fallback launch: messages,
        // interrupts and changes of model or mode, in order. Answers go to
        // asks of the lost chat, so they are not kept.
        let keep = self.resume().is_some()
            && !self.opened
            && !matches!(
                input,
                Input::Approval { .. } | Input::Answer { .. } | Input::Precheck { .. }
            );
        let reaction = self.reaction(input)?;
        if keep {
            self.unsent.extend(reaction.lines.iter().cloned());
        }
        Ok(reaction)
    }
}

/// Claude's tools whose results are web content.
pub struct ClaudeTaint;

impl TaintPolicy for ClaudeTaint {
    fn tool_result(&self, tool: &str) -> u32 {
        match tool {
            "WebFetch" | "WebSearch" => taint::WEB,
            _ => taint::CLEAN,
        }
    }
}

impl CliBackend for ClaudeBackend {
    fn driver(&self, start: &SessionStart) -> Result<Box<dyn CliDriver>, DriverError> {
        Ok(Box::new(ClaudeDriver::new(Backend::manifest(self), start)?))
    }

    fn taint(&self) -> Arc<dyn TaintPolicy> {
        Arc::new(ClaudeTaint)
    }
}
