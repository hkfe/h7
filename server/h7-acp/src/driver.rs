//! One running ACP agent: the handshake, its session, its turns and its
//! permission requests, over [`Peer`].
//!
//! A thread of its own (the pump) owns the [`Mapper`]: it starts the
//! session, turns every notification into events, and ends each turn when
//! its `session/prompt` answer comes, after the updates sent before it.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::io::{self, Read, Write};
use std::process::Child;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender, TryRecvError};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant};

use h7_backend::rpc::{Id, Incoming, Options, Peer, RpcError};
use h7_backend::tree::Tree;
use h7_backend::{Approval, Driver, Event, Image, Launch};
use serde_json::{Value, json};

use crate::map::{self, Mapper, PermissionOption};

/// How long the agent gets to answer `initialize` and start the session.
const START: Duration = Duration::from_secs(60);

/// How long a stopped agent gets to exit before it is killed.
const GRACE: Duration = Duration::from_secs(1);

/// How often the pump checks for a turn's end while no update comes.
const TICK: Duration = Duration::from_millis(20);

type Reply = Result<Value, RpcError>;

#[derive(Default)]
struct Shared {
    session_id: Option<String>,
    /// Prompts sent before the session existed, in order.
    queued: Vec<Value>,
    /// Open permission requests: H7's request id to the agent's request id
    /// and the options it offered.
    permissions: HashMap<String, (Id, Vec<PermissionOption>)>,
    /// A model and mode chosen before the session existed.
    model: Option<String>,
    mode: Option<String>,
    /// The agent is gone or never started: nothing more is sent.
    closed: bool,
}

/// A running ACP agent.
pub struct AcpDriver {
    peer: Peer,
    shared: Arc<Mutex<Shared>>,
    events: Sender<Event>,
    /// Each prompt's answer, for the pump to end its turn.
    turns: Sender<Receiver<Reply>>,
    child: Option<(Child, Tree)>,
}

/// What the pump needs to start the session.
struct Start {
    launch: Launch,
    /// The agent's name, for messages.
    name: String,
    stderr: Arc<Mutex<String>>,
}

impl AcpDriver {
    /// Drives the agent whose stdout is `reader` and stdin is `writer`;
    /// `child` is its process, stopped with the driver. Events arrive on
    /// the receiver and end with [`Event::Ended`].
    pub fn over<R: Read + Send + 'static, W: Write + Send + 'static>(
        reader: R,
        writer: W,
        launch: &Launch,
        name: &str,
        child: Option<(Child, Tree)>,
        stderr: Arc<Mutex<String>>,
    ) -> (AcpDriver, Receiver<Event>) {
        let (peer, incoming) = Peer::start(reader, writer, Options::default());
        let (events, receiver) = mpsc::channel();
        let (turns, turn_replies) = mpsc::channel();
        let shared = Arc::new(Mutex::new(Shared::default()));
        let start = Start {
            launch: launch.clone(),
            name: name.into(),
            stderr,
        };
        let pump = Pump {
            peer: peer.clone(),
            shared: Arc::clone(&shared),
            events: events.clone(),
            mapper: Mapper::new(),
        };
        thread::spawn(move || pump.run(start, incoming, turn_replies));
        (
            AcpDriver {
                peer,
                shared,
                events,
                turns,
                child,
            },
            receiver,
        )
    }

    fn shared(&self) -> MutexGuard<'_, Shared> {
        lock(&self.shared)
    }

    fn emit(&self, event: Event) {
        let _ = self.events.send(event);
    }
}

fn lock(shared: &Mutex<Shared>) -> MutexGuard<'_, Shared> {
    shared.lock().unwrap_or_else(|p| p.into_inner())
}

fn gone() -> io::Error {
    io::Error::new(io::ErrorKind::BrokenPipe, "the agent has exited")
}

/// The id as H7 names the request: `acp-<id>`.
fn request_id(id: &Id) -> String {
    match id {
        Id::Num(n) => format!("acp-{n}"),
        Id::Str(s) => format!("acp-{s}"),
    }
}

/// A user message as ACP prompt content: the images, then the text.
fn prompt(text: &str, images: &[Image]) -> Value {
    let mut blocks: Vec<Value> = (images.iter())
        .map(|i| json!({"type": "image", "mimeType": i.media_type, "data": i.data}))
        .collect();
    blocks.push(json!({"type": "text", "text": text}));
    Value::Array(blocks)
}

impl Driver for AcpDriver {
    fn send(&mut self, text: &str, images: &[Image]) -> io::Result<()> {
        let content = prompt(text, images);
        let mut shared = self.shared();
        if shared.closed {
            return Err(gone());
        }
        let Some(session_id) = shared.session_id.clone() else {
            // Sent by the pump once the session exists.
            shared.queued.push(content);
            return Ok(());
        };
        let reply = self.peer.request(
            "session/prompt",
            json!({"sessionId": session_id, "prompt": content}),
        )?;
        drop(shared);
        self.turns.send(reply).map_err(|_| gone())
    }

    fn approve(
        &mut self,
        request_id: &str,
        _input: &Value,
        approval: Approval,
        then_mode: Option<&str>,
    ) -> io::Result<()> {
        let allow = !matches!(approval, Approval::Deny(_));
        {
            let mut shared = self.shared();
            let (id, options) = shared.permissions.get(request_id).ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::NotFound,
                    format!("no open request {request_id}"),
                )
            })?;
            let option = map::pick_option(options, allow).ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::Unsupported,
                    "the agent offers no one-time answer of that kind",
                )
            })?;
            self.peer.respond(
                id,
                json!({"outcome": {"outcome": "selected", "optionId": option}}),
            )?;
            // Gone only once the answer is on its way.
            shared.permissions.remove(request_id);
        }
        if let Some(mode) = then_mode.filter(|_| allow) {
            self.set_mode(mode)?;
        }
        Ok(())
    }

    fn answer(
        &mut self,
        _request_id: &str,
        _input: &Value,
        _answers: &BTreeMap<String, String>,
    ) -> io::Result<()> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "ACP agents ask no questions",
        ))
    }

    /// `session/cancel`; every open permission request is answered
    /// `cancelled`, as the protocol asks.
    fn interrupt(&mut self) -> io::Result<()> {
        let (session_id, open) = {
            let mut shared = self.shared();
            let open: Vec<(String, Id)> = (shared.permissions.drain())
                .map(|(request, (id, _))| (request, id))
                .collect();
            (shared.session_id.clone(), open)
        };
        let Some(session_id) = session_id else {
            return Ok(());
        };
        self.peer
            .notify("session/cancel", json!({"sessionId": session_id}))?;
        for (request_id, id) in open {
            let _ = self
                .peer
                .respond(&id, json!({"outcome": {"outcome": "cancelled"}}));
            self.emit(Event::ApprovalCancelled { request_id });
        }
        Ok(())
    }

    fn set_model(&mut self, model: &str) -> io::Result<()> {
        let mut shared = self.shared();
        match shared.session_id.clone() {
            Some(session_id) => {
                // Unstable in ACP: an agent without it answers an error,
                // which nothing waits for.
                self.peer.request(
                    "session/set_model",
                    json!({"sessionId": session_id, "modelId": model}),
                )?;
            }
            None => shared.model = Some(model.into()),
        }
        drop(shared);
        self.emit(Event::ModelChanged {
            model: model.into(),
        });
        Ok(())
    }

    fn set_mode(&mut self, mode: &str) -> io::Result<()> {
        let mut shared = self.shared();
        match shared.session_id.clone() {
            // The agent confirms with `current_mode_update`.
            Some(session_id) => {
                self.peer.request(
                    "session/set_mode",
                    json!({"sessionId": session_id, "modeId": mode}),
                )?;
            }
            None => {
                shared.mode = Some(mode.into());
                drop(shared);
                self.emit(Event::ModeChanged { mode: mode.into() });
            }
        }
        Ok(())
    }

    fn set_stall_timeout(&mut self, _stall: Duration) {
        // The peer never waits for the agent: a full queue is an error.
    }

    fn stop(self: Box<Self>) {
        self.stop_within(GRACE);
    }

    fn stop_within(mut self: Box<Self>, grace: Duration) -> bool {
        self.peer.close();
        match self.child.take() {
            Some((child, tree)) => reap(child, &tree, grace),
            None => false,
        }
    }
}

impl Drop for AcpDriver {
    /// Closes the agent's input; it gets a moment to exit, then is
    /// stopped, on a thread of its own.
    fn drop(&mut self) {
        self.peer.close();
        if let Some((child, tree)) = self.child.take() {
            thread::spawn(move || reap(child, &tree, GRACE));
        }
    }
}

/// Waits up to `grace` for `child` to exit, then kills it and what it
/// started. True if it had to be killed.
fn reap(mut child: Child, tree: &Tree, grace: Duration) -> bool {
    let deadline = Instant::now() + grace;
    loop {
        match child.try_wait() {
            Ok(Some(_)) => {
                // What it started goes too.
                tree.kill();
                return false;
            }
            Ok(None) if Instant::now() < deadline => thread::sleep(Duration::from_millis(10)),
            _ => {
                tree.kill();
                let _ = child.kill();
                let _ = child.wait();
                return true;
            }
        }
    }
}

struct Pump {
    peer: Peer,
    shared: Arc<Mutex<Shared>>,
    events: Sender<Event>,
    mapper: Mapper,
}

impl Pump {
    fn emit(&self, event: Event) {
        let _ = self.events.send(event);
    }

    fn emit_all(&self, events: Vec<Event>) {
        for event in events {
            self.emit(event);
        }
    }

    fn run(mut self, start: Start, incoming: Receiver<Incoming>, turns: Receiver<Receiver<Reply>>) {
        let mut active: VecDeque<Receiver<Reply>> = VecDeque::new();
        if let Err(why) = self.start(&start, &incoming, &mut active) {
            self.end(&start, Some(why));
            return;
        }
        loop {
            while let Ok(turn) = turns.try_recv() {
                active.push_back(turn);
            }
            match incoming.recv_timeout(TICK) {
                Ok(message) => self.handle(message),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => {
                    for _ in active.drain(..) {
                        let ended = self.mapper.end_turn("the agent exited");
                        self.emit_all(ended);
                        self.turn_ended(true);
                    }
                    self.end(&start, None);
                    return;
                }
            }
            let answered = match active.front().map(Receiver::try_recv) {
                Some(Ok(reply)) => Some(reply),
                Some(Err(TryRecvError::Disconnected)) => Some(Err(RpcError {
                    code: -32000,
                    message: "connection closed".into(),
                    data: None,
                })),
                Some(Err(TryRecvError::Empty)) | None => None,
            };
            if let Some(reply) = answered {
                active.pop_front();
                // The updates the agent sent before its answer come first.
                while let Ok(message) = incoming.try_recv() {
                    self.handle(message);
                }
                self.finish_turn(reply);
            }
        }
    }

    /// `initialize`, then `session/load` or `session/new`; then the
    /// prompts sent meanwhile.
    fn start(
        &mut self,
        start: &Start,
        incoming: &Receiver<Incoming>,
        active: &mut VecDeque<Receiver<Reply>>,
    ) -> Result<(), String> {
        let launch = &start.launch;
        let init = wait(self.peer.request(
            "initialize",
            json!({
                "protocolVersion": 1,
                // H7 is not an editor: the agent uses its own file and
                // shell tools in the thread's folder.
                "clientCapabilities": {
                    "fs": {"readTextFile": false, "writeTextFile": false},
                    "terminal": false
                },
                "clientInfo": {"name": "h7", "title": "H7", "version": env!("CARGO_PKG_VERSION")}
            }),
        ))
        .map_err(|e| format!("{} did not start: {e}", start.name))?;
        let can_load = init["agentCapabilities"]["loadSession"].as_bool() == Some(true);
        let needs_login = (init["authMethods"].as_array()).is_some_and(|m| !m.is_empty());
        let cwd = launch.cwd.display().to_string();
        let (session_id, result) = match &launch.resume {
            Some(id) if can_load && !launch.fork => {
                let result = wait(self.peer.request(
                    "session/load",
                    json!({"sessionId": id, "cwd": cwd, "mcpServers": []}),
                ))
                .map_err(|e| format!("{} could not resume the chat: {e}", start.name))?;
                // The replayed chat: H7 holds it already.
                while let Ok(message) = incoming.try_recv() {
                    match message {
                        Incoming::Notification { method, .. } if method == "session/update" => {}
                        other => self.handle(other),
                    }
                }
                (id.clone(), result)
            }
            resume => {
                if resume.is_some() {
                    self.emit(Event::Notice {
                        text: format!("{} cannot resume a chat: this is a new one.", start.name),
                    });
                }
                let result = wait(
                    self.peer
                        .request("session/new", json!({"cwd": cwd, "mcpServers": []})),
                )
                .map_err(|e| {
                    if needs_login {
                        format!(
                            "{} needs a login: run it once in a terminal ({e})",
                            start.name
                        )
                    } else {
                        format!("{} could not start a session: {e}", start.name)
                    }
                })?;
                let id = result["sessionId"]
                    .as_str()
                    .ok_or_else(|| format!("{} gave no session id", start.name))?;
                (id.to_string(), result)
            }
        };
        let mode = (result["modes"]["currentModeId"].as_str()).unwrap_or("default");
        self.emit(Event::Started {
            session_id: session_id.clone(),
            model: (result["models"]["currentModelId"].as_str())
                .unwrap_or_default()
                .into(),
            cwd,
            permission_mode: mode.into(),
            tools: Vec::new(),
            mcp_servers: Vec::new(),
            slash_commands: Vec::new(),
        });
        let mut shared = lock(&self.shared);
        shared.session_id = Some(session_id.clone());
        let wanted_mode = shared.mode.take().or_else(|| launch.mode.clone());
        if let Some(wanted) = wanted_mode.filter(|m| m != mode) {
            let _ = self.peer.request(
                "session/set_mode",
                json!({"sessionId": session_id, "modeId": wanted}),
            );
        }
        if let Some(model) = shared.model.take().or_else(|| launch.model.clone()) {
            let _ = self.peer.request(
                "session/set_model",
                json!({"sessionId": session_id, "modelId": model}),
            );
        }
        // Under the lock: a message sent now waits until these are out.
        for content in std::mem::take(&mut shared.queued) {
            let reply = self
                .peer
                .request(
                    "session/prompt",
                    json!({"sessionId": session_id, "prompt": content}),
                )
                .map_err(|e| e.to_string())?;
            active.push_back(reply);
        }
        Ok(())
    }

    fn handle(&mut self, message: Incoming) {
        match message {
            Incoming::Notification { method, params } => {
                if method == "session/update" {
                    let events = self.mapper.update(&params["update"]);
                    self.emit_all(events);
                }
            }
            Incoming::Request { id, method, params } => {
                if method == "session/request_permission" {
                    let flushed = self.mapper.flush();
                    self.emit_all(flushed);
                    let (tool, input) = map::permission_tool(&params["toolCall"]);
                    let request = request_id(&id);
                    let options = map::permission_options(&params);
                    lock(&self.shared)
                        .permissions
                        .insert(request.clone(), (id, options));
                    self.emit(Event::ApprovalNeeded {
                        request_id: request,
                        tool,
                        input,
                        tool_use_id: params["toolCall"]["toolCallId"].as_str().map(String::from),
                    });
                } else {
                    // H7 offered no client file system or terminal.
                    let _ = self.peer.respond_error(&id, -32601, "not supported by H7");
                }
            }
        }
    }

    fn finish_turn(&mut self, reply: Reply) {
        let (reason, failed) = match &reply {
            Ok(result) => (
                result["stopReason"]
                    .as_str()
                    .unwrap_or("end_turn")
                    .to_string(),
                false,
            ),
            Err(error) => (error.message.clone(), true),
        };
        let ended = self.mapper.end_turn(&reason);
        self.emit_all(ended);
        if failed {
            self.emit(Event::Notice {
                text: format!("The turn failed: {reason}"),
            });
        } else if reason == "refusal" || reason == "max_tokens" || reason == "max_turn_requests" {
            self.emit(Event::Notice {
                text: format!("The turn stopped: {reason}"),
            });
        }
        self.turn_ended(failed);
    }

    fn turn_ended(&self, is_error: bool) {
        self.emit(Event::TurnEnded {
            usage: json!({}),
            context_tokens: 0,
            context_window: 0,
            cost_usd: 0.0,
            duration_ms: 0,
            is_error,
        });
    }

    fn end(&self, start: &Start, why: Option<String>) {
        {
            let mut shared = lock(&self.shared);
            shared.closed = true;
            shared.permissions.clear();
        }
        self.peer.close();
        let tail = start.stderr.lock().map(|s| s.clone()).unwrap_or_default();
        let mut reason = why.unwrap_or_else(|| format!("{} exited", start.name));
        if !tail.is_empty() {
            reason = format!("{reason}: {tail}");
        }
        self.emit(Event::Ended { reason });
    }
}

/// The answer to a request, within [`START`].
fn wait(request: io::Result<Receiver<Reply>>) -> Result<Value, String> {
    let reply = request.map_err(|e| e.to_string())?;
    match reply.recv_timeout(START) {
        Ok(Ok(result)) => Ok(result),
        Ok(Err(error)) => Err(error.message),
        Err(RecvTimeoutError::Timeout) => Err("no answer in 60 seconds".into()),
        Err(RecvTimeoutError::Disconnected) => Err("connection closed".into()),
    }
}
