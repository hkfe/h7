//! One app-server connection. Only the background threads wait for RPC
//! replies. Calls from H7 queue writes through the peer.

use std::collections::{BTreeMap, VecDeque};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::process::Child;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant};

use h7_backend::rpc::{Incoming, Options, Peer, RpcError};
use h7_backend::tree::Tree;
use h7_backend::{Approval, Driver, Event, Image, Launch};
use serde_json::{Map, Value, json};

use crate::Mapper;
use crate::map::Prompt;

const GRACE: Duration = Duration::from_secs(1);

/// The driver for one running Codex chat.
pub struct CodexDriver {
    peer: Peer,
    session: Arc<Mutex<Session>>,
    child: Option<(Child, Tree)>,
    // The shared peer currently exposes a queue bound, no write timer.
    _stall: Duration,
}

/// The reader and the driver agree on open prompts, the active turn and
/// the order of queued messages under this lock. Never wait for RPC here.
struct Session {
    events: Option<Sender<Event>>,
    mapper: Mapper,
    thread_id: Option<String>,
    turn_id: Option<String>,
    queued: Vec<Vec<Value>>,
    overrides: Map<String, Value>,
    /// Dropped at EOF so the worker waiting for replies can exit.
    replies: Option<Sender<PendingReply>>,
}

struct PendingReply {
    method: &'static str,
    reply: Receiver<Result<Value, RpcError>>,
}

impl CodexDriver {
    /// Connect to stdio or an in-memory server. The child, when supplied,
    /// still owns its stderr pipe and is reaped on stop or drop.
    pub fn over<R: Read + Send + 'static, W: Write + Send + 'static>(
        reader: R,
        writer: W,
        launch: &Launch,
        mut child: Option<(Child, Tree)>,
    ) -> io::Result<(Self, Receiver<Event>)> {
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
        let (replies, pending) = mpsc::channel();
        let mut session = Session {
            events: Some(events),
            mapper: Mapper::with_context(launch.context_tokens),
            thread_id: None,
            turn_id: None,
            queued: Vec::new(),
            overrides: Map::new(),
            replies: Some(replies),
        };
        if let Some(effort) = &launch.effort {
            session.overrides.insert("effort".into(), json!(effort));
        }
        // Resume takes just the thread id. Apply H7's policy and any
        // requested model before the resumed thread can start a turn.
        if launch.resume.is_some() {
            session.mode(launch.mode.as_deref().unwrap_or("default"));
            if let Some(model) = &launch.model {
                session.overrides.insert("model".into(), json!(model));
            }
        }
        let session = Arc::new(Mutex::new(session));
        let driver = Self {
            peer: peer.clone(),
            session: Arc::clone(&session),
            child,
            _stall: Duration::from_secs(30),
        };
        listen(peer.clone(), Arc::clone(&session), incoming)?;
        let launch = launch.clone();
        thread::Builder::new().spawn(move || {
            match handshake(&peer, &launch) {
                Ok(started) => {
                    lock(&session).started(&peer, started);
                    for PendingReply { method, reply } in pending {
                        if let Ok(Err(error)) = reply.recv() {
                            // Peer fails unanswered requests at EOF. The
                            // single Ended event below covers that case.
                            if error.code == -32000 && error.message == "connection closed" {
                                continue;
                            }
                            lock(&session).failed(method, &error.message);
                        }
                    }
                }
                Err(error) => lock(&session).emit(Event::Notice {
                    text: format!("codex: {error}"),
                }),
            }
            peer.close();
            let events = lock(&session).events.take();
            if let Some(events) = events {
                let reason = exit_reason(stderr);
                let _ = events.send(Event::Ended { reason });
            }
        })?;
        Ok((driver, receiver))
    }
}

fn lock(session: &Mutex<Session>) -> MutexGuard<'_, Session> {
    session.lock().unwrap_or_else(|e| e.into_inner())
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

/// Thread creation takes a SandboxMode, while turn overrides take a
/// SandboxPolicy object. Keep both spellings next to their approval policy.
fn policy(mode: &str) -> (&'static str, &'static str, &'static str) {
    match mode {
        "plan" => ("on-request", "read-only", "readOnly"),
        "bypassPermissions" => ("never", "danger-full-access", "dangerFullAccess"),
        // H7 handles acceptEdits above the driver.
        _ => ("on-request", "workspace-write", "workspaceWrite"),
    }
}

fn handshake(peer: &Peer, launch: &Launch) -> io::Result<Event> {
    let request = |method: &str, params| {
        peer.request(method, params)?
            .recv()
            .map_err(io::Error::other)?
            .map_err(|error| io::Error::other(format!("{method}: {}", error.message)))
    };
    request(
        "initialize",
        json!({
            "clientInfo": {"name": "h7", "title": "H7", "version": env!("CARGO_PKG_VERSION")},
            "capabilities": {"experimentalApi": true}
        }),
    )?;
    peer.notify("initialized", json!({}))?;
    let mode = launch.mode.as_deref().unwrap_or("default");
    let result = if let Some(id) = &launch.resume {
        request("thread/resume", json!({"threadId": id}))?
    } else {
        let (approval, sandbox, _) = policy(mode);
        let mut params = json!({
            "cwd": launch.cwd.to_string_lossy(),
            "approvalPolicy": approval,
            "sandbox": sandbox
        });
        if let Some(model) = &launch.model {
            params["model"] = json!(model);
        }
        request("thread/start", params)?
    };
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

    fn incoming(&mut self, peer: &Peer, message: Incoming) {
        match message {
            Incoming::Notification { method, params } => {
                match method.as_str() {
                    "turn/started" => {
                        self.turn_id = params["turn"]["id"].as_str().map(String::from)
                    }
                    "turn/completed" => self.turn_id = None,
                    _ => {}
                }
                for event in self.mapper.notification(&method, &params) {
                    self.emit(event);
                }
            }
            Incoming::Request { id, method, params } => {
                let event = self.mapper.request(&id, &method, &params);
                if let Event::Notice { text } = &event {
                    let _ = peer.respond_error(&id, -32601, text);
                }
                self.emit(event);
            }
        }
    }

    fn mode(&mut self, mode: &str) {
        let (approval, _, sandbox) = policy(mode);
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
        // Keep sending the selected policy even if Codex rejects this
        // turn, e.g. the first turn after leaving bypassPermissions.
        self.overrides.remove("model");
        self.overrides.remove("effort");
        Ok(())
    }

    fn request(&self, peer: &Peer, method: &'static str, params: Value) -> io::Result<()> {
        let replies = self.replies.as_ref().ok_or(io::ErrorKind::BrokenPipe)?;
        let reply = peer.request(method, params)?;
        replies
            .send(PendingReply { method, reply })
            .map_err(|_| io::ErrorKind::BrokenPipe.into())
    }

    fn failed(&self, method: &str, message: &str) {
        self.emit(Event::Notice {
            text: format!("codex: {method}: {message}"),
        });
        // A rejected turn/start never gets a turn/completed notification.
        if method == "turn/start" {
            self.emit(self.mapper.turn_ended(true));
        }
    }
}

impl Driver for CodexDriver {
    fn send(&mut self, text: &str, images: &[Image]) -> io::Result<()> {
        let mut input = vec![json!({"type": "text", "text": text})];
        for image in images {
            let url = format!("data:{};base64,{}", image.media_type, image.data);
            input.push(json!({"type": "image", "url": url}));
        }
        lock(&self.session).send(&self.peer, input)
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
            Prompt::Questions(_) => return Err(io::ErrorKind::InvalidInput.into()),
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
        let session = lock(&self.session);
        if let (Some(thread), Some(turn)) = (&session.thread_id, &session.turn_id) {
            session.request(
                &self.peer,
                "turn/interrupt",
                json!({"threadId": thread, "turnId": turn}),
            )?;
        }
        Ok(())
    }

    fn set_model(&mut self, model: &str) -> io::Result<()> {
        let mut session = lock(&self.session);
        session.overrides.insert("model".into(), json!(model));
        session.emit(Event::ModelChanged {
            model: model.into(),
        });
        Ok(())
    }

    fn set_mode(&mut self, mode: &str) -> io::Result<()> {
        let mut session = lock(&self.session);
        session.mode(mode);
        session.emit(Event::ModeChanged { mode: mode.into() });
        Ok(())
    }

    fn set_stall_timeout(&mut self, stall: Duration) {
        self._stall = stall;
    }

    fn stop(self: Box<Self>) {
        self.stop_within(GRACE);
    }

    fn stop_within(mut self: Box<Self>, grace: Duration) -> bool {
        self.peer.close();
        self.child
            .take()
            .is_some_and(|(child, tree)| reap(child, tree, grace))
    }
}

impl Drop for CodexDriver {
    fn drop(&mut self) {
        self.peer.close();
        if let Some((child, tree)) = self.child.take() {
            thread::spawn(move || reap(child, tree, GRACE));
        }
    }
}

fn reap(mut child: Child, tree: Tree, grace: Duration) -> bool {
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
