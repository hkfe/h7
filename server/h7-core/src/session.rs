//! One chat with Claude: its `claude` process (started on the first
//! message) and its live state.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::io;
use std::path::{Path, PathBuf};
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

/// The tool Claude calls to ask the user to approve its plan.
const PLAN_TOOL: &str = "ExitPlanMode";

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

/// Whether a session is awake, asleep or closed: the one field its other
/// states come from (see [`Phase`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Life {
    Awake,
    /// No `claude`, and its transcript not held (see [`Transition::sleep`]).
    Asleep,
    /// [`Session::close`] ended it: it takes no more messages.
    Closed,
}

/// Where a session is, as seen from outside:
///
/// ```text
/// Asleep --wake--> Idle --send--> Busy --ask--> Waiting
///                   ^  <--turn ends--'  <--answer--'
///                   '----sleep (idle, has a chat)----> Asleep
/// any --close--> Closed
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    /// No `claude`, its transcript not held: a message or an attach wakes it.
    Asleep,
    Idle,
    /// A turn runs.
    Busy,
    /// An approval or question waits for an answer: a subagent can ask
    /// after its turn ended, so this wins over [`Phase::Busy`].
    Waiting,
    Closed,
}

/// A session's status and phase, read together.
#[derive(Debug, Clone, PartialEq)]
pub struct Snapshot {
    pub status: Status,
    pub phase: Phase,
    /// Goes up with every event the session sends; a later snapshot has a
    /// version at least as high.
    pub version: u64,
    /// Its "don't ask again" rules.
    pub rules: Vec<Rule>,
}

impl Snapshot {
    /// An approval or question waits for an answer.
    pub fn waiting(&self) -> bool {
        self.phase == Phase::Waiting
    }

    /// No `claude`, and its transcript not held.
    pub fn asleep(&self) -> bool {
        self.phase == Phase::Asleep
    }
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
    /// Held across every change of [`Phase`] that starts or stops
    /// `claude` (a message, a wake, a sleep; see [`Session::transition`]),
    /// so a relaunch that waits for the old process to exit never races
    /// another start, a chat never has two `claude`s, and nothing wakes a
    /// session while it goes to sleep. Taken before `state`, never while
    /// holding it.
    launch: Mutex<()>,
    state: Mutex<State>,
}

static NEXT_KEY: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

struct State {
    status: Status,
    history: Vec<Event>,
    /// When each event of `history` was written, if its line said.
    stamps: Vec<Option<u64>>,
    slash_commands: Vec<String>,
    claude: Option<Claude>,
    /// Open approvals and questions: request id to the tool and the input
    /// Claude asked about.
    pending: HashMap<String, (String, Value)>,
    /// Messages sent while a turn ran: each is written when the turn
    /// before it ends, so one message is one turn and `busy` holds until
    /// the last one is answered. Never filled while idle.
    queued: VecDeque<(String, Vec<Image>)>,
    /// What "don't ask again" allowed for the rest of the session.
    rules: Vec<Rule>,
    subscribers: Vec<Sender<Event>>,
    listeners: Vec<Sender<Update>>,
    agents: Agents,
    /// Counts processes, so events of an old one are ignored.
    generation: u64,
    /// The chat's cost before the running `claude` started: the CLI
    /// counts each process's cost from 0.
    cost_base: f64,
    /// The effort changed while `claude` ran: the next message restarts it
    /// with `--resume` and the new `--effort`.
    relaunch: bool,
    /// The user was told the new effort waits for running subagents.
    relaunch_told: bool,
    /// The mode was chosen (config, user, plugin) or Claude reported it:
    /// every launch passes it. Until then Claude starts in its own
    /// settings' mode.
    mode_known: bool,
    /// Counts the events sent: see [`Snapshot::version`].
    version: u64,
    life: Life,
    /// Claude's folder, where a sleeping session reads its chat again.
    store: Option<PathBuf>,
    /// H7's folder and Claude's: the folder's own Claude settings load
    /// only if the user trusted it (see [`Launch::project_settings`]).
    trust: Option<(PathBuf, PathBuf)>,
}

impl Session {
    pub(crate) fn new(
        program: PathBuf,
        cwd: PathBuf,
        session_id: Option<String>,
        model: Option<String>,
        mode: Option<String>,
        history: Vec<(Option<u64>, Event)>,
        context_tokens: u64,
    ) -> Session {
        let agents = stored_agents(&cwd, &history);
        let (stamps, history) = history.into_iter().unzip();
        let status = Status {
            cwd,
            session_id,
            model,
            mode: mode.clone().unwrap_or_else(|| "default".into()),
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
            stamps,
            slash_commands: Vec::new(),
            claude: None,
            pending: HashMap::new(),
            queued: VecDeque::new(),
            rules: Vec::new(),
            subscribers: Vec::new(),
            listeners: Vec::new(),
            agents,
            generation: 0,
            cost_base: 0.0,
            relaunch: false,
            relaunch_told: false,
            mode_known: mode.is_some(),
            version: 0,
            life: Life::Awake,
            store: None,
            trust: None,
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

    /// Where the user's trust in folders is kept, and the user's Claude
    /// folder: see [`Launch::project_settings`].
    pub(crate) fn with_trust(self, h7_home: PathBuf, claude_dir: PathBuf) -> Session {
        self.state().trust = Some((h7_home, claude_dir));
        self
    }

    /// Marks a session made with no transcript as asleep.
    pub(crate) fn doze(&self) {
        self.state().life = Life::Asleep;
    }

    /// Where the session is now.
    pub fn phase(&self) -> Phase {
        self.state().phase()
    }

    /// Holds the session's phase: no wake, sleep, message or relaunch runs
    /// until the guard drops. Taken before any lock of the caller's that a
    /// message might wait on.
    pub fn transition(&self) -> Transition<'_> {
        Transition {
            session: self,
            _launch: self.inner.launch.lock().unwrap_or_else(|p| p.into_inner()),
        }
    }

    /// Reads the chat of a sleeping session again, with the launch lock
    /// held (outside the session's lock); its listeners hear
    /// [`Update::Woke`]. True if it was asleep.
    fn wake_held(&self) -> io::Result<bool> {
        let (store, id) = {
            let state = self.state();
            if state.life != Life::Asleep {
                return Ok(false);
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
        if state.life != Life::Asleep {
            return Ok(false);
        }
        state.life = Life::Awake;
        if let Some(stored) = stored {
            // Its subagents as they were seen live, with their events,
            // tools and tokens, which the stored chat does not hold: kept
            // over sleep. Only a session that never ran rebuilds them.
            if state.agents.is_empty() {
                state.agents = stored_agents(&state.status.cwd, &stored.history);
            }
            (state.stamps, state.history) = stored.history.into_iter().unzip();
            state.status.context_tokens = stored.context;
        }
        state.version += 1;
        state.listeners.retain(|s| s.send(Update::Woke).is_ok());
        Ok(true)
    }

    /// Its "don't ask again" rules, as they were kept: for a session
    /// reopened after a restart.
    pub fn set_rules(&self, rules: Vec<Rule>) {
        self.state().rules = rules;
    }

    /// What the chat had cost, as it was kept: for a session reopened
    /// after a restart, whose next `claude` counts from 0 again.
    pub fn set_cost(&self, cost_usd: f64) {
        self.state().status.cost_usd = cost_usd;
    }

    /// The stored transcript of the chat this session was opened from.
    pub fn history(&self) -> Vec<Event> {
        self.state().history.clone()
    }

    /// [`Session::history`], each event with the time (Unix ms) of its
    /// line, if it had one.
    pub fn history_timed(&self) -> Vec<(Option<u64>, Event)> {
        let state = self.state();
        let stamps = state.stamps.iter().copied().chain(std::iter::repeat(None));
        stamps.zip(state.history.iter().cloned()).collect()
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

    /// The status and phase, at one moment.
    pub fn snapshot(&self) -> Snapshot {
        let state = self.state();
        Snapshot {
            status: state.status.clone(),
            phase: state.phase(),
            version: state.version,
            rules: state.rules.clone(),
        }
    }

    /// Ends the session for good: `claude` stops (this waits for it, up to
    /// a moment before it is killed), listeners hear `Ended`, and later
    /// messages are refused. Handles kept elsewhere cannot start it again.
    pub fn close(&self) {
        let claude = {
            let mut state = self.state();
            state.life = Life::Closed;
            // Events of the process that goes are not passed on.
            state.generation += 1;
            state.queued.clear();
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
        let _transition = self.transition();
        let closed = || io::Error::new(io::ErrorKind::NotConnected, "the session is closed");
        // A sleeping session reads its chat again first.
        self.wake_held()?;
        let mut state = self.state();
        if state.life == Life::Closed {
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
                if state.life == Life::Closed {
                    return Err(closed());
                }
            } else {
                state.relaunch = false;
            }
        }
        // A turn runs: the message waits for it to end. Written now, the
        // CLI would queue it and answer it as a turn of its own after this
        // one's result, which ends `busy` while Claude still works.
        if state.status.busy && state.claude.is_some() {
            state.queued.push_back((text.into(), images.to_vec()));
            state.broadcast(Event::Notice {
                text: "Queued: this message is sent when the current turn ends.".into(),
            });
            return Ok(());
        }
        if state.claude.is_none() {
            self.start(&mut state)?;
        }
        // Shown as sent only once it is on its way: a message `claude`
        // could not take is not in the chat (the window gives it back).
        state.claude_mut()?.send_with(text, images)?;
        state.broadcast(Event::UserMessage { text: text.into() });
        state.status.busy = true;
        Ok(())
    }

    /// Answers an approval. An error if it is not open (answered already,
    /// from another window, or withdrawn).
    pub fn approve(&self, request_id: &str, approval: Approval) -> io::Result<()> {
        let mut state = self.state();
        let (tool, input) = state.resolve(request_id)?;
        state.approve(request_id, &tool, &input, approval)
    }

    /// Allows an approval and, for the rest of the session, the calls its
    /// rule covers (see [`Rule`]); they are allowed without asking,
    /// those already waiting (parallel calls) included.
    pub fn approve_always(&self, request_id: &str) -> io::Result<()> {
        let mut state = self.state();
        let (tool, input) = state.resolve(request_id)?;
        let rule = Rule::for_request(&tool, &input);
        if let Some(rule) = &rule
            && !state.rules.contains(rule)
        {
            state.rules.push(rule.clone());
        }
        state.approve(request_id, &tool, &input, Approval::Allow)?;
        let Some(rule) = rule else {
            return Ok(());
        };
        let mut covered: Vec<String> = (state.pending.iter())
            .filter(|(_, (tool, input))| {
                tool != h7_claude::QUESTION_TOOL && rule.allows(tool, input)
            })
            .map(|(id, _)| id.clone())
            .collect();
        covered.sort();
        for id in covered {
            let (tool, input) = state.resolve(&id)?;
            state.approve(&id, &tool, &input, Approval::Allow)?;
        }
        Ok(())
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
                state.mode_known = true;
                state.broadcast(Event::ModeChanged { mode: mode.into() });
                Ok(())
            }
        }
    }

    /// Sets how hard Claude thinks: `low`, `medium`, `high`, `xhigh` or
    /// `max`, or `default` for no `--effort` (what the CLI picks). The CLI
    /// takes it only at launch, so it applies from the next message: a
    /// running `claude` restarts then, never in a turn.
    pub fn set_effort(&self, effort: &str) -> io::Result<()> {
        if effort != "default" && !EFFORTS.contains(&effort) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!(
                    "effort is default or one of {}, not {effort}",
                    EFFORTS.join(", ")
                ),
            ));
        }
        let wanted = (effort != "default").then(|| effort.to_string());
        let mut state = self.state();
        if state.status.effort == wanted {
            return Ok(());
        }
        state.status.effort = wanted;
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
            // Always once known, `default` too: without the flag Claude
            // starts in its settings' `defaultMode`, not the chat's.
            permission_mode: state.mode_known.then(|| state.status.mode.clone()),
            effort: state.status.effort.clone(),
            context_tokens: state.status.context_tokens,
            project_settings: state.trust.as_ref().is_none_or(|(h7_home, claude_dir)| {
                let cwd = &state.status.cwd;
                crate::home::trusted(h7_home, cwd)
                    || !crate::home::brings_claude_config(claude_dir, cwd)
            }),
        };
        let (claude, events) = Claude::spawn(&launch)?;
        state.claude = Some(claude);
        state.cost_base = state.status.cost_usd;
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
    for mut event in events {
        let Some(inner) = inner.upgrade() else { return };
        let mut state = inner.state.lock().unwrap_or_else(|p| p.into_inner());
        if state.generation != generation {
            return;
        }
        if state.allowed_by_rule(&event) {
            continue;
        }
        // The chat's cost: what the processes before this one spent, and
        // this one's own total.
        if let Event::TurnEnded { cost_usd, .. } = &mut event {
            *cost_usd += state.cost_base;
        }
        state.fold(&event);
        let changes = state.agents.fold(&event, now_ms());
        let turn_ended = matches!(event, Event::TurnEnded { .. });
        state.broadcast(event);
        state.tell(changes);
        if turn_ended {
            state.send_queued();
        }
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

/// The subagents and todos a stored chat had, each event folded at the
/// time of its line (else the last line's before it that had one). One
/// that never finished there is stopped at the chat's last time.
fn stored_agents(cwd: &Path, history: &[(Option<u64>, Event)]) -> Agents {
    let mut agents = Agents::new(cwd);
    let mut at = 0;
    for (time, event) in history {
        at = time.unwrap_or(at);
        agents.fold(event, at);
    }
    if !history.is_empty() {
        let ended = Event::Ended {
            reason: "reopened".into(),
        };
        agents.fold(&ended, at);
    }
    agents
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// A session's phase, held: see [`Session::transition`].
pub struct Transition<'a> {
    session: &'a Session,
    _launch: MutexGuard<'a, ()>,
}

impl Transition<'_> {
    /// Wakes a sleeping session: reads its chat again (its listeners hear
    /// [`Update::Woke`]); `claude` starts with the next message. True if it
    /// was asleep; nothing to do for one that is not.
    pub fn wake(&self) -> io::Result<bool> {
        self.session.wake_held()
    }

    /// Puts an idle session to sleep: its `claude` stops (this waits for
    /// it, up to a moment) and its transcript is let go, but the session
    /// stays, with its settings and rules. False, and nothing changes,
    /// unless it is [`Phase::Idle`] with a chat and no subagent still
    /// working (it would be cut off).
    pub fn sleep(&self) -> bool {
        let claude = {
            let mut state = self.session.state();
            if state.phase() != Phase::Idle
                || state.agents.active()
                || state.status.session_id.is_none()
            {
                return false;
            }
            state.life = Life::Asleep;
            // Events of the process that goes are not passed on.
            state.generation += 1;
            state.status.running = false;
            state.history = Vec::new();
            state.stamps = Vec::new();
            state.version += 1;
            state.claude.take()
        };
        if let Some(claude) = claude {
            claude.stop();
        }
        true
    }

    pub fn phase(&self) -> Phase {
        self.session.phase()
    }
}

impl State {
    fn phase(&self) -> Phase {
        match self.life {
            Life::Closed => Phase::Closed,
            Life::Asleep => Phase::Asleep,
            Life::Awake if !self.pending.is_empty() => Phase::Waiting,
            Life::Awake if self.status.busy => Phase::Busy,
            Life::Awake => Phase::Idle,
        }
    }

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
        self.approve(request_id, tool, input, Approval::Allow)
            .is_ok()
    }

    /// Writes the answer to an approval. Allowing Claude's plan
    /// (ExitPlanMode) while in plan mode also takes the session out of plan
    /// mode, to `default` (edits still ask), and says so: the answer is how
    /// the host tells the CLI to switch, and without it H7 would keep
    /// showing, and relaunching with, plan mode.
    fn approve(
        &mut self,
        request_id: &str,
        tool: &str,
        input: &Value,
        approval: Approval,
    ) -> io::Result<()> {
        let leaves_plan = tool == PLAN_TOOL
            && self.status.mode == "plan"
            && !matches!(approval, Approval::Deny(_));
        let claude = self.claude_mut()?;
        if !leaves_plan {
            return claude.approve(request_id, input, approval);
        }
        claude.approve_setting_mode(request_id, input, approval, "default")?;
        self.status.mode = "default".into();
        self.mode_known = true;
        self.broadcast(Event::ModeChanged {
            mode: "default".into(),
        });
        Ok(())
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
                self.mode_known = true;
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
            Event::ModeChanged { mode } => {
                status.mode = mode.clone();
                self.mode_known = true;
            }
            // Claude works: a turn runs, also one it started itself (after
            // a background task) or one that follows another.
            Event::TextDelta { .. }
            | Event::ThinkingDelta { .. }
            | Event::ThinkingStarted
            | Event::Thinking { .. }
            | Event::Text { .. }
            | Event::ToolCall { .. } => status.busy = true,
            Event::TurnEnded {
                context_tokens,
                context_window,
                cost_usd,
                ..
            } => {
                status.busy = false;
                status.context_tokens = *context_tokens;
                // The model's, which a model change can make smaller.
                if *context_window > 0 {
                    status.context_window = *context_window;
                }
                status.cost_usd = *cost_usd;
            }
            Event::Ended { .. } => {
                status.busy = false;
                status.running = false;
                self.pending.clear();
                self.claude = None;
                if !self.queued.is_empty() {
                    self.queued.clear();
                    self.broadcast(Event::Notice {
                        text: "Claude stopped: the queued messages were not sent.".into(),
                    });
                }
            }
            _ => {}
        }
    }

    /// After a turn ends, starts the next queued message's turn.
    fn send_queued(&mut self) {
        let Some((text, images)) = self.queued.pop_front() else {
            return;
        };
        let sent = match self.claude.as_mut() {
            Some(claude) => claude.send_with(&text, &images),
            None => Err(io::Error::new(
                io::ErrorKind::NotConnected,
                "claude is not running",
            )),
        };
        match sent {
            Ok(()) => {
                self.broadcast(Event::UserMessage { text: text.clone() });
                self.status.busy = true;
            }
            Err(error) => {
                self.queued.clear();
                self.broadcast(Event::Notice {
                    text: format!("The queued message was not sent: {error}"),
                });
            }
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

    // A turn H7 did not send (Claude starts one after a background task,
    // or one follows another) still makes the session busy: Esc stops it,
    // and neither a new effort nor sleep kills it.
    #[test]
    fn a_turn_claude_starts_itself_is_busy_until_it_ends() {
        let session = Session::new(
            PathBuf::from("claude"),
            PathBuf::from("."),
            None,
            None,
            None,
            Vec::new(),
            0,
        );
        let mut state = session.state();
        assert_eq!(state.phase(), Phase::Idle);
        state.fold(&Event::TextDelta {
            text: "On it".into(),
        });
        assert!(state.status.busy);
        assert_eq!(state.phase(), Phase::Busy);
        state.fold(&Event::TurnEnded {
            usage: serde_json::Value::Null,
            context_tokens: 10,
            context_window: 0,
            cost_usd: 0.0,
            duration_ms: 0,
            is_error: false,
        });
        assert!(!state.status.busy);
        // A subagent's work alone is not a turn of the chat's.
        state.fold(&Event::Nested {
            parent: "task-1".into(),
            event: Box::new(Event::Text { text: "x".into() }),
        });
        assert!(!state.status.busy);
    }

    fn task(id: &str, what: &str) -> Event {
        Event::ToolCall {
            id: id.into(),
            name: "Task".into(),
            input: serde_json::json!({"description": what}),
        }
    }

    fn done(id: &str) -> Event {
        Event::ToolResult {
            id: id.into(),
            output: "all good".into(),
            is_error: false,
        }
    }

    fn reopened(history: Vec<(Option<u64>, Event)>) -> Vec<crate::Agent> {
        let session = Session::new(
            PathBuf::from("claude"),
            PathBuf::from("."),
            None,
            None,
            None,
            history,
            0,
        );
        session.agents()
    }

    // A reopened chat's subagents all started and ended at 0: the agents
    // list said they ran for 29,000,000 minutes.
    #[test]
    fn resumed_chat_agents_keep_their_start_and_end_times() {
        let agents = reopened(vec![
            (Some(1_000), Event::UserMessage { text: "go".into() }),
            (Some(2_000), task("t1", "trace it")),
            // A line without a time: the one before's.
            (None, task("t2", "test it")),
            (Some(5_000), done("t1")),
            (Some(9_000), done("t2")),
        ]);
        let times: Vec<_> = (agents.iter())
            .map(|a| (a.name.as_str(), a.started_at, a.ended_at))
            .collect();
        assert_eq!(
            times,
            [
                ("trace it", 2_000, Some(5_000)),
                ("test it", 2_000, Some(9_000))
            ]
        );
    }

    #[test]
    fn an_agent_open_when_the_chat_was_saved_stops_at_its_last_line_time() {
        let agents = reopened(vec![
            (Some(2_000), task("t1", "trace it")),
            (
                Some(7_000),
                Event::Text {
                    text: "waiting".into(),
                },
            ),
        ]);
        assert_eq!(agents[0].state, crate::AgentState::Failed);
        assert_eq!(
            (agents[0].started_at, agents[0].ended_at),
            (2_000, Some(7_000))
        );
    }
}
