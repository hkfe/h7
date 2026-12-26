//! One app-server connection. Only the background threads wait for RPC
//! replies. Calls from H7 queue writes through the peer.

use std::collections::{BTreeMap, VecDeque};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::Child;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant};

use h7_backend::rpc::{Incoming, Options, Peer, RpcError};
use h7_backend::tree::Tree;
use h7_backend::{Approval, Driver, Event, Image, Launch};
use serde_json::{Map, Value, json};

use crate::Mapper;
use crate::map::{COMMAND_APPROVAL, FILE_APPROVAL, Prompt};
use crate::models;

pub(crate) const GRACE: Duration = Duration::from_secs(1);
const REVIEWER: &str = "user";

/// How long a message may wait for Codex to read it before the session is
/// taken as stuck, like Claude's `STALL`. [`Driver::set_stall_timeout`]
/// overrides it.
const STALL: Duration = Duration::from_secs(30);
/// Codex answers each of our requests (initialize, thread/start and
/// thread/resume, turn/start, turn/interrupt) within this many stall
/// timeouts, or the session is taken as stuck.
const ANSWER_STALLS: u32 = 2;
/// The reason sent with `Ended` when the writer is stuck.
const STOPPED_READING: &str = "codex stopped reading its input";

/// The driver for one running Codex chat.
pub struct CodexDriver {
    peer: Peer,
    session: Arc<Mutex<Session>>,
    child: Arc<Mutex<Option<(Child, Tree)>>>,
    /// The stall timeout in milliseconds, read by the watchdog.
    stall: Arc<AtomicU64>,
    /// The program whose models the chat learns.
    learn_into: Option<PathBuf>,
}

/// The reader and the driver agree on open prompts, the active turn and
/// the order of queued messages under this lock. Never wait for RPC here.
struct Session {
    events: Option<Sender<Event>>,
    mapper: Mapper,
    thread_id: Option<String>,
    turn_id: Option<String>,
    /// One entry per unanswered turn/start, in the reply worker's order.
    starts: VecDeque<TurnStart>,
    queued: Vec<Vec<Value>>,
    /// Messages given to the running turn ([`Driver::steer`]) that the
    /// agent has not read yet, by their ids, in the order given.
    steered: Vec<String>,
    /// Those of `turn/steer` requests not answered yet, in order.
    asked: VecDeque<String>,
    /// The turn's user messages seen so far, by item id: the first is the
    /// one that started it.
    read: Vec<String>,
    /// This Codex has no `turn/steer`.
    no_steer: bool,
    overrides: Map<String, Value>,
    /// Resumed with the model `default` before Codex said which one that
    /// is: it is set once Codex has.
    awaits_default: bool,
    /// Dropped at EOF so the worker waiting for replies can exit.
    replies: Option<Sender<PendingReply>>,
}

#[derive(PartialEq, Eq)]
enum TurnStart {
    Waiting,
    Interrupted,
    // The notification got here first. A late reply must not revive the turn.
    Notified,
}

struct PendingReply {
    method: &'static str,
    reply: Receiver<Result<Value, RpcError>>,
    sent: Instant,
}

impl CodexDriver {
    /// Connect to stdio or an in-memory server. The child, when supplied,
    /// still owns its stderr pipe and is reaped on stop or drop. With
    /// `learn_into`, Codex is asked for its models, kept for that program.
    pub fn over<R: Read + Send + 'static, W: Write + Send + 'static>(
        reader: R,
        writer: W,
        launch: &Launch,
        mut child: Option<(Child, Tree)>,
        learn_into: Option<PathBuf>,
    ) -> io::Result<(Self, Receiver<Event>)> {
        let mode = launch_mode(launch);
        let stderr = child
            .as_mut()
            .and_then(|(child, _)| child.stderr.take())
            .map(drain_stderr);
        let (peer, incoming) = Peer::start(
            reader,
            writer,
            Options {
                omit_version: true,
                ..Options::default()
            },
        );
        let (events, receiver) = mpsc::channel();
        if let Some(asked) = launch.mode.as_deref().filter(|asked| *asked != mode) {
            let _ = events.send(Event::warn(format!(
                "codex: Codex has no {asked} mode; starting in {mode}"
            )));
        }
        let (replies, pending) = mpsc::channel();
        let mut session = Session {
            events: Some(events),
            mapper: Mapper::with_context(launch.context_tokens),
            thread_id: None,
            turn_id: None,
            starts: VecDeque::new(),
            queued: Vec::new(),
            steered: Vec::new(),
            asked: VecDeque::new(),
            read: Vec::new(),
            no_steer: false,
            overrides: Map::new(),
            awaits_default: false,
            replies: Some(replies),
        };
        if let Some(effort) = &launch.effort {
            session.overrides.insert("effort".into(), json!(effort));
        }
        // Keep overriding the resumed thread's policy on subsequent turns.
        if launch.resume.is_some() {
            session.mode(mode);
            if let Some(model) = &launch.model {
                match models::resolve(model, learn_into.as_deref()) {
                    Some(model) => {
                        session.overrides.insert("model".into(), json!(model));
                    }
                    None => session.awaits_default = true,
                }
            }
        }
        let session = Arc::new(Mutex::new(session));
        let child = Arc::new(Mutex::new(child));
        let stall = Arc::new(AtomicU64::new(millis(STALL)));
        let driver = Self {
            peer: peer.clone(),
            session: Arc::clone(&session),
            child: Arc::clone(&child),
            stall: Arc::clone(&stall),
            learn_into: learn_into.clone(),
        };
        listen(peer.clone(), Arc::clone(&session), incoming)?;
        let launch = launch.clone();
        thread::Builder::new().spawn(move || {
            let watch = Watch { peer, stall };
            let peer = &watch.peer;
            let stuck = match handshake(&watch, &launch, mode) {
                Ok(started) => {
                    lock(&session).started(peer, started);
                    if let Some(program) = learn_into {
                        // Not in answer_replies: a list that never comes
                        // must not end the chat.
                        let resumed = Arc::clone(&session);
                        let _ = models::learn(peer.clone(), program.clone(), move || {
                            lock(&resumed).default_known(&program);
                        });
                    }
                    answer_replies(&watch, &session, &pending).err()
                }
                // The reason goes with Ended.
                Err(error) if error.kind() == io::ErrorKind::TimedOut => Some(error.to_string()),
                Err(error) => {
                    lock(&session).emit(Event::error(format!("codex: {error}")));
                    None
                }
            };
            peer.close();
            if stuck.is_some()
                && let Some((child, tree)) = lock(&child).as_mut()
            {
                // Stop or drop reaps it.
                let _ = child.kill();
                tree.kill();
            }
            let events = lock(&session).events.take();
            if let Some(events) = events {
                let reason = stuck.unwrap_or_else(|| exit_reason(stderr));
                let _ = events.send(Event::Ended { reason });
            }
        })?;
        Ok((driver, receiver))
    }
}

fn millis(duration: Duration) -> u64 {
    u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)
}

/// Waits on the connection's channels, and notices when Codex is stuck:
/// a message left unread for the stall timeout, or a request of ours left
/// unanswered for [`ANSWER_STALLS`] of them.
struct Watch {
    peer: Peer,
    stall: Arc<AtomicU64>,
}

impl Watch {
    fn stall(&self) -> Duration {
        Duration::from_millis(self.stall.load(Ordering::Relaxed))
    }

    /// The next value, `Ok(None)` once the channel closes, or why Codex is
    /// stuck. `answer` names the request awaited and when it was sent.
    fn wait<T>(
        &self,
        receiver: &Receiver<T>,
        answer: Option<(&str, Instant)>,
    ) -> Result<Option<T>, String> {
        loop {
            // Read each time: the timeout can change while waiting.
            let stall = self.stall();
            if self.peer.writing_for().is_some_and(|w| w >= stall) {
                return Err(STOPPED_READING.into());
            }
            let mut tick = (stall / 4).clamp(Duration::from_millis(10), Duration::from_secs(1));
            if let Some((method, sent)) = answer {
                let limit = stall.saturating_mul(ANSWER_STALLS);
                let left = limit.saturating_sub(sent.elapsed());
                if left.is_zero() {
                    return Err(format!(
                        "codex did not answer {method} within {:.1}s",
                        limit.as_secs_f64()
                    ));
                }
                tick = tick.min(left);
            }
            match receiver.recv_timeout(tick) {
                Ok(value) => return Ok(Some(value)),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return Ok(None),
            }
        }
    }
}

/// Hands each reply to the session in the order the requests were sent,
/// until the connection closes, or returns why Codex is stuck.
fn answer_replies(
    watch: &Watch,
    session: &Mutex<Session>,
    pending: &Receiver<PendingReply>,
) -> Result<(), String> {
    while let Some(PendingReply {
        method,
        reply,
        sent,
    }) = watch.wait(pending, None)?
    {
        if let Some(result) = watch.wait(&reply, Some((method, sent)))? {
            lock(session).replied(&watch.peer, method, result);
        }
    }
    Ok(())
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

/// Codex can make a request while answering one of ours, even during
/// startup. Keep processing incoming messages independently of replies.
fn listen(
    peer: Peer,
    session: Arc<Mutex<Session>>,
    incoming: Receiver<Incoming>,
) -> io::Result<()> {
    thread::Builder::new().spawn(move || {
        for message in incoming {
            let mut session = lock(&session);
            if session.events.is_none() {
                break;
            }
            session.incoming(&peer, message);
        }
        lock(&session).replies = None;
    })?;
    Ok(())
}

/// The approval policy and sandbox for each Codex mode, or `None` for a
/// mode Codex does not have (such as H7's `auto`). Thread creation takes a
/// SandboxMode, while turn overrides take a SandboxPolicy object. Keep both
/// spellings next to their approval policy.
fn policy(mode: &str) -> Option<(&'static str, &'static str, &'static str)> {
    Some(match mode {
        // The sandbox enforces these: nothing in H7 approves edits for
        // Codex. In default, as in plan, every write goes through an
        // approval, like Claude's default.
        "default" | "plan" => ("on-request", "read-only", "readOnly"),
        // Edits inside the workspace run unasked; anything beyond it asks.
        "acceptEdits" => ("on-request", "workspace-write", "workspaceWrite"),
        "bypassPermissions" => ("never", "danger-full-access", "dangerFullAccess"),
        _ => return None,
    })
}

/// Whether the SandboxPolicy Codex reports is as strict as the `expected`
/// type. Read-only is also fine for a workspace-write thread, as more is
/// asked: Codex falls back to it on Windows when its sandbox is off there.
/// A workspace's extra roots and network come from the user's own Codex
/// config; a read-only sandbox has no network.
fn sandbox_holds(expected: &str, actual: &Value) -> bool {
    match actual["type"].as_str() {
        Some("readOnly") => {
            matches!(expected, "readOnly" | "workspaceWrite") && actual["networkAccess"] != true
        }
        kind => kind == Some(expected),
    }
}

/// The mode to launch in: the one asked for, or `default` if Codex has no
/// such mode.
fn launch_mode(launch: &Launch) -> &'static str {
    let asked = launch.mode.as_deref().unwrap_or("default");
    ["default", "acceptEdits", "plan", "bypassPermissions"]
        .into_iter()
        .find(|mode| *mode == asked)
        .unwrap_or("default")
}

fn unknown_mode(mode: &str) -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidInput,
        format!("Codex has no {mode} mode: use default, acceptEdits, plan or bypassPermissions"),
    )
}

pub(crate) fn initialize_params() -> Value {
    json!({
        "clientInfo": {"name": "h7", "title": "H7", "version": env!("CARGO_PKG_VERSION")},
        "capabilities": {"experimentalApi": true}
    })
}

fn handshake(watch: &Watch, launch: &Launch, mode: &str) -> io::Result<Event> {
    let peer = &watch.peer;
    let request = |method: &str, params| {
        let reply = peer.request(method, params)?;
        watch
            .wait(&reply, Some((method, Instant::now())))
            .map_err(|stuck| io::Error::new(io::ErrorKind::TimedOut, stuck))?
            .ok_or_else(|| io::Error::other(format!("{method}: connection closed")))?
            .map_err(|error| io::Error::other(format!("{method}: {}", error.message)))
    };
    request("initialize", initialize_params())?;
    peer.notify("initialized", json!({}))?;
    let (approval, sandbox, expected) = policy(mode).ok_or_else(|| unknown_mode(mode))?;
    let mut params = json!({
        "cwd": launch.cwd.to_string_lossy(),
        "approvalPolicy": approval,
        "approvalsReviewer": REVIEWER,
        "sandbox": sandbox
    });
    // H7's server only while its tool calls reach the gate (MCP_GATED).
    let mcp = launch.mcp.as_ref().filter(|_| crate::launch::MCP_GATED);
    if let Some(config) = crate::launch::mcp_config(mcp) {
        params["config"] = config;
    }
    let result = if let Some(id) = &launch.resume {
        params["threadId"] = json!(id);
        params["excludeTurns"] = json!(true);
        request("thread/resume", params)?
    } else {
        // Codex picks its own default when no model is named.
        if let Some(model) = launch.model.as_deref().filter(|m| *m != "default") {
            params["model"] = json!(model);
        }
        request("thread/start", params)?
    };
    for (field, expected) in [
        ("approvalPolicy", approval),
        ("approvalsReviewer", REVIEWER),
    ] {
        if result[field] != expected {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!(
                    "ending session: expected {field} {expected}, got {}",
                    result[field]
                ),
            ));
        }
    }
    let actual = &result["sandbox"];
    if !sandbox_holds(expected, actual) {
        // Not the whole policy: its writable roots are the user's folders.
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!(
                "ending session: expected sandbox {expected}, got {} (network access: {})",
                actual["type"], actual["networkAccess"]
            ),
        ));
    }
    let id = result["thread"]["id"]
        .as_str()
        .filter(|id| !id.is_empty())
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "missing thread id"))?;
    Ok(Event::Started {
        session_id: id.into(),
        model: result["model"]
            .as_str()
            .or(launch.model.as_deref())
            .unwrap_or_default()
            .into(),
        cwd: result["cwd"]
            .as_str()
            .map(String::from)
            .unwrap_or_else(|| launch.cwd.display().to_string()),
        permission_mode: mode.into(),
        tools: Vec::new(),
        mcp_servers: Vec::new(),
        slash_commands: Vec::new(),
    })
}

/// The request that gives the running turn a message.
const STEER: &str = "turn/steer";
const METHOD_NOT_FOUND: i64 = -32601;

impl Session {
    fn emit(&self, event: Event) {
        if let Some(events) = &self.events {
            let _ = events.send(event);
        }
    }

    fn started(&mut self, peer: &Peer, started: Event) {
        if let Event::Started { session_id, .. } = &started {
            self.thread_id = Some(session_id.clone());
        }
        self.emit(started);
        for input in std::mem::take(&mut self.queued) {
            if let Err(error) = self.send(peer, input) {
                self.failed("turn/start", &error.to_string());
            }
        }
    }

    /// Codex said which model is its default: use it from the next turn, if
    /// the thread was resumed to run on it and no other was picked since.
    fn default_known(&mut self, program: &Path) {
        if self.awaits_default
            && let Some(model) = models::resolve("default", Some(program))
        {
            self.model(model);
        }
    }

    fn model(&mut self, model: String) {
        self.awaits_default = false;
        self.overrides.insert("model".into(), json!(model));
        self.emit(Event::ModelChanged { model });
    }

    fn replied(&mut self, peer: &Peer, method: &str, result: Result<Value, RpcError>) {
        if method == "turn/start" {
            let start = self.starts.pop_front();
            if let Ok(result) = &result
                && start != Some(TurnStart::Notified)
                && let Some(id) = result["turn"]["id"].as_str()
            {
                self.turn_started(peer, id, start == Some(TurnStart::Interrupted));
            }
        }
        if method == STEER {
            return self.steer_answered(result);
        }
        if let Err(error) = result {
            // Peer fails unanswered requests at EOF. Ended covers that case.
            if error.code == -32000 && error.message == "connection closed" {
                return;
            }
            self.failed(method, &error.message);
        }
    }

    /// Codex answered the oldest `turn/steer`: taken into the turn, it is
    /// read at the turn's next step ([`Session::user_message`]). Refused
    /// (the turn ended, or takes none, as a `/review`), or for a turn over
    /// since, the message is H7's again.
    fn steer_answered(&mut self, result: Result<Value, RpcError>) {
        let Some(id) = self.asked.pop_front() else {
            return;
        };
        let held = match &result {
            Ok(result) => {
                self.turn_id.is_some() && self.turn_id.as_deref() == result["turnId"].as_str()
            }
            Err(error) => {
                self.no_steer |= error.code == METHOD_NOT_FOUND;
                false
            }
        };
        if !held {
            self.give_back(|steered| *steered == id);
        }
    }

    /// Tells that the steered messages `which` picks were not read.
    fn give_back(&mut self, which: impl Fn(&String) -> bool) {
        let (back, kept) = std::mem::take(&mut self.steered)
            .into_iter()
            .partition(|id| which(id));
        self.steered = kept;
        let back: Vec<String> = back;
        for id in back {
            self.emit(Event::Steered { id, taken: false });
        }
    }

    /// The agent reads a user message: the turn's own, or a steered one,
    /// named by its `clientId` or, without one, the oldest waiting.
    fn user_message(&mut self, item: &Value) {
        let Some(id) = item["id"]
            .as_str()
            .filter(|id| !self.read.iter().any(|r| r == id))
        else {
            return;
        };
        self.read.push(id.into());
        let at = match item["clientId"].as_str() {
            Some(client) => self.steered.iter().position(|id| id == client),
            None => (self.read.len() > 1 && !self.steered.is_empty()).then_some(0),
        };
        if let Some(at) = at {
            let id = self.steered.remove(at);
            self.emit(Event::Steered { id, taken: true });
        }
    }

    fn waiting_start(&mut self) -> Option<&mut TurnStart> {
        self.starts
            .iter_mut()
            .find(|start| **start != TurnStart::Notified)
    }

    fn turn_started(&mut self, peer: &Peer, id: &str, interrupt: bool) {
        self.turn_id = Some(id.into());
        self.read.clear();
        if interrupt && let Err(error) = self.interrupt(peer) {
            self.failed("turn/interrupt", &error.to_string());
        }
    }

    fn incoming(&mut self, peer: &Peer, message: Incoming) {
        match message {
            Incoming::Notification { method, params } => {
                if let Some(thread) = params["threadId"].as_str() {
                    match self.thread_id.as_deref() {
                        Some(id) if id != thread => return,
                        // Codex can withdraw a prompt even during startup.
                        None if method != "serverRequest/resolved" => return,
                        _ => {}
                    }
                }
                match (method.as_str(), params["turn"]["id"].as_str()) {
                    ("turn/started", Some(id)) if self.turn_id.as_deref() != Some(id) => {
                        let start = self
                            .waiting_start()
                            .map(|s| std::mem::replace(s, TurnStart::Notified));
                        self.turn_started(peer, id, start == Some(TurnStart::Interrupted));
                    }
                    ("turn/completed", Some(id)) if self.turn_id.as_deref() == Some(id) => {
                        self.turn_id = None;
                        // Codex keeps none for a later turn. Those not
                        // answered yet are given back with the answer.
                        let asked = self.asked.clone();
                        self.give_back(|id| !asked.contains(id));
                    }
                    ("turn/completed", _) if self.turn_id.is_none() => {
                        // A short turn can finish before the reply worker sees its id.
                        if let Some(start) = self.waiting_start() {
                            *start = TurnStart::Notified;
                        }
                    }
                    ("item/started" | "item/completed", _)
                        if params["item"]["type"] == "userMessage" =>
                    {
                        self.user_message(&params["item"]);
                    }
                    _ => {}
                }
                for event in self.mapper.notification(&method, &params) {
                    self.emit(event);
                }
            }
            Incoming::Request { id, method, params } => {
                let event = self.mapper.request(&id, &method, &params);
                if let Event::Notice { text, .. } = &event {
                    let reply = match method.as_str() {
                        COMMAND_APPROVAL | FILE_APPROVAL => {
                            peer.respond(&id, json!({"decision":"decline"}))
                        }
                        _ => peer.respond_error(&id, -32601, text),
                    };
                    if let Err(error) = reply {
                        self.failed(&method, &error.to_string());
                    }
                }
                self.emit(event);
            }
        }
    }

    /// Callers check the mode with [`policy`] first.
    fn mode(&mut self, mode: &str) {
        let Some((approval, _, sandbox)) = policy(mode) else {
            return;
        };
        self.overrides
            .insert("approvalPolicy".into(), json!(approval));
        self.overrides
            .insert("sandboxPolicy".into(), json!({"type": sandbox}));
    }

    fn send(&mut self, peer: &Peer, input: Vec<Value>) -> io::Result<()> {
        if self.events.is_none() {
            return Err(io::ErrorKind::BrokenPipe.into());
        }
        let Some(id) = &self.thread_id else {
            self.queued.push(input);
            return Ok(());
        };
        let mut params = self.overrides.clone();
        params.insert("threadId".into(), json!(id));
        params.insert("input".into(), Value::Array(input));
        self.request(peer, "turn/start", Value::Object(params))?;
        self.starts.push_back(TurnStart::Waiting);
        // Keep sending the selected policy even if Codex rejects this
        // turn, e.g. the first turn after leaving bypassPermissions.
        self.overrides.remove("model");
        self.overrides.remove("effort");
        Ok(())
    }

    fn steer(&mut self, peer: &Peer, id: &str, input: Vec<Value>) -> io::Result<()> {
        let Some(turn) = self.turn_id.clone() else {
            return Err(io::ErrorKind::NotFound.into());
        };
        // First: Codex can say it is read before the request returns.
        self.steered.push(id.into());
        let sent = self.request(
            peer,
            STEER,
            json!({"threadId": self.thread_id, "expectedTurnId": turn,
                   "clientUserMessageId": id, "input": input}),
        );
        match sent {
            Ok(()) => self.asked.push_back(id.into()),
            Err(_) => self.steered.retain(|steered| steered != id),
        }
        sent
    }

    fn interrupt(&mut self, peer: &Peer) -> io::Result<()> {
        if self.thread_id.is_none() {
            for _ in std::mem::take(&mut self.queued) {
                self.emit(Event::notice("Interrupted before it was sent.".into()));
                self.emit(self.mapper.turn_ended(false, 0));
            }
        } else if let Some(turn) = &self.turn_id {
            self.request(
                peer,
                "turn/interrupt",
                json!({"threadId": self.thread_id, "turnId": turn}),
            )?;
        } else if let Some(start) = self.waiting_start() {
            *start = TurnStart::Interrupted;
        }
        Ok(())
    }

    fn request(&self, peer: &Peer, method: &'static str, params: Value) -> io::Result<()> {
        let replies = self.replies.as_ref().ok_or(io::ErrorKind::BrokenPipe)?;
        let reply = peer.request(method, params)?;
        replies
            .send(PendingReply {
                method,
                reply,
                sent: Instant::now(),
            })
            .map_err(|_| io::ErrorKind::BrokenPipe.into())
    }

    fn failed(&self, method: &str, message: &str) {
        self.emit(Event::error(format!("codex: {method}: {message}")));
        // A rejected turn/start never gets a turn/completed notification.
        if method == "turn/start" {
            self.emit(self.mapper.turn_ended(true, 0));
        }
    }
}

/// A message as `turn/start` and `turn/steer` take it.
fn user_input(text: &str, images: &[Image]) -> Vec<Value> {
    let mut input = vec![json!({"type": "text", "text": text})];
    for image in images {
        let url = format!("data:{};base64,{}", image.media_type, image.data);
        input.push(json!({"type": "image", "url": url}));
    }
    input
}

impl Driver for CodexDriver {
    fn send(&mut self, text: &str, images: &[Image]) -> io::Result<()> {
        lock(&self.session).send(&self.peer, user_input(text, images))
    }

    /// From the running turn's id on, which Codex says as it starts.
    fn steers(&self) -> bool {
        let session = lock(&self.session);
        session.turn_id.is_some() && session.events.is_some() && !session.no_steer
    }

    fn steer(&mut self, id: &str, text: &str, images: &[Image]) -> io::Result<()> {
        lock(&self.session).steer(&self.peer, id, user_input(text, images))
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
            // Codex runs what it asked about: an edited input would be
            // ignored, so it is refused, not allowed.
            Approval::AllowEdited(_) => {
                return Err(io::Error::new(
                    io::ErrorKind::Unsupported,
                    "Codex cannot run a command with changed input",
                ));
            }
        };
        if let Some(mode) = then_mode
            && policy(mode).is_none()
        {
            return Err(unknown_mode(mode));
        }
        let mut session = lock(&self.session);
        let (id, prompt) = session
            .mapper
            .pending(request_id)
            .ok_or(io::ErrorKind::NotFound)?;
        let response = match prompt {
            Prompt::Decision => json!({"decision": if allow { "accept" } else { "decline" }}),
            Prompt::Permissions(requested) => {
                let grants = if allow { requested.clone() } else { json!({}) };
                json!({"permissions": grants, "scope": "turn"})
            }
            Prompt::Questions(_) if allow => return Err(io::ErrorKind::InvalidInput.into()),
            Prompt::Questions(_) => json!({"answers": {}}),
        };
        self.peer.respond(id, response)?;
        session.mapper.answered(request_id);
        if allow && let Some(mode) = then_mode {
            session.mode(mode);
            session.emit(Event::ModeChanged { mode: mode.into() });
        }
        Ok(())
    }

    fn answer(
        &mut self,
        request_id: &str,
        _input: &Value,
        answers: &BTreeMap<String, String>,
    ) -> io::Result<()> {
        let mut session = lock(&self.session);
        let (id, prompt) = session
            .mapper
            .pending(request_id)
            .ok_or(io::ErrorKind::NotFound)?;
        let Prompt::Questions(questions) = prompt else {
            return Err(io::ErrorKind::InvalidInput.into());
        };
        let mut by_id = Map::new();
        for (key, question) in questions {
            if let Some(answer) = answers.get(question) {
                by_id.insert(key.clone(), json!({"answers": [answer]}));
            }
        }
        self.peer.respond(id, json!({"answers": by_id}))?;
        session.mapper.answered(request_id);
        Ok(())
    }

    fn interrupt(&mut self) -> io::Result<()> {
        lock(&self.session).interrupt(&self.peer)
    }

    fn set_model(&mut self, model: &str) -> io::Result<()> {
        let model = models::resolve(model, self.learn_into.as_deref()).ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "Codex has not said which model is its default: name one",
            )
        })?;
        lock(&self.session).model(model);
        Ok(())
    }

    fn set_mode(&mut self, mode: &str) -> io::Result<()> {
        if policy(mode).is_none() {
            return Err(unknown_mode(mode));
        }
        let mut session = lock(&self.session);
        session.mode(mode);
        session.emit(Event::ModeChanged { mode: mode.into() });
        Ok(())
    }

    fn set_stall_timeout(&mut self, stall: Duration) {
        self.stall.store(millis(stall), Ordering::Relaxed);
    }

    fn stop(self: Box<Self>) {
        self.stop_within(GRACE);
    }

    fn stop_within(self: Box<Self>, grace: Duration) -> bool {
        self.peer.close();
        let child = lock(&self.child).take();
        child.is_some_and(|(child, tree)| reap(child, tree, grace))
    }
}

impl Drop for CodexDriver {
    fn drop(&mut self) {
        self.peer.close();
        if let Some((child, tree)) = lock(&self.child).take() {
            thread::spawn(move || reap(child, tree, GRACE));
        }
    }
}

pub(crate) fn reap(mut child: Child, tree: Tree, grace: Duration) -> bool {
    let start = Instant::now();
    let mut killed = false;
    while let Ok(None) = child.try_wait() {
        if start.elapsed() >= grace {
            killed = child.kill().is_ok();
            break;
        }
        thread::sleep(Duration::from_millis(10));
    }
    tree.kill();
    let _ = child.wait();
    killed
}

fn drain_stderr(stderr: impl Read + Send + 'static) -> Receiver<String> {
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let mut tail = VecDeque::new();
        for line in BufReader::new(stderr).lines().map_while(Result::ok) {
            tail.push_back(line);
            if tail.len() > 5 {
                tail.pop_front();
            }
        }
        let _ = tx.send(tail.make_contiguous().join("\n"));
    });
    rx
}

fn exit_reason(stderr: Option<Receiver<String>>) -> String {
    // A descendant might still have stderr open when stdout closes.
    if let Some(stderr) = stderr
        && let Ok(tail) = stderr.recv_timeout(Duration::from_millis(100))
        && !tail.trim().is_empty()
    {
        return format!("codex exited: {}", tail.trim());
    }
    "codex exited".into()
}

#[cfg(test)]
mod tests;
