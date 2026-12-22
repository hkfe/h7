//! One chat with Claude: its `claude` process (started on the first
//! message) and its live state.

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex, MutexGuard, Weak};
use std::thread;
use std::time::{Duration, Instant};

use h7_backend::{Approval, Backend, Catalog, Driver, Event, Image, Launch};
use serde_json::Value;

use crate::agents::{Agent, Agents, Change, Todo};
use crate::gate::{self, Eligible, Final, GateRequest, Offer, Policy, RuleScope, Verdicts};
use crate::rules::Rule;
use crate::swap::{Fence, HandoffTexts, SwapMemory, Swapped};

mod swapping;

use swapping::Handing;

/// What a session's listeners hear: its events, and what they changed
/// about its subagents and todos.
#[derive(Debug, Clone, PartialEq)]
pub enum Update {
    Event(Event),
    Agent(Change),
    /// A dormant session woke: its stored transcript ([`Session::history`])
    /// was read again.
    Woke,
    /// The thread changed agent in place ([`Transition::swap`]).
    Swapped(Swapped),
    /// Whoever keeps the transcript calls [`Fence::reach`] on it once the
    /// updates before it are in the transcript ([`Transition::fence`]).
    Fence(Fence),
}

/// The tool Claude calls to ask the user to approve its plan.
const PLAN_TOOL: &str = "ExitPlanMode";

/// How long a `claude` retired for a new effort gets to finish writing its
/// chat before it is stopped: the next one resumes that chat.
const RELAUNCH_GRACE: std::time::Duration = std::time::Duration::from_secs(5);

/// What a status line shows about a session.
#[derive(Debug, Clone, PartialEq)]
pub struct Status {
    pub cwd: PathBuf,
    /// The thread's chat: its agent's own id for it. While a change of
    /// agent is pending ([`crate::swap`]), still the chat of the agent it
    /// last settled on.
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
    /// The mode the running agent was asked for and has not confirmed:
    /// `status.mode` is still the one before it.
    pub asked_mode: Option<String>,
    /// How many turns have ended since the session was made.
    pub turns: u64,
    /// The backend it is on, read together with the rest: what is kept of a
    /// thread takes it from here, not from [`Session::backend_id`], which
    /// may already be the next one.
    pub backend: String,
    /// What it remembers of its earlier agents: none if it never changed
    /// agent. Some means H7's own transcript is the thread's history.
    pub swap: Option<SwapMemory>,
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
    /// The agent the thread is on. A leaf lock: held only to copy from it
    /// or set it, never while taking another lock or calling the backend,
    /// so it is safe to read with any lock held (the hub's too). Written
    /// only by [`Transition::swap`], with `state` held.
    current: Mutex<Current>,
    /// Held across every change of [`Phase`] that starts or stops
    /// `claude` (a message, a wake, a sleep; see [`Session::transition`]),
    /// so a relaunch that waits for the old process to exit never races
    /// another start, a chat never has two `claude`s, and nothing wakes a
    /// session while it goes to sleep. Taken before `state`, never while
    /// holding it.
    launch: Mutex<()>,
    state: Mutex<State>,
}

/// The agent a thread is on: see [`Inner::current`].
struct Current {
    backend: Arc<dyn Backend>,
    /// Whether the thread ever changed agent: as [`State::swap`] is some.
    swapped: bool,
}

static NEXT_KEY: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

struct State {
    status: Status,
    history: Vec<Event>,
    /// When each event of `history` was written, if its line said.
    stamps: Vec<Option<u64>>,
    slash_commands: Vec<String>,
    /// The running CLI, if it runs.
    claude: Option<Box<dyn Driver>>,
    /// Open approvals and questions: request id to the tool and the input
    /// Claude asked about.
    pending: HashMap<String, (String, Value)>,
    /// Messages sent while a turn ran: each is written when the turn
    /// before it ends, so one message is one turn and `busy` holds until
    /// the last one is answered. Never filled while idle, but for a pending
    /// change of agent: there it waits for [`Session::renew_handoff`].
    queued: VecDeque<(String, Vec<Image>)>,
    /// What "don't ask again" allowed for the rest of the session.
    rules: Vec<Rule>,
    /// Approvals held while plugin hooks decide on them: clients have not
    /// seen them yet (see [`gate`]).
    gating: HashMap<String, Gating>,
    /// Open approvals re-checked by the hooks after "don't ask again"
    /// covered them: the attempt, its deadline and the rule the hooks
    /// were shown. Only that attempt's answer counts, and only for that
    /// rule.
    regating: HashMap<String, (u64, Instant, Rule, RuleScope)>,
    /// Open approvals the hooks did not all pass in time (one asked, or
    /// failed, or was lost, or the deadline came): "don't ask again" on
    /// another request never allows them.
    vetoed: HashSet<String>,
    /// The offers hooks shaped, for the open requests they asked about.
    offers: HashMap<String, Option<Offer>>,
    /// The plugin hooks approvals go through, if the server set them.
    policy: Option<Arc<dyn Policy>>,
    /// Counts the hooks' attempts: each answer names its own.
    attempts: u64,
    /// How long the hooks get: [`gate::GATE_DEADLINE`].
    deadline: Duration,
    subscribers: Vec<Sender<Event>>,
    listeners: Vec<Sender<Update>>,
    agents: Agents,
    /// Counts processes, so events of an old one are ignored.
    generation: u64,
    /// The chat's cost before the running `claude` started: the CLI
    /// counts each process's cost from 0.
    cost_base: f64,
    /// The effort, or a mode the CLI takes only at launch, changed while
    /// `claude` ran: the next message restarts it with `--resume` and them.
    relaunch: bool,
    /// The user was told the restart waits for running subagents.
    relaunch_told: bool,
    /// The mode the running `claude` was launched in.
    launched_mode: Option<String>,
    /// The mode was chosen (config, user, plugin) or Claude reported it:
    /// every launch passes it. Until then Claude starts in its own
    /// settings' mode.
    mode_known: bool,
    /// See [`Snapshot::asked_mode`]. One that was refused stays here until
    /// the agent next says which mode it is in.
    asked_mode: Option<String>,
    /// See [`Snapshot::turns`].
    turns: u64,
    /// Counts the events sent: see [`Snapshot::version`].
    version: u64,
    life: Life,
    /// Claude's folder, where a sleeping session reads its chat again.
    store: Option<PathBuf>,
    /// H7's folder and Claude's: the folder's own Claude settings load
    /// only if the user trusted it (see [`Launch::project_settings`]).
    trust: Option<(PathBuf, PathBuf)>,
    /// A fork not started yet: the chat it forks, and the message it ends
    /// at. Until Claude gives it its own id, each launch forks again: a
    /// plain resume would continue the chat it forks.
    fork: Option<(String, Option<String>)>,
    /// The agents it was on before, and a change of agent that is pending.
    swap: Option<SwapMemory>,
    /// What a pending change of agent hands over: some exactly while
    /// `swap` has a pending one.
    handing: Option<Handing>,
}

impl Session {
    /// A session on Claude Code, the `claude` at `program`.
    pub(crate) fn new(
        program: PathBuf,
        cwd: PathBuf,
        session_id: Option<String>,
        model: Option<String>,
        mode: Option<String>,
        history: Vec<(Option<u64>, Event)>,
        context_tokens: u64,
    ) -> Session {
        let backend = Arc::new(h7_claude::ClaudeBackend::new(program));
        Session::on(
            backend,
            cwd,
            session_id,
            model,
            mode,
            history,
            context_tokens,
        )
    }

    /// A new session in `cwd` on `backend`, for other crates' tests (a
    /// [`FakeBackend`](h7_backend::fake::FakeBackend)).
    #[cfg(feature = "fake")]
    pub fn on_backend(backend: Arc<dyn Backend>, cwd: PathBuf) -> Session {
        Session::on(backend, cwd, None, None, None, Vec::new(), 0)
    }

    /// A session on `backend`.
    pub(crate) fn on(
        backend: Arc<dyn Backend>,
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
            gating: HashMap::new(),
            regating: HashMap::new(),
            vetoed: HashSet::new(),
            offers: HashMap::new(),
            policy: None,
            attempts: 0,
            deadline: gate::GATE_DEADLINE,
            subscribers: Vec::new(),
            listeners: Vec::new(),
            agents,
            generation: 0,
            cost_base: 0.0,
            relaunch: false,
            relaunch_told: false,
            launched_mode: None,
            mode_known: mode.is_some(),
            asked_mode: None,
            turns: 0,
            version: 0,
            life: Life::Awake,
            store: None,
            trust: None,
            fork: None,
            swap: None,
            handing: None,
        };
        Session {
            inner: Arc::new(Inner {
                key: NEXT_KEY.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
                current: Mutex::new(Current {
                    backend,
                    swapped: false,
                }),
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
        let efforts = efforts(self.backend().as_ref());
        self.state().status.effort = effort.filter(|e| efforts.contains(e));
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

    /// Makes the session a fork of the chat it resumes, ending at message
    /// `at` if given: its first `claude` starts a new chat from it. Until
    /// then it has no chat id of its own, so nothing done to "its chat"
    /// (a name, a pin, plugin meta) reaches the chat it forks.
    pub(crate) fn with_fork(self, at: Option<String>) -> Session {
        {
            let mut state = self.state();
            if let Some(chat) = state.status.session_id.take() {
                state.fork = Some((chat, at));
            }
        }
        self
    }

    /// The chat this session forks, while Claude has not given it its own id.
    pub fn forking(&self) -> Option<String> {
        self.state().fork.as_ref().map(|(chat, _)| chat.clone())
    }

    /// Makes the session one that changed agent before, as it was kept: what
    /// it remembers, and the subagents and todos its transcript shows. The
    /// texts of a pending change come with [`Session::renew_handoff`].
    pub(crate) fn with_swap(self, mut memory: SwapMemory, agents: Agents) -> Session {
        // No process of it runs.
        if let Some(pending) = &mut memory.pending {
            pending.started = None;
        }
        {
            let mut state = self.state();
            let backend = self.backend();
            state.handing = (memory.pending.as_ref())
                .map(|_| Handing::new(backend.as_ref(), HandoffTexts::default()));
            state.swap = Some(memory);
            state.agents = agents;
            self.current().swapped = true;
        }
        self
    }

    /// Marks a session made with no transcript as asleep.
    pub(crate) fn doze(&self) {
        self.state().life = Life::Asleep;
    }

    /// The agent the thread is on now, copied out of its leaf lock.
    fn backend(&self) -> Arc<dyn Backend> {
        Arc::clone(&self.current().backend)
    }

    fn current(&self) -> MutexGuard<'_, Current> {
        (self.inner.current.lock()).unwrap_or_else(|p| p.into_inner())
    }

    /// The id of the backend the thread is on now. It never takes the
    /// session's lock, so it can be asked with the hub's lock held; what
    /// must agree with the status comes from [`Session::snapshot`].
    pub fn backend_id(&self) -> String {
        self.backend().id().into()
    }

    /// Whether H7's own transcript is the thread's history: its backend
    /// cannot read chats back, or the thread changed agent at least once.
    /// Then the transcript is kept by H7, stays in memory while the thread
    /// sleeps, and is never read again from the agent's files. As
    /// [`Session::backend_id`], it never takes the session's lock.
    pub fn owns_transcript(&self) -> bool {
        let (backend, swapped) = {
            let current = self.current();
            (Arc::clone(&current.backend), current.swapped)
        };
        swapped || !backend.caps().history
    }

    /// What its backend can do: what H7 does with the session (fork it,
    /// keep it, put it to sleep, read its chat back) follows these, never
    /// the backend's id.
    pub fn caps(&self) -> h7_backend::Caps {
        self.backend().caps()
    }

    /// Where the session is now.
    pub fn phase(&self) -> Phase {
        self.state().phase()
    }

    /// The models, modes and efforts this session's agent offers: what a
    /// picker lists (the `models` plugin's `/model`).
    pub fn catalog(&self) -> io::Result<Catalog> {
        self.backend().catalog()
    }

    /// Installs the plugin hooks approvals go through (see [`gate`]):
    /// while it is active, a request is held until its hooks answer or
    /// [`gate::GATE_DEADLINE`] passes, and only then allowed, asked or
    /// denied. With none, or none active, nothing waits.
    pub fn set_policy(&self, policy: Arc<dyn Policy>) {
        // The old one goes after the lock: it may still answer.
        let old = self.state().policy.replace(policy);
        drop(old);
    }

    /// The "don't ask again" label clients show for an open request, when
    /// plugin hooks changed it from core's: `Some(None)` if they removed
    /// the offer. `None` when core's own ([`Rule::for_request`]) stands.
    pub fn offer(&self, request_id: &str) -> Option<Option<String>> {
        (self.state().offers.get(request_id)).map(|o| o.as_ref().map(|o| o.label.clone()))
    }

    /// Where "don't ask again" may keep the rule for open request
    /// `request_id`, as hooks left it: empty if it is not offered.
    pub fn offer_scopes(&self, request_id: &str) -> Vec<RuleScope> {
        let state = self.state();
        let Some((tool, input)) = state.pending.get(request_id) else {
            return Vec::new();
        };
        (state.offer_of(request_id, tool, input)).map_or_else(Vec::new, |o| o.scopes)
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
    /// [`Update::Woke`]. True if it was asleep. Nothing is read if H7 owns
    /// the transcript ([`Session::owns_transcript`]): it was never let go.
    fn wake_held(&self) -> io::Result<bool> {
        let owned = self.owns_transcript();
        let (store, id) = {
            let state = self.state();
            if state.life != Life::Asleep {
                return Ok(false);
            }
            (state.store.clone(), state.status.session_id.clone())
        };
        let stored = match (store, id) {
            (Some(store), Some(id)) if !owned => match crate::load_chat(&store, &id) {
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
        self.snapshot_of(&self.state())
    }

    fn snapshot_of(&self, state: &State) -> Snapshot {
        // A swap sets the backend with this lock held.
        Snapshot {
            status: state.status.clone(),
            phase: state.phase(),
            version: state.version,
            rules: state.rules.clone(),
            asked_mode: state.asked_mode.clone(),
            turns: state.turns,
            backend: self.backend_id(),
            swap: state.swap.clone(),
        }
    }

    /// [`Session::snapshot`], and a fence sent at the same moment: once it
    /// is reached ([`Fence::wait`]), the transcript of the listener that
    /// keeps it has everything the snapshot tells of. No fence if nobody
    /// listens.
    pub fn fenced_snapshot(&self) -> (Snapshot, Option<Fence>) {
        let mut state = self.state();
        let fence = Fence::default();
        let update = Update::Fence(fence.clone());
        state.listeners.retain(|s| s.send(update.clone()).is_ok());
        let fence = (!state.listeners.is_empty()).then_some(fence);
        (self.snapshot_of(&state), fence)
    }

    /// Ends the session for good: `claude` stops (this waits for it, up to
    /// a moment before it is killed), listeners hear `Ended`, and later
    /// messages are refused. Handles kept elsewhere cannot start it again.
    /// A relaunch or a change of agent in progress is waited for too: once
    /// this returns, no process of the thread writes its chat any more, so
    /// another thread may resume it.
    ///
    /// Never call it with a [`Transition`] of the session held.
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
        // An old process that is being replaced belongs to whoever holds
        // the launch lock, not to the state any more.
        drop(self.transition());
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

    /// Sends a user message with images (see [`Session::send`]). While a
    /// change of agent is pending, the conversation so far goes before it,
    /// for the agent only.
    pub fn send_with(&self, text: &str, images: &[Image]) -> io::Result<()> {
        let transition = self.transition();
        let closed = || io::Error::new(io::ErrorKind::NotConnected, "the session is closed");
        // A sleeping session reads its chat again first.
        self.wake_held()?;
        let mut state = transition.ready()?;
        if state.life == Life::Closed {
            return Err(closed());
        }
        // A new effort (or a mode the CLI takes only at launch): between
        // turns, the CLI restarts with it, resuming the same chat. The old one
        // exits before the new one starts, off the session's lock: two
        // `claude`s never have the chat open at once. Not while a subagent
        // still works: that would kill it; the change waits, and the user
        // is told.
        if state.relaunch
            && !state.status.busy
            && state.pending.is_empty()
            && state.gating.is_empty()
        {
            if state.agents.active() {
                if !state.relaunch_told {
                    state.relaunch_told = true;
                    state.broadcast(Event::Notice {
                        text: "The new setting applies to the first message after the \
                               running agents finish."
                            .into(),
                    });
                }
            } else if let Some(old) = state.claude.take() {
                state.relaunch = false;
                state.relaunch_told = false;
                state.broadcast(Event::Notice {
                    text: format!("Restarting {} for the new setting…", self.backend().name()),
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
        state.deliver(text, images)
    }

    /// Answers an approval. An error if it is not open (answered already,
    /// from another window, or withdrawn).
    pub fn approve(&self, request_id: &str, approval: Approval) -> io::Result<()> {
        // Refused before the request is resolved, so it stays open to be
        // allowed as it was asked or denied.
        if matches!(approval, Approval::AllowEdited(_)) && !self.caps().edit_input {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                format!(
                    "{} cannot run a call with changed input",
                    self.backend().name()
                ),
            ));
        }
        let mut state = self.state();
        let (tool, input) = state.resolve(request_id)?;
        state.approve(request_id, &tool, &input, approval)
    }

    /// Allows an approval and, for the rest of the session, the calls its
    /// rule covers (see [`Rule`]); they are allowed without asking,
    /// those already waiting (parallel calls) included.
    ///
    /// While plugin hooks are active, each waiting call is checked by them
    /// again as if the new rule had covered it from the start: only one
    /// they all pass is allowed, the others stay open.
    pub fn approve_always(&self, request_id: &str) -> io::Result<()> {
        self.approve_always_in(request_id, RuleScope::Session)
    }

    /// "Don't ask again" from a client that names no scope (a protocol-6
    /// window, which shows the offer as "this session" whatever its
    /// scopes): the session's rule where that is offered. Where the hooks
    /// left only other scopes, the call is allowed once and no rule is
    /// kept, rather than refused while the window has already let it go.
    pub fn approve_always_unscoped(&self, request_id: &str) -> io::Result<()> {
        let scopes = self.offer_scopes(request_id);
        if !scopes.is_empty() && !scopes.contains(&RuleScope::Session) {
            return self.approve(request_id, Approval::Allow);
        }
        self.approve_always(request_id)
    }

    /// [`Session::approve_always`], with the rule kept where `scope` says:
    /// this session, or in `rules.json` for this folder or everywhere.
    /// Only a scope the request's offer names (see [`Session::offer_scopes`]);
    /// nothing is allowed if the rule cannot be kept.
    pub fn approve_always_in(&self, request_id: &str, scope: RuleScope) -> io::Result<()> {
        let mut state = self.state();
        let not_offered = |what: &str| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("\"don't ask again\" {what} is not offered for this request"),
            )
        };
        if matches!(state.offers.get(request_id), Some(None)) {
            return Err(not_offered(""));
        }
        let (tool, input) = (state.pending.get(request_id).cloned())
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no such request"))?;
        // A request with no rule to keep is just allowed (no offer to check).
        let offer = state.offer_of(request_id, &tool, &input);
        if offer.as_ref().is_some_and(|o| !o.scopes.contains(&scope))
            || (offer.is_none() && scope != RuleScope::Session)
        {
            return Err(not_offered(&format!("for {}", scope.name())));
        }
        if scope != RuleScope::Session {
            let (Some((home, _)), Some(rule)) = (&state.trust, Rule::for_request(&tool, &input))
            else {
                return Err(not_offered(&format!("for {}", scope.name())));
            };
            let at = match scope {
                RuleScope::Folder => crate::home::RuleHome::Folder(&state.status.cwd),
                _ => crate::home::RuleHome::Everywhere,
            };
            crate::home::add_rule(home, at, &rule)?;
        }
        let (tool, input) = state.resolve(request_id)?;
        let rule = Rule::for_request(&tool, &input);
        if scope == RuleScope::Session
            && let Some(rule) = &rule
            && !state.rules.contains(rule)
        {
            state.rules.push(rule.clone());
        }
        state.approve(request_id, &tool, &input, Approval::Allow)?;
        let Some(rule) = rule else {
            return Ok(());
        };
        // Not those the hooks held back: the user answers them.
        let mut covered: Vec<String> = (state.pending.iter())
            .filter(|(id, (tool, input))| {
                tool != h7_claude::QUESTION_TOOL
                    && rule.allows(tool, input)
                    && !state.vetoed.contains(*id)
                    && !state.regating.contains_key(*id)
            })
            .map(|(id, _)| id.clone())
            .collect();
        covered.sort();
        if let Some(policy) = state.policy.clone().filter(|p| p.active(&state.status.cwd)) {
            let eligible = vec![Eligible {
                label: rule.label(),
                rule: rule.clone(),
                scope,
            }];
            let deadline = state.deadline;
            let mut asks = Vec::new();
            for id in covered {
                let Some((tool, input)) = state.pending.get(&id).cloned() else {
                    continue;
                };
                let agent = state.agents.for_request(&id);
                let offer = state.offer_of(&id, &tool, &input);
                let ask = state.gate_request(&id, &tool, &input, agent, eligible.clone(), offer);
                state.attempts += 1;
                let attempt = state.attempts;
                state.regating.insert(
                    id,
                    (attempt, Instant::now() + deadline, rule.clone(), scope),
                );
                asks.push((ask, attempt));
            }
            drop(state);
            for (ask, attempt) in asks {
                let id = ask.request_id.clone();
                let inner = Arc::downgrade(&self.inner);
                ask_hooks(policy.as_ref(), ask, deadline, move |verdicts| {
                    regated(&inner, &id, attempt, verdicts)
                });
            }
            return Ok(());
        }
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

    /// Switches the permission mode now, or for the launch. A mode the
    /// running CLI cannot switch to (Claude's `bypassPermissions`) applies
    /// from the next message, which restarts it, as for the effort.
    pub fn set_mode(&self, mode: &str) -> io::Result<()> {
        let mut state = self.state();
        if state.claude.is_some()
            && (self.backend()).mode_at_launch(state.launched_mode.as_deref(), mode)
        {
            state.relaunch = true;
            state.status.mode = mode.into();
            state.mode_known = true;
            state.asked_mode = None;
            state.broadcast(Event::ModeChanged { mode: mode.into() });
            return Ok(());
        }
        match state.claude.as_mut() {
            // It changes when Claude confirms it.
            Some(claude) => {
                claude.set_mode(mode)?;
                state.asked_mode = Some(mode.into());
                // A change of agent made ready before this starts over.
                state.version += 1;
                Ok(())
            }
            None => {
                state.status.mode = mode.into();
                state.mode_known = true;
                state.broadcast(Event::ModeChanged { mode: mode.into() });
                Ok(())
            }
        }
    }

    /// Sets how hard the model thinks: one of the efforts its backend's
    /// catalog lists (Claude's `low` to `max`, Codex's `minimal` to
    /// `xhigh`), or `default` for none (what the CLI picks). It applies
    /// from the next message: a running CLI restarts then, never in a turn.
    pub fn set_effort(&self, effort: &str) -> io::Result<()> {
        let backend = self.backend();
        let efforts = efforts(backend.as_ref());
        if effort != "default" && !efforts.iter().any(|e| e == effort) {
            let why = if efforts.is_empty() {
                format!("{} takes no effort; only default", backend.name())
            } else {
                format!(
                    "effort is default or one of {}, not {effort}",
                    efforts.join(", ")
                )
            };
            return Err(io::Error::new(io::ErrorKind::InvalidInput, why));
        }
        let wanted = (effort != "default").then(|| effort.to_string());
        let mut state = self.state();
        // Another agent has efforts of its own.
        if self.backend_id() != backend.id() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "the thread changed agent meanwhile: set the effort again",
            ));
        }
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
        let backend = self.backend();
        state.forget_started();
        let launch = Launch {
            cwd: state.status.cwd.clone(),
            resume: state.resumes(),
            model: state.status.model.clone(),
            // Always once known, `default` too: without the flag Claude
            // starts in its settings' `defaultMode`, not the chat's.
            mode: state.mode_known.then(|| state.status.mode.clone()),
            effort: state.status.effort.clone(),
            context_tokens: state.status.context_tokens,
            // A folder with no Claude settings of its own is safe for
            // Claude Code untrusted. Another agent reads its own (AGENTS.md,
            // .codex, .gemini, MCP servers) that this cannot see: only a
            // folder the user trusted.
            project_settings: state.trust.as_ref().is_none_or(|(h7_home, claude_dir)| {
                let cwd = &state.status.cwd;
                crate::home::trusted(h7_home, cwd)
                    || (backend.id() == crate::backends::DEFAULT
                        && !crate::home::brings_claude_config(claude_dir, cwd))
            }),
            fork: state.fork.is_some(),
            fork_at: state.fork.as_ref().and_then(|(_, at)| at.clone()),
            hooks: (state.trust.as_ref())
                .is_some_and(|(h7_home, _)| crate::home::hooks_enabled(h7_home)),
        };
        let (claude, events) = backend.spawn(&launch)?;
        state.claude = Some(claude);
        state.launched_mode = launch.mode;
        state.asked_mode = None;
        // Requests of an earlier process are not answered any more.
        state.forget_gating();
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
    for event in events {
        let Some(inner) = inner.upgrade() else { return };
        if !follow(&inner, generation, event) {
            return;
        }
    }
}

/// Folds one event of process `generation` into the session and passes it
/// on. False once that process is no longer the session's.
fn follow(inner: &Arc<Inner>, generation: u64, mut event: Event) -> bool {
    let mut state = inner.state.lock().unwrap_or_else(|p| p.into_inner());
    if state.generation != generation {
        return false;
    }
    // A request clients never saw, withdrawn while its hooks decide.
    if let Event::ApprovalCancelled { request_id } = &event
        && state.gating.remove(request_id).is_some()
    {
        return true;
    }
    // Never ask the hooks with the lock held: the user answers other
    // requests meanwhile.
    if let Some((policy, ask, attempt)) = state.hold(&event) {
        let deadline = state.deadline;
        drop(state);
        let id = ask.request_id.clone();
        let weak = Arc::downgrade(inner);
        ask_hooks(policy.as_ref(), ask, deadline, move |verdicts| {
            gated(&weak, &id, attempt, verdicts)
        });
        return true;
    }
    if state.allowed_by_rule(&event) {
        return true;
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
    // One that left a change of agent pending: the queue waits for the new
    // handoff ([`Session::renew_handoff`]).
    if turn_ended && !state.swap_pending() {
        state.send_queued();
    }
    true
}

/// Asks the hooks about one request: `done` gets their answers, or `None`
/// once `deadline` passes, whichever comes first (the caller makes sure
/// only the first counts).
fn ask_hooks(
    policy: &dyn Policy,
    ask: GateRequest,
    deadline: Duration,
    done: impl Fn(Option<Verdicts>) + Send + Sync + 'static,
) {
    let done = Arc::new(done);
    let late = Arc::clone(&done);
    let timer = thread::Builder::new()
        .name("h7-gate".into())
        .spawn(move || {
            thread::sleep(deadline);
            late(None);
        });
    // No thread for the deadline: the user is asked at once.
    if timer.is_err() {
        done(None);
        return;
    }
    policy.decide(
        ask,
        deadline,
        Box::new(move |verdicts| done(Some(verdicts))),
    );
}

/// True if every hook answered pass, in time.
fn all_passed(verdicts: Option<&Verdicts>) -> bool {
    verdicts.is_some_and(|v| {
        v.missing.is_empty()
            && v.lost.is_empty()
            && (v.answers.iter()).all(|(_, narrow, _)| *narrow == gate::Narrow::Pass)
    })
}

/// The hooks answered a held request, or its deadline passed: it is
/// allowed, shown to the user, or denied. Only the answer of its own
/// attempt counts, once; none for a request withdrawn or a process gone
/// since, and one after the deadline counts as none.
fn gated(inner: &Weak<Inner>, request_id: &str, attempt: u64, verdicts: Option<Verdicts>) {
    let Some(inner) = inner.upgrade() else { return };
    let mut state = inner.state.lock().unwrap_or_else(|p| p.into_inner());
    if state.gating.get(request_id).map(|held| held.attempt) != Some(attempt) {
        return;
    }
    let Some(held) = state.gating.remove(request_id) else {
        return;
    };
    let verdicts = verdicts.filter(|_| Instant::now() <= held.due);
    // Only rules the session still has: one taken back meanwhile allows
    // nothing.
    let now = state.all_rules();
    let eligible: Vec<Eligible> = (held.eligible.iter())
        .filter(|e| {
            now.iter()
                .any(|(rule, scope)| *rule == e.rule && *scope == e.scope)
        })
        .cloned()
        .collect();
    match gate::compose(&eligible, held.offer.clone(), verdicts.as_ref()) {
        Final::Allow { .. } => {
            // A `claude` that went meanwhile has nothing to answer.
            let _ = state.approve(request_id, &held.tool, &held.input, Approval::Allow);
        }
        Final::Ask { offer } => {
            if !all_passed(verdicts.as_ref()) {
                state.vetoed.insert(request_id.to_string());
            }
            if offer != held.offer {
                state.offers.insert(request_id.to_string(), offer);
            }
            state.fold(&held.event);
            let changes = state.agents.fold(&held.event, now_ms());
            state.broadcast(held.event);
            state.tell(changes);
        }
        Final::Deny { by, reason } => {
            let text = format!("denied by {by}: {reason}");
            let denied = Approval::Deny(text.clone());
            let _ = state.approve(request_id, &held.tool, &held.input, denied);
            state.broadcast(Event::Notice { text });
        }
    }
}

/// The hooks answered an open request "don't ask again" covered, or its
/// deadline passed: allowed only if they all passed in time, denied if
/// one denied. Otherwise it stays open for the user, and no later "don't
/// ask again" allows it.
fn regated(inner: &Weak<Inner>, request_id: &str, attempt: u64, verdicts: Option<Verdicts>) {
    let Some(inner) = inner.upgrade() else { return };
    let mut state = inner.state.lock().unwrap_or_else(|p| p.into_inner());
    let Some((mine, due, shown, scope)) = state.regating.get(request_id).cloned() else {
        return;
    };
    if mine != attempt {
        return;
    }
    state.regating.remove(request_id);
    let verdicts = verdicts.filter(|_| Instant::now() <= due);
    let Some((tool, input)) = state.pending.get(request_id).cloned() else {
        return;
    };
    // Only the rule the hooks were shown, if the session still has it.
    let eligible: Vec<Eligible> = (state.eligible(&tool, &input).into_iter())
        .filter(|e| e.rule == shown && e.scope == scope)
        .collect();
    let offer = state.offer_of(request_id, &tool, &input);
    match gate::compose(&eligible, offer.clone(), verdicts.as_ref()) {
        Final::Allow { .. } => {
            if state.resolve(request_id).is_ok() {
                let _ = state.approve(request_id, &tool, &input, Approval::Allow);
            }
        }
        // Any deny wins, even of a call the user was asked about.
        Final::Deny { by, reason } => {
            if state.resolve(request_id).is_ok() {
                let text = format!("denied by {by}: {reason}");
                let _ = state.approve(request_id, &tool, &input, Approval::Deny(text.clone()));
                state.broadcast(Event::Notice { text });
            }
        }
        Final::Ask { offer: shaped } => {
            state.vetoed.insert(request_id.to_string());
            // Narrowed further: "don't ask again" on it follows.
            if shaped != offer {
                state.offers.insert(request_id.to_string(), shaped);
            }
        }
    }
}

/// The efforts `backend` takes ([`h7_backend::Catalog::all_efforts`]):
/// none if it cannot list them.
fn efforts(backend: &dyn Backend) -> Vec<String> {
    match backend.catalog() {
        Ok(catalog) => catalog
            .all_efforts()
            .into_iter()
            .map(String::from)
            .collect(),
        Err(_) => Vec::new(),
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

pub(crate) fn now_ms() -> u64 {
    crate::testkit::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// An approval held while plugin hooks decide on it.
struct Gating {
    /// Which ask of the hooks: only its answer counts.
    attempt: u64,
    /// After this, an answer counts as none.
    due: Instant,
    /// The event, shown to clients only if the user is asked.
    event: Event,
    tool: String,
    input: Value,
    eligible: Vec<Eligible>,
    offer: Option<Offer>,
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
    /// it, up to a moment) and its transcript is let go (unless H7 owns it:
    /// [`Session::owns_transcript`]), but the session stays, with its
    /// settings and rules. False, and nothing changes, unless it is
    /// [`Phase::Idle`] with a chat, no message waiting to be sent and no
    /// subagent still working (it would be cut off).
    pub fn sleep(&self) -> bool {
        let owned = self.session.owns_transcript();
        let claude = {
            let mut state = self.session.state();
            if state.phase() != Phase::Idle
                || state.agents.active()
                || !state.gating.is_empty()
                || !state.queued.is_empty()
                || state.status.session_id.is_none()
            {
                return false;
            }
            state.life = Life::Asleep;
            // Events of the process that goes are not passed on.
            state.generation += 1;
            state.status.running = false;
            if !owned {
                state.history = Vec::new();
                state.stamps = Vec::new();
            }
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

    /// Waits until every event the session sent so far is in the
    /// transcript of the listener that keeps it ([`Update::Fence`]). The
    /// session's version when the fence was sent: every event up to it is
    /// in. An error if the listener does not get there within `timeout`.
    /// With no listener nobody keeps a transcript: nothing is waited for.
    ///
    /// Call it with none of the listener's locks held.
    pub fn fence(&self, timeout: Duration) -> io::Result<u64> {
        let (snapshot, fence) = self.session.fenced_snapshot();
        if fence.is_none_or(|fence| fence.wait(timeout)) {
            return Ok(snapshot.version);
        }
        Err(io::Error::new(
            io::ErrorKind::TimedOut,
            "the thread's events were not all taken in",
        ))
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

    /// Holds an approval for the plugin hooks when they are active: what to
    /// ask them. `None` (nothing held) for any other event, or with no
    /// active hooks.
    fn hold(&mut self, event: &Event) -> Option<(Arc<dyn Policy>, GateRequest, u64)> {
        let Event::ApprovalNeeded {
            request_id,
            tool,
            input,
            tool_use_id,
        } = event
        else {
            return None;
        };
        // A request that reuses an open one's id replaces it: what the
        // hooks said of the old one no longer counts.
        self.regating.remove(request_id);
        self.vetoed.remove(request_id);
        let policy = self.policy.clone().filter(|p| p.active(&self.status.cwd))?;
        let eligible = self.eligible(tool, input);
        let offer = self.default_offer(tool, input);
        let agent_id = (tool_use_id.as_deref()).and_then(|call| self.agents.owner_of_call(call));
        let ask = self.gate_request(request_id, tool, input, agent_id, eligible, offer);
        self.attempts += 1;
        let attempt = self.attempts;
        self.gating.insert(
            request_id.clone(),
            Gating {
                attempt,
                due: Instant::now() + self.deadline,
                event: event.clone(),
                tool: tool.clone(),
                input: input.clone(),
                eligible: ask.eligible.clone(),
                offer: ask.offer.clone(),
            },
        );
        Some((policy, ask, attempt))
    }

    /// The "don't ask again" offer of open request `id` as it stands: as
    /// hooks shaped it, else core's.
    fn offer_of(&self, id: &str, tool: &str, input: &Value) -> Option<Offer> {
        if let Some(shaped) = self.offers.get(id) {
            return shaped.clone();
        }
        self.default_offer(tool, input)
    }

    /// Core's "don't ask again" offer for a request, before hooks.
    fn default_offer(&self, tool: &str, input: &Value) -> Option<Offer> {
        Rule::for_request(tool, input).map(|rule| {
            // Kept beyond the session only with H7's home to keep it in,
            // and everywhere only if it means the same in every folder.
            let scopes = (RuleScope::OFFERABLE.into_iter())
                .filter(|scope| match scope {
                    RuleScope::Session => true,
                    RuleScope::Folder => self.trust.is_some(),
                    _ => self.trust.is_some() && crate::home::everywhere_ok(&rule),
                })
                .collect();
            Offer {
                label: rule.label(),
                rule,
                scopes,
            }
        })
    }

    /// Requests held or re-checked for a process that is gone: their
    /// answers no longer count.
    fn forget_gating(&mut self) {
        self.gating.clear();
        self.regating.clear();
        self.vetoed.clear();
        self.offers.clear();
    }

    /// What the hooks are told about a request.
    fn gate_request(
        &self,
        request_id: &str,
        tool: &str,
        input: &Value,
        agent_id: Option<String>,
        eligible: Vec<Eligible>,
        offer: Option<Offer>,
    ) -> GateRequest {
        GateRequest {
            session_id: self.status.session_id.clone().unwrap_or_default(),
            request_id: request_id.into(),
            generation: self.generation,
            tool: tool.into(),
            input: input.clone(),
            cwd: self.status.cwd.clone(),
            agent_id,
            mode: self.status.mode.clone(),
            eligible,
            offer,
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
        if self.eligible(tool, input).is_empty() {
            return false;
        }
        self.approve(request_id, tool, input, Approval::Allow)
            .is_ok()
    }

    /// Every rule the user made that applies here, with where it is kept:
    /// this session's, then the folder's, everywhere's and config.toml's
    /// (`[approvals] allow`). A folder's own `.h7` never adds any.
    fn all_rules(&self) -> Vec<(Rule, RuleScope)> {
        let mut all: Vec<(Rule, RuleScope)> = (self.rules.iter())
            .map(|r| (r.clone(), RuleScope::Session))
            .collect();
        if let Some((home, _)) = &self.trust {
            let (folder, global) = crate::home::scoped_rules(home, &self.status.cwd);
            let (config, _) = crate::home::config_allow(home);
            all.extend(folder.into_iter().map(|r| (r, RuleScope::Folder)));
            all.extend(global.into_iter().map(|r| (r, RuleScope::Global)));
            all.extend(config.into_iter().map(|r| (r, RuleScope::Config)));
        }
        all
    }

    /// The user's rules that allow this call, wherever they are kept.
    fn eligible(&self, tool: &str, input: &Value) -> Vec<Eligible> {
        (self.all_rules().into_iter())
            .filter(|(rule, _)| rule.allows(tool, input))
            .map(|(rule, scope)| Eligible {
                label: rule.label(),
                rule,
                scope,
            })
            .collect()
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
            return claude.approve(request_id, input, approval, None);
        }
        claude.approve(request_id, input, approval, Some("default"))?;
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
                // A fork has its own chat now: later launches resume it.
                if self
                    .fork
                    .as_ref()
                    .is_some_and(|(chat, _)| chat != session_id)
                {
                    self.fork = None;
                }
                status.model = Some(model.clone());
                status.mode = permission_mode.clone();
                self.mode_known = true;
                self.asked_mode = None;
                self.slash_commands = slash_commands.clone();
                self.chat_started(session_id);
            }
            Event::ApprovalNeeded {
                request_id,
                tool,
                input,
                ..
            } => {
                let asked = (tool.clone(), input.clone());
                self.pending.insert(request_id.clone(), asked);
                // An old re-check of the same id does not answer this one.
                self.regating.remove(request_id);
            }
            Event::Question {
                request_id, input, ..
            } => {
                let asked = (h7_claude::QUESTION_TOOL.to_string(), input.clone());
                self.pending.insert(request_id.clone(), asked);
            }
            Event::ApprovalCancelled { request_id } => {
                self.pending.remove(request_id);
                self.offers.remove(request_id);
                self.regating.remove(request_id);
                self.vetoed.remove(request_id);
            }
            Event::ModelChanged { model } => status.model = Some(model.clone()),
            Event::ModeChanged { mode } => {
                status.mode = mode.clone();
                self.mode_known = true;
                // Not the answer to an earlier wish than the last one.
                self.asked_mode.take_if(|asked| asked == mode);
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
                is_error,
                ..
            } => {
                status.busy = false;
                status.context_tokens = *context_tokens;
                // The model's, which a model change can make smaller.
                if *context_window > 0 {
                    status.context_window = *context_window;
                }
                status.cost_usd = *cost_usd;
                // The main agent's requests end with its turn (clients drop
                // their cards on `turn_ended`); a subagent may still ask.
                let agents = &self.agents;
                let ended: Vec<String> = (self.pending.keys())
                    .filter(|id| agents.for_request(id).is_none())
                    .cloned()
                    .collect();
                for id in ended {
                    self.pending.remove(&id);
                    self.offers.remove(&id);
                    self.regating.remove(&id);
                    self.vetoed.remove(&id);
                }
                self.turns += 1;
                self.turn_over(*is_error);
            }
            Event::Ended { .. } => {
                status.busy = false;
                status.running = false;
                self.pending.clear();
                self.forget_gating();
                self.claude = None;
                if !self.queued.is_empty() {
                    self.queued.clear();
                    self.broadcast(Event::Notice {
                        text: "The agent stopped: the queued messages were not sent.".into(),
                    });
                }
                self.process_over();
            }
            _ => {}
        }
    }

    /// Once no turn runs, starts the next queued message's turn.
    fn send_queued(&mut self) {
        let Some((text, images)) = self.queued.pop_front() else {
            return;
        };
        if let Err(error) = self.deliver(&text, &images) {
            self.queued.clear();
            self.broadcast(Event::Notice {
                text: format!("The queued message was not sent: {error}"),
            });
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
        self.offers.remove(request_id);
        self.regating.remove(request_id);
        self.vetoed.remove(request_id);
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

    fn claude_mut(&mut self) -> io::Result<&mut Box<dyn Driver>> {
        self.claude.as_mut().ok_or_else(|| {
            io::Error::new(io::ErrorKind::NotConnected, "the agent CLI is not running")
        })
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

    fn on_fake() -> Session {
        let backend = Arc::new(h7_backend::fake::FakeBackend::new("codex"));
        Session::on(backend, PathBuf::from("."), None, None, None, Vec::new(), 0)
    }

    #[test]
    fn a_fence_is_passed_once_the_listener_took_in_what_came_before() {
        let session = on_fake();
        let transition = session.transition();
        // Nobody keeps a transcript.
        assert!(transition.fence(Duration::ZERO).is_ok());
        let updates = session.listen();
        let late = transition.fence(Duration::from_millis(10)).unwrap_err();
        assert_eq!(late.kind(), io::ErrorKind::TimedOut);
        session.state().broadcast(Event::ThinkingStarted);
        let version = session.snapshot().version;
        let listening = thread::spawn(move || {
            let mut heard = Vec::new();
            for update in updates {
                match update {
                    Update::Fence(fence) => {
                        fence.reach();
                        if !heard.is_empty() {
                            return heard;
                        }
                    }
                    update => heard.push(update),
                }
            }
            heard
        });
        let fenced = transition.fence(Duration::from_secs(10)).unwrap();
        assert_eq!(fenced, version);
        let heard = listening.join().unwrap();
        assert_eq!(heard, [Update::Event(Event::ThinkingStarted)]);
    }

    #[test]
    fn closing_waits_for_a_process_that_is_being_replaced() {
        let session = on_fake();
        let replacing = session.transition();
        let (done, closed) = mpsc::channel();
        let closing = {
            let session = session.clone();
            thread::spawn(move || {
                session.close();
                let _ = done.send(());
            })
        };
        // It is closed at once, so whoever replaces it starts nothing new.
        while session.phase() != Phase::Closed {
            thread::yield_now();
        }
        assert!(closed.recv_timeout(Duration::from_millis(50)).is_err());
        drop(replacing);
        closed.recv_timeout(Duration::from_secs(10)).unwrap();
        closing.join().unwrap();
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

    // Clients drop the main agent's cards on `turn_ended`: a request still
    // open then would leave the thread "needing you" with nothing to answer.
    #[test]
    fn a_turn_end_closes_the_main_agents_requests_but_not_a_subagents() {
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
        let see = |state: &mut State, event: Event| {
            state.fold(&event);
            state.agents.fold(&event, 0);
        };
        see(&mut state, task("task-1", "look around"));
        see(&mut state, asks("main", "rm -rf build"));
        let mut from_agent = asks("sub", "ls");
        if let Event::ApprovalNeeded { tool_use_id, .. } = &mut from_agent {
            *tool_use_id = Some("task-1".into());
        }
        see(&mut state, from_agent);
        assert_eq!(state.pending.len(), 2);
        see(
            &mut state,
            Event::TurnEnded {
                usage: serde_json::Value::Null,
                context_tokens: 0,
                context_window: 0,
                cost_usd: 0.0,
                duration_ms: 0,
                is_error: false,
            },
        );
        assert_eq!(state.pending.keys().collect::<Vec<_>>(), ["sub"]);
        assert_eq!(state.phase(), Phase::Waiting);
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

    /// Hooks that answer with `verdicts`, or never if `None`; each request
    /// they are asked about is recorded.
    struct Stub {
        verdicts: Option<gate::Verdicts>,
        asked: Mutex<Vec<GateRequest>>,
    }

    impl Policy for Stub {
        fn active(&self, _: &std::path::Path) -> bool {
            true
        }
        fn decide(
            &self,
            req: GateRequest,
            _deadline: std::time::Duration,
            done: Box<dyn FnOnce(gate::Verdicts) + Send>,
        ) {
            self.asked.lock().unwrap().push(req);
            if let Some(v) = &self.verdicts {
                done(v.clone());
            }
        }
    }

    fn gated_session(verdicts: Option<gate::Verdicts>) -> (Session, Arc<Stub>, Receiver<Update>) {
        let session = Session::new(
            PathBuf::from("claude"),
            PathBuf::from("."),
            None,
            None,
            None,
            Vec::new(),
            0,
        );
        let stub = Arc::new(Stub {
            verdicts,
            asked: Mutex::new(Vec::new()),
        });
        session.set_policy(stub.clone());
        // The tests say when the deadline comes: the real one never does.
        session.state().deadline = Duration::from_secs(3600);
        let updates = session.listen();
        (session, stub, updates)
    }

    fn asks(id: &str, command: &str) -> Event {
        Event::ApprovalNeeded {
            request_id: id.into(),
            tool: "Bash".into(),
            input: serde_json::json!({ "command": command }),
            tool_use_id: None,
        }
    }

    fn heard(updates: &Receiver<Update>) -> Vec<Event> {
        updates
            .try_iter()
            .filter_map(|u| match u {
                Update::Event(e) => Some(e),
                _ => None,
            })
            .collect()
    }

    fn answers(narrow: gate::Narrow, choice: gate::OfferChoice) -> Option<gate::Verdicts> {
        Some(gate::Verdicts {
            answers: vec![("guard".into(), narrow, choice)],
            ..gate::Verdicts::default()
        })
    }

    #[test]
    fn a_held_request_is_shown_only_once_the_hooks_ask() {
        let (session, stub, updates) = gated_session(None);
        assert!(follow(&session.inner, 0, asks("r1", "cargo test")));
        // Held: nobody has seen it, and it is not open yet.
        assert!(heard(&updates).is_empty());
        assert!(!session.waiting());
        let asked = stub.asked.lock().unwrap().clone();
        assert_eq!(asked.len(), 1);
        assert_eq!(asked[0].request_id, "r1");
        assert_eq!(asked[0].offer.as_ref().unwrap().label, "cargo test");
        assert!(asked[0].eligible.is_empty());
        // The deadline: it asks, with core's offer.
        gated(&Arc::downgrade(&session.inner), "r1", 1, None);
        assert!(matches!(
            &heard(&updates)[..],
            [Event::ApprovalNeeded { .. }]
        ));
        assert!(session.waiting());
        assert_eq!(session.offer("r1"), None);
        // A late answer changes nothing.
        gated(&Arc::downgrade(&session.inner), "r1", 1, None);
        assert!(heard(&updates).is_empty());
    }

    #[test]
    fn a_request_withdrawn_while_held_is_never_shown() {
        let (session, _stub, updates) = gated_session(None);
        follow(&session.inner, 0, asks("r1", "cargo test"));
        let cancelled = Event::ApprovalCancelled {
            request_id: "r1".into(),
        };
        assert!(follow(&session.inner, 0, cancelled));
        gated(&Arc::downgrade(&session.inner), "r1", 1, None);
        assert!(heard(&updates).is_empty());
        assert!(!session.waiting());
    }

    #[test]
    fn an_answer_for_an_old_process_is_dropped() {
        let (session, _stub, updates) = gated_session(None);
        follow(&session.inner, 0, asks("r1", "cargo test"));
        // The process went and another started.
        {
            let mut state = session.state();
            state.generation += 1;
            state.forget_gating();
        }
        gated(&Arc::downgrade(&session.inner), "r1", 1, None);
        assert!(heard(&updates).is_empty());
        // Its events are not followed either.
        assert!(!follow(&session.inner, 0, asks("r2", "ls")));
    }

    #[test]
    fn a_deny_tells_the_user_who_refused() {
        let deny = gate::Narrow::Deny {
            reason: "no pushes".into(),
        };
        let (session, _stub, updates) = gated_session(answers(deny, Default::default()));
        follow(&session.inner, 0, asks("r1", "git push"));
        let seen = heard(&updates);
        assert_eq!(
            seen,
            [Event::Notice {
                text: "denied by guard: no pushes".into()
            }]
        );
        assert!(!session.waiting());
    }

    #[test]
    fn hooks_that_pass_allow_only_what_a_rule_covers() {
        let pass = answers(gate::Narrow::Pass, Default::default());
        let (session, stub, updates) = gated_session(pass);
        session.set_rules(vec![Rule::Command {
            tool: "Bash".into(),
            words: vec!["cargo".into(), "test".into()],
        }]);
        // Covered: answered without asking (no `claude` here to hear it).
        follow(&session.inner, 0, asks("r1", "cargo test x"));
        assert!(heard(&updates).is_empty());
        assert_eq!(stub.asked.lock().unwrap()[0].eligible.len(), 1);
        // Not covered: asked.
        follow(&session.inner, 0, asks("r2", "cargo build"));
        assert!(matches!(
            &heard(&updates)[..],
            [Event::ApprovalNeeded { .. }]
        ));
    }

    #[test]
    fn a_suppressed_offer_cannot_be_kept() {
        let choice = gate::OfferChoice {
            suppress: true,
            scopes: None,
        };
        let (session, _stub, updates) = gated_session(answers(gate::Narrow::Ask, choice));
        follow(&session.inner, 0, asks("r1", "cargo test"));
        assert_eq!(heard(&updates).len(), 1);
        assert_eq!(session.offer("r1"), Some(None));
        let refused = session.approve_always("r1").unwrap_err();
        assert_eq!(refused.kind(), io::ErrorKind::InvalidInput);
        // Still open: the user can answer it once.
        assert!(session.waiting());
        assert!(session.rules().is_empty());
    }

    #[test]
    fn only_the_answer_of_the_current_attempt_counts() {
        let (session, _stub, updates) = gated_session(None);
        follow(&session.inner, 0, asks("r1", "cargo test"));
        // An answer for another attempt at the same id changes nothing.
        gated(&Arc::downgrade(&session.inner), "r1", 7, None);
        assert!(heard(&updates).is_empty());
        gated(&Arc::downgrade(&session.inner), "r1", 1, None);
        assert_eq!(heard(&updates).len(), 1);
    }

    #[test]
    fn an_answer_after_the_deadline_counts_as_none() {
        let (session, _stub, updates) = gated_session(None);
        session.set_rules(vec![Rule::Command {
            tool: "Bash".into(),
            words: vec!["cargo".into(), "test".into()],
        }]);
        follow(&session.inner, 0, asks("r1", "cargo test"));
        // Its deadline has passed when the pass comes: asked, not allowed.
        if let Some(held) = session.state().gating.get_mut("r1") {
            held.due = Instant::now() - Duration::from_millis(1);
        }
        let pass = answers(gate::Narrow::Pass, Default::default());
        gated(&Arc::downgrade(&session.inner), "r1", 1, pass);
        assert!(matches!(
            &heard(&updates)[..],
            [Event::ApprovalNeeded { .. }]
        ));
        assert!(session.waiting());
    }

    #[test]
    fn dont_ask_again_never_allows_what_the_hooks_held_back() {
        let ask = answers(gate::Narrow::Ask, Default::default());
        let (session, stub, updates) = gated_session(ask);
        follow(&session.inner, 0, asks("r1", "cargo test a"));
        follow(&session.inner, 0, asks("r2", "cargo test b"));
        assert_eq!(heard(&updates).len(), 2);
        // Both were asked by a hook: kept for the user, whatever rule
        // comes (tests/gate.rs answers one "don't ask again").
        let state = session.state();
        assert!(state.vetoed.contains("r1") && state.vetoed.contains("r2"));
        assert_eq!(stub.asked.lock().unwrap().len(), 2);
    }

    #[test]
    fn a_rule_taken_back_while_held_allows_nothing() {
        let (session, _stub, updates) = gated_session(None);
        session.set_rules(vec![Rule::Command {
            tool: "Bash".into(),
            words: vec!["cargo".into(), "test".into()],
        }]);
        follow(&session.inner, 0, asks("r1", "cargo test"));
        session.set_rules(Vec::new());
        let pass = answers(gate::Narrow::Pass, Default::default());
        gated(&Arc::downgrade(&session.inner), "r1", 1, pass);
        assert!(matches!(
            &heard(&updates)[..],
            [Event::ApprovalNeeded { .. }]
        ));
        assert!(session.waiting());
    }

    #[test]
    fn a_held_approval_keeps_the_thread_awake() {
        let (session, _stub, _updates) = gated_session(None);
        follow(&session.inner, 0, asks("r1", "cargo test"));
        assert!(!session.state().gating.is_empty());
    }

    #[test]
    fn without_active_hooks_nothing_is_held() {
        struct Idle;
        impl Policy for Idle {
            fn active(&self, _: &std::path::Path) -> bool {
                false
            }
            fn decide(
                &self,
                _: GateRequest,
                _: std::time::Duration,
                _: Box<dyn FnOnce(gate::Verdicts) + Send>,
            ) {
                panic!("an idle policy is never asked");
            }
        }
        let (session, _stub, updates) = gated_session(None);
        session.set_policy(Arc::new(Idle));
        follow(&session.inner, 0, asks("r1", "cargo test"));
        assert!(matches!(
            &heard(&updates)[..],
            [Event::ApprovalNeeded { .. }]
        ));
    }
}
