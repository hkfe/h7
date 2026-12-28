//! Claude Code sessions for the backend runtime (Plan 6B): launch flags,
//! the initialize handshake, and inputs as stream-json lines.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

use h7_backend_contract::rpc::RpcResponse;
use h7_backend_contract::{
    Backend, BackendEvent, BackendManifest, EventBody, Lines, ParserOptions, StreamParser,
};
use h7_backend_runtime::{
    CliBackend, CliDriver, DriverError, Input, LaunchSpec, Reaction, RpcOutbox, Sent, SessionStart,
    TaintPolicy, taint,
};
use serde_json::{Value, json};

use crate::cost::TurnCosts;
use crate::keyed::AgentKeys;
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
    /// Approvals and questions the CLI is waiting on: request id to tool input.
    asks: BTreeMap<String, Value>,
    next_control: u64,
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
            lines: Lines::new(TurnCosts::new(AgentKeys::new(Parser::with_options(
                &options,
            )))),
            asks: BTreeMap::new(),
            next_control: 0,
        })
    }

    pub fn args(&self) -> Vec<String> {
        let mut args: Vec<String> = FIXED_ARGS.map(String::from).into();
        let not_default = |v: &Option<String>| v.clone().filter(|v| v != "default");
        for (flag, value) in [
            ("--resume", self.start.resume.clone()),
            ("--model", not_default(&self.start.model)),
            ("--permission-mode", self.start.mode.clone()),
            ("--effort", not_default(&self.start.effort)),
        ] {
            if let Some(value) = value {
                args.extend([flag.to_owned(), value]);
            }
        }
        if self.start.fork && self.start.resume.is_some() {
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
                _ => {}
            }
        }
    }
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

    fn hello(&mut self, _rpc: &mut RpcOutbox) -> Vec<String> {
        vec![
            self.lines
                .handler_mut()
                .inner_mut()
                .inner_mut()
                .initialize(&[]),
        ]
    }

    fn feed(&mut self, bytes: &[u8]) -> Vec<BackendEvent> {
        let events = self.lines.feed(bytes);
        self.track(&events);
        events
    }

    fn finish(&mut self) -> Vec<BackendEvent> {
        let events = self.lines.finish();
        self.track(&events);
        events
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
