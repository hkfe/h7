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

use crate::agents::{Agent, Agents, Change, Todo};
use crate::rules::Rule;

/// What a session's listeners hear: its events, and what they changed
/// about its subagents and todos.
#[derive(Debug, Clone, PartialEq)]
pub enum Update {
    Event(Event),
    Agent(Change),
}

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
    /// Open approvals and questions: request id to the tool and the input
    /// Claude asked about.
    pending: HashMap<String, (String, Value)>,
    /// What "don't ask again" allowed for the rest of the session.
    rules: Vec<Rule>,
    subscribers: Vec<Sender<Event>>,
    listeners: Vec<Sender<Update>>,
    agents: Agents,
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
        context_tokens: u64,
    ) -> Session {
        // The subagents and todos the stored chat had. Their times are not
        // stored; one that never finished there is stopped.
        let mut agents = Agents::new(&cwd);
        for event in &history {
            agents.fold(event, 0);
        }
        if !history.is_empty() {
            agents.fold(
                &Event::Ended {
                    reason: "reopened".into(),
                },
                0,
            );
        }
        let status = Status {
            cwd,
            session_id,
            model,
            mode: mode.unwrap_or_else(|| "default".into()),
            context_tokens,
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
            rules: Vec::new(),
            subscribers: Vec::new(),
            listeners: Vec::new(),
            agents,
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

    /// Events and subagent changes from now on.
    pub fn listen(&self) -> Receiver<Update> {
        let (sender, receiver) = mpsc::channel();
        self.state().listeners.push(sender);
        receiver
    }

    /// An approval or question waits for an answer.
    pub fn waiting(&self) -> bool {
        !self.state().pending.is_empty()
    }

    /// The session's subagents, in the order they started.
    pub fn agents(&self) -> Vec<Agent> {
        self.state().agents.list()
    }

    /// The main agent's todo list.
    pub fn todos(&self) -> Vec<Todo> {
        self.state().agents.todos()
    }

    /// A subagent and its own events so far.
    pub fn agent(&self, id: &str) -> Option<(Agent, Vec<Event>)> {
        self.state().agents.get(id)
    }

    /// The subagent an open approval or question is from, if any.
    pub fn agent_for_request(&self, request_id: &str) -> Option<String> {
        self.state().agents.for_request(request_id)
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

    /// Answers an approval. An error if it is not open (answered already,
    /// from another window, or withdrawn).
    pub fn approve(&self, request_id: &str, approval: Approval) -> io::Result<()> {
        let mut state = self.state();
        let (_, input) = state.resolve(request_id)?;
        state.claude_mut()?.approve(request_id, &input, approval)
    }

    /// Allows an approval and, for the rest of the session, the calls its
    /// rule covers (see [`Rule`]); they are allowed without asking.
    pub fn approve_always(&self, request_id: &str) -> io::Result<()> {
        let mut state = self.state();
        let (tool, input) = state.resolve(request_id)?;
        if let Some(rule) = Rule::for_request(&tool, &input)
            && !state.rules.contains(&rule)
        {
            state.rules.push(rule);
        }
        state
            .claude_mut()?
            .approve(request_id, &input, Approval::Allow)
    }

    /// The labels of the session's "don't ask again" rules.
    pub fn rules(&self) -> Vec<String> {
        self.state().rules.iter().map(Rule::label).collect()
    }

    /// Answers a question: question text to the chosen label(s).
    pub fn answer(&self, request_id: &str, answers: BTreeMap<String, String>) -> io::Result<()> {
        let mut state = self.state();
        let (_, input) = state.resolve(request_id)?;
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
        match state.claude.as_mut() {
            // It changes when Claude says so, to the model it resolved the
            // name to; a refusal leaves it as it was.
            Some(claude) => claude.set_model(model),
            None => {
                state.status.model = Some(model.into());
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
        match state.claude.as_mut() {
            // It changes when Claude confirms it.
            Some(claude) => claude.set_mode(mode),
            None => {
                state.status.mode = mode.into();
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
        if state.allowed_by_rule(&event) {
            continue;
        }
        state.fold(&event);
        let changes = state.agents.fold(&event, now_ms());
        state.broadcast(event);
        state.tell(changes);
    }
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

impl State {
    /// Answers an approval a "don't ask again" rule covers. True if it did:
    /// nobody is asked.
    fn allowed_by_rule(&mut self, event: &Event) -> bool {
        let Event::ApprovalNeeded {
            request_id,
            tool,
            input,
            ..
        } = event
        else {
            return false;
        };
        if !self.rules.iter().any(|r| r.allows(tool, input)) {
            return false;
        }
        match self.claude.as_mut() {
            Some(claude) => claude.approve(request_id, input, Approval::Allow).is_ok(),
            None => false,
        }
    }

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
                request_id,
                tool,
                input,
                ..
            } => {
                let asked = (tool.clone(), input.clone());
                self.pending.insert(request_id.clone(), asked);
            }
            Event::Question {
                request_id, input, ..
            } => {
                let asked = (h7_claude::QUESTION_TOOL.to_string(), input.clone());
                self.pending.insert(request_id.clone(), asked);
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
        let update = Update::Event(event);
        self.listeners.retain(|s| s.send(update.clone()).is_ok());
    }

    fn tell(&mut self, changes: Vec<Change>) {
        for change in changes {
            let update = Update::Agent(change);
            self.listeners.retain(|s| s.send(update.clone()).is_ok());
        }
    }

    /// The one way an approval or question is answered: it is no longer
    /// open, its subagent (if any) runs on, and every listener hears
    /// `ApprovalResolved`, so other windows drop it. Its tool and input.
    fn resolve(&mut self, request_id: &str) -> io::Result<(String, Value)> {
        let asked = self.pending.remove(request_id).ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotFound,
                format!("{request_id} is not open: it was answered or withdrawn"),
            )
        })?;
        let changes = self.agents.answered(request_id);
        self.tell(changes);
        self.broadcast(Event::ApprovalResolved {
            request_id: request_id.into(),
        });
        Ok(asked)
    }

    fn claude_mut(&mut self) -> io::Result<&mut Claude> {
        self.claude
            .as_mut()
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotConnected, "claude is not running"))
    }
}
