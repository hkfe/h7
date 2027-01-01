//! A fake backend for the server's tests: `fake_engine_factory` starts no
//! process; it plays a fixed script of session events.
#![allow(clippy::expect_used, clippy::unwrap_used, dead_code)]

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use h7_backend_contract::BackendManifest;
use h7_backend_runtime::{
    BoxFuture, Engine, EngineError, Input, NoTaint, RunEnd, SessionEvent, SessionStart, TaintPolicy,
};
use h7_server::systems::threads::engines;
use h7_threads::ThreadError;
use h7_threads::host::EngineFactory;
use h7_threads::pool::Prestarted;
use tokio::sync::mpsc;

/// The real manifest of one of this build's backends.
pub fn manifest(id: &str) -> BackendManifest {
    engines(Arc::new(h7_warden::Vault::new()), None)
        .unwrap()
        .iter()
        .find(|e| e.manifest().backend.id == id)
        .unwrap()
        .manifest()
        .clone()
}

#[derive(Debug, thiserror::Error)]
#[error("{0}")]
struct Missing(String);

pub enum Script {
    /// `start` fails with this message.
    Fails(String),
    /// These events, then the channel stays open (`true`) or closes.
    Says(Vec<SessionEvent>, bool),
}

pub struct FakeFactory {
    manifest: BackendManifest,
    script: Script,
    pub stopped: Arc<AtomicBool>,
}

pub fn fake_engine_factory(id: &str, script: Script) -> Arc<FakeFactory> {
    Arc::new(FakeFactory {
        manifest: manifest(id),
        script,
        stopped: Arc::new(AtomicBool::new(false)),
    })
}

struct FakeEngine {
    stopped: Arc<AtomicBool>,
    _open: Option<mpsc::Sender<SessionEvent>>,
}

impl Engine for FakeEngine {
    fn send(&self, _input: Input) -> BoxFuture<'_, Result<(), EngineError>> {
        Box::pin(async { Ok(()) })
    }

    fn stop(self: Box<Self>, _grace: std::time::Duration) -> BoxFuture<'static, RunEnd> {
        self.stopped.store(true, Ordering::SeqCst);
        Box::pin(async { RunEnd::default() })
    }
}

impl EngineFactory for FakeFactory {
    fn manifest(&self) -> &BackendManifest {
        &self.manifest
    }

    fn taint(&self) -> Arc<dyn TaintPolicy> {
        Arc::new(NoTaint)
    }

    fn start(&self, _start: &SessionStart) -> BoxFuture<'static, Result<Prestarted, ThreadError>> {
        let out = match &self.script {
            Script::Fails(why) => Err(ThreadError::Session {
                addr: "h7://h7/host".parse().unwrap(),
                code: "h7/backend_missing",
                source: ThreadError::source_of(Missing(why.clone())),
            }),
            Script::Says(events, open) => {
                let (tx, rx) = mpsc::channel(events.len().max(1));
                for e in events {
                    tx.try_send(e.clone()).unwrap();
                }
                Ok(Prestarted {
                    engine: Box::new(FakeEngine {
                        stopped: self.stopped.clone(),
                        _open: open.then_some(tx),
                    }),
                    events: rx,
                    pid: None,
                    paid_by: Vec::new(),
                })
            }
        };
        Box::pin(async move { out })
    }
}

/// What a [`ChatFactory`]'s sessions were told, in order: `user:<text>`,
/// `allow:<request id>`, `deny:<request id>`, `answer:<request id>` and
/// `interrupt`.
pub type Heard = Arc<std::sync::Mutex<Vec<String>>>;

/// A backend that talks back, for end-to-end tests: each message is one
/// turn that says `echo: <text>`. The message `ask` asks to run `Bash`
/// (request `r1`) and ends its turn once answered, `run <command>` the
/// same for that command (request `r2`); `question` asks one question (request `q1`, "Which?") and ends once answered; `wait` runs
/// until interrupted.
pub struct ChatFactory {
    manifest: BackendManifest,
    pub heard: Heard,
}

pub fn fake_chat_factory(id: &str) -> Arc<ChatFactory> {
    Arc::new(ChatFactory {
        manifest: manifest(id),
        heard: Arc::default(),
    })
}

fn event(v: serde_json::Value) -> SessionEvent {
    SessionEvent::Backend(h7_backend_contract::BackendEvent::main(
        serde_json::from_value(v).unwrap(),
    ))
}

fn turn_ended(status: &str) -> SessionEvent {
    event(serde_json::json!({"type": "turn_ended", "status": status,
        "usage": {"input_tokens": 10, "output_tokens": 2, "cache_read_tokens": 0, "cache_write_tokens": 0, "raw": null},
        "context_tokens": 0, "context_window": 0, "cost_usd": null, "duration_ms": 1}))
}

struct ChatEngine {
    tx: mpsc::Sender<SessionEvent>,
    heard: Heard,
}

impl Engine for ChatEngine {
    fn send(&self, input: Input) -> BoxFuture<'_, Result<(), EngineError>> {
        let (said, events) = match input {
            Input::User { text, .. } => {
                let started = event(serde_json::json!({"type": "turn_started"}));
                let events = match text.as_str() {
                    "ask" => vec![
                        started,
                        event(
                            serde_json::json!({"type": "approval_needed", "request_id": "r1",
                            "tool": "Bash", "input": {"command": "rm -rf build"}, "tool_use_id": null}),
                        ),
                    ],
                    run if run.starts_with("run ") => vec![
                        started,
                        event(
                            serde_json::json!({"type": "approval_needed", "request_id": "r2",
                            "tool": "Bash", "input": {"command": &run[4..]}, "tool_use_id": null}),
                        ),
                    ],
                    "question" => vec![
                        started,
                        event(
                            serde_json::json!({"type": "question", "request_id": "q1", "input": {},
                            "tool_use_id": null, "questions": [{"question": "Which?", "header": "Pick",
                            "multi_select": false, "options": [{"label": "A", "description": ""}]}]}),
                        ),
                    ],
                    "wait" => vec![started],
                    _ => vec![
                        started,
                        event(serde_json::json!({"type": "text", "text": format!("echo: {text}")})),
                        turn_ended("completed"),
                    ],
                };
                (format!("user:{text}"), events)
            }
            Input::Approval {
                request_id,
                approval,
                ..
            } => {
                let how = match approval {
                    h7_backend_contract::Approval::Deny(_) => "deny",
                    _ => "allow",
                };
                (format!("{how}:{request_id}"), vec![turn_ended("completed")])
            }
            Input::Answer { request_id, .. } => (
                format!("answer:{request_id}"),
                vec![turn_ended("completed")],
            ),
            Input::Interrupt => ("interrupt".to_owned(), vec![turn_ended("interrupted")]),
            _ => return Box::pin(async { Ok(()) }),
        };
        self.heard.lock().unwrap().push(said);
        Box::pin(async move {
            for e in events {
                let _ = self.tx.send(e).await;
            }
            Ok(())
        })
    }

    fn stop(self: Box<Self>, _grace: std::time::Duration) -> BoxFuture<'static, RunEnd> {
        Box::pin(async { RunEnd::default() })
    }
}

impl EngineFactory for ChatFactory {
    fn manifest(&self) -> &BackendManifest {
        &self.manifest
    }

    fn taint(&self) -> Arc<dyn TaintPolicy> {
        Arc::new(NoTaint)
    }

    fn start(&self, _start: &SessionStart) -> BoxFuture<'static, Result<Prestarted, ThreadError>> {
        let (tx, rx) = mpsc::channel(64);
        let engine = ChatEngine {
            tx,
            heard: self.heard.clone(),
        };
        Box::pin(async move {
            Ok(Prestarted {
                engine: Box::new(engine),
                events: rx,
                pid: None,
                paid_by: Vec::new(),
            })
        })
    }
}
