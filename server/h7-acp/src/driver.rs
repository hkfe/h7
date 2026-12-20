//! One running ACP agent: the handshake, its session, its turns and its
//! permission requests, over [`Peer`].
//!
//! A thread of its own (the pump) owns the [`Mapper`] and the turns: it
//! starts the session, sends one prompt at a time, turns every update into
//! events, and ends each turn when its `session/prompt` answer comes,
//! after the updates the agent sent before it.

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

/// How often the pump looks for a turn's end or a prompt to send while
/// no update comes.
const TICK: Duration = Duration::from_millis(20);

type Reply = Result<Value, RpcError>;

#[derive(Default)]
struct Shared {
    session_id: Option<String>,
    /// Prompts not sent yet, in order: the pump sends one when the turn
    /// before it ended.
    queued: VecDeque<Value>,
    /// Open permission requests: H7's request id to the agent's request id
    /// and the options it offered.
    permissions: HashMap<String, (Id, Vec<PermissionOption>)>,
    /// A model and mode chosen before the session existed.
    model: Option<String>,
    mode: Option<String>,
    /// An interrupt came while a prompt was being sent: the pump cancels
    /// the turn it starts.
    cancel: bool,
    /// Prompts an interrupt dropped: the pump ends their turns once the
    /// running one ended, so turns end in order.
    dropped: usize,
    /// The agent is gone or never started: nothing more is sent.
    closed: bool,
}

/// A running ACP agent.
pub struct AcpDriver {
    peer: Peer,
    shared: Arc<Mutex<Shared>>,
    events: Sender<Event>,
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
            session_id: String::new(),
        };
        thread::spawn(move || pump.run(start, incoming));
        (
            AcpDriver {
                peer,
                shared,
                events,
                child,
            },
            receiver,
        )
    }

    fn shared(&self) -> MutexGuard<'_, Shared> {
        lock(&self.shared)
    }
}

fn lock(shared: &Mutex<Shared>) -> MutexGuard<'_, Shared> {
    shared.lock().unwrap_or_else(|p| p.into_inner())
}

fn gone() -> io::Error {
    io::Error::new(io::ErrorKind::BrokenPipe, "the agent has exited")
}

/// The id as H7 names the request: `acp-n<number>` or `acp-s<string>`,
/// so a number and a string never share a name.
fn request_id(id: &Id) -> String {
    match id {
        Id::Num(n) => format!("acp-n{n}"),
        Id::Str(s) => format!("acp-s{s}"),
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
    /// Queued for the pump, which sends it once the session exists and the
    /// turn before it ended.
    fn send(&mut self, text: &str, images: &[Image]) -> io::Result<()> {
        let mut shared = self.shared();
        if shared.closed {
            return Err(gone());
        }
        shared.queued.push_back(prompt(text, images));
        Ok(())
    }

    fn approve(
        &mut self,
        request_id: &str,
        _input: &Value,
        approval: Approval,
        then_mode: Option<&str>,
    ) -> io::Result<()> {
        let allow = match approval {
            Approval::Allow => true,
            Approval::Deny(_) => false,
            // ACP runs the tool as the agent asked: an edited input would
            // be ignored, so it is refused, not allowed.
            Approval::AllowEdited(_) => {
                return Err(io::Error::new(
                    io::ErrorKind::Unsupported,
                    "this agent cannot run a tool with changed input",
                ));
            }
        };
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
                    if allow {
                        "the agent offers no one-time allow: deny it, or interrupt"
                    } else {
                        "the agent offers no one-time reject: interrupt to cancel it"
                    },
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

    /// Drops the prompts not sent yet, and `session/cancel`s the running
    /// turn: every open permission request is answered `cancelled`, as the
    /// protocol asks.
    fn interrupt(&mut self) -> io::Result<()> {
        let (session_id, open) = {
            let mut shared = self.shared();
            let open: Vec<(String, Id)> = (shared.permissions.drain())
                .map(|(request, (id, _))| (request, id))
                .collect();
            shared.dropped += shared.queued.len();
            shared.queued.clear();
            shared.cancel = true;
            (shared.session_id.clone(), open)
        };
        // Every open request is answered, even before the session exists.
        for (request_id, id) in open {
            let _ = self
                .peer
                .respond(&id, json!({"outcome": {"outcome": "cancelled"}}));
            let _ = self.events.send(Event::ApprovalCancelled { request_id });
        }
        let Some(session_id) = session_id else {
            return Ok(());
        };
        self.peer
            .notify("session/cancel", json!({"sessionId": session_id}))
    }

    fn set_model(&mut self, model: &str) -> io::Result<()> {
        let mut shared = self.shared();
        if shared.closed {
            return Err(gone());
        }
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
        let _ = self.events.send(Event::ModelChanged {
            model: model.into(),
        });
        Ok(())
    }

    fn set_mode(&mut self, mode: &str) -> io::Result<()> {
        let mut shared = self.shared();
        if shared.closed {
            return Err(gone());
        }
        match shared.session_id.clone() {
            // The agent confirms with `current_mode_update`.
            Some(session_id) => {
                self.peer.request(
                    "session/set_mode",
                    json!({"sessionId": session_id, "modeId": mode}),
                )?;
            }
            None => shared.mode = Some(mode.into()),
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

fn turn_ended(is_error: bool) -> Event {
    Event::TurnEnded {
        usage: json!({}),
        context_tokens: 0,
        context_window: 0,
        cost_usd: 0.0,
        duration_ms: 0,
        is_error,
    }
}

struct Pump {
    peer: Peer,
    shared: Arc<Mutex<Shared>>,
    events: Sender<Event>,
    mapper: Mapper,
    session_id: String,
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

    fn run(mut self, start: Start, incoming: Receiver<Incoming>) {
        if let Err(why) = self.start(&start, &incoming) {
            self.end(&start, Some(why));
            return;
        }
        // The prompt whose turn runs.
        let mut active: Option<Receiver<Reply>> = None;
        loop {
            if active.is_none() {
                let dropped = std::mem::take(&mut lock(&self.shared).dropped);
                for _ in 0..dropped {
                    self.emit(Event::Notice {
                        text: "Interrupted before it was sent.".into(),
                    });
                    self.emit(turn_ended(false));
                }
                match self.next_prompt() {
                    Ok(next) => active = next,
                    Err(why) => {
                        self.emit(Event::Notice {
                            text: format!("The message was not sent: {why}"),
                        });
                        self.emit(turn_ended(true));
                    }
                }
            }
            match incoming.recv_timeout(TICK) {
                Ok(message) => self.handle(message),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => {
                    if let Some(reply) = active.take() {
                        // An answer that came before the end still counts.
                        let reply = reply.try_recv().unwrap_or_else(|_| Err(closed()));
                        self.finish_turn(reply);
                    }
                    self.end(&start, None);
                    return;
                }
            }
            let answered = match active.as_ref().map(Receiver::try_recv) {
                Some(Ok(reply)) => Some(reply),
                Some(Err(TryRecvError::Disconnected)) => Some(Err(closed())),
                Some(Err(TryRecvError::Empty)) | None => None,
            };
            if let Some(reply) = answered {
                active = None;
                // The updates the agent sent before its answer come first.
                while let Ok(message) = incoming.try_recv() {
                    self.handle(message);
                }
                self.finish_turn(reply);
            }
        }
    }

    /// Sends the first queued prompt, if any.
    fn next_prompt(&mut self) -> io::Result<Option<Receiver<Reply>>> {
        let mut shared = lock(&self.shared);
        let Some(content) = shared.queued.pop_front() else {
            return Ok(None);
        };
        shared.cancel = false;
        let reply = self.peer.request(
            "session/prompt",
            json!({"sessionId": self.session_id, "prompt": content}),
        )?;
        Ok(Some(reply))
    }

    /// `initialize`, then `session/load` or `session/new`.
    fn start(&mut self, start: &Start, incoming: &Receiver<Incoming>) -> Result<(), String> {
        let launch = &start.launch;
        let init = self
            .wait(
                incoming,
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
            )
            .map_err(|e| format!("{} did not start: {}", start.name, e.message))?;
        if init["protocolVersion"].as_u64() != Some(1) {
            return Err(format!(
                "{} speaks ACP version {}; H7 speaks 1",
                start.name, init["protocolVersion"]
            ));
        }
        let can_load = init["agentCapabilities"]["loadSession"].as_bool() == Some(true);
        let cwd = launch.cwd.display().to_string();
        let (session_id, result) = match &launch.resume {
            Some(id) if can_load && !launch.fork => {
                // The replayed chat is not shown: H7 holds it already.
                self.session_id = id.clone();
                let result = self
                    .wait_replaying(
                        incoming,
                        "session/load",
                        json!({"sessionId": id, "cwd": cwd, "mcpServers": []}),
                    )
                    .map_err(|e| {
                        format!("{} could not resume the chat: {}", start.name, e.message)
                    })?;
                (id.clone(), result)
            }
            resume => {
                if resume.is_some() {
                    self.emit(Event::Notice {
                        text: format!("{} cannot resume a chat: this is a new one.", start.name),
                    });
                }
                let result = self
                    .wait(
                        incoming,
                        "session/new",
                        json!({"cwd": cwd, "mcpServers": []}),
                    )
                    .map_err(|e| {
                        // ACP's error for a missing login (-32000 is also
                        // what a closed connection or a timeout gives).
                        let lost =
                            e.message == "connection closed" || e.message.starts_with("no answer");
                        if !lost && (e.code == -32000 || e.message.to_lowercase().contains("auth"))
                        {
                            format!(
                                "{} needs a login: run it once in a terminal ({})",
                                start.name, e.message
                            )
                        } else {
                            format!("{} could not start a session: {}", start.name, e.message)
                        }
                    })?;
                let id = result["sessionId"]
                    .as_str()
                    .ok_or_else(|| format!("{} gave no session id", start.name))?;
                (id.to_string(), result)
            }
        };
        self.session_id = session_id.clone();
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
        let (wanted_mode, wanted_model) = {
            let mut shared = lock(&self.shared);
            shared.session_id = Some(session_id.clone());
            (
                shared.mode.take().or_else(|| launch.mode.clone()),
                shared.model.take().or_else(|| launch.model.clone()),
            )
        };
        // Before any prompt: a turn must not start in another mode.
        if let Some(wanted) = wanted_mode.filter(|m| m != mode) {
            self.wait(
                incoming,
                "session/set_mode",
                json!({"sessionId": session_id, "modeId": wanted}),
            )
            .map_err(|e| format!("{} refused mode {wanted}: {}", start.name, e.message))?;
            self.emit(Event::ModeChanged { mode: wanted });
        }
        if let Some(model) = wanted_model {
            let _ = self.peer.request(
                "session/set_model",
                json!({"sessionId": session_id, "modelId": model}),
            );
        }
        Ok(())
    }

    /// The answer to request `method`, within [`START`], handling what the
    /// agent sends meanwhile.
    fn wait(&mut self, incoming: &Receiver<Incoming>, method: &str, params: Value) -> Reply {
        self.wait_with(incoming, method, params, false)
    }

    /// As [`Pump::wait`], dropping the session updates meanwhile (a replay).
    fn wait_replaying(
        &mut self,
        incoming: &Receiver<Incoming>,
        method: &str,
        params: Value,
    ) -> Reply {
        self.wait_with(incoming, method, params, true)
    }

    fn wait_with(
        &mut self,
        incoming: &Receiver<Incoming>,
        method: &str,
        params: Value,
        replaying: bool,
    ) -> Reply {
        let reply = self.peer.request(method, params).map_err(|e| RpcError {
            code: -32000,
            message: e.to_string(),
            data: None,
        })?;
        let deadline = Instant::now() + START;
        loop {
            match reply.try_recv() {
                Ok(answer) => {
                    // What the agent sent before its answer.
                    while let Ok(message) = incoming.try_recv() {
                        self.handle_starting(message, replaying);
                    }
                    return answer;
                }
                Err(TryRecvError::Disconnected) => return Err(closed()),
                Err(TryRecvError::Empty) => {}
            }
            if Instant::now() >= deadline {
                return Err(RpcError {
                    code: -32000,
                    message: "no answer in 60 seconds".into(),
                    data: None,
                });
            }
            match incoming.recv_timeout(TICK) {
                Ok(message) => self.handle_starting(message, replaying),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => {
                    // The answer may have come just before the end.
                    return reply.try_recv().unwrap_or_else(|_| Err(closed()));
                }
            }
        }
    }

    fn handle_starting(&mut self, message: Incoming, replaying: bool) {
        match message {
            Incoming::Notification { method, .. } if replaying && method == "session/update" => {}
            other => self.handle(other),
        }
    }

    /// Whether `params` are about another session than this one.
    fn foreign(&self, params: &Value) -> bool {
        params["sessionId"]
            .as_str()
            .is_some_and(|id| !self.session_id.is_empty() && id != self.session_id)
    }

    fn handle(&mut self, message: Incoming) {
        match message {
            Incoming::Notification { method, params } => {
                if method == "session/update" && !self.foreign(&params) {
                    let events = self.mapper.update(&params["update"]);
                    self.emit_all(events);
                }
            }
            Incoming::Request { id, method, params } => {
                // Before the session is known, no request is one of its own.
                if method == "session/request_permission" && self.session_id.is_empty() {
                    let _ = self
                        .peer
                        .respond(&id, json!({"outcome": {"outcome": "cancelled"}}));
                } else if method == "session/request_permission" && !self.foreign(&params) {
                    self.permission(id, &params);
                } else {
                    // H7 offered no client file system or terminal.
                    let _ = self.peer.respond_error(&id, -32601, "not supported by H7");
                }
            }
        }
    }

    fn permission(&mut self, id: Id, params: &Value) {
        let request = request_id(&id);
        let cancelled = json!({"outcome": {"outcome": "cancelled"}});
        let mut shared = lock(&self.shared);
        // A request id already open, or one during a cancel, is answered
        // `cancelled` instead of shown.
        if shared.permissions.contains_key(&request) || shared.cancel {
            drop(shared);
            let _ = self.peer.respond(&id, cancelled);
            return;
        }
        let flushed = self.mapper.flush();
        let (tool, input) = self.mapper.permission_tool(&params["toolCall"]);
        let options = map::permission_options(params);
        // Published under the lock: an interrupt sees it, and cancels it
        // after it was shown.
        shared.permissions.insert(request.clone(), (id, options));
        self.emit_all(flushed);
        self.emit(Event::ApprovalNeeded {
            request_id: request,
            tool,
            input,
            tool_use_id: params["toolCall"]["toolCallId"].as_str().map(String::from),
        });
    }

    fn finish_turn(&mut self, reply: Reply) {
        let (reason, failed) = match &reply {
            Ok(result) => match result["stopReason"].as_str() {
                Some(reason) => (reason.to_string(), false),
                None => ("no stop reason".to_string(), true),
            },
            Err(error) => (error.message.clone(), true),
        };
        // Requests of the turn the agent did not withdraw.
        let open: Vec<(String, Id)> = (lock(&self.shared).permissions.drain())
            .map(|(request, (id, _))| (request, id))
            .collect();
        for (request_id, id) in open {
            let _ = self
                .peer
                .respond(&id, json!({"outcome": {"outcome": "cancelled"}}));
            self.emit(Event::ApprovalCancelled { request_id });
        }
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
        self.emit(turn_ended(failed));
    }

    fn end(&self, start: &Start, why: Option<String>) {
        let dropped = {
            let mut shared = lock(&self.shared);
            shared.closed = true;
            shared.permissions.clear();
            let dropped = shared.queued.len() + std::mem::take(&mut shared.dropped);
            shared.queued.clear();
            dropped
        };
        for _ in 0..dropped {
            self.emit(turn_ended(true));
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

fn closed() -> RpcError {
    RpcError {
        code: -32000,
        message: "connection closed".into(),
        data: None,
    }
}
