//! One chat with Claude: its `claude` process (started on the first
//! message) and its live state.

use std::collections::{BTreeMap, HashMap};
use std::io;
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex, MutexGuard, Weak};
use std::thread;

use h7_claude::{Approval, Claude, Event, Image, Launch};
use serde_json::Value;

use crate::agents::{Agent, Agents, Change, Todo};
use crate::rules::Rule;

/// What a session's listeners hear: its events, and what they changed
/// about its subagents and todos.
#[derive(Debug, Clone, PartialEq)]
pub enum Update {
    Event(Event),
    Agent(Change),
    /// A dormant session woke: its stored transcript ([`Session::history`])
    /// was read again.
    Woke,
}

/// What `--effort` takes.
pub const EFFORTS: [&str; 5] = ["low", "medium", "high", "xhigh", "max"];

/// How long a `claude` retired for a new effort gets to finish writing its
/// chat before it is stopped: the next one resumes that chat.
const RELAUNCH_GRACE: std::time::Duration = std::time::Duration::from_secs(5);

/// What a status line shows about a session.
#[derive(Debug, Clone, PartialEq)]
pub struct Status {
    pub cwd: PathBuf,
    pub session_id: Option<String>,
    pub model: Option<String>,
    pub mode: String,
    /// How hard Claude thinks (`--effort`), if H7 set it.
    pub effort: Option<String>,
    pub context_tokens: u64,
    pub context_window: u64,
    pub cost_usd: f64,
    /// A turn is running.
    pub busy: bool,
    /// The `claude` process is running.
    pub running: bool,
}

/// A session's status and whether it waits for an answer, read together.
#[derive(Debug, Clone, PartialEq)]
pub struct Snapshot {
    pub status: Status,
    pub waiting: bool,
    /// Goes up with every event the session sends; a later snapshot has a
    /// version at least as high.
    pub version: u64,
    /// Dormant: no `claude`, and its transcript not held (see
    /// [`Session::sleep`]).
    pub dormant: bool,
    /// Its "don't ask again" rules.
    pub rules: Vec<Rule>,
}

/// A handle to a session. Clones share it; the process stops when the
/// last handle is dropped, or at once with [`Session::close`].
///
/// The session's lock is never held while waiting for `claude`: its stdin
/// is written by a thread of its own, and a process that goes is stopped
/// on a thread of its own.
#[derive(Clone)]
pub struct Session {
    inner: Arc<Inner>,
}

struct Inner {
    /// Unique in the process: see [`Session::key`].
    key: u64,
    program: PathBuf,
    /// Held while a message may start `claude`, so a relaunch that waits
    /// for the old process to exit never races another start: a chat never
    /// has two `claude`s. Taken before `state`, never while holding it.
    launch: Mutex<()>,
    state: Mutex<State>,
}

static NEXT_KEY: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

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
    /// The effort changed while `claude` ran: the next message restarts it
    /// with `--resume` and the new `--effort`.
    relaunch: bool,
    /// The user was told the new effort waits for running subagents.
    relaunch_told: bool,
    /// Counts the events sent: see [`Snapshot::version`].
    version: u64,
    /// [`Session::close`] ended it: it takes no more messages.
    closed: bool,
    /// Dormant: see [`Session::sleep`].
    dormant: bool,
    /// Claude's folder, where a dormant session reads its chat again.
    store: Option<PathBuf>,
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
            effort: None,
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
            relaunch: false,
            relaunch_told: false,
            version: 0,
            closed: false,
            dormant: false,
            store: None,
        };
        Session {
            inner: Arc::new(Inner {
                key: NEXT_KEY.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
                program,
                launch: Mutex::new(()),
                state: Mutex::new(state),
            }),
        }
    }

    /// A number for this session, unique in the process and known from
    /// the start (Claude's id comes with the first answer).
    pub fn key(&self) -> u64 {
        self.inner.key
    }

    /// True for two handles to the same session.
    pub fn same(&self, other: &Session) -> bool {
        Arc::ptr_eq(&self.inner, &other.inner)
    }

    /// The session with the effort its launch uses.
    pub(crate) fn with_effort(self, effort: Option<String>) -> Session {
        self.state().status.effort = effort.filter(|e| EFFORTS.contains(&e.as_str()));
        self
    }

    /// Where its chat is stored, to read it again after it slept.
    pub(crate) fn with_store(self, claude_dir: PathBuf) -> Session {
        self.state().store = Some(claude_dir);
        self
    }

    /// Marks a session made with no transcript as dormant.
    pub(crate) fn doze(&self) {
        self.state().dormant = true;
    }

    /// Lets an idle session go dormant: its `claude` stops (it waits for
    /// it, up to a moment) and its transcript is let go, but the session
    /// stays, with its settings and rules. The next message, or
    /// [`Session::wake`], reads the chat again and resumes it. False, and
    /// nothing changes, if a turn runs, an answer is awaited, it has no
    /// chat yet, or it is closed.
    pub fn sleep(&self) -> bool {
        let _launch = self.inner.launch.lock().unwrap_or_else(|p| p.into_inner());
        let claude = {
            let mut state = self.state();
            // A subagent still working (in the background, after the turn)
            // would be cut off: it is left to finish.
            if state.closed
                || state.dormant
                || state.status.busy
                || !state.pending.is_empty()
                || state.agents.active()
                || state.status.session_id.is_none()
            {
                return false;
            }
            state.dormant = true;
            // Events of the process that goes are not passed on.
            state.generation += 1;
            state.status.running = false;
            state.history = Vec::new();
            state.version += 1;
            state.claude.take()
        };
        if let Some(claude) = claude {
            claude.stop();
        }
        true
    }

    /// Wakes a dormant session: reads its chat again (its listeners hear
    /// [`Update::Woke`]). `claude` starts with the next message. Nothing
    /// to do for a session that is not dormant.
    pub fn wake(&self) -> io::Result<()> {
        let _launch = self.inner.launch.lock().unwrap_or_else(|p| p.into_inner());
        self.wake_held()
    }

    /// [`Session::wake`], with the launch lock held. The chat is read
    /// outside the session's lock.
    fn wake_held(&self) -> io::Result<()> {
        let (store, id) = {
            let state = self.state();
            if !state.dormant {
                return Ok(());
            }
            (state.store.clone(), state.status.session_id.clone())
        };
        let stored = match (store, id) {
            (Some(store), Some(id)) => match crate::load_chat(&store, &id) {
                Ok(stored) => Some(stored),
                // Not written yet: it goes on with no transcript.
                Err(e) if e.kind() == io::ErrorKind::NotFound => None,
                Err(e) => return Err(e),
            },
            _ => None,
        };
        let mut state = self.state();
        if !state.dormant {
            return Ok(());
        }
        state.dormant = false;
        if let Some(stored) = stored {
            let mut agents = Agents::new(&state.status.cwd);
            for event in &stored.history {
                agents.fold(event, 0);
            }
            if !stored.history.is_empty() {
                agents.fold(
                    &Event::Ended {
                        reason: "reopened".into(),
                    },
                    0,
                );
            }
            state.agents = agents;
            state.history = stored.history;
            state.status.context_tokens = stored.context;
        }
        state.version += 1;
        state.listeners.retain(|s| s.send(Update::Woke).is_ok());
        Ok(())
    }

    /// Its "don't ask again" rules, as they were kept: for a session
    /// reopened after a restart.
    pub fn set_rules(&self, rules: Vec<Rule>) {
        self.state().rules = rules;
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

    /// The status and whether an answer is awaited, at one moment.
    pub fn snapshot(&self) -> Snapshot {
        let state = self.state();
        Snapshot {
            status: state.status.clone(),
            waiting: !state.pending.is_empty(),
            version: state.version,
            dormant: state.dormant,
            rules: state.rules.clone(),
        }
    }

    /// Ends the session for good: `claude` stops (this waits for it, up to
    /// a moment before it is killed), listeners hear `Ended`, and later
    /// messages are refused. Handles kept elsewhere cannot start it again.
    pub fn close(&self) {
        let claude = {
            let mut state = self.state();
            state.closed = true;
            // Events of the process that goes are not passed on.
            state.generation += 1;
            let claude = state.claude.take();
            if claude.is_some() || state.status.busy || !state.pending.is_empty() {
                let ended = Event::Ended {
                    reason: "closed".into(),
                };
                state.fold(&ended);
                let changes = state.agents.fold(&ended, now_ms());
                state.broadcast(ended);
                state.tell(changes);
            }
            claude
        };
        if let Some(claude) = claude {
            claude.stop();
        }
    }

    /// True once [`Session::close`] ended it.
    pub fn is_closed(&self) -> bool {
        self.state().closed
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
        self.send_with(text, &[])
    }

    /// Sends a user message with images (see [`Session::send`]).
    pub fn send_with(&self, text: &str, images: &[Image]) -> io::Result<()> {
        let _launch = self
            .inner
            .launch
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let closed = || io::Error::new(io::ErrorKind::NotConnected, "the session is closed");
        // A dormant session reads its chat again first.
        self.wake_held()?;
        let mut state = self.state();
        if state.closed {
            return Err(closed());
        }
        // A new effort: between turns, the CLI restarts with it (it takes
        // `--effort` only at launch), resuming the same chat. The old one
        // exits before the new one starts, off the session's lock: two
        // `claude`s never have the chat open at once. Not while a subagent
        // still works: that would kill it; the effort waits, and the user
        // is told.
        if state.relaunch && !state.status.busy && state.pending.is_empty() {
            if state.agents.active() {
                if !state.relaunch_told {
                    state.relaunch_told = true;
                    state.broadcast(Event::Notice {
                        text: "The new effort applies to the first message after the \
                               running agents finish."
                            .into(),
                    });
                }
            } else if let Some(old) = state.claude.take() {
                state.relaunch = false;
                state.relaunch_told = false;
                state.broadcast(Event::Notice {
                    text: "Restarting Claude for the new effort…".into(),
                });
                state.status.running = false;
                // Its last events (its exit) are not passed on.
                state.generation += 1;
                drop(state);
                old.stop_within(RELAUNCH_GRACE);
                state = self.state();
                if state.closed {
                    return Err(closed());
                }
            } else {
                state.relaunch = false;
            }
        }
        if state.claude.is_none() {
            self.start(&mut state)?;
        }
        state.broadcast(Event::UserMessage { text: text.into() });
        state.status.busy = true;
        state.claude_mut()?.send_with(text, images)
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

    /// Answers a question: question text to the chosen label(s). A
    /// question text cut to be shown (`...\n[N more bytes cut]`) is taken
    /// as the question it was cut from.
    pub fn answer(&self, request_id: &str, answers: BTreeMap<String, String>) -> io::Result<()> {
        let mut state = self.state();
        let (_, input) = state.resolve(request_id)?;
        let asked: Vec<&str> = (input["questions"].as_array().into_iter().flatten())
            .filter_map(|q| q["question"].as_str())
            .collect();
        let answers = (answers.into_iter())
            .map(|(question, answer)| (asked_as(&asked, question), answer))
            .collect();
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

    /// Sets how hard Claude thinks: `low`, `medium`, `high`, `xhigh` or
    /// `max`. The CLI takes it only at launch, so it applies from the next
    /// message: a running `claude` restarts then, never in a turn.
    pub fn set_effort(&self, effort: &str) -> io::Result<()> {
        if !EFFORTS.contains(&effort) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("effort is one of {}, not {effort}", EFFORTS.join(", ")),
            ));
        }
        let mut state = self.state();
        if state.status.effort.as_deref() == Some(effort) {
            return Ok(());
        }
        state.status.effort = Some(effort.into());
        state.relaunch = state.claude.is_some();
        state.broadcast(Event::EffortChanged {
            effort: effort.into(),
        });
        Ok(())
    }

    fn start(&self, state: &mut State) -> io::Result<()> {
        let launch = Launch {
            program: self.inner.program.clone(),
            cwd: state.status.cwd.clone(),
            resume: state.status.session_id.clone(),
            model: state.status.model.clone(),
            permission_mode: Some(state.status.mode.clone()).filter(|m| m != "default"),
            effort: state.status.effort.clone(),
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

/// The question of `asked` that `question` is, if it was cut to be shown
/// (the text cut, then `\n[N more bytes cut]`); else `question`.
fn asked_as(asked: &[&str], question: String) -> String {
    if asked.contains(&question.as_str()) {
        return question;
    }
    let Some((head, tail)) = question.rsplit_once("\n[") else {
        return question;
    };
    if !tail.ends_with("more bytes cut]") {
        return question;
    }
    match asked.iter().find(|q| q.starts_with(head)) {
        Some(whole) => (*whole).to_string(),
        None => question,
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
        self.version += 1;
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_cut_question_is_answered_as_the_question_it_was_cut_from() {
        let long = format!("{}?", "why ".repeat(100));
        let asked = ["Which?", long.as_str()];
        assert_eq!(asked_as(&asked, "Which?".into()), "Which?");
        let cut = format!("{}\n[300 more bytes cut]", &long[..100]);
        assert_eq!(asked_as(&asked, cut), long);
        assert_eq!(asked_as(&asked, "Other\n[x]".into()), "Other\n[x]");
        assert_eq!(asked_as(&asked, "Unknown".into()), "Unknown");
    }
}
