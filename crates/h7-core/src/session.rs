//! One chat with Claude: its `claude` process (started on the first
//! message) and its live state.

use std::collections::{BTreeMap, HashMap};
use std::io;
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex, MutexGuard, Weak};
use std::thread;

use h7_claude::{Approval, Claude, Event, Launch};
use serde_json::Value;

/// What a status line shows about a session.
#[derive(Debug, Clone, PartialEq)]
pub struct Status {
    pub cwd: PathBuf,
    pub session_id: Option<String>,
    pub model: Option<String>,
    pub mode: String,
    pub context_tokens: u64,
    pub context_window: u64,
    pub cost_usd: f64,
    /// A turn is running.
    pub busy: bool,
    /// The `claude` process is running.
    pub running: bool,
}

/// A handle to a session. Clones share it; the process stops when the
/// last handle is dropped.
#[derive(Clone)]
pub struct Session {
    inner: Arc<Inner>,
}

struct Inner {
    program: PathBuf,
    state: Mutex<State>,
}

struct State {
    status: Status,
    history: Vec<Event>,
    slash_commands: Vec<String>,
    claude: Option<Claude>,
    /// Open approvals and questions: request id to the input Claude asked about.
    pending: HashMap<String, Value>,
    subscribers: Vec<Sender<Event>>,
    /// Counts processes, so events of an old one are ignored.
    generation: u64,
}

impl Session {
    pub(crate) fn new(
        program: PathBuf,
        cwd: PathBuf,
        session_id: Option<String>,
        model: Option<String>,
        mode: Option<String>,
        history: Vec<Event>,
    ) -> Session {
        let status = Status {
            cwd,
            session_id,
            model,
            mode: mode.unwrap_or_else(|| "default".into()),
            context_tokens: 0,
            context_window: 0,
            cost_usd: 0.0,
            busy: false,
            running: false,
        };
        let state = State {
            status,
            history,
            slash_commands: Vec::new(),
            claude: None,
            pending: HashMap::new(),
            subscribers: Vec::new(),
            generation: 0,
        };
        Session {
            inner: Arc::new(Inner {
                program,
                state: Mutex::new(state),
            }),
        }
    }

    /// The stored transcript of the chat this session was opened from.
    pub fn history(&self) -> Vec<Event> {
        self.state().history.clone()
    }

    /// Live events from now on.
    pub fn subscribe(&self) -> Receiver<Event> {
        let (sender, receiver) = mpsc::channel();
        self.state().subscribers.push(sender);
        receiver
    }

    pub fn status(&self) -> Status {
        self.state().status.clone()
    }

    /// True while an approval or question waits for an answer.
    pub fn has_pending(&self) -> bool {
        !self.state().pending.is_empty()
    }

    /// Slash commands the CLI reported when it started.
    pub fn slash_commands(&self) -> Vec<String> {
        self.state().slash_commands.clone()
    }

    /// Sends a user message, starting `claude` first if it is not running
    /// (with `--resume` once the session has an id).
    pub fn send(&self, text: &str) -> io::Result<()> {
        let mut state = self.state();
        if state.claude.is_none() {
            self.start(&mut state)?;
        }
        state.broadcast(Event::UserMessage { text: text.into() });
        state.status.busy = true;
        state.claude_mut()?.send(text)
    }

    /// Answers an approval.
    pub fn approve(&self, request_id: &str, approval: Approval) -> io::Result<()> {
        let mut state = self.state();
        let input = state.pending.remove(request_id).unwrap_or(Value::Null);
        state.claude_mut()?.approve(request_id, &input, approval)
    }

    /// Answers a question: question text to the chosen label(s).
    pub fn answer(&self, request_id: &str, answers: BTreeMap<String, String>) -> io::Result<()> {
        let mut state = self.state();
        let input = state.pending.remove(request_id).unwrap_or(Value::Null);
        state.claude_mut()?.answer(request_id, &input, &answers)
    }

    /// Stops the running turn.
    pub fn interrupt(&self) -> io::Result<()> {
        let mut state = self.state();
        match state.claude.as_mut() {
            Some(claude) => claude.interrupt(),
            None => Ok(()),
        }
    }

    /// Switches the model now, or for the launch if `claude` is not running.
    pub fn set_model(&self, model: &str) -> io::Result<()> {
        let mut state = self.state();
        state.status.model = Some(model.into());
        match state.claude.as_mut() {
            Some(claude) => claude.set_model(model),
            None => {
                state.broadcast(Event::ModelChanged {
                    model: model.into(),
                });
                Ok(())
            }
        }
    }

    /// Switches the permission mode now, or for the launch.
    pub fn set_mode(&self, mode: &str) -> io::Result<()> {
        let mut state = self.state();
        state.status.mode = mode.into();
        match state.claude.as_mut() {
            Some(claude) => claude.set_mode(mode),
            None => {
                state.broadcast(Event::ModeChanged { mode: mode.into() });
                Ok(())
            }
        }
    }

    fn start(&self, state: &mut State) -> io::Result<()> {
        let launch = Launch {
            program: self.inner.program.clone(),
            cwd: state.status.cwd.clone(),
            resume: state.status.session_id.clone(),
            model: state.status.model.clone(),
            permission_mode: Some(state.status.mode.clone()).filter(|m| m != "default"),
        };
        let (claude, events) = Claude::spawn(&launch)?;
        state.claude = Some(claude);
        state.status.running = true;
        state.generation += 1;
        let generation = state.generation;
        let inner = Arc::downgrade(&self.inner);
        thread::spawn(move || pump(inner, generation, events));
        Ok(())
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.inner
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

/// Folds one process's events into the session and passes them on.
fn pump(inner: Weak<Inner>, generation: u64, events: Receiver<Event>) {
    for event in events {
        let Some(inner) = inner.upgrade() else { return };
        let mut state = inner.state.lock().unwrap_or_else(|p| p.into_inner());
        if state.generation != generation {
            return;
        }
        state.fold(&event);
        state.broadcast(event);
    }
}

impl State {
    fn fold(&mut self, event: &Event) {
        let status = &mut self.status;
        match event {
            Event::Started {
                session_id,
                model,
                permission_mode,
                slash_commands,
                ..
            } => {
                status.session_id = Some(session_id.clone());
                status.model = Some(model.clone());
                status.mode = permission_mode.clone();
                self.slash_commands = slash_commands.clone();
            }
            Event::ApprovalNeeded {
                request_id, input, ..
            }
            | Event::Question {
                request_id, input, ..
            } => {
                self.pending.insert(request_id.clone(), input.clone());
            }
            Event::ApprovalCancelled { request_id } => {
                self.pending.remove(request_id);
            }
            Event::ModelChanged { model } => status.model = Some(model.clone()),
            Event::ModeChanged { mode } => status.mode = mode.clone(),
            Event::TurnEnded {
                context_tokens,
                context_window,
                cost_usd,
                ..
            } => {
                status.busy = false;
                status.context_tokens = *context_tokens;
                status.context_window = (*context_window).max(status.context_window);
                status.cost_usd = *cost_usd;
            }
            Event::Ended { .. } => {
                status.busy = false;
                status.running = false;
                self.pending.clear();
                self.claude = None;
            }
            _ => {}
        }
    }

    fn broadcast(&mut self, event: Event) {
        self.subscribers.retain(|s| s.send(event.clone()).is_ok());
    }

    fn claude_mut(&mut self) -> io::Result<&mut Claude> {
        self.claude
            .as_mut()
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotConnected, "claude is not running"))
    }
}
