//! One chat with Claude: its `claude` process (started on the first
//! message) and its live state.

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex, MutexGuard, Weak};
use std::thread;
use std::time::{Duration, Instant};

use h7_backend::{Approval, Backend, Catalog, Driver, Event, Image, Launch, Written};
use serde_json::Value;

use crate::agents::{Agent, Agents, Change, Todo};
use crate::chips::{self, Chip, ChipChange, ChipError, MAX_BODY, MAX_CHIPS, NewChip};
use crate::env::ThreadEnv;
use crate::gate::{self, Eligible, Final, GateRequest, Offer, Policy, RuleScope, Verdicts};
use crate::queue::{self, Queue, QueueError};
use crate::resume::{self, Action, Resume};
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
    /// Its context chips changed: all of them now, and what changed.
    Chips {
        chips: Vec<Chip>,
        change: ChipChange,
    },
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

/// How long a turn gets to end after an interrupt before its `claude` is
/// stopped: the next message starts it again, resuming the chat.
pub const STOP_TIMEOUT: Duration = Duration::from_secs(5);

/// How many denied request ids a session keeps ([`Session::denied`]).
pub const DENIED_KEPT: usize = 64;

/// How often a stop deferred for an open ask looks again.
const ASK_POLL: Duration = Duration::from_millis(50);

/// An interrupted turn that has not ended yet.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Stopping {
    /// Its process's generation.
    generation: u64,
    /// The interrupt's id: see [`State::interrupts`].
    id: u64,
    /// When the interrupt went (or failed to go). `None` while it is held
    /// for the open approvals and questions (see [`State::held_for`]).
    sent: Option<Instant>,
    /// When it first went (or failed to go): one held again and sent
    /// once more keeps this deadline, unless an answer gives a new one.
    went: Option<Instant>,
    /// Whether the interrupt reached `claude`: one that could not be sent
    /// is held again by an ask a retry meets, and goes once it closes.
    delivered: bool,
    /// Whether a turn ran when it came: one held while none ran is not
    /// meant for a turn Claude starts on its own meanwhile.
    turn: bool,
}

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

/// Where a message went (see [`Session::deliver`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sent {
    /// To the agent.
    Now,
    /// Into the queue: it goes when the running turn ends.
    Queued,
}

/// What became of a message sent with a tag (see [`Session::deliver`])
/// after it was queued or written: see [`Session::take_fates`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Fate {
    /// The queue gave it to the agent's input: its turn runs once it is
    /// written (see [`Snapshot::written`]).
    Started(String),
    /// Its turn ended: the agent had it.
    Answered(String),
    /// Written into the running turn (steered): the agent has it.
    Steered(String),
    /// The agent stopped before its write began: it was not sent.
    Dropped(String),
    /// The agent stopped during its turn: whether it read it is not known.
    Cut(String),
    /// Taken back from the queue (see [`Session::withdraw_queued`]): it
    /// was not sent.
    Withdrawn(String),
}

/// A session's status and phase, read together.
#[derive(Debug, Clone, PartialEq)]
pub struct Snapshot {
    pub status: Status,
    pub phase: Phase,
    /// Goes up with every event the session sends; a later snapshot has a
    /// version at least as high.
    pub version: u64,
    /// The tag of the message whose turn runs, until it ends or the agent
    /// stops.
    pub send: Option<String>,
    /// The message whose turn runs is written to the agent's input (true
    /// if no message's turn runs): until then the agent never had it.
    pub written: bool,
    /// Its "don't ask again" rules.
    pub rules: Vec<Rule>,
    /// The messages waiting to be sent, first to go first.
    pub queued: Vec<Arc<queue::Item>>,
    /// The number the next queued message's id gets (see
    /// [`Session::set_queue`]).
    pub queue_next: u64,
    /// The queue waits: no turn's end sends its next message until one
    /// is sent with [`Session::send_queued_now`].
    pub queue_paused: bool,
    /// The ids of the queued messages that wait for a "send now" (the
    /// queue is paused, and they were not queued since): no turn's end
    /// sends them.
    pub queue_waiting: Vec<String>,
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
    /// Messages sent while a turn ran, until the agent has them: given to
    /// that turn where the agent takes it ([`State::hand_over`]), else each
    /// is written when the turn before it ends, so one message is one turn
    /// and `busy` holds until the last one is answered. Left while idle only paused: a kept
    /// queue ([`Session::set_queue`]), or one the user stopped, a turn
    /// failed or Claude stopped before (or could not take); it goes on
    /// with [`Session::send_queued_now`]. Each takes the chips when it is
    /// written (if it takes them at all), so a message Claude never got
    /// leaves them where they were.
    queued: Queue,
    /// The queued messages sent without the chips (a plugin's, or from a
    /// window that never showed them), by id. Not kept across a restart.
    no_chips: HashSet<String>,
    /// The queued messages given to the running turn that the agent has
    /// not read yet, in the order given (see [`State::hand_over`]).
    handed: Vec<Handed>,
    /// The queued messages that go as turns of their own, by id: a
    /// plugin's, and those the agent gave back.
    own_turn: HashSet<String>,
    /// The turn ended with messages given to it unread: the agent starts a
    /// turn for them by itself, so the session stays busy until it says it
    /// has one, or gives them back.
    follows: bool,
    /// The queue waits: no turn's end sends its next message (the server
    /// is stopping, and keeps the queue as it is).
    queue_held: bool,
    /// The user stopped the running turn ([`Session::interrupt`]): the
    /// queue paused then, and the turn's end is no failure of its own.
    interrupted: bool,
    /// The queued message sent now during the running turn
    /// ([`Session::send_queued_now`]): it goes when the turn ends, even
    /// one that failed. Cleared at each turn's end.
    next_now: Option<String>,
    /// The queued message on its way: out of the queue, but kept first in
    /// [`Snapshot::queued`] (and so in what the server keeps) until the
    /// backend takes it, so a crash meanwhile does not lose it. Listed
    /// first, so a change to the queue counts it at place 0.
    sending: Option<Arc<queue::Item>>,
    /// `sending` is a turn's end's, whose thread
    /// ([`Session::send_taken`]) has not sent it yet (it may wait for a
    /// restart): if `claude` exits or the user stops meanwhile, it goes
    /// back first in the queue, paused, and the thread finds nothing to
    /// send.
    sending_taken: bool,
    /// The server is closing the session (see [`Session::closing`]):
    /// nothing more is sent, as once it is closed.
    closing: bool,
    /// Claude works on a turn, from its first work to the turn's end;
    /// also one it started itself. Unlike `busy`, not set for a message
    /// a turn's end took that has not gone yet.
    working: bool,
    /// Context chips for the next message (design spec 10.4), oldest
    /// first, and the next one's id.
    chips: Vec<Chip>,
    next_chip: u64,
    /// The tag of the message whose turn runs, until it ends or the agent stops.
    turn_send: Option<String>,
    /// The write of the message whose turn runs, until the turn ends.
    turn_written: Option<Arc<dyn Written>>,
    /// What became of tagged messages since the last
    /// [`Session::take_fates`].
    fates: Vec<Fate>,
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
    /// The newest requests answered with a deny (by the user, a hook or
    /// a re-check), newest last, at most [`DENIED_KEPT`]: whoever hears
    /// `ApprovalResolved` can ask how it ended ([`Session::denied`]).
    denied: VecDeque<String>,
    /// The offers hooks shaped, for the open requests they asked about.
    offers: HashMap<String, Option<Offer>>,
    /// The plugin hooks approvals go through, if the server set them.
    policy: Option<Arc<dyn Policy>>,
    /// Where each launch gets H7's MCP server, if the server set it.
    mcp: Option<crate::mcp::McpSource>,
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
    /// How long a turn gets to end after an interrupt: [`STOP_TIMEOUT`].
    stop_timeout: Duration,
    /// The interrupted turn that has not ended yet. Only its own
    /// interrupt's watchdog acts on it.
    stopping: Option<Stopping>,
    /// Counts interrupts that started a watchdog: each has its own id.
    interrupts: u64,
    /// The requests the hooks held when the interrupt was held: with the
    /// asks shown, they hold it. Later hook checks do not, so a turn that
    /// keeps making tool calls cannot hold it for ever.
    held_for: HashSet<String>,
    /// When the user last answered the last approval or question open: a
    /// stop deferred for it gives the turn the whole timeout from then.
    /// One Claude withdraws keeps the deadline, and requests the hooks
    /// decide alone do not count.
    asks_closed: Option<Instant>,
    /// The effort, or a mode the CLI takes only at launch, changed while
    /// `claude` ran: the next message restarts it with `--resume` and them.
    relaunch: bool,
    /// The user was told the restart waits for running subagents.
    relaunch_told: bool,
    /// The mode the running `claude` was launched in.
    launched_mode: Option<String>,
    /// A launch looks for its program, off the lock (see
    /// [`Session::start`]); `Some(true)` once the user stopped it then.
    starting: Option<bool>,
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
    /// What it keeps of the shell that opened it: every launch runs in it
    /// (see [`crate::env`]).
    env: Option<ThreadEnv>,
    /// The environment its running CLI started in, and the folder file
    /// it was made of: `/info` tells that one, not today's file.
    launched_env: Option<(crate::env::Changes, crate::env::Folder)>,
    /// "Resume at" (spec §18 R7): it follows every event the session
    /// passes on.
    resume: Resume,
    /// What it asked for and the session has not done yet: see
    /// [`resume_now`].
    resumed: Vec<Action>,
    /// When the timer that calls [`Resume::tick`] fires, if one runs.
    resume_timer: Option<u64>,
    /// The agents it was on before, and a change of agent that is pending.
    swap: Option<SwapMemory>,
    /// What a pending change of agent hands over: some exactly while
    /// `swap` has a pending one.
    handing: Option<Handing>,
}

impl Session {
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
            queued: Queue::default(),
            no_chips: HashSet::new(),
            handed: Vec::new(),
            own_turn: HashSet::new(),
            follows: false,
            queue_held: false,
            interrupted: false,
            next_now: None,
            sending: None,
            sending_taken: false,
            closing: false,
            working: false,
            turn_send: None,
            turn_written: None,
            fates: Vec::new(),
            chips: Vec::new(),
            next_chip: 1,
            rules: Vec::new(),
            gating: HashMap::new(),
            regating: HashMap::new(),
            vetoed: HashSet::new(),
            denied: VecDeque::new(),
            offers: HashMap::new(),
            policy: None,
            mcp: None,
            attempts: 0,
            deadline: gate::GATE_DEADLINE,
            stop_timeout: STOP_TIMEOUT,
            stopping: None,
            interrupts: 0,
            held_for: HashSet::new(),
            asks_closed: None,
            subscribers: Vec::new(),
            listeners: Vec::new(),
            agents,
            generation: 0,
            cost_base: 0.0,
            relaunch: false,
            relaunch_told: false,
            launched_mode: None,
            starting: None,
            mode_known: mode.is_some(),
            asked_mode: None,
            turns: 0,
            version: 0,
            life: Life::Awake,
            store: None,
            trust: None,
            fork: None,
            env: None,
            launched_env: None,
            resume: Resume::default(),
            resumed: Vec::new(),
            resume_timer: None,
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

    /// Whether mode `mode` runs without asking on this session's backend:
    /// its catalog says ([`h7_backend::ModeInfo::bypass`]), never the
    /// mode's id. A catalog that cannot be read counts only Claude's
    /// `bypassPermissions`.
    pub fn mode_bypasses(&self, mode: &str) -> bool {
        match self.backend().catalog() {
            Ok(catalog) => catalog.bypasses(mode),
            Err(_) => mode == "bypassPermissions",
        }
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

    /// Keeps `env`, a shell's environment, for its launches from now on
    /// (a running CLI keeps the one it started with).
    pub fn set_env(&self, env: Option<ThreadEnv>) {
        self.state().env = env;
    }

    /// What it keeps of the shell that opened it.
    pub fn env(&self) -> Option<ThreadEnv> {
        self.state().env.clone()
    }

    /// The changes to the server's environment its next launch makes
    /// (see [`crate::env::launch`]).
    pub fn launch_env(&self) -> crate::env::Changes {
        // The disk is read after the lock: a slow drive never holds the
        // session's events.
        let inputs = self.state().env_inputs();
        inputs.launch(&inputs.folder())
    }

    /// Its environment as `/info` shows it: the running CLI's, else the
    /// one its next launch gets.
    pub fn env_lines(&self) -> Vec<String> {
        let (inputs, launched) = {
            let state = self.state();
            let launched = (state.launched_env.clone()).filter(|_| state.status.running);
            (state.env_inputs(), launched)
        };
        // As in `launch_env`, the disk is read after the lock.
        let (changes, folder) = launched.unwrap_or_else(|| {
            let folder = inputs.folder();
            (inputs.launch(&folder), folder)
        });
        crate::env::describe(
            inputs.env.as_ref(),
            &changes,
            &folder,
            &inputs.cwd,
            &server_var,
        )
    }

    /// The chat this session forks, while Claude has not given it its own id.
    pub fn forking(&self) -> Option<String> {
        self.state().fork.as_ref().map(|(chat, _)| chat.clone())
    }

    /// The message a fork not started yet ends at, if not the last.
    pub fn forking_at(&self) -> Option<String> {
        self.state().fork.as_ref().and_then(|(_, at)| at.clone())
    }

    /// What became of tagged messages since it was last asked, oldest
    /// first (see [`Session::deliver`]).
    pub fn take_fates(&self) -> Vec<Fate> {
        std::mem::take(&mut self.state().fates)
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

    /// Gives each launch from now on H7's MCP server from `tools`, for the
    /// thread the hub names in `thread` (design spec 10.1).
    pub fn set_mcp(
        &self,
        tools: Arc<dyn crate::mcp::McpTools>,
        thread: Arc<std::sync::OnceLock<String>>,
    ) {
        self.state().mcp = Some(crate::mcp::McpSource { tools, thread });
    }

    /// How long the hooks get from now on, in place of
    /// [`gate::GATE_DEADLINE`]: tests that answer for the hooks themselves
    /// use a long one, so the real deadline never comes first.
    #[cfg(test)]
    pub(crate) fn set_deadline(&self, deadline: Duration) {
        self.state().deadline = deadline;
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
            // A fork not started yet reads the chat it forks.
            let id = (state.status.session_id.clone())
                .or_else(|| state.fork.as_ref().map(|(chat, _)| chat.clone()));
            (state.store.clone(), id)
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

    /// Its queued messages, as they were kept: for a session reopened
    /// after a restart. They wait, paused: none goes until one is sent
    /// with [`Session::send_queued_now`] (a new message goes ahead of
    /// them, queued behind a running turn if need be, and they do not
    /// follow it on their own). New ones get ids from `next` on (the kept
    /// [`Snapshot::queue_next`]).
    pub fn set_queue<I: Into<Arc<queue::Item>>>(&self, items: Vec<I>, next: u64) {
        let mut state = self.state();
        state.queued = Queue::restore(items, next);
        state.version += 1;
    }

    /// Stops the queue for good: a turn that ends sends no queued
    /// message, and every change to it (a message queued, an edit, a
    /// withdrawal, a move, "send now") is refused, so the queue stays as
    /// the server keeps it when it stops. Waits for a "send now" under way:
    /// its message was sent, or waits in the queue again.
    pub fn hold_queue(&self) {
        let _transition = self.transition();
        self.state().queue_held = true;
    }

    /// Queued message `id` whole (a record lists a long one by its
    /// start), if `rev` is still its rev.
    pub fn queued(&self, id: &str, rev: u64) -> Result<Arc<queue::Item>, QueueError> {
        let state = self.state();
        match state.sending.as_ref().filter(|item| item.id == id) {
            Some(item) if item.rev == rev => Ok(Arc::clone(item)),
            Some(item) => Err(QueueError::Changed(format!(
                "queued message {id} changed (rev {}, not {rev}): look again",
                item.rev
            ))),
            None => state.queued.get(id, rev),
        }
    }

    /// Changes the text of queued message `id`, if `rev` is still its
    /// rev (another window may have changed it).
    pub fn edit_queued(&self, id: &str, rev: u64, text: &str) -> Result<(), QueueError> {
        let mut state = self.state();
        state.unheld()?;
        state.not_sending(id)?;
        state.queued.edit(id, rev, text)?;
        state.version += 1;
        Ok(())
    }

    /// Takes queued message `id` back: it is not sent.
    pub fn withdraw_queued(&self, id: &str, rev: u64) -> Result<(), QueueError> {
        let mut state = self.state();
        state.unheld()?;
        state.not_sending(id)?;
        let item = state.queued.withdraw(id, rev)?;
        // Never sent: its receipt says so.
        state
            .fates
            .extend(item.send_id.clone().map(Fate::Withdrawn));
        state.hand_over();
        state.version += 1;
        Ok(())
    }

    /// Moves queued message `id` to place `to` (0 goes next), counted as
    /// [`Snapshot::queued`] lists them: a message on its way stays first.
    pub fn move_queued(&self, id: &str, rev: u64, to: usize) -> Result<(), QueueError> {
        let mut state = self.state();
        state.unheld()?;
        state.not_sending(id)?;
        let to = match state.sending {
            Some(_) => to.saturating_sub(1),
            None => to,
        };
        state.queued.move_to(id, rev, to)?;
        // Another put first, or this one moved away: no longer next. One
        // moved past the end of a queue it is alone in stays first.
        let first = (state.next_now.as_deref()).is_some_and(|now| state.queued.is_first(now));
        if !first {
            state.next_now = None;
        }
        state.hand_over();
        state.version += 1;
        Ok(())
    }

    /// Sends queued message `id` now: at once if no turn runs; into the
    /// running turn where the agent takes that ([`Driver::steers`]); else
    /// it goes next, when the running turn ends, even if that turn fails
    /// (the others then wait). A paused queue goes on: the others follow.
    pub fn send_queued_now(&self, id: &str, rev: u64) -> Result<(), QueueError> {
        // Held from the check to the send: no other window's message
        // starts a turn in between, and this one goes first. The server
        // that stops waits for it (see [`Session::hold_queue`]).
        let _transition = self.transition();
        let item = {
            let mut state = self.state();
            state.unheld()?;
            if state.closed() {
                let closed = io::Error::new(io::ErrorKind::NotConnected, "the session is closed");
                return Err(QueueError::Unsent(closed));
            }
            if state.is_handed(id) {
                // The running turn has it already.
                return Ok(());
            }
            state.not_sending(id)?;
            let command = state
                .queued
                .get(id, rev)
                .is_ok_and(|item| slash_command(&item.text));
            if state.turn_runs() {
                state.queued.move_to(id, rev, 0)?;
                state.queued.resume();
                state.next_now = Some(id.into());
                // Asked for now: a plugin's goes into the turn too.
                state.own_turn.remove(id);
                state.hand_over();
                if state.is_handed(id) {
                    state.version += 1;
                    return Ok(());
                }
                let text = match state.steers() {
                    _ if command => {
                        "It goes next: a command never goes into a running turn, so \
                             it is sent when this turn ends."
                    }
                    true => "It goes next: it is sent when this turn ends.",
                    false => {
                        "It goes next: this CLI cannot take a message in the middle \
                              of a turn, so it is sent when this turn ends."
                    }
                };
                state.broadcast(Event::notice(text.into()));
                return Ok(());
            }
            let item = state.queued.withdraw(id, rev)?;
            state.queued.resume();
            state.sending = Some(Arc::clone(&item));
            item
        };
        let chips = !self.state().no_chips.contains(&item.id);
        let sent = self.send_held(
            &item.text,
            &item.images,
            None,
            Some(Arc::clone(&item)),
            How {
                chips,
                ..How::default()
            },
        );
        sent.map(|_| ()).map_err(|e| {
            // Not lost: it waits first in line again, and the queue
            // waits with it. The session cannot close meanwhile: closing
            // takes the transition held here.
            let mut state = self.state();
            state.sending = None;
            state.queued.put_front(item);
            state.queued.pause();
            state.version += 1;
            QueueError::Unsent(e)
        })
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

    /// Whether request `request_id` was answered with a deny: by the
    /// user, a hook or a re-check after "don't ask again". Only the
    /// newest [`DENIED_KEPT`] are kept, so ask when its
    /// `ApprovalResolved` comes.
    pub fn denied(&self, request_id: &str) -> bool {
        self.state().denied.iter().any(|d| d == request_id)
    }

    /// The subagent that made tool call `call`, if a subagent did.
    pub fn owner_of_call(&self, call: &str) -> Option<String> {
        self.state().agents.owner_of_call(call)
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
            send: state.turn_send.clone(),
            written: (state.turn_written.as_ref()).is_none_or(|w| w.done()),
            rules: state.rules.clone(),
            queued: (state.sending.iter().cloned())
                .chain(state.queued.items())
                .collect(),
            queue_next: state.queued.next(),
            queue_paused: state.queued.is_paused(),
            queue_waiting: (state.queued.items().iter())
                .filter(|item| state.queued.waits(&item.id))
                .map(|item| item.id.clone())
                .collect(),
            asked_mode: state.asked_mode.clone(),
            turns: state.turns,
            backend: self.backend_id(),
            swap: state.swap.clone(),
        }
    }

    /// The server is about to close the session (see [`Session::close`],
    /// which may wait for a relaunch under way): from now on nothing is
    /// sent, and a queued message a turn's end took for a relaunch is
    /// not sent after all. So no queued message starts once the session
    /// is out of the server's list, where a server that stops no longer
    /// holds its queue.
    pub fn closing(&self) {
        self.state().closing = true;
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
        // Whoever replaces its process meanwhile starts and sends nothing.
        self.closing();
        // Not while a message is on its way ("send now" takes its item
        // out of the queue until it is sent), nor while an old process is
        // being replaced: that one belongs to whoever holds the lock.
        let _transition = self.transition();
        let claude = {
            let mut state = self.state();
            state.life = Life::Closed;
            // Events of the process that goes are not passed on.
            state.generation += 1;
            state.queued.clear();
            state.sending = None;
            state.sending_taken = false;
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
            state.resume.close();
            state.resumed.clear();
            state.resume_timer = None;
            // Nothing more is told: a listener's channel closes, so its
            // reader ends once it has read what is queued.
            state.listeners.clear();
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

    /// Sends a user message with images (see [`Session::send`]). While a
    /// change of agent is pending, the conversation so far goes before it,
    /// for the agent only.
    pub fn send_with(&self, text: &str, images: &[Image]) -> io::Result<()> {
        self.deliver(text, images, None, true, false).map(|_| ())
    }

    /// Sends a message that does not take the thread's chips: a plugin's
    /// text. They wait for the next message.
    /// Sent during a turn, it waits for a turn of its own: it is a
    /// plugin's, which waits for its answer.
    pub fn send_without_chips(&self, text: &str, images: &[Image]) -> io::Result<()> {
        let _transition = self.transition();
        let how = How {
            own_turn: true,
            ..How::default()
        };
        self.send_held(text, images, None, None, how).map(|_| ())
    }

    /// [`Session::send_with`] (or, without `chips`,
    /// [`Session::send_without_chips`]; with `steer`,
    /// [`Session::steer_as`]), saying whether the message went to the
    /// agent now or waits in the queue. A message with a `tag` is told of
    /// later too (see [`Session::take_fates`]): queued, its item keeps the
    /// tag (see [`queue::Item::send_id`]), and its turn is
    /// [`Snapshot::send`] while it runs.
    pub fn deliver(
        &self,
        text: &str,
        images: &[Image],
        tag: Option<&str>,
        chips: bool,
        steer: bool,
    ) -> io::Result<Sent> {
        match steer {
            true => self.steer_sent(text, images, tag, chips),
            false => {
                let _transition = self.transition();
                let how = How {
                    chips,
                    ..How::default()
                };
                self.send_held(text, images, tag, None, how)
            }
        }
    }

    /// Sends [`resume::CONTINUE`] for "resume at", unless a message of the
    /// user's got there first: that one then is the resumed run.
    fn send_continue(&self) -> io::Result<()> {
        let _transition = self.transition();
        let how = How {
            resuming: true,
            ..How::default()
        };
        self.send_held(resume::CONTINUE, &[], None, None, how)
            .map(|_| ())
    }

    /// Steers (`ctrl+enter`, D10): any message goes into the running turn
    /// where the agent takes that ([`Driver::steers`]); this one goes ahead
    /// of the messages that wait, and where the agent does not, or while a
    /// stopped turn ends, it is first in the queue, sent when the turn
    /// ends, and the user is told. With no turn running it is sent as any
    /// message.
    pub fn steer_with(&self, text: &str, images: &[Image]) -> io::Result<()> {
        self.steer_as(text, images, true)
    }

    /// [`Session::steer_with`] for a message that does not take the
    /// thread's chips (see [`Session::send_without_chips`]) when `chips`
    /// is false.
    pub fn steer_as(&self, text: &str, images: &[Image], chips: bool) -> io::Result<()> {
        self.steer_sent(text, images, None, chips).map(|_| ())
    }

    /// [`Session::steer_as`] for a message sent with `tag` (see
    /// [`Session::deliver`]). One given to the running turn is
    /// [`Sent::Queued`] until the agent reads it.
    fn steer_sent(
        &self,
        text: &str,
        images: &[Image],
        tag: Option<&str>,
        chips: bool,
    ) -> io::Result<Sent> {
        let _transition = self.transition();
        let why = match self.state().steers() {
            _ if slash_command(text) => {
                "Queued first: a command never goes into a running turn, so it \
                 is sent when this turn ends."
            }
            true => "Queued first: it is sent when this turn ends.",
            false => {
                "Queued first: this CLI cannot take a message in the middle of a \
                 turn here, so it is sent when this turn ends."
            }
        };
        let how = How {
            first: Some(why),
            chips,
            ..How::default()
        };
        self.send_held(text, images, tag, None, how)
    }

    /// Sends a session's first message: `held` runs once the launch lock
    /// is held and the launch counts as started, so a message sent after
    /// it comes second and an interrupt after it stops the launch.
    pub fn send_first(&self, text: &str, held: impl FnOnce()) -> io::Result<()> {
        let _transition = self.transition();
        {
            let mut state = self.state();
            if state.claude.is_none() {
                state.starting.get_or_insert(false);
            }
        }
        held();
        let sent = self.send_held(
            text,
            &[],
            None,
            None,
            How {
                chips: true,
                ..How::default()
            },
        );
        if sent.is_err() {
            let mut state = self.state();
            if state.claude.is_none() {
                state.starting = None;
            }
        }
        sent.map(|_| ())
    }

    /// [`Session::send_with`], with [`Session::transition`] held by the
    /// caller. `queued`: the queued item it is, which waits first in line
    /// again (as it was) if a turn runs after all. A resuming one is sent
    /// only if nothing else is (see [`Session::send_continue`]). `tag`: its
    /// `send_id` (see
    /// [`Session::deliver`]).
    fn send_held(
        &self,
        text: &str,
        images: &[Image],
        tag: Option<&str>,
        queued: Option<Arc<queue::Item>>,
        how: How<'_>,
    ) -> io::Result<Sent> {
        let How {
            chips,
            first,
            own_turn,
            resuming,
        } = how;
        let closed = || io::Error::new(io::ErrorKind::NotConnected, "the session is closed");
        // A sleeping session reads its chat again first.
        self.wake_held()?;
        let mut state = self.ready()?;
        if state.closed() {
            return Err(closed());
        }
        // A new setting waiting: between turns, the CLI restarts with it.
        if !state.status.busy {
            state = self.relaunch_held(state)?;
        }
        if resuming && (state.turn_runs() || !state.resume.running()) {
            // Not sent: the user's message is the resumed run.
            return Ok(Sent::Queued);
        }
        // The chips go with the user's messages, not with H7's "continue",
        // and not with a slash command: before it, the CLI would read the
        // command as a prompt. They wait for the next message.
        let with_chips = chips && !resuming && !text.starts_with('/');
        // A turn runs: the message goes into it, where the agent says what
        // becomes of one ([`State::hand_over`]). Any other agent would
        // answer it as a turn of its own after this one's result, which ends
        // `busy` while it still works: there the message waits for the
        // turn to end. A queued message a turn's end took goes first, too.
        if state.turn_runs() {
            let new = queued.is_none();
            let item = match queued {
                Some(item) => {
                    state.sending = None;
                    state.queued.put_front(Arc::clone(&item));
                    item
                }
                // The server is stopping: it keeps the queue as it is
                // (the error is [`QueueError::Held`], as for a change).
                None if state.queue_held => {
                    return Err(io::Error::new(
                        io::ErrorKind::NotConnected,
                        QueueError::Held,
                    ));
                }
                // The message on its way counts: it is back in the queue if
                // `claude` cannot take it.
                None if state.queued.len() + usize::from(state.sending.is_some())
                    >= queue::MAX_QUEUED =>
                {
                    let why = format!(
                        "{} messages wait already: send or withdraw one first",
                        queue::MAX_QUEUED
                    );
                    return Err(io::Error::new(io::ErrorKind::QuotaExceeded, why));
                }
                // A window reads a queued message whole in one line. It
                // keeps its tag: its receipt follows it.
                None => match queue::fits(text, images) {
                    Ok(()) => {
                        let item = state.queued.push_sent(text, images, tag);
                        // It takes the chips there are when it is written,
                        // unless it was sent without them.
                        let State {
                            queued,
                            no_chips,
                            own_turn: own_turns,
                            ..
                        } = &mut *state;
                        no_chips.retain(|id| queued.contains(id));
                        own_turns.retain(|id| queued.contains(id));
                        if own_turn {
                            own_turns.insert(item.id.clone());
                        }
                        if !with_chips {
                            no_chips.insert(item.id.clone());
                        }
                        item
                    }
                    Err(e) => {
                        return Err(io::Error::new(io::ErrorKind::FileTooLarge, e.to_string()));
                    }
                },
            };
            if let Some(why) = first.filter(|_| new) {
                // New, so its rev is its first: the move cannot be refused.
                let _ = state.queued.move_to(&item.id, item.rev, 0);
                state.hand_over();
                match state.is_handed(&item.id) {
                    true => state.version += 1,
                    false => state.broadcast(Event::notice(why.into())),
                }
                return Ok(Sent::Queued);
            }
            // Into the running turn, where the agent takes it: it shows as
            // queued until the agent reads it, at its next step.
            state.hand_over();
            if state.is_handed(&item.id) {
                state.version += 1;
                return Ok(Sent::Queued);
            }
            let text = match state.queued.is_paused() {
                true if state.queued.is_going(&item.id) => {
                    "Queued, ahead of the messages that wait: it is sent when the current \
                     turn ends."
                }
                true => "Queued, behind messages that wait: send one now to go on.",
                false => "Queued: this message is sent when the current turn ends.",
            };
            state.broadcast(Event::notice(text.into()));
            return Ok(Sent::Queued);
        }
        if state.claude.is_none() {
            state = self.start(state)?;
        }
        // An interrupt held while no turn ran (a subagent's ask was open)
        // was not meant for this one.
        state.stopping = None;
        let text = state.chips_for(text, with_chips);
        // Shown as sent only once it is on its way: a message `claude`
        // could not take is not in the chat (the window gives it back).
        let (written, told) = state.write(&text, images)?;
        // A queued message's tag is its own.
        let tag = match &queued {
            Some(item) => item.send_id.clone(),
            None => tag.map(str::to_string),
        };
        // Only its own: another's on its way is not this message.
        if let Some(item) = &queued {
            state.sending = None;
            state.no_chips.remove(&item.id);
            // The queue gave it to the agent.
            state.fates.extend(tag.clone().map(Fate::Started));
        }
        state.turn_written = written;
        state.turn_send = tag.clone();
        state.broadcast(Event::UserMessage { text, send_id: tag });
        state.tell_unhanded(told);
        if with_chips {
            state.chips_sent();
        }
        state.status.busy = true;
        resume_now(&self.inner, &mut state);
        Ok(Sent::Now)
    }

    /// Waits up to `timeout` for the message sent with `tag` to be written
    /// to the agent's input, if its turn runs: true once it is (or its turn
    /// ended), false if the time ran out or the agent stopped first.
    pub fn wait_written(&self, tag: &str, timeout: Duration) -> bool {
        let written = {
            let state = self.state();
            if state.turn_send.as_deref() != Some(tag) {
                // Its turn ended (the agent had it), or it is queued.
                let taken =
                    (state.sending.as_ref()).is_some_and(|i| i.send_id.as_deref() == Some(tag));
                return !taken && !state.queued.has_send(tag);
            }
            state.turn_written.clone()
        };
        written.is_none_or(|w| w.wait(timeout))
    }

    /// Waits up to `timeout` for the message whose turn runs, tagged or
    /// not, to be written to the agent's input: true once it is (or no
    /// message's turn runs).
    pub fn wait_turn_written(&self, timeout: Duration) -> bool {
        let written = self.state().turn_written.clone();
        written.is_none_or(|w| w.wait(timeout))
    }

    /// Between turns, with a new effort (or a mode the CLI takes only at
    /// launch) waiting: the CLI restarts with it, resuming the same chat.
    /// The old one exits before the new one starts, off the session's
    /// lock: two `claude`s never have the chat open at once. Not while a
    /// subagent still works: that would kill it; the change waits, and
    /// the user is told. The caller holds [`Session::transition`]; no
    /// `claude` runs after a restart (the caller starts the new one).
    fn relaunch_held<'a>(
        &'a self,
        mut state: MutexGuard<'a, State>,
    ) -> io::Result<MutexGuard<'a, State>> {
        if !state.relaunch || !state.pending.is_empty() || !state.gating.is_empty() {
            return Ok(state);
        }
        if state.agents.active() {
            if !state.relaunch_told {
                state.relaunch_told = true;
                state.broadcast(Event::notice(
                    "The new setting applies to the first message after the \
                           running agents finish."
                        .into(),
                ));
            }
        } else if let Some(old) = state.claude.take() {
            state.relaunch = false;
            state.relaunch_told = false;
            state.broadcast(Event::notice(format!(
                "Restarting {} for the new setting…",
                self.backend().name()
            )));
            state.status.running = false;
            // Its last events (its exit) are not passed on.
            state.generation += 1;
            drop(state);
            old.stop_within(RELAUNCH_GRACE);
            state = self.state();
            if state.closed() {
                return Err(io::Error::new(
                    io::ErrorKind::NotConnected,
                    "the session is closed",
                ));
            }
        } else {
            state.relaunch = false;
        }
        Ok(state)
    }

    /// Sends the queued message a turn's end took ([`State::sending`])
    /// with a new setting waiting: `claude` restarts with it first, as
    /// for any message (see [`Session::relaunch_held`]). Run on a thread
    /// of its own: the restart waits for the old `claude` to exit. The
    /// session stays busy throughout, so another window's message queues
    /// behind it. If Claude started a turn of its own meanwhile, nothing
    /// restarts or is sent yet: that turn's end sends it (see [`follow`]).
    fn send_taken(&self) {
        let _transition = self.transition();
        let state = self.state();
        // `claude` exited or the user stopped meanwhile: it went back in the queue.
        let Some(item) = state.sending.clone().filter(|_| state.sending_taken) else {
            return;
        };
        if state.working && !state.closed() && !state.queue_held {
            return;
        }
        // Still taken during the restart: Esc meanwhile puts it back.
        let sent = self.relaunch_held(state).and_then(|mut state| {
            if state.closed() || state.queue_held {
                return Err(io::Error::new(
                    io::ErrorKind::NotConnected,
                    QueueError::Held.to_string(),
                ));
            }
            // Stopped meanwhile: it went back in the queue.
            let still = matches!(&state.sending, Some(s) if Arc::ptr_eq(s, &item));
            if !state.sending_taken || !still {
                return Ok(None);
            }
            state.sending_taken = false;
            if state.claude.is_none() {
                state = self.start(state)?;
            }
            let with_chips = !state.no_chips.contains(&item.id) && !item.text.starts_with('/');
            let text = state.chips_for(&item.text, with_chips);
            let (written, told) = state.write(&text, &item.images)?;
            state.no_chips.remove(&item.id);
            if with_chips {
                state.chips_sent();
            }
            // The queue gave it to the agent.
            let tag = item.send_id.clone();
            state.fates.extend(tag.clone().map(Fate::Started));
            state.turn_send = tag;
            state.turn_written = written;
            Ok(Some((state, text, told)))
        });
        let error = match sent {
            Ok(Some((mut state, text, told))) => {
                state.sending = None;
                let send_id = item.send_id.clone();
                state.broadcast(Event::UserMessage { text, send_id });
                state.tell_unhanded(told);
                return;
            }
            Ok(None) => return,
            Err(error) => error,
        };
        let mut state = self.state();
        state.sending_taken = false;
        state.status.busy = false;
        // Closed meanwhile: the queue went with it.
        if state.sending.take().is_none() || state.life == Life::Closed {
            state.version += 1;
            return;
        }
        // Not lost: it waits first in line again (the queue as the
        // stopping server keeps it, or paused).
        state.queued.put_front(item);
        state.queued.pause();
        match state.queue_held || state.closing {
            true => state.version += 1,
            false => state.broadcast(Event::error(format!(
                "The queued message was not sent: {error}. The queue waits: send one \
                     now to go on."
            ))),
        }
    }

    /// Adds a context chip to the next message; its id. At most
    /// [`MAX_CHIPS`] per thread and [`MAX_BODY`] bytes of body.
    pub fn attach_chip(&self, chip: NewChip) -> Result<u64, ChipError> {
        let title = chips::clean_title(&chip.title);
        if title.is_empty() {
            return Err(ChipError::NoTitle);
        }
        if chip.body.len() > MAX_BODY {
            return Err(ChipError::TooLarge);
        }
        let mut state = self.state();
        if state.life == Life::Closed {
            return Err(ChipError::Closed);
        }
        if state.chips.len() >= MAX_CHIPS {
            return Err(ChipError::Full);
        }
        let id = state.next_chip;
        state.next_chip += 1;
        state.chips.push(Chip {
            id,
            plugin: chip.plugin,
            title,
            body: chip.body,
            kind: chip.kind,
            sticky: chip.sticky,
        });
        state.tell_chips(ChipChange::Attached(id));
        Ok(id)
    }

    /// The plugin takes chip `id` back. False if it is gone already.
    pub fn remove_chip(&self, id: u64) -> bool {
        self.drop_chip(id, ChipChange::Removed(id))
    }

    /// The user removes chip `id`: its plugin hears `Dismissed`. False if
    /// it is gone already.
    pub fn dismiss_chip(&self, id: u64) -> bool {
        self.drop_chip(id, ChipChange::Dismissed(id))
    }

    /// Plugin `plugin` stopped: each of its chips goes, as if it removed
    /// them (sticky ones too). How many went.
    pub fn remove_chips_of(&self, plugin: &str) -> usize {
        let mut state = self.state();
        let gone: Vec<u64> = (state.chips.iter())
            .filter(|chip| chip.plugin == plugin)
            .map(|chip| chip.id)
            .collect();
        state.chips.retain(|chip| chip.plugin != plugin);
        for id in &gone {
            state.tell_chips(ChipChange::Removed(*id));
        }
        gone.len()
    }

    fn drop_chip(&self, id: u64, change: ChipChange) -> bool {
        let mut state = self.state();
        let before = state.chips.len();
        state.chips.retain(|chip| chip.id != id);
        if state.chips.len() == before {
            return false;
        }
        state.tell_chips(change);
        true
    }

    /// The chips the next message takes, oldest first.
    pub fn chips(&self) -> Vec<Chip> {
        self.state().chips.clone()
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
        state.show_held_asks_of(&rule);
        // Not those the hooks held back: the user answers them.
        let mut covered: Vec<String> = (state.pending.iter())
            .filter(|(id, (tool, input))| {
                tool != h7_backend::QUESTION_TOOL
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
            // Hooks still loading get the time they need first.
            let deadline = state.deadline + policy.warming();
            let mut asks = Vec::new();
            for id in covered {
                let Some((tool, input)) = state.pending.get(&id).cloned() else {
                    continue;
                };
                let agent = state.agents.for_request(&id);
                let offer = state.offer_of(&id, &tool, &input);
                // A re-check (no tool use id): the hooks saw the call when
                // it was first held.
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

    /// Stops the running turn. Esc means stop: the queue pauses, so the
    /// turn's end sends no queued message (one sent after this still goes;
    /// the others wait for [`Session::send_queued_now`]). A queued message
    /// a turn's end took and has not sent yet (one that waits for a
    /// restart, or for a turn Claude started itself) waits first in line
    /// again.
    /// While an approval or question is open
    /// (shown, or held for the hooks), a subagent's after the turn too, the
    /// interrupt is held, with a notice, and goes once the last one closes
    /// (if a turn ran, only while it still runs). One repeated while only
    /// hook checks are open keeps the first one's clock (if the first one
    /// reached `claude`; otherwise it is held and goes again). If the turn has not
    /// ended [`STOP_TIMEOUT`] after the interrupt went, `claude` is stopped
    /// (listeners hear `Ended`); the next message starts it again, resuming
    /// the chat. The clock waits while the user is asked: stopping would
    /// drop the ask. An answer gives the turn the whole timeout again; an
    /// ask Claude withdraws does not. A backend that cannot resume a chat is not stopped
    /// once it started one, which would lose the chat: a notice says the
    /// turn goes on. An interrupt held while no turn ran is dropped if
    /// Claude starts one on its own meanwhile. A stop keeps the messages
    /// queued behind the turn, paused, as when `claude` exits on its own.
    /// An interrupt that could not be sent is an error, and is watched too.
    /// Esc also cancels a wait to resume after a usage limit (the TUI
    /// sends Esc in an idle thread too, for the wait it cannot see); with
    /// no turn running, no ask open and no interrupt held, that is all it
    /// does.
    pub fn interrupt(&self) -> io::Result<()> {
        let mut state = self.state();
        let cancelled = state.resume.cancel();
        state.resumed.extend(cancelled);
        resume_now(&self.inner, &mut state);
        // Esc means stop: the queue pauses. A queued message a turn's end
        // took and has not sent yet waits first in line again.
        if state.turn_runs() {
            if std::mem::take(&mut state.sending_taken)
                && let Some(item) = state.sending.take()
            {
                state.queued.put_front(item);
                // Nothing else runs: no turn's end comes to end `busy`.
                if !state.working {
                    state.status.busy = false;
                }
            }
            // A turn still runs: its end is no failure of its own.
            if state.status.busy {
                state.interrupted = true;
            }
            state.pause_queue("Stopped");
        }
        if state.claude.is_none() {
            // A launch still looking for its program: it stops there, and
            // its message is not sent.
            if state.starting.is_some() {
                state.starting = Some(true);
            }
            return Ok(());
        }
        let busy = state.status.busy;
        let asked = state.asks_open();
        // No turn, no ask and no interrupt held: nothing to stop, and
        // `claude` is not told. One held for an ask that closed goes now.
        if !busy && !asked && state.stopping.is_none() {
            return Ok(());
        }
        // Only an ask the user sees holds an interrupt that already went
        // again: a hook check alone keeps its clock.
        let shown = !state.pending.is_empty();
        let went = state
            .stopping
            .is_some_and(|s| s.generation == state.generation && s.delivered);
        if asked {
            state.held_for = state.gating.keys().cloned().collect();
        }
        if shown {
            state.broadcast(Event::notice(
                "The interrupt waits for the open approval or question: it goes once \
                       that is answered."
                    .into(),
            ));
        } else if asked && !went {
            // No card: the hooks decide by their deadline.
            state.broadcast(Event::notice(
                "The interrupt waits for the hooks to decide the open request.".into(),
            ));
        }
        // Watched even if it did not go: a `claude` whose stdin broke may
        // still run, and nothing else would end its turn.
        let sent = (!asked)
            .then(|| state.claude.as_mut().map(|claude| claude.interrupt()))
            .flatten();
        let generation = state.generation;
        let now = sent.as_ref().map(|_| Instant::now());
        let delivered = matches!(sent, Some(Ok(())));
        // An interrupt that met no turn and no ask has nothing to stop:
        // an earlier one held while no turn ran is done too.
        if !busy && !asked {
            state.stopping = None;
        }
        let watched = match state.stopping.as_mut() {
            Some(stopping) if stopping.generation == generation => {
                // Held again for an ask shown after it went, or for any ask
                // if it never reached `claude`: it goes again once that
                // closes.
                let again = shown || (asked && !stopping.delivered);
                // One still held to go again stays held unless this one
                // reached the driver: the watchdog sends it once the asks
                // close.
                stopping.sent = match (again, now) {
                    (true, _) => None,
                    (false, None) => stopping.sent,
                    (false, Some(_)) => stopping.sent.or(stopping.went).or(now),
                };
                stopping.went = stopping.went.or(now);
                stopping.delivered |= delivered;
                stopping.turn |= busy;
                true
            }
            _ => false,
        };
        if (busy || asked) && !watched {
            state.interrupts += 1;
            let id = state.interrupts;
            state.stopping = Some(Stopping {
                generation,
                id,
                sent: now,
                went: now,
                delivered,
                turn: busy,
            });
            let timeout = state.stop_timeout;
            let inner = Arc::downgrade(&self.inner);
            let spawned = thread::Builder::new()
                .name("h7-stop".into())
                .spawn(move || watch_stop(&inner, generation, id, timeout));
            // The interrupt still went, unless an ask holds it: a later
            // one tries again.
            if let Err(error) = spawned {
                state.stopping = None;
                // Held, it would never go: the notice said it would.
                if asked {
                    state.held_for.clear();
                    return Err(io::Error::other(format!(
                        "The interrupt could not be held for the open ask: {error}"
                    )));
                }
                state.broadcast(Event::warn(format!(
                    "A turn that ignores the interrupt will not be stopped: {error}"
                )));
            }
        }
        sent.unwrap_or(Ok(()))
    }

    /// How long a turn gets to end after [`Session::interrupt`] before
    /// `claude` is stopped ([`STOP_TIMEOUT`] unless set).
    pub fn set_stop_timeout(&self, timeout: Duration) {
        self.state().stop_timeout = timeout;
    }

    /// Turns "resume at" on or off (on by default, decision D5); off ends a
    /// wait quietly.
    pub fn set_auto_resume(&self, on: bool) {
        let mut state = self.state();
        state.resume.set_enabled(on);
        resume_now(&self.inner, &mut state);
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
    /// catalog lists (Claude's `low` to `max`, Codex's `none` to `xhigh`,
    /// and any other the CLI said a model takes), or `default` for none
    /// (what the CLI picks). It applies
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

    /// The effort a kept thread had, before anything runs. It was checked
    /// when it was set; now, after a restart, the CLI may not have said yet
    /// which efforts its models take, so the catalog cannot tell.
    pub fn restore_effort(&self, effort: &str) {
        self.state().status.effort = (effort != "default").then(|| effort.to_string());
    }

    /// Starts the CLI, with the launch lock held (see
    /// [`Session::transition`]): nothing else starts one meanwhile. What
    /// reads the disk (the folder's file and trust, Volta's project, the
    /// program on PATH) runs off the session's lock, so a slow drive never
    /// holds its events or the snapshots other threads take of it.
    fn start<'a>(&'a self, mut state: MutexGuard<'a, State>) -> io::Result<MutexGuard<'a, State>> {
        let inputs = state.env_inputs();
        let trust = state.trust.clone();
        let mcp = state.mcp.clone();
        // Marked already by [`Session::send_first`], where an interrupt
        // may have come.
        state.starting.get_or_insert(false);
        drop(state);
        let found = self.find_program(inputs, trust, mcp.as_ref());
        let mut state = self.state();
        let stopped = state.starting.take() == Some(true);
        let (mut launch, env, folder, hold) = found?;
        if state.life == Life::Closed {
            return Err(io::Error::new(
                io::ErrorKind::NotConnected,
                "the session is closed",
            ));
        }
        if stopped {
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "stopped before Claude started: the message was not sent",
            ));
        }
        state.forget_started();
        launch.resume = state.resumes();
        launch.model = state.status.model.clone();
        // Always once known, `default` too: without the flag Claude
        // starts in its settings' `defaultMode`, not the chat's.
        launch.mode = state.mode_known.then(|| state.status.mode.clone());
        launch.effort = state.status.effort.clone();
        launch.context_tokens = state.status.context_tokens;
        launch.fork = state.fork.is_some();
        launch.fork_at = state.fork.as_ref().and_then(|(_, at)| at.clone());
        let (claude, events) = self.backend().spawn(&launch)?;
        // The launch's MCP token lives as long as its CLI.
        let claude = match hold {
            Some(hold) => Box::new(crate::mcp::WithMcp {
                driver: claude,
                _hold: hold,
            }),
            None => claude,
        };
        state.claude = Some(claude);
        state.launched_env = Some((env, folder));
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
        Ok(state)
    }

    /// What a launch needs from the disk (see [`Session::start`]): its
    /// launch with its program, its environment and its folder's file.
    fn find_program(
        &self,
        inputs: EnvInputs,
        trust: Option<(PathBuf, PathBuf)>,
        mcp: Option<&crate::mcp::McpSource>,
    ) -> io::Result<(
        Launch,
        crate::env::Changes,
        crate::env::Folder,
        Option<crate::mcp::McpHold>,
    )> {
        let backend = self.backend();
        let cwd = inputs.cwd.clone();
        let folder = inputs.folder();
        let env = inputs.launch(&folder);
        let mut launch = Launch {
            project_settings: trust.as_ref().is_none_or(|(h7_home, claude_dir)| {
                // A folder with no Claude settings of its own is safe for
                // Claude Code untrusted. Another agent reads its own
                // (AGENTS.md, .codex, .gemini, MCP servers) that this cannot
                // see: only a folder the user trusted.
                crate::home::trusted(h7_home, &cwd)
                    || (backend.id() == crate::backends::DEFAULT
                        && !crate::home::brings_claude_config(claude_dir, &cwd))
            }),
            hooks: (trust.as_ref()).is_some_and(|(h7_home, _)| crate::home::hooks_enabled(h7_home)),
            env: env.clone(),
            cwd,
            ..Launch::default()
        };
        // A PATH folder on a drive that does not answer (chaos tests).
        crate::testkit::fault("launch.lookup")?;
        // Not found: the error says why, and the spawn is not tried (it
        // would look again, with the session's lock held).
        launch.program = backend.program_for(&launch)?;
        // H7's tools, when a plugin serves any for this thread's folder.
        // A backend that cannot take them leaves the server out.
        let (server, hold) = (mcp)
            .and_then(|m| m.prepare(&launch.cwd, backend.id(), launch.program.as_deref()))
            .unzip();
        launch.mcp = server;
        Ok((launch, env, folder, hold))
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
    // What became of a message given to the running turn.
    if let Event::Steered { id, taken } = &event {
        if *taken {
            state.line_taken(id);
            state.hand_over();
            return true;
        }
        if !state.line_back(id) {
            return true;
        }
        // Its turn ended before, and none follows after all.
        state.status.busy = false;
        state.working = false;
        state.stopping = None;
        if std::mem::take(&mut state.interrupted) {
            state.broadcast(Event::notice(
                "Stopped before the agent read your message: it waits in the queue.".into(),
            ));
        }
        return go_on(inner, state);
    }
    // A request clients never saw, withdrawn while its hooks decide (or
    // while it waits for one held before it).
    if let Event::ApprovalCancelled { request_id } = &event
        && state.gating.remove(request_id).is_some()
    {
        state.release_asks();
        return true;
    }
    // An ask of a subagent that failed already is withdrawn: no hook or
    // rule answers it.
    if state.agents.asks_for_failed(&event) {
        state.show(event);
        return true;
    }
    // Never ask the hooks with the lock held: the user answers other
    // requests meanwhile.
    if let Some((policy, ask, attempt, deadline)) = state.hold(&event) {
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
    let turn_ended = matches!(event, Event::TurnEnded { .. });
    let failed = matches!(event, Event::TurnEnded { is_error: true, .. });
    state.show(event);
    // A turn's end drops the main agent's held requests: a subagent's
    // ask that waited behind one goes now.
    state.release_asks();
    if !turn_ended {
        // The agent may take messages only from some point of its turn on.
        state.hand_over();
    } else {
        // A failed turn pauses the queue; a stopped one paused it already.
        let stopped = std::mem::take(&mut state.interrupted);
        let now = state.next_now.take();
        if failed && !stopped {
            // One an earlier turn's end took, not sent yet (it waited for
            // this turn, which Claude started itself): first in line again.
            if std::mem::take(&mut state.sending_taken)
                && let Some(item) = state.sending.take()
            {
                state.queued.put_front(item);
            }
            // The turn's own notice said it failed already. One the user
            // sent now during the turn still goes.
            let kept = match now {
                Some(id) if !state.queue_held => state.queued.pause_but(&id),
                _ => false,
            };
            if !kept {
                state.pause_queue("After the failed turn");
            } else if state.queued.is_paused() {
                state.broadcast(Event::notice(
                    "After the failed turn: the message sent now still goes; the \
                           other queued messages wait. Send one now to go on."
                        .into(),
                ));
            }
        }
        // Messages given to the turn that it did not read: the agent goes
        // on with them by itself.
        if !state.handed.is_empty() {
            state.follows = true;
            state.status.busy = true;
            state.version += 1;
        } else {
            return go_on(inner, state);
        }
    }
    resume_now(inner, &mut state);
    true
}

/// Goes on with the queue once no turn runs, as at a turn's end.
fn go_on(inner: &Arc<Inner>, mut state: MutexGuard<'_, State>) -> bool {
    // With a new setting waiting, the next message restarts `claude`,
    // which waits for the old one to exit, off this thread.
    let taken = if state.sending.is_some() {
        // One is on its way already: the next goes after it, and a
        // turn's end taken still starts its turn: this end may be
        // that of a turn Claude started before it went, which it
        // waited for (see [`Session::send_taken`]).
        if state.sending_taken {
            state.status.busy = true;
        }
        state.sending_taken
    } else {
        // One that left a change of agent pending: the queue waits for
        // the new handoff ([`Session::renew_handoff`]).
        !state.swap_pending() && state.next_queued()
    };
    if taken {
        resume_now(inner, &mut state);
        drop(state);
        let session = Session {
            inner: Arc::clone(inner),
        };
        thread::spawn(move || session.send_taken());
        return true;
    }
    // Those behind the one that went go into its turn.
    state.hand_over();
    resume_now(inner, &mut state);
    true
}

/// Watches the turn interrupt `id` interrupted in process `generation`.
/// An interrupt held for an open ask goes once none is open (and is done
/// if no turn runs). Then, if the turn has not ended `timeout` later, the
/// process is stopped (or, on a backend that cannot resume, a notice says
/// so). While the user is asked it waits, and gives the turn `timeout`
/// again once the last ask closes.
fn watch_stop(inner: &Weak<Inner>, generation: u64, id: u64, timeout: Duration) {
    let poll = ASK_POLL.min(timeout);
    let mut due = Instant::now();
    loop {
        thread::sleep(due.saturating_duration_since(Instant::now()));
        let Some(inner) = inner.upgrade() else { return };
        // Held while the old process goes, as for a relaunch: the next
        // message never starts a second `claude` on the chat meanwhile.
        let _launch = inner.launch.lock().unwrap_or_else(|p| p.into_inner());
        let mut state = inner.state.lock().unwrap_or_else(|p| p.into_inner());
        let Some(stopping) = state.stopping.filter(|s| s.id == id) else {
            return;
        };
        if state.generation != generation {
            // The process went another way: a later interrupt watches anew.
            state.stopping = None;
            return;
        }
        let Some(sent) = stopping.sent else {
            // The asks shown, and the hook checks it was held for (each
            // ends by the hooks' deadline), hold it.
            let State {
                held_for, gating, ..
            } = &mut *state;
            held_for.retain(|request| gating.contains_key(request));
            if !state.pending.is_empty() || !state.held_for.is_empty() {
                due = Instant::now() + poll;
                continue;
            }
            // Held while no turn ran, and Claude started one on its own
            // since: that turn was not the one interrupted.
            if !stopping.turn && state.status.busy {
                state.stopping = None;
                return;
            }
            // The last ask closed and the turn runs on: the interrupt goes.
            let sent = state.claude.as_mut().map(|claude| claude.interrupt());
            let delivered = matches!(sent, Some(Ok(())));
            if let Some(Err(error)) = sent {
                state.broadcast(Event::error(format!(
                    "The interrupt could not be sent: {error}"
                )));
            }
            // Held while no turn ran: there is none to stop.
            if !state.status.busy {
                state.stopping = None;
                return;
            }
            // A deadline set before it was held again still counts: only
            // an answer (see `asks_closed`) gives the turn a new one.
            let went = stopping.went.unwrap_or_else(Instant::now);
            state.stopping = Some(Stopping {
                sent: Some(went),
                went: Some(went),
                delivered,
                ..stopping
            });
            // Looks again soon: held again for a later ask, it goes as
            // soon as that closes.
            due = Instant::now() + poll;
            continue;
        };
        // No turn runs: there is none to stop.
        if !state.status.busy {
            state.stopping = None;
            return;
        }
        // Only asks the user sees hold it: requests the hooks decide alone
        // never put the stop off.
        if !state.pending.is_empty() {
            due = Instant::now() + poll;
            continue;
        }
        // An ask the user answered after the interrupt gives the turn the
        // whole timeout from then (one Claude withdrew does not).
        let from = state.asks_closed.map_or(sent, |at| at.max(sent));
        let end = from + timeout;
        if Instant::now() < end {
            // Looks again meanwhile: an interrupt held again goes as soon
            // as its ask closes.
            due = end.min(Instant::now() + poll);
            continue;
        }
        state.stopping = None;
        // Nothing to resume: `claude` had not started the chat.
        let fresh = state.fork.is_none() && state.status.session_id.is_none();
        // Stopping would lose a chat the backend cannot resume (with no
        // chat yet, there is none to lose).
        let backend = Session {
            inner: Arc::clone(&inner),
        }
        .backend();
        if !backend.caps().resume && !fresh {
            state.broadcast(Event::warn(format!(
                "The turn has not ended {}s after the interrupt. {} cannot resume a chat, \
                     so it is not stopped: interrupt again, or wait.",
                timeout.as_secs_f32(),
                backend.name()
            )));
            return;
        }
        let claude = state.claude.take();
        // Its own exit is not passed on: this `Ended` says why.
        state.generation += 1;
        let ended = Event::Ended {
            reason: "stopped: the turn did not end after the interrupt".into(),
        };
        state.fold(&ended);
        let changes = state.agents.fold(&ended, now_ms());
        state.broadcast(ended);
        state.tell(changes);
        if fresh {
            state.broadcast(Event::notice(
                "Claude was stopped before it started the chat: the next message \
                       starts a new one, without the messages sent so far."
                    .into(),
            ));
        }
        drop(state);
        if let Some(claude) = claude {
            claude.stop();
        }
        return;
    }
}

/// Does what "resume at" asked for: tells the thread, sends
/// [`resume::CONTINUE`] (off the lock, as a message from the user would
/// be), and keeps one timer for [`Resume::due`].
fn resume_now(inner: &Arc<Inner>, state: &mut State) {
    for action in std::mem::take(&mut state.resumed) {
        state.broadcast(Event::Notice {
            text: action.notice(clock),
            level: action.level(),
        });
        if action == Action::Send {
            let session = Session {
                inner: Arc::clone(inner),
            };
            thread::spawn(move || {
                if session.send_continue().is_err() {
                    let mut state = session.state();
                    let failed = state.resume.send_failed(now_ms());
                    state.resumed.extend(failed);
                    resume_now(&session.inner, &mut state);
                }
            });
        }
    }
    let due = state.resume.due();
    if due != state.resume_timer {
        state.resume_timer = due;
        if let Some(at) = due {
            let inner = Arc::downgrade(inner);
            thread::spawn(move || resume_timer(inner, at));
        }
    }
}

/// Waits until `at` (Unix ms), then calls [`Resume::tick`]. It ends at
/// the next slice once the session has moved or ended the wait, so an old
/// timer does not sleep on until a reset days away.
fn resume_timer(inner: Weak<Inner>, at: u64) {
    // In slices: the sleep's clock stops while the machine is suspended,
    // the wall clock does not.
    loop {
        let left = at.saturating_sub(now_ms());
        if left == 0 || !timer_current(&inner, at) {
            break;
        }
        thread::sleep(Duration::from_millis(left.min(RESUME_SLICE_MS)));
    }
    let Some(inner) = inner.upgrade() else { return };
    let mut state = inner.state.lock().unwrap_or_else(|p| p.into_inner());
    if state.resume_timer != Some(at) {
        return;
    }
    state.resume_timer = None;
    let actions = state.resume.tick(now_ms().max(at));
    state.resumed.extend(actions);
    resume_now(&inner, &mut state);
}

/// Whether the session is alive and its timer is still the one for `at`.
fn timer_current(inner: &Weak<Inner>, at: u64) -> bool {
    inner.upgrade().is_some_and(|inner| {
        let state = inner.state.lock().unwrap_or_else(|p| p.into_inner());
        state.resume_timer == Some(at)
    })
}

/// The longest the resume timer sleeps before it reads the clock again.
const RESUME_SLICE_MS: u64 = 60_000;

/// `HH:MM UTC` of Unix time `ms`, for the notices.
fn clock(ms: u64) -> String {
    let minutes = ms / 60_000 % (24 * 60);
    format!("{:02}:{:02} UTC", minutes / 60, minutes % 60)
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
    // Answered already (the deadline's call after the hooks' own): only
    // the first counts.
    let current = (state.gating.get(request_id)).is_some_and(|h| h.attempt == attempt && !h.asks);
    if !current {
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
        // Its agent failed while the hooks decided: withdrawn, not allowed.
        Final::Allow { .. } if state.agents.asks_for_failed(&held.event) => {
            state.show(held.event);
        }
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
            // Shown once every request held before it is settled.
            state
                .gating
                .insert(request_id.to_string(), Gating { asks: true, ..held });
        }
        Final::Deny { by, reason } => {
            let text = format!("denied by {by}: {reason}");
            let denied = Approval::Deny(text.clone());
            let _ = state.approve(request_id, &held.tool, &held.input, denied);
            state.broadcast(Event::warn(text));
        }
    }
    state.release_asks();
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
                state.broadcast(Event::warn(text));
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

/// How a message is sent (see [`Session::send_held`]).
#[derive(Default)]
struct How<'a> {
    /// It takes the thread's chips.
    chips: bool,
    /// During a turn it goes first in the queue, and this says so.
    first: Option<&'a str>,
    /// It never goes into a running turn.
    own_turn: bool,
    /// H7's "continue" for "resume at".
    resuming: bool,
}

/// A slash command: it starts a turn of its own, so it is never steered
/// into a running one.
fn slash_command(text: &str) -> bool {
    text.trim_start().starts_with('/')
}

pub(crate) fn now_ms() -> u64 {
    crate::testkit::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// A queued message given to the running turn (see [`State::hand_over`]).
struct Handed {
    /// What the agent knows it by.
    id: String,
    /// The queued item's id.
    item: String,
    /// What was given: its text, with the chips it took.
    text: String,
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
    /// The hooks answered that the user is asked: it waits only for the
    /// requests held before it, so clients see asks in the order the
    /// agent made them (see [`State::release_asks`]).
    asks: bool,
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
        self.session.fence(timeout)
    }
}

impl Session {
    /// [`Transition::fence`].
    fn fence(&self, timeout: Duration) -> io::Result<u64> {
        let (snapshot, fence) = self.fenced_snapshot();
        if fence.is_none_or(|fence| fence.wait(timeout)) {
            return Ok(snapshot.version);
        }
        Err(io::Error::new(
            io::ErrorKind::TimedOut,
            "the thread's events were not all taken in",
        ))
    }
}

/// What a session's launch environment is made of, copied out of its
/// state so the disk is read without its lock.
struct EnvInputs {
    env: Option<ThreadEnv>,
    cwd: PathBuf,
    /// Where the user's trust in folders is kept, if the session knows.
    h7_home: Option<PathBuf>,
}

impl EnvInputs {
    /// Its folder's `.h7/env.toml`: read only if the user trusted the
    /// folder (never for a session that does not know where trust is kept).
    fn folder(&self) -> crate::env::Folder {
        let trusted = (self.h7_home.as_ref()).is_some_and(|h| crate::home::trusted(h, &self.cwd));
        crate::env::folder(&self.cwd, trusted)
    }

    /// The changes a launch with its folder file `folder` makes, with
    /// H7's git hooks when the server wrote them, nothing changed them
    /// since, and coauthoring is on.
    fn launch(&self, folder: &crate::env::Folder) -> crate::env::Changes {
        let mut out = crate::env::launch(self.env.as_ref(), folder, &self.cwd, &server_var);
        if let Some(home) = &self.h7_home {
            let hooks = home.join(crate::env::GIT_HOOKS);
            // Without them, git would run no hook of the repository either.
            if crate::git_hooks::intact(&hooks)
                && let Some(trailer) = crate::env::coauthor_trailer(home, &self.cwd)
            {
                crate::env::coauthor(&mut out, &hooks, &trailer, &server_var);
            }
        }
        out
    }
}

impl State {
    /// [`QueueError::Held`] once the server holds the queue (see
    /// [`Session::hold_queue`]): checked under this lock, so no change
    /// comes after the server keeps the queue.
    fn unheld(&self) -> Result<(), QueueError> {
        match self.queue_held {
            true => Err(QueueError::Held),
            false => Ok(()),
        }
    }

    /// [`QueueError::Gone`] if queued message `id` is on its way: out of
    /// the queue, it can no longer change.
    fn not_sending(&self, id: &str) -> Result<(), QueueError> {
        match self.is_handed(id) || self.sending.as_ref().is_some_and(|item| item.id == id) {
            true => Err(QueueError::Gone(format!(
                "queued message {id} is being sent"
            ))),
            false => Ok(()),
        }
    }

    /// Closed, or about to be (see [`Session::closing`]): nothing is sent.
    fn closed(&self) -> bool {
        self.life == Life::Closed || self.closing
    }

    /// A turn runs, or one a turn's end took is about to start: a
    /// message waits in the queue.
    fn turn_runs(&self) -> bool {
        (self.status.busy && self.claude.is_some()) || self.sending_taken
    }

    /// Whether the running agent takes a message mid-turn ([`Driver::steers`]).
    fn steers(&self) -> bool {
        self.claude.as_ref().is_some_and(|c| c.steers())
    }

    /// The running turn takes messages now. Not a turn the user stopped,
    /// nor while a queued message a turn's end took waits to go. With a new
    /// setting or a change of agent waiting, the message is for the agent
    /// as it is after this turn.
    fn steerable(&self) -> bool {
        self.status.busy
            && self.steers()
            && !self.sending_taken
            && !self.interrupted
            && !self.queue_held
            && !self.closed()
            && !self.relaunch
            && !self.swap_pending()
    }

    /// Whether queued message `id` was given to the running turn already.
    fn is_handed(&self, id: &str) -> bool {
        self.handed.iter().any(|handed| handed.item == id)
    }

    /// Gives the running turn the queued messages that go, in their order,
    /// up to the first one that needs a turn of its own: a command, one
    /// that takes chips, a plugin's. Each stays in the queue until the
    /// agent says it has it ([`State::line_taken`]), so one the agent never
    /// reads is not lost.
    fn hand_over(&mut self) {
        if self.queued.is_empty() || !self.steerable() {
            return;
        }
        for item in self.queued.items() {
            if self.is_handed(&item.id) {
                continue;
            }
            let with_chips = !self.no_chips.contains(&item.id);
            if self.queued.waits(&item.id)
                || self.own_turn.contains(&item.id)
                || slash_command(&item.text)
                || (with_chips && self.chips.iter().any(|chip| !chip.sticky))
            {
                return;
            }
            let text = self.chips_for(&item.text, with_chips);
            let id = h7_backend::message_id();
            let given =
                (self.claude.as_mut()).is_some_and(|c| c.steer(&id, &text, &item.images).is_ok());
            if !given {
                self.own_turn.insert(item.id.clone());
                return;
            }
            if with_chips {
                self.chips_sent();
            }
            self.handed.push(Handed {
                id,
                item: item.id.clone(),
                text,
            });
        }
    }

    /// The agent reads the message given to it as `id`: it leaves the queue
    /// and is in the chat from here. If the turn it was given to ended, it
    /// has a turn of its own.
    fn line_taken(&mut self, id: &str) {
        let Some(at) = self.handed.iter().position(|handed| handed.id == id) else {
            return;
        };
        let handed = self.handed.remove(at);
        let Some(item) = self.queued.take(&handed.item) else {
            return;
        };
        self.no_chips.remove(&item.id);
        self.next_now.take_if(|now| *now == item.id);
        self.follows = false;
        self.status.busy = true;
        self.working = true;
        let send_id = item.send_id.clone();
        self.fates.extend(send_id.clone().map(Fate::Steered));
        self.broadcast(Event::UserMessage {
            text: handed.text,
            send_id,
        });
    }

    /// The agent does not have the message given to it as `id`: it waits
    /// in the queue for a turn of its own. True if the turn it was given to
    /// ended and it was the last one waited for: no turn runs now.
    fn line_back(&mut self, id: &str) -> bool {
        let Some(at) = self.handed.iter().position(|handed| handed.id == id) else {
            return false;
        };
        let handed = self.handed.remove(at);
        self.own_turn.insert(handed.item);
        self.handed.is_empty() && std::mem::take(&mut self.follows)
    }

    fn env_inputs(&self) -> EnvInputs {
        EnvInputs {
            env: self.env.clone(),
            cwd: self.status.cwd.clone(),
            h7_home: self.trust.as_ref().map(|(h7_home, _)| h7_home.clone()),
        }
    }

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
    /// ask them, and how long they get (the deadline, longer while they
    /// still load). `None` (nothing held) for any other event, or with no
    /// active hooks.
    fn hold(&mut self, event: &Event) -> Option<(Arc<dyn Policy>, GateRequest, u64, Duration)> {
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
        let mut ask = self.gate_request(request_id, tool, input, agent_id, eligible, offer);
        ask.tool_use_id = tool_use_id.clone();
        self.attempts += 1;
        let attempt = self.attempts;
        let deadline = self.deadline + policy.warming();
        self.gating.insert(
            request_id.clone(),
            Gating {
                attempt,
                due: Instant::now() + deadline,
                event: event.clone(),
                tool: tool.clone(),
                input: input.clone(),
                eligible: ask.eligible.clone(),
                offer: ask.offer.clone(),
                asks: false,
            },
        );
        Some((policy, ask, attempt, deadline))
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

    /// The user answered an approval or question: if none is open now, a
    /// deferred stop counts its timeout from here.
    fn ask_closed(&mut self) {
        if self.pending.is_empty() {
            self.asks_closed = Some(Instant::now());
        }
    }

    /// An approval or question is open: shown, or held for the hooks.
    fn asks_open(&self) -> bool {
        !self.pending.is_empty() || !self.gating.is_empty()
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
            // Set by the caller that knows it.
            tool_use_id: None,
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
        if matches!(approval, Approval::Deny(_)) {
            if self.denied.len() >= DENIED_KEPT {
                self.denied.pop_front();
            }
            self.denied.push_back(request_id.to_string());
        }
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
                let asked = (h7_backend::QUESTION_TOOL.to_string(), input.clone());
                self.pending.insert(request_id.clone(), asked);
            }
            Event::ApprovalCancelled { request_id } => {
                // Withdrawn by Claude: a deferred stop keeps its deadline.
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
            | Event::ToolCall { .. } => {
                status.busy = true;
                self.working = true;
            }
            Event::TurnEnded {
                context_tokens,
                context_window,
                cost_usd,
                is_error,
                ..
            } => {
                status.busy = false;
                self.working = false;
                self.stopping = None;
                // The agent had the message whose turn this was.
                if let Some(tag) = self.turn_send.take() {
                    self.fates.push(Fate::Answered(tag));
                }
                // A turn Claude starts on its own is no message's.
                self.turn_written = None;
                status.context_tokens = *context_tokens;
                // The model's, which a model change can make smaller.
                if *context_window > 0 {
                    status.context_window = *context_window;
                }
                status.cost_usd = *cost_usd;
                // The main agent's requests end with its turn (clients drop
                // their cards on `turn_ended`); a subagent may still ask.
                // Its hook checks end too: their answers no longer count,
                // and they hold no interrupt of a later turn.
                let agents = &self.agents;
                let mut ended: Vec<String> = (self.pending.keys())
                    .filter(|id| agents.for_request(id).is_none())
                    .cloned()
                    .collect();
                ended.extend(
                    (self.gating.iter())
                        .filter(|(_, held)| match &held.event {
                            Event::ApprovalNeeded { tool_use_id, .. } => (tool_use_id.as_deref())
                                .and_then(|call| agents.owner_of_call(call))
                                .is_none(),
                            _ => true,
                        })
                        .map(|(id, _)| id.clone()),
                );
                for id in ended {
                    self.pending.remove(&id);
                    self.gating.remove(&id);
                    self.held_for.remove(&id);
                    self.offers.remove(&id);
                    self.regating.remove(&id);
                    self.vetoed.remove(&id);
                }
                self.turns += 1;
                self.turn_over(*is_error);
            }
            Event::Ended { .. } => {
                // A turn cut short: the agent may or may not have read its
                // message, once its write began; else it never had it.
                // No message's turn runs any more: kept now, its receipt is
                // not taken as had (see `Snapshot::send`).
                let tag = self.turn_send.take();
                let written = self.turn_written.take();
                if status.busy
                    && let Some(tag) = tag
                {
                    let begun = written.as_ref().is_none_or(|w| w.begun());
                    self.fates.push(match begun {
                        true => Fate::Cut(tag),
                        false => Fate::Dropped(tag),
                    });
                }
                status.busy = false;
                status.running = false;
                self.working = false;
                self.stopping = None;
                self.pending.clear();
                self.forget_gating();
                self.claude = None;
                // Taken at a turn's end, not sent yet: back first in line.
                if std::mem::take(&mut self.sending_taken)
                    && let Some(item) = self.sending.take()
                {
                    self.queued.put_front(item);
                }
                self.interrupted = false;
                self.next_now = None;
                // Those it had not read are still in the queue.
                self.handed.clear();
                self.follows = false;
                // Kept, paused: a new `claude` starts only when asked.
                self.pause_queue("Claude stopped");
                self.process_over();
            }
            _ => {}
        }
    }

    /// Pauses the queue, if messages wait (and the server does not hold
    /// it), and tells why: none goes until one is sent now.
    fn pause_queue(&mut self, why: &str) {
        if self.queued.is_empty() || self.queue_held {
            return;
        }
        self.queued.pause();
        self.broadcast(Event::warn(format!(
            "{why}: the queued messages wait. Send one now to go on."
        )));
    }

    /// The next queued message to send at a turn's end, if one goes:
    /// none while the queue is held; while paused, only one queued since.
    fn take_queued(&mut self) -> Option<Arc<queue::Item>> {
        match self.queue_held || self.closing {
            true => None,
            false => self.queued.take_next(),
        }
    }

    /// Once no turn runs, goes on with the queue: sends its next message,
    /// or, if a new setting waits, takes it. True if one was taken: the
    /// caller has [`Session::send_taken`] send it, off its thread.
    fn next_queued(&mut self) -> bool {
        if self.relaunch
            && let Some(item) = self.take_queued()
        {
            self.sending = Some(item);
            self.sending_taken = true;
            self.status.busy = true;
            self.version += 1;
            return true;
        }
        self.send_queued();
        false
    }

    /// Once no turn runs, starts the next queued message's turn.
    fn send_queued(&mut self) {
        let Some(item) = self.take_queued() else {
            return;
        };
        let with_chips = !self.no_chips.remove(&item.id) && !item.text.starts_with('/');
        let images = &item.images;
        let tag = item.send_id.clone();
        let text = self.chips_for(&item.text, with_chips);
        match self.write(&text, images) {
            Ok((written, told)) => {
                if let Some(tag) = &tag {
                    self.fates.push(Fate::Started(tag.clone()));
                }
                self.turn_send = tag.clone();
                self.turn_written = written;
                self.broadcast(Event::UserMessage { text, send_id: tag });
                self.tell_unhanded(told);
                if with_chips {
                    self.chips_sent();
                }
                self.status.busy = true;
            }
            Err(error) => {
                // Not lost: it waits first in line again, the queue paused.
                self.queued.put_front(item);
                self.queued.pause();
                self.broadcast(Event::error(format!(
                    "The queued message was not sent: {error}. The queue waits: send \
                         one now to go on."
                )));
            }
        }
    }

    /// Shows the held requests the hooks said to ask about, oldest first,
    /// up to the first one they are still deciding: the hooks may answer
    /// in any order (each plugin runtime on its own thread), clients see
    /// the asks in the order the agent made them.
    fn release_asks(&mut self) {
        loop {
            let first = (self.gating.iter())
                .min_by_key(|(_, held)| held.attempt)
                .filter(|(_, held)| held.asks)
                .map(|(id, _)| id.clone());
            let Some(held) = first.and_then(|id| self.gating.remove(&id)) else {
                return;
            };
            self.show(held.event);
        }
    }

    /// Shows now the held requests the hooks said to ask about (waiting
    /// behind an older one they still decide) that `rule` covers, oldest
    /// first: open like the asks already shown, the new rule covers them
    /// too.
    fn show_held_asks_of(&mut self, rule: &Rule) {
        let mut held: Vec<(u64, String)> = (self.gating.iter())
            .filter(|(_, h)| {
                h.asks && h.tool != h7_backend::QUESTION_TOOL && rule.allows(&h.tool, &h.input)
            })
            .map(|(id, h)| (h.attempt, id.clone()))
            .collect();
        held.sort();
        for (_, id) in held {
            if let Some(h) = self.gating.remove(&id) {
                self.show(h.event);
            }
        }
    }

    /// Folds one event and passes it on, with what it changed. An
    /// approval or question whose agent ended already is never shown:
    /// `claude` gets a deny, in case it still waits for one.
    fn show(&mut self, event: Event) {
        self.fold(&event);
        let changes = self.agents.fold(&event, now_ms());
        let asked = match &event {
            Event::ApprovalNeeded { request_id, .. } | Event::Question { request_id, .. } => {
                Some(request_id)
            }
            _ => None,
        };
        let withdrawn = asked
            .filter(|id| (changes.iter()).any(|c| matches!(c, Change::Withdrawn(w) if w == *id)));
        if let Some(request_id) = withdrawn.cloned() {
            self.withdraw(&request_id);
            return;
        }
        self.broadcast(event);
        self.tell(changes);
    }

    /// Withdraws an approval or question whose agent ended (failed, or done
    /// with it still open, as a forked skill is): it is no longer open, and
    /// `claude` gets a deny if it was, in case it still waits for one. The
    /// cancel event, for the caller to pass on or not.
    fn withdraw(&mut self, request_id: &str) -> Event {
        let asked = self.pending.get(request_id).cloned();
        let cancelled = Event::ApprovalCancelled {
            request_id: request_id.to_string(),
        };
        self.fold(&cancelled);
        if let Some((tool, input)) = asked {
            let denied = Approval::Deny("its agent ended".into());
            // A `claude` that went meanwhile has nothing to answer.
            let _ = self.approve(request_id, &tool, &input, denied);
        }
        cancelled
    }

    fn broadcast(&mut self, event: Event) {
        let resumed = self.resume.event(&event, now_ms());
        self.resumed.extend(resumed);
        self.version += 1;
        self.subscribers.retain(|s| s.send(event.clone()).is_ok());
        let update = Update::Event(event);
        self.listeners.retain(|s| s.send(update.clone()).is_ok());
    }

    /// Tells the listeners what changed about the chips.
    fn tell_chips(&mut self, change: ChipChange) {
        let update = Update::Chips {
            chips: self.chips.clone(),
            change,
        };
        self.listeners.retain(|s| s.send(update.clone()).is_ok());
    }

    /// `text` with the chips' blocks before it, if it takes them. Either
    /// way its own text never reads back as a block.
    fn chips_for(&self, text: &str, with_chips: bool) -> String {
        match with_chips {
            true => chips::with_context(&self.chips, text),
            false => chips::own_text(text),
        }
    }

    /// A message took the chips: all but the sticky ones go.
    fn chips_sent(&mut self) {
        if self.chips.is_empty() {
            return;
        }
        let sent = self.chips.iter().map(|chip| chip.id).collect();
        self.chips.retain(|chip| chip.sticky);
        self.tell_chips(ChipChange::Sent(sent));
    }

    fn tell(&mut self, changes: Vec<Change>) {
        for change in changes {
            // Clients drop the card, and a window that attaches later
            // never shows it.
            if let Change::Withdrawn(request_id) = change {
                let cancelled = self.withdraw(&request_id);
                self.broadcast(cancelled);
                continue;
            }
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
        self.ask_closed();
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

/// The server's own variable `name`.
fn server_var(name: &str) -> Option<String> {
    std::env::var(name).ok()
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

    // A timer whose wait was cancelled or moved ends at once, not at a
    // reset that may be days away.
    #[test]
    fn a_stale_resume_timer_ends_at_once() {
        let session = Session::on(
            Arc::new(h7_claude::ClaudeBackend::new("claude")),
            PathBuf::from("."),
            None,
            None,
            None,
            Vec::new(),
            0,
        );
        let far = now_ms() + 7 * 24 * 60 * 60 * 1000;
        session.state().resume_timer = Some(far + 1);
        let inner = Arc::downgrade(&session.inner);
        let (done, ended) = std::sync::mpsc::channel();
        thread::spawn(move || {
            resume_timer(inner, far);
            let _ = done.send(());
        });
        ended
            .recv_timeout(Duration::from_secs(5))
            .expect("the stale timer ends");
        assert_eq!(session.state().resume_timer, Some(far + 1));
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
        // It is closing at once, so whoever replaces it starts nothing new.
        while !session.state().closed() {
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
        let session = Session::on(
            Arc::new(h7_claude::ClaudeBackend::new("claude")),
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
        let session = Session::on(
            Arc::new(h7_claude::ClaudeBackend::new("claude")),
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
        let session = Session::on(
            Arc::new(h7_claude::ClaudeBackend::new("claude")),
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
            (
                Some(1_000),
                Event::UserMessage {
                    text: "go".into(),
                    send_id: None,
                },
            ),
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
        let session = Session::on(
            Arc::new(h7_claude::ClaudeBackend::new("claude")),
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

    // An interrupted parent fails the child it waited on. The child's open
    // approval can no longer be answered: clients drop its card, and the
    // turn's end does not leave it to a window that attaches later.
    #[test]
    fn a_failed_childs_request_is_withdrawn() {
        let session = Session::on(
            Arc::new(h7_claude::ClaudeBackend::new("claude")),
            PathBuf::from("."),
            None,
            None,
            None,
            Vec::new(),
            0,
        );
        let updates = session.listen();
        let nested = |parent: &str, event: Event| Event::Nested {
            parent: parent.into(),
            event: Box::new(event),
        };
        follow(&session.inner, 0, task("outer", "survey"));
        follow(&session.inner, 0, nested("outer", task("inner", "audit")));
        let bash = Event::ToolCall {
            id: "bash-1".into(),
            name: "Bash".into(),
            input: serde_json::json!({"command": "ls"}),
        };
        follow(&session.inner, 0, nested("inner", bash));
        let mut from_child = asks("r1", "ls");
        if let Event::ApprovalNeeded { tool_use_id, .. } = &mut from_child {
            *tool_use_id = Some("bash-1".into());
        }
        follow(&session.inner, 0, from_child);
        assert_eq!(session.agent_for_request("r1").as_deref(), Some("inner"));
        assert!(session.waiting());
        heard(&updates);
        let interrupted = Event::ToolResult {
            id: "outer".into(),
            output: "Interrupted.".into(),
            is_error: true,
        };
        follow(&session.inner, 0, interrupted);
        let cancelled = heard(&updates)
            .into_iter()
            .any(|e| matches!(e, Event::ApprovalCancelled { request_id } if request_id == "r1"));
        assert!(cancelled);
        assert!(!session.waiting());
        assert_ne!(session.phase(), Phase::Waiting);
        let late = session.approve("r1", Approval::Allow).unwrap_err();
        assert_eq!(late.kind(), io::ErrorKind::NotFound);
    }

    // The same, with the child's approval still held for the hooks when
    // the parent fails: once the hooks answer, it is withdrawn too, and
    // never shown.
    #[test]
    fn a_failed_childs_held_request_is_withdrawn() {
        let (session, _stub, updates) = gated_session(None);
        let nested = |parent: &str, event: Event| Event::Nested {
            parent: parent.into(),
            event: Box::new(event),
        };
        follow(&session.inner, 0, task("outer", "survey"));
        follow(&session.inner, 0, nested("outer", task("inner", "audit")));
        let bash = Event::ToolCall {
            id: "bash-1".into(),
            name: "Bash".into(),
            input: serde_json::json!({"command": "ls"}),
        };
        follow(&session.inner, 0, nested("inner", bash));
        let mut from_child = asks("r1", "ls");
        if let Event::ApprovalNeeded { tool_use_id, .. } = &mut from_child {
            *tool_use_id = Some("bash-1".into());
        }
        follow(&session.inner, 0, from_child);
        assert!(!session.state().gating.is_empty());
        let interrupted = Event::ToolResult {
            id: "outer".into(),
            output: "Interrupted.".into(),
            is_error: true,
        };
        follow(&session.inner, 0, interrupted);
        heard(&updates);
        // The hooks' deadline passes after the parent failed.
        gated(&Arc::downgrade(&session.inner), "r1", 1, None);
        assert!(heard(&updates).is_empty());
        assert_eq!(session.agent_for_request("r1"), None);
        assert!(!session.waiting());
        assert_ne!(session.phase(), Phase::Waiting);
        let late = session.approve("r1", Approval::Allow).unwrap_err();
        assert_eq!(late.kind(), io::ErrorKind::NotFound);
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
        assert_eq!(seen, [Event::warn("denied by guard: no pushes".into())]);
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

    fn shown(events: &[Event]) -> Vec<&str> {
        (events.iter())
            .filter_map(|e| match e {
                Event::ApprovalNeeded { request_id, .. } => Some(request_id.as_str()),
                _ => None,
            })
            .collect()
    }

    // The hooks answer on threads of their own, in any order: clients see
    // the asks in the order the agent made them.
    #[test]
    fn asks_are_shown_in_the_order_they_came_whatever_order_the_hooks_answer() {
        let (session, _stub, updates) = gated_session(None);
        let weak = Arc::downgrade(&session.inner);
        follow(&session.inner, 0, asks("r1", "cargo test a"));
        follow(&session.inner, 0, asks("r2", "cargo test b"));
        follow(&session.inner, 0, asks("r3", "cargo test c"));
        let ask = || answers(gate::Narrow::Ask, Default::default());
        // The second is answered first: it waits for the first.
        gated(&weak, "r2", 2, ask());
        assert!(shown(&heard(&updates)).is_empty());
        assert!(!session.waiting());
        // Its deadline's call changes nothing.
        gated(&weak, "r2", 2, None);
        assert!(shown(&heard(&updates)).is_empty());
        gated(&weak, "r1", 1, ask());
        assert_eq!(shown(&heard(&updates)), ["r1", "r2"]);
        gated(&weak, "r3", 3, ask());
        assert_eq!(shown(&heard(&updates)), ["r3"]);
    }

    // One held before it that is allowed, denied or withdrawn lets it go.
    #[test]
    fn an_ask_waits_only_while_an_older_one_is_held() {
        let (session, _stub, updates) = gated_session(None);
        let weak = Arc::downgrade(&session.inner);
        session.set_rules(vec![Rule::Command {
            tool: "Bash".into(),
            words: vec!["cargo".into(), "test".into()],
        }]);
        follow(&session.inner, 0, asks("r1", "cargo test a"));
        follow(&session.inner, 0, asks("r2", "cargo build"));
        follow(&session.inner, 0, asks("r3", "cargo doc"));
        follow(&session.inner, 0, asks("r4", "cargo fmt"));
        let ask = || answers(gate::Narrow::Ask, Default::default());
        gated(&weak, "r4", 4, ask());
        gated(&weak, "r2", 2, ask());
        assert!(shown(&heard(&updates)).is_empty());
        // The first passes, and its rule allows it: the second goes.
        gated(
            &weak,
            "r1",
            1,
            answers(gate::Narrow::Pass, Default::default()),
        );
        assert_eq!(shown(&heard(&updates)), ["r2"]);
        // The third is withdrawn before the hooks answer: the fourth goes.
        let cancelled = Event::ApprovalCancelled {
            request_id: "r3".into(),
        };
        assert!(follow(&session.inner, 0, cancelled));
        assert_eq!(shown(&heard(&updates)), ["r4"]);
        assert!(session.state().gating.is_empty());
    }

    // "Don't ask again" covers the asks still waiting behind an older
    // request as it covers those shown: they are open for it now.
    #[test]
    fn a_new_rule_reaches_the_asks_held_behind_an_older_request() {
        let (session, _stub, updates) = gated_session(None);
        let weak = Arc::downgrade(&session.inner);
        follow(&session.inner, 0, asks("r1", "cargo build"));
        follow(&session.inner, 0, asks("r2", "cargo test a"));
        follow(&session.inner, 0, asks("r3", "cargo doc"));
        let ask = || answers(gate::Narrow::Ask, Default::default());
        gated(&weak, "r2", 2, ask());
        gated(&weak, "r3", 3, ask());
        assert!(shown(&heard(&updates)).is_empty());
        let rule = Rule::Command {
            tool: "Bash".into(),
            words: vec!["cargo".into(), "test".into()],
        };
        let mut state = session.state();
        state.show_held_asks_of(&rule);
        // The one the rule covers is open; the other still waits for r1.
        assert!(state.pending.contains_key("r2"));
        assert!(!state.gating.contains_key("r2"));
        assert!(state.gating.get("r3").is_some_and(|h| h.asks));
        drop(state);
        assert_eq!(shown(&heard(&updates)), ["r2"]);
        gated(&weak, "r1", 1, ask());
        assert_eq!(shown(&heard(&updates)), ["r1", "r3"]);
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

    // Its launches run H7's git hooks only once the server wrote them, and
    // only while they are as written: a `core.hooksPath` with no hooks in
    // it would skip the repository's.
    #[test]
    fn a_launch_coauthors_commits_once_the_hooks_are_written() {
        let home = tempfile::tempdir().unwrap();
        let cwd = tempfile::tempdir().unwrap();
        let session = Session::on(
            Arc::new(h7_claude::ClaudeBackend::new("claude")),
            cwd.path().to_path_buf(),
            None,
            None,
            None,
            Vec::new(),
            0,
        )
        .with_trust(home.path().to_path_buf(), home.path().join("claude"));
        let trailer = |s: &Session| s.launch_env().get(crate::env::TRAILER_VAR).cloned();
        assert_eq!(trailer(&session), None);
        let hooks = home.path().join(crate::env::GIT_HOOKS);
        std::fs::create_dir(&hooks).unwrap();
        std::fs::write(hooks.join("prepare-commit-msg"), "#!/bin/sh\n").unwrap();
        assert_eq!(trailer(&session), None);
        crate::git_hooks::install(home.path()).unwrap();
        let on = Some(Some(crate::env::COAUTHOR_TRAILER.to_string()));
        assert_eq!(trailer(&session), on);
        // An installer moved one aside.
        let pre_push = hooks.join("pre-push");
        crate::git_hooks::writable(&pre_push).unwrap();
        std::fs::rename(&pre_push, hooks.join("pre-push.old")).unwrap();
        assert_eq!(trailer(&session), None);
        crate::git_hooks::install(home.path()).unwrap();
        assert_eq!(trailer(&session), on);
        std::fs::write(home.path().join("config.toml"), "[git]\ncoauthor = false\n").unwrap();
        assert_eq!(trailer(&session), None);
    }
}
