//! Sessions (apis/sessions, design spec 5.2): live threads, every changing
//! field a value, one-off events as signals.
//!
//! - The hub's session registry (the D3 seam) is reached through
//!   [`SessionPort`]. The runtime calls [`SessionsService::refresh`] when
//!   the hub has news. A session's fields are replaced only by a snapshot
//!   with a newer `rev`, so a late, older snapshot never undoes a newer
//!   one. A new id fires `Opened`; an id that left the list fires `Closed`.
//! - The hub's delivery seam hands each backend event to
//!   [`SessionsService::event`]. It feeds the values the snapshot does
//!   not carry (`Context`, `CostUsd`, `Todos`, `Limits`, `Goal`) and the
//!   signals.
//!   Text and thinking deltas never reach plugins.
//! - Signals are queued per plugin and run by [`SessionsService::pump`]
//!   after the entry that fired them, never inside it.
//! - Every read needs the `read` scope, the methods need `drive`, and
//!   `SetMode` to a mode the session's backend marks bypass needs `bypass`,
//!   `Swap` needs `swap`.
//! - `Swap` waits for the old agent to stop, so it runs on a thread of its
//!   own; the pump settles its Future.
//! - `ToolCall.Kind`, `Verb` and `Target` come from a small stand-in for
//!   h7-backend's `ToolView` (M0.6): replace [`tool_view`] with it.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard};

use h7_backend::{Event, Limits};
use h7_protocol::{SessionInfo, Todo};
use mlua::{Lua, Table, Value};

use super::Clock;
use super::api::{Grant, SessionsHost, bad_argument, thrown};
use super::tasks::{Promise, promise};
use super::value::{Signal, read_value};

pub const SERVICE: &str = "Sessions";

/// A session that left, or a port that refused.
pub const UNAVAILABLE: &str = "h7/unavailable";

/// What a plugin may read of a tool result's output.
const OUTPUT_CAP: usize = 4096;

/// Signals waiting for one plugin's pump. Past this, the oldest go.
const QUEUE_CAP: usize = 1024;

/// Events kept for a session the registry has not listed yet.
const EARLY_CAP: usize = 256;

/// Sessions not listed yet whose events are kept. Past this, the oldest go.
const EARLY_IDS: usize = 64;

/// The `Ended` reason of a close (`h7_core::Session::close`).
const CLOSED: &str = "closed";

/// Forgotten closed sessions whose late events are dropped.
const RETIRED_CAP: usize = 1024;

/// Closed sessions kept so old handles still read their last values.
const CLOSED_CAP: usize = 64;

/// Plugin messages a session remembers while they wait for their
/// `UserMessage`; a send that never arrives falls off the front.
const SENT_CAP: usize = 32;

/// Every signal of the service.
pub const SIGNALS: &[&str] = &[
    "Opened",
    "Closed",
    "UserSent",
    "TurnStarted",
    "TurnEnded",
    "ToolCalled",
    "ToolFinished",
    "TextFinished",
    "ThinkingFinished",
    "Notice",
    "Ended",
];

/// One session as the hub's registry lists it.
#[derive(Debug, Clone, PartialEq)]
pub struct Snapshot {
    pub info: SessionInfo,
    /// The backend id: `claude`, `codex`.
    pub backend: String,
    /// Messages waiting for the turn to end (the persistent queue, R2).
    pub queued: Vec<String>,
    /// What the hub already knows of the thread when Sessions first lists
    /// it: a chat reopened from history has its context, cost, todos and
    /// model before any event comes.
    pub seed: Seed,
}

/// A thread's state as the hub holds it, before Sessions saw its events.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Seed {
    pub model: Option<String>,
    /// Tokens used, and the window (0 when unknown).
    pub context: (u64, u64),
    /// The chat's total cost so far; none when nothing was spent.
    pub cost: Option<f64>,
    pub todos: Vec<Todo>,
}

/// The hub's registry and drive seam (D3), as Sessions needs it.
pub trait SessionPort: Send + Sync {
    /// Every session the server holds, dormant ones included, in the
    /// order the user sees them.
    fn list(&self) -> Vec<Snapshot>;

    /// Send now if idle, else queue. `from` is the plugin.
    fn send(&self, id: &str, text: &str, from: &str) -> Result<(), String>;

    /// Write into the running turn where the backend can, else queue.
    fn steer(&self, id: &str, text: &str, from: &str) -> Result<(), String>;

    /// Stop the running turn (force-stopped 5 s later); the queue pauses.
    fn interrupt(&self, id: &str) -> Result<(), String>;

    /// Whether a turn of session `id` runs now, as the session itself
    /// knows it: its events (the `UserMessage` that started the turn) may
    /// not have reached Sessions yet.
    fn turn_running(&self, id: &str) -> bool;

    fn set_model(&self, id: &str, model: &str) -> Result<(), String>;

    fn set_mode(&self, id: &str, mode: &str) -> Result<(), String>;

    fn set_effort(&self, id: &str, effort: &str) -> Result<(), String>;

    /// Change the session's agent to `backend`, in place. It waits for the
    /// old agent to stop, a few seconds at most: never call it on a VM's
    /// thread. An error says why nothing changed.
    fn swap(&self, id: &str, backend: &str) -> Result<(), String>;

    /// Whether `mode` turns approvals off for session `id`: the session's
    /// backend catalog says (`ModeInfo::bypass`), never the mode's id.
    fn bypasses(&self, id: &str, mode: &str) -> bool;
}

/// A tool call as plugins see it.
#[derive(Debug, Clone, PartialEq)]
pub struct Call {
    pub id: String,
    pub name: String,
    pub kind: &'static str,
    pub verb: String,
    pub target: String,
    pub input: serde_json::Value,
    pub agent_id: Option<String>,
    pub at_ms: u64,
    /// What approval patterns match (`approvals::subjects`).
    pub subjects: Vec<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct CallResult {
    pub summary: String,
    pub output: String,
    pub is_error: bool,
    pub duration_ms: Option<u64>,
}

/// How a turn ended (`TurnResult`). Agents' `BackgroundEnded` gives the
/// same one.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TurnResult {
    /// Unique to the turn: the thread, its turn count and when it ended.
    /// The same turn told twice keeps it.
    pub id: String,
    /// When the turn ended, Unix ms.
    pub at_ms: u64,
    pub is_error: bool,
    pub interrupted: bool,
    pub duration_ms: Option<u64>,
    pub model: Option<String>,
    pub cost_usd: Option<f64>,
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub cache_read_tokens: Option<u64>,
    pub cache_creation_tokens: Option<u64>,
    pub last_text: Option<String>,
}

impl TurnResult {
    /// The plugin's `TurnResult` table.
    pub fn table(&self, lua: &Lua) -> mlua::Result<Table> {
        let t = lua.create_table()?;
        t.set("Id", self.id.as_str())?;
        t.set("AtMs", self.at_ms)?;
        t.set("IsError", self.is_error)?;
        t.set("Interrupted", self.interrupted)?;
        t.set("DurationMs", self.duration_ms)?;
        t.set("Model", self.model.as_deref())?;
        t.set("CostUsd", self.cost_usd)?;
        t.set("InputTokens", self.input_tokens)?;
        t.set("OutputTokens", self.output_tokens)?;
        t.set("CacheReadTokens", self.cache_read_tokens)?;
        t.set("CacheCreationTokens", self.cache_creation_tokens)?;
        t.set("LastText", self.last_text.as_deref())?;
        Ok(t)
    }
}

/// A turn's input, output, cache read and cache creation tokens from a
/// backend's `usage` (`Event::TurnEnded`): Claude's `input_tokens`, ...,
/// or Codex's `last.inputTokens`, ... (whose input counts the cached
/// tokens too). None for a count it did not report.
fn usage_tokens(usage: &serde_json::Value) -> [Option<u64>; 4] {
    let n = |v: &serde_json::Value, key: &str| v.get(key).and_then(serde_json::Value::as_u64);
    if let Some(last) = usage.get("last").filter(|l| l.is_object()) {
        let cached = n(last, "cachedInputTokens");
        let input = n(last, "inputTokens").map(|i| i.saturating_sub(cached.unwrap_or(0)));
        return [input, n(last, "outputTokens"), cached, None];
    }
    [
        n(usage, "input_tokens"),
        n(usage, "output_tokens"),
        n(usage, "cache_read_input_tokens"),
        n(usage, "cache_creation_input_tokens"),
    ]
}

/// One signal fired, with the session id first.
#[derive(Debug, Clone, PartialEq)]
enum Fired {
    Opened(String),
    Closed(String),
    UserSent(String, String, String),
    TurnStarted(String),
    TurnEnded(String, TurnResult),
    ToolCalled(String, Call),
    ToolFinished(String, Call, CallResult),
    TextFinished(String, String, String, u64),
    ThinkingFinished(String, String, String, Option<u64>),
    Notice(String, String, h7_core::Level),
    Ended(String, String),
}

impl Fired {
    fn name(&self) -> &'static str {
        match self {
            Fired::Opened(_) => "Opened",
            Fired::Closed(_) => "Closed",
            Fired::UserSent(..) => "UserSent",
            Fired::TurnStarted(_) => "TurnStarted",
            Fired::TurnEnded(..) => "TurnEnded",
            Fired::ToolCalled(..) => "ToolCalled",
            Fired::ToolFinished(..) => "ToolFinished",
            Fired::TextFinished(..) => "TextFinished",
            Fired::ThinkingFinished(..) => "ThinkingFinished",
            Fired::Notice(..) => "Notice",
            Fired::Ended(..) => "Ended",
        }
    }

    fn session(&self) -> &str {
        match self {
            Fired::Opened(id)
            | Fired::Closed(id)
            | Fired::UserSent(id, ..)
            | Fired::TurnStarted(id)
            | Fired::TurnEnded(id, _)
            | Fired::ToolCalled(id, _)
            | Fired::ToolFinished(id, ..)
            | Fired::TextFinished(id, ..)
            | Fired::ThinkingFinished(id, ..)
            | Fired::Notice(id, ..)
            | Fired::Ended(id, _) => id,
        }
    }
}

/// What Sessions saw of a session's turns when a stop was asked.
#[derive(Clone, Copy)]
struct Seen {
    running: bool,
    /// Turns ended by then.
    turns: u64,
}

impl Seen {
    fn of(live: &Live) -> Seen {
        Seen {
            running: live.turn.running,
            turns: live.turns,
        }
    }
}

/// The turn running now.
#[derive(Default)]
struct Turn {
    running: bool,
    output_tokens: u64,
    last_text: Option<String>,
    interrupted: bool,
}

/// The chat's goal (Claude Code's `/goal`), from its last `Goal` event.
struct Goal {
    condition: String,
    /// `set`, `unmet`, `met` or `cleared`.
    state: String,
    reason: Option<String>,
    /// When the event came.
    at_ms: u64,
}

/// One session and what its events taught.
struct Live {
    snap: Snapshot,
    closed: bool,
    ended: bool,
    context: (u64, u64),
    /// The chat's total cost at the last `TurnEnded`; none before one.
    cost: Option<f64>,
    todos: Vec<Todo>,
    limits: Option<Limits>,
    goal: Option<Goal>,
    calls: BTreeMap<String, Call>,
    turn: Turn,
    /// Messages plugins sent, waiting for their `UserMessage`.
    sent_by: VecDeque<(String, String)>,
    blocks: u64,
    thinking_since: Option<u64>,
    /// Turns ended, for their ids.
    turns: u64,
    /// The last turn's result, until Agents takes it ([`SessionsService::turn_of`]).
    last_turn: Option<TurnResult>,
    /// The model the backend last said it runs (`Started`, `ModelChanged`).
    running_model: Option<String>,
    /// The user or a plugin stopped a turn whose first event had not come
    /// yet: the turn it starts says interrupted.
    interrupt_next: bool,
}

impl Live {
    fn new(snap: Snapshot) -> Self {
        Self {
            closed: false,
            ended: false,
            context: snap.seed.context,
            cost: snap.seed.cost,
            todos: snap.seed.todos.clone(),
            snap,
            limits: None,
            goal: None,
            calls: BTreeMap::new(),
            turn: Turn::default(),
            sent_by: VecDeque::new(),
            blocks: 0,
            thinking_since: None,
            turns: 0,
            last_turn: None,
            running_model: None,
            interrupt_next: false,
        }
    }

    fn state(&self) -> &'static str {
        let info = &self.snap.info;
        if self.closed || self.ended {
            "ended"
        } else if info.dormant {
            "dormant"
        } else if info.waiting {
            "waiting"
        } else if info.busy {
            "busy"
        } else {
            "idle"
        }
    }

    fn block_id(&mut self, prefix: &str) -> String {
        self.blocks += 1;
        format!("{prefix}{}", self.blocks)
    }
}

/// A swap that ended: its number, and why it was refused.
type SwapEnd = (u64, Result<(), String>);

#[derive(Default)]
struct State {
    live: BTreeMap<String, Live>,
    /// Open sessions in the registry's order.
    order: Vec<String>,
    /// Closed sessions, oldest first.
    closed: VecDeque<String>,
    /// Signals per subscribed plugin.
    queues: BTreeMap<String, VecDeque<Fired>>,
    /// The names of the signals fired since the runtime last took them
    /// ([`SessionsService::take_fired`]), for `event:` load triggers.
    fired: Vec<&'static str>,
    /// Events of sessions not listed yet, and their ids oldest first.
    early: BTreeMap<String, Vec<Event>>,
    early_order: VecDeque<String>,
    /// Closed sessions dropped from `live`, oldest first: their late
    /// events are dropped too.
    retired: VecDeque<String>,
    /// Sessions whose agent is being changed by a plugin.
    swapping: BTreeSet<String>,
    /// The number of the last swap a plugin asked for.
    last_swap: u64,
    /// Per plugin that asked for one: the swaps that ended, with why one
    /// was refused, for its next pump.
    swapped: BTreeMap<String, Vec<SwapEnd>>,
}

impl State {
    fn fire(&mut self, fired: Fired) {
        if self.fired.len() < QUEUE_CAP && !self.fired.contains(&fired.name()) {
            self.fired.push(fired.name());
        }
        for queue in self.queues.values_mut() {
            if queue.len() == QUEUE_CAP {
                queue.pop_front();
            }
            queue.push_back(fired.clone());
        }
    }

    /// Keeps `event` of `id`, a session not listed yet.
    fn keep_early(&mut self, id: &str, event: &Event) {
        if !self.early.contains_key(id) {
            if self.early_order.len() == EARLY_IDS
                && let Some(old) = self.early_order.pop_front()
            {
                self.early.remove(&old);
            }
            self.early_order.push_back(id.to_string());
        }
        let early = self.early.entry(id.to_string()).or_default();
        if early.len() < EARLY_CAP {
            early.push(event.clone());
        }
    }

    fn take_early(&mut self, id: &str) -> Vec<Event> {
        self.early_order.retain(|e| e != id);
        self.early.remove(id).unwrap_or_default()
    }
}

/// The Sessions host. Clones share the state.
#[derive(Clone)]
pub struct SessionsService {
    state: Arc<Mutex<State>>,
    /// Held across a refresh's list and apply, so an older list never
    /// lands after a newer one.
    refreshing: Arc<Mutex<()>>,
    port: Arc<dyn SessionPort>,
    clock: Arc<dyn Clock>,
    wake: Arc<dyn Fn() + Send + Sync>,
}

/// `UsageLimits`, as plugins read it.
pub fn limits_table(lua: &Lua, limits: &Limits) -> mlua::Result<Table> {
    let t = lua.create_table()?;
    t.set("Session", limits.session)?;
    t.set("Weekly", limits.weekly)?;
    t.set("ResetsAtMs", limits.resets_at_ms)?;
    t.set("Limited", limits.limited)?;
    Ok(t)
}

/// A live field of a Session handle.
#[derive(Clone, Copy, Debug)]
enum Field {
    ChatId,
    Title,
    Name,
    Model,
    Mode,
    Effort,
    State,
    Action,
    Asks,
    SinceMs,
    Context,
    CostUsd,
    Todos,
    Windows,
    Limits,
    Queued,
    Goal,
}

const FIELDS: &[(&str, Field)] = &[
    ("ChatId", Field::ChatId),
    ("Title", Field::Title),
    ("Name", Field::Name),
    ("Model", Field::Model),
    ("Mode", Field::Mode),
    ("Effort", Field::Effort),
    ("State", Field::State),
    ("Action", Field::Action),
    ("Asks", Field::Asks),
    ("SinceMs", Field::SinceMs),
    ("Context", Field::Context),
    ("CostUsd", Field::CostUsd),
    ("Todos", Field::Todos),
    ("Windows", Field::Windows),
    ("Limits", Field::Limits),
    ("Queued", Field::Queued),
    ("Goal", Field::Goal),
];

/// What a VM holds: one handle per session, so the same thread is the
/// same table, and the signals.
#[derive(Default)]
struct Vm {
    handles: RefCell<BTreeMap<String, Table>>,
    signals: RefCell<BTreeMap<&'static str, Signal>>,
}

/// The Futures of the swaps this VM asked for, by number.
#[derive(Default)]
struct Swaps(RefCell<BTreeMap<u64, Promise>>);

/// A drive method of a Session handle.
#[derive(Clone, Copy)]
enum Drive {
    Send,
    Steer,
    Interrupt,
    SetModel,
    SetMode,
    SetEffort,
}

impl SessionsService {
    pub fn new(port: Arc<dyn SessionPort>, clock: Arc<dyn Clock>) -> Self {
        Self {
            state: Arc::default(),
            refreshing: Arc::default(),
            port,
            clock,
            wake: Arc::new(|| {}),
        }
    }

    /// `wake` is called when a plugin's pump has something to do that no
    /// event of a session tells of.
    pub fn with_wake(mut self, wake: Arc<dyn Fn() + Send + Sync>) -> Self {
        self.wake = wake;
        self
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The registry has news: read it. Newer revs replace a session's
    /// fields; new ids fire `Opened` (then any events that came before
    /// them), ids gone fire `Closed`.
    pub fn refresh(&self) {
        let _one = self.refreshing.lock().unwrap_or_else(|e| e.into_inner());
        let list = self.port.list();
        let mut st = self.state();
        let mut order = Vec::with_capacity(list.len());
        let mut opened = Vec::new();
        for snap in list {
            let id = snap.info.session_id.clone();
            if order.contains(&id) {
                continue;
            }
            match st.live.get_mut(&id) {
                Some(live) if !live.closed => {
                    if snap.backend != live.snap.backend {
                        // The thread changed agent in place: what the old
                        // one said of its model and plan is not the new one's.
                        live.snap.backend.clone_from(&snap.backend);
                        live.running_model = None;
                        live.limits = None;
                    }
                    if snap.info.rev > live.snap.info.rev {
                        live.snap = snap;
                    } else {
                        // The queue changes with no new rev.
                        live.snap.queued = snap.queued;
                    }
                }
                _ => {
                    st.closed.retain(|c| c != &id);
                    st.retired.retain(|c| c != &id);
                    st.live.insert(id.clone(), Live::new(snap));
                    opened.push(id.clone());
                }
            }
            order.push(id);
        }
        let gone: Vec<String> = (st.order.iter())
            .filter(|id| !order.contains(id))
            .cloned()
            .collect();
        st.order = order;
        for id in opened {
            st.fire(Fired::Opened(id.clone()));
            for event in st.take_early(&id) {
                self.apply(&mut st, &id, &event);
            }
        }
        for id in gone {
            if let Some(live) = st.live.get_mut(&id) {
                live.closed = true;
            }
            st.take_early(&id);
            st.closed.push_back(id.clone());
            st.fire(Fired::Closed(id));
        }
        while st.closed.len() > CLOSED_CAP {
            if let Some(old) = st.closed.pop_front() {
                st.live.remove(&old);
                if st.retired.len() == RETIRED_CAP {
                    st.retired.pop_front();
                }
                st.retired.push_back(old);
            }
        }
    }

    /// A backend event of session `id`, from the hub's delivery seam.
    /// Events of a closed session are dropped; those of a session not
    /// listed yet wait for its `Opened`.
    pub fn event(&self, id: &str, event: &Event) {
        let mut st = self.state();
        match st.live.get(id) {
            Some(live) if !live.closed => self.apply(&mut st, id, event),
            Some(_) => {}
            None if is_delta(event) || st.retired.iter().any(|r| r == id) => {}
            None => st.keep_early(id, event),
        }
    }

    /// The user stopped the turn (Esc, or a window's stop) with `stop`:
    /// the running turn's `TurnEnded` says interrupted, unless `stop`
    /// failed. With no turn running, nothing is marked.
    pub fn interrupted<T, E>(&self, id: &str, stop: impl FnOnce() -> Result<T, E>) -> Result<T, E> {
        let (was, seen) = {
            let mut st = self.state();
            let Some(live) = st.live.get_mut(id) else {
                return stop();
            };
            let was = live.turn.interrupted;
            live.turn.interrupted |= live.turn.running;
            (was, Seen::of(live))
        };
        let done = stop();
        match done.is_err() {
            true => {
                if let Some(live) = self.state().live.get_mut(id) {
                    live.turn.interrupted = was;
                }
            }
            false => self.mark_unseen_turn(id, seen),
        }
        done
    }

    /// A stop just went to session `id` while Sessions saw no turn of it
    /// running (`seen`): if the session runs one all the same, its events
    /// are still on their way, and that turn is the one stopped. Nothing
    /// is marked once a turn ended meanwhile: the stop was not for the
    /// next.
    fn mark_unseen_turn(&self, id: &str, seen: Seen) {
        if seen.running || !self.port.turn_running(id) {
            return;
        }
        let mut st = self.state();
        let Some(live) = st.live.get_mut(id) else {
            return;
        };
        if live.turns != seen.turns || live.closed || live.ended {
            return;
        }
        match live.turn.running {
            true => live.turn.interrupted = true,
            false => live.interrupt_next = true,
        }
    }

    /// The result of the turn of `id` that `event` ended, as `TurnEnded`
    /// told it: for Agents' `BackgroundEnded`. A session Sessions has not
    /// listed yet gets one made from the event. None for another event.
    pub fn turn_of(&self, id: &str, event: &Event) -> Option<TurnResult> {
        let Event::TurnEnded {
            usage,
            cost_usd,
            duration_ms,
            is_error,
            ..
        } = event
        else {
            return None;
        };
        let told = (self.state().live.get_mut(id)).and_then(|l| l.last_turn.take());
        Some(told.unwrap_or_else(|| {
            let now = self.clock.now_ms();
            let [input, output, cache_read, cache_creation] = usage_tokens(usage);
            TurnResult {
                id: format!("{id}:0:{now}"),
                at_ms: now,
                is_error: *is_error,
                duration_ms: Some(*duration_ms),
                cost_usd: Some(*cost_usd),
                input_tokens: input,
                output_tokens: output,
                cache_read_tokens: cache_read,
                cache_creation_tokens: cache_creation,
                ..TurnResult::default()
            }
        }))
    }

    fn apply(&self, st: &mut State, id: &str, event: &Event) {
        let now = self.clock.now_ms();
        let Some(live) = st.live.get_mut(id) else {
            return;
        };
        let mut fired = Vec::new();
        // The CLI starts some turns itself (a background agent's
        // `<task-notification>`), with no `UserMessage`: their first
        // event starts them.
        if matches!(
            event,
            Event::Text { .. }
                | Event::ThinkingStarted
                | Event::Thinking { .. }
                | Event::ToolCall { .. }
                | Event::Usage { .. }
        ) {
            fired.extend(start_turn(live, id));
        }
        match event {
            Event::Started { model, .. } => {
                live.ended = false;
                if !model.is_empty() {
                    live.running_model = Some(model.clone());
                }
            }
            Event::ModelChanged { model } => live.running_model = Some(model.clone()),
            Event::UserMessage { text, .. } => {
                live.ended = false;
                let at = live.sent_by.iter().position(|(t, _)| t == text);
                let from = at
                    .and_then(|i| live.sent_by.remove(i))
                    .map_or_else(|| "user".to_string(), |(_, from)| from);
                fired.push(Fired::UserSent(id.into(), text.clone(), from));
                fired.extend(start_turn(live, id));
            }
            Event::Text { text } => {
                live.turn.last_text = Some(cut(text, OUTPUT_CAP));
                let block = live.block_id("text-");
                fired.push(Fired::TextFinished(id.into(), block, text.clone(), now));
            }
            Event::ThinkingStarted => live.thinking_since = Some(now),
            Event::Thinking { text } => {
                let took = live.thinking_since.take().map(|t| now.saturating_sub(t));
                let block = live.block_id("thinking-");
                fired.push(Fired::ThinkingFinished(
                    id.into(),
                    block,
                    text.clone(),
                    took,
                ));
            }
            Event::Usage { output_tokens } => live.turn.output_tokens += output_tokens,
            Event::ToolCall { .. } | Event::ToolResult { .. } => {
                fired.extend(tool_event(live, id, event, None, now));
            }
            Event::Nested { parent, event } => {
                fired.extend(tool_event(live, id, event, Some(parent), now));
            }
            Event::Notice { text, level } => {
                fired.push(Fired::Notice(id.into(), text.clone(), *level));
            }
            Event::Limits(limits) => live.limits = Some(limits.clone()),
            Event::Goal {
                condition,
                state,
                reason,
            } => {
                live.goal = Some(Goal {
                    condition: condition.clone(),
                    state: state.clone(),
                    reason: reason.clone(),
                    at_ms: now,
                });
            }
            Event::TurnEnded {
                usage,
                context_tokens,
                context_window,
                cost_usd,
                duration_ms,
                is_error,
            } => {
                live.context = (*context_tokens, *context_window);
                // The backend reports the chat's total; the turn's share
                // is what it grew by. Unknown for the first turn seen.
                let turn_cost = live.cost.map(|before| (cost_usd - before).max(0.0));
                live.cost = Some(*cost_usd);
                let turn = std::mem::take(&mut live.turn);
                // A top-level call with no result by now never gets one.
                live.calls.retain(|_, c| c.agent_id.is_some());
                live.turns += 1;
                // A turn with no event before its end is the one a stop
                // marked ahead.
                let interrupted = turn.interrupted || std::mem::take(&mut live.interrupt_next);
                let [input, output, cache_read, cache_creation] = usage_tokens(usage);
                let result = TurnResult {
                    id: format!("{id}:{}:{now}", live.turns),
                    at_ms: now,
                    is_error: *is_error,
                    interrupted,
                    duration_ms: Some(*duration_ms),
                    // What answered, else what the user picked.
                    model: (live.running_model.clone()).or_else(|| live.snap.info.model.clone()),
                    cost_usd: turn_cost,
                    input_tokens: input,
                    // The messages' own counts, else the turn's.
                    output_tokens: Some(turn.output_tokens)
                        .filter(|n| *n > 0)
                        .or(output)
                        .or(Some(0)),
                    cache_read_tokens: cache_read,
                    cache_creation_tokens: cache_creation,
                    last_text: turn.last_text,
                };
                live.last_turn = Some(result.clone());
                fired.push(Fired::TurnEnded(id.into(), result));
            }
            Event::Ended { reason } => {
                live.ended = true;
                live.turn = Turn::default();
                live.interrupt_next = false;
                live.calls.clear();
                live.sent_by.clear();
                // A close ends the process too (`Session::close`), but
                // `Ended` is for the process ending outside one: the
                // thread's `Closed` comes when the list drops it.
                if reason != CLOSED {
                    fired.push(Fired::Ended(id.into(), reason.clone()));
                }
            }
            _ => {}
        }
        for f in fired {
            st.fire(f);
        }
    }

    /// The names of the signals fired since the last call, each once
    /// (`TurnEnded`): what loads a plugin with an `event:` trigger.
    pub fn take_fired(&self) -> Vec<&'static str> {
        std::mem::take(&mut self.state().fired)
    }

    /// Whether plugin `plugin` has signals waiting for its pump.
    pub fn has_queued(&self, plugin: &str) -> bool {
        (self.state().queues.get(plugin)).is_some_and(|q| !q.is_empty())
    }

    /// The plugin unloaded: its queue goes.
    pub fn unload(&self, plugin: &str) {
        let mut st = self.state();
        st.queues.remove(plugin);
        st.swapped.remove(plugin);
    }

    /// Runs the plugin's queued signals in its VM. Returns the handlers'
    /// errors.
    pub fn pump(&self, lua: &Lua, grant: &Grant) -> Vec<mlua::Error> {
        let mut errors = Vec::new();
        let ended = (self.state().swapped.get_mut(grant.plugin()))
            .map(std::mem::take)
            .unwrap_or_default();
        for (n, result) in ended {
            let promise = lua
                .app_data_ref::<Swaps>()
                .and_then(|s| s.0.borrow_mut().remove(&n));
            let Some(promise) = promise else { continue };
            match result {
                Ok(()) => promise.resolve(lua, Value::Boolean(true)),
                Err(why) => errors.extend(promise.fail(lua, UNAVAILABLE, &why).err()),
            }
        }
        let fired: Vec<Fired> = match self.state().queues.get_mut(grant.plugin()) {
            Some(queue) => queue.drain(..).collect(),
            None => return errors,
        };
        for f in fired {
            let signal = lua.app_data_ref::<Vm>().and_then(|vm| {
                let signals = vm.signals.borrow();
                signals.get(f.name()).cloned()
            });
            let Some(signal) = signal else { continue };
            match self.args(lua, grant, &f) {
                Ok(args) => errors.extend(signal.deliver(mlua::MultiValue::from_vec(args))),
                Err(err) => errors.push(err),
            }
        }
        errors
    }

    fn args(&self, lua: &Lua, grant: &Grant, f: &Fired) -> mlua::Result<Vec<Value>> {
        let session = Value::Table(self.handle(lua, grant, f.session())?);
        let mut args = vec![session];
        let t = lua.create_table()?;
        match f {
            Fired::Opened(_) | Fired::Closed(_) | Fired::TurnStarted(_) => return Ok(args),
            Fired::UserSent(_, text, from) => {
                t.set("Text", text.as_str())?;
                t.set("Attachments", 0)?;
                t.set("From", from.as_str())?;
            }
            Fired::TurnEnded(_, r) => return push(args, r.table(lua)),
            Fired::ToolCalled(_, call) => return push(args, call_table(lua, call)),
            Fired::ToolFinished(_, call, r) => {
                args.push(Value::Table(call_table(lua, call)?));
                t.set("Summary", r.summary.as_str())?;
                t.set("Output", r.output.as_str())?;
                t.set("IsError", r.is_error)?;
                t.set("DurationMs", r.duration_ms)?;
            }
            Fired::TextFinished(_, block, text, at) => {
                t.set("Id", block.as_str())?;
                t.set("Text", text.as_str())?;
                t.set("AtMs", *at)?;
            }
            Fired::ThinkingFinished(_, block, text, took) => {
                t.set("Id", block.as_str())?;
                t.set("Text", text.as_str())?;
                t.set("DurationMs", *took)?;
            }
            Fired::Notice(_, text, level) => {
                let level = match level {
                    h7_core::Level::Info => "info",
                    h7_core::Level::Warn => "warn",
                    h7_core::Level::Error => "error",
                };
                t.set("Level", level)?;
                t.set("Text", text.as_str())?;
            }
            Fired::Ended(_, reason) => {
                args.push(Value::String(lua.create_string(reason)?));
                return Ok(args);
            }
        }
        args.push(Value::Table(t));
        Ok(args)
    }

    fn vm(lua: &Lua) -> mlua::AppDataRef<'_, Vm> {
        if lua.app_data_ref::<Vm>().is_none() {
            lua.set_app_data(Vm::default());
        }
        #[allow(clippy::expect_used)]
        lua.app_data_ref::<Vm>().expect("set above")
    }

    /// The VM's handle for session `id`, made on first use.
    pub fn handle(&self, lua: &Lua, grant: &Grant, id: &str) -> mlua::Result<Table> {
        if let Some(handle) = Self::vm(lua).handles.borrow().get(id) {
            return Ok(handle.clone());
        }
        let (cwd, backend, background) = {
            let st = self.state();
            let live =
                (st.live.get(id)).ok_or_else(|| thrown(UNAVAILABLE, format!("no session {id}")))?;
            let s = &live.snap;
            (
                s.info.cwd.clone(),
                s.backend.clone(),
                s.info.background.clone(),
            )
        };
        let handle = lua.create_table()?;
        handle.set("Id", id)?;
        handle.set("Cwd", cwd)?;
        // Live: a thread can change agent in place. Once H7 forgot the
        // thread, the last one seen stays.
        let index = {
            let (me, id, last) = (self.clone(), id.to_string(), RefCell::new(backend));
            lua.create_function(move |lua, (_, key): (Value, Value)| {
                if key
                    .as_string()
                    .is_none_or(|k| *k.as_bytes() != b"Backend"[..])
                {
                    return Ok(Value::Nil);
                }
                let now = me.state().live.get(&id).map(|l| l.snap.backend.clone());
                if let Some(now) = now {
                    last.replace(now);
                }
                Ok(Value::String(lua.create_string(last.borrow().as_str())?))
            })?
        };
        let meta = lua.create_table()?;
        meta.set("__index", index)?;
        meta.set("__metatable", false)?;
        handle.set_metatable(Some(meta))?;
        if let Some(bg) = background {
            let t = lua.create_table()?;
            t.set("By", bg.by)?;
            t.set("Name", bg.name)?;
            t.set("StartedAtMs", bg.started_at)?;
            handle.set("Background", t)?;
        }
        for (name, field) in FIELDS {
            let (me, id, field) = (self.clone(), id.to_string(), *field);
            let get = lua.create_function(move |lua, ()| me.read(lua, &id, field))?;
            handle.set(*name, read_value(lua, get)?)?;
        }
        for (name, drive) in [
            ("Send", Drive::Send),
            ("Steer", Drive::Steer),
            ("Interrupt", Drive::Interrupt),
            ("SetModel", Drive::SetModel),
            ("SetMode", Drive::SetMode),
            ("SetEffort", Drive::SetEffort),
        ] {
            let (me, grant, id) = (self.clone(), grant.clone(), id.to_string());
            let f = lua.create_function(move |_, (_this, arg): (Value, Option<String>)| {
                me.drive(&grant, &id, drive, arg)
            })?;
            handle.set(name, f)?;
        }
        let (me, by, on) = (self.clone(), grant.clone(), id.to_string());
        let swap = lua.create_function(move |lua, (_this, backend): (Value, Value)| {
            me.swap(lua, &by, &on, &backend)
        })?;
        handle.set("Swap", swap)?;
        handle.set_readonly(true);
        let vm = Self::vm(lua);
        let mut handles = vm.handles.borrow_mut();
        // Sessions that left `live` keep no handle here.
        {
            let st = self.state();
            handles.retain(|h, _| st.live.contains_key(h));
        }
        Ok(handles.entry(id.to_string()).or_insert(handle).clone())
    }

    /// `Session:Swap`: changes the agent of session `id` to `backend`. A
    /// Future: the old agent gets a moment to stop, off the VM.
    fn swap(&self, lua: &Lua, grant: &Grant, id: &str, backend: &Value) -> mlua::Result<Value> {
        grant.require(SERVICE, "swap")?;
        let backend = match backend {
            Value::String(s) if !s.to_str()?.trim().is_empty() => s.to_str()?.to_string(),
            _ => return Err(bad_argument("Swap needs a backend id")),
        };
        let plugin = grant.plugin().to_string();
        let (future, promise) = promise(lua)?;
        let started = {
            let mut st = self.state();
            if st.live.get(id).is_none_or(|l| l.closed) {
                Err(format!("session {id} is closed"))
            } else if !st.swapping.insert(id.to_string()) {
                Err("the thread is changing its agent already".into())
            } else {
                st.last_swap += 1;
                st.swapped.entry(plugin.clone()).or_default();
                Ok(st.last_swap)
            }
        };
        let n = match started {
            Ok(n) => n,
            Err(why) => {
                promise.fail(lua, UNAVAILABLE, &why)?;
                return Ok(future);
            }
        };
        if lua.app_data_ref::<Swaps>().is_none() {
            lua.set_app_data(Swaps::default());
        }
        if let Some(swaps) = lua.app_data_ref::<Swaps>() {
            swaps.0.borrow_mut().insert(n, promise);
        }
        let (me, on) = (self.clone(), id.to_string());
        let work = move || {
            let swap = std::panic::AssertUnwindSafe(|| me.port.swap(&on, &backend));
            let result = std::panic::catch_unwind(swap)
                .unwrap_or_else(|_| Err("the change stopped on an internal error".into()));
            // What the plugin reads next is the thread's new agent.
            me.refresh();
            me.swap_ended(&plugin, &on, n, result);
        };
        let spawned = std::thread::Builder::new()
            .name("h7-swap".into())
            .spawn(work);
        if let Err(e) = spawned {
            self.swap_ended(
                grant.plugin(),
                id,
                n,
                Err(format!("it could not start: {e}")),
            );
        }
        Ok(future)
    }

    /// Keeps how swap `n` of session `id` ended for `plugin`'s next pump;
    /// not for a plugin that unloaded meanwhile.
    fn swap_ended(&self, plugin: &str, id: &str, n: u64, result: Result<(), String>) {
        {
            let mut st = self.state();
            st.swapping.remove(id);
            if let Some(ended) = st.swapped.get_mut(plugin) {
                ended.push((n, result));
            }
        }
        (self.wake)();
    }

    #[cfg(test)]
    fn handle_count(lua: &Lua) -> usize {
        Self::vm(lua).handles.borrow().len()
    }

    fn drive(
        &self,
        grant: &Grant,
        id: &str,
        drive: Drive,
        arg: Option<String>,
    ) -> mlua::Result<()> {
        grant.require(SERVICE, "drive")?;
        let text = || arg.clone().ok_or_else(|| bad_argument("expects a string"));
        if let (Drive::SetMode, Some(mode)) = (drive, arg.as_deref())
            && self.port.bypasses(id, mode)
        {
            grant.require(SERVICE, "bypass")?;
        }
        let (was_interrupted, seen) = {
            let mut st = self.state();
            let live = (st.live.get_mut(id))
                .filter(|l| !l.closed)
                .ok_or_else(|| thrown(UNAVAILABLE, format!("session {id} is closed")))?;
            match drive {
                Drive::Send | Drive::Steer => {
                    if live.sent_by.len() >= SENT_CAP {
                        live.sent_by.pop_front();
                    }
                    let sent = (text()?, grant.plugin().to_string());
                    live.sent_by.push_back(sent);
                }
                _ => {}
            }
            let was = live.turn.interrupted;
            if matches!(drive, Drive::Interrupt) {
                live.turn.interrupted = live.turn.running;
            }
            (was, Seen::of(live))
        };
        let plugin = grant.plugin();
        let done = match drive {
            Drive::Send => self.port.send(id, &text()?, plugin),
            Drive::Steer => self.port.steer(id, &text()?, plugin),
            Drive::Interrupt => {
                let stopped = self.port.interrupt(id);
                if stopped.is_ok() {
                    self.mark_unseen_turn(id, seen);
                }
                stopped
            }
            Drive::SetModel => self.port.set_model(id, &text()?),
            Drive::SetMode => self.port.set_mode(id, &text()?),
            Drive::SetEffort => self.port.set_effort(id, &text()?),
        };
        done.map_err(|why| {
            let mut st = self.state();
            if let Some(live) = st.live.get_mut(id) {
                match drive {
                    Drive::Send | Drive::Steer => {
                        let mine = |(t, p): &(String, String)| {
                            arg.as_deref() == Some(t.as_str()) && p == plugin
                        };
                        if let Some(i) = live.sent_by.iter().rposition(mine) {
                            live.sent_by.remove(i);
                        }
                    }
                    Drive::Interrupt => live.turn.interrupted = was_interrupted,
                    _ => {}
                }
            }
            thrown(UNAVAILABLE, why)
        })
    }

    /// A live field's value now.
    fn read(&self, lua: &Lua, id: &str, field: Field) -> mlua::Result<Value> {
        let st = self.state();
        let Some(live) = st.live.get(id) else {
            return Ok(Value::Nil);
        };
        let info = &live.snap.info;
        let text = |s: Option<&str>| -> mlua::Result<Value> {
            s.map_or(Ok(Value::Nil), |s| Ok(Value::String(lua.create_string(s)?)))
        };
        Ok(match field {
            Field::ChatId => text(info.chat_id.as_deref())?,
            Field::Title => text(Some(&info.title))?,
            Field::Name => text(info.name.as_deref())?,
            Field::Model => text(info.model.as_deref().or(live.snap.seed.model.as_deref()))?,
            Field::Mode => text(Some(&info.mode))?,
            Field::Effort => text(info.effort.as_deref())?,
            Field::State => text(Some(live.state()))?,
            Field::Action => text(info.action.as_deref())?,
            Field::Asks => text(info.asks.as_deref())?,
            #[allow(clippy::cast_precision_loss)]
            Field::SinceMs => Value::Number(info.since_ms.unwrap_or(0) as f64),
            Field::Context => {
                let t = lua.create_table()?;
                t.set("Used", live.context.0)?;
                t.set("Window", live.context.1)?;
                Value::Table(t)
            }
            Field::CostUsd => Value::Number(live.cost.unwrap_or(0.0)),
            Field::Todos => {
                let list = lua.create_table()?;
                for todo in &live.todos {
                    let t = lua.create_table()?;
                    t.set("Content", todo.content.as_str())?;
                    t.set("Status", todo.status.as_str())?;
                    t.set("ActiveForm", todo.active_form.as_deref())?;
                    list.raw_push(t)?;
                }
                Value::Table(list)
            }
            Field::Windows => Value::Integer(i64::from(info.attached_clients)),
            Field::Limits => match &live.limits {
                None => Value::Nil,
                Some(l) => Value::Table(limits_table(lua, l)?),
            },
            Field::Queued => {
                let list = lua.create_table()?;
                for q in &live.snap.queued {
                    list.raw_push(q.as_str())?;
                }
                Value::Table(list)
            }
            Field::Goal => match &live.goal {
                None => Value::Nil,
                Some(g) => {
                    let t = lua.create_table()?;
                    t.set("Condition", g.condition.as_str())?;
                    t.set("State", g.state.as_str())?;
                    t.set("Reason", g.reason.as_deref())?;
                    t.set("AtMs", g.at_ms)?;
                    Value::Table(t)
                }
            },
        })
    }

    /// The open sessions' ids, in the registry's order.
    pub fn open_ids(&self) -> Vec<String> {
        self.state().order.clone()
    }

    /// Whether `id` is open.
    pub fn is_open(&self, id: &str) -> bool {
        self.state().live.get(id).is_some_and(|l| !l.closed)
    }

    /// A session handle's id, if `value` is a handle this VM's Sessions
    /// made. A table that only copies the `Id` is not one.
    pub fn id_of(lua: &Lua, value: &Value) -> Option<String> {
        let Value::Table(t) = value else { return None };
        let id = t.raw_get::<Option<String>>("Id").ok().flatten()?;
        let vm = Self::vm(lua);
        let handles = vm.handles.borrow();
        let made = handles.get(&id)?;
        (made.to_pointer() == t.to_pointer()).then_some(id)
    }

    fn signal_table(&self, lua: &Lua, grant: &Grant, name: &str) -> mlua::Result<Table> {
        let Some(name) = SIGNALS.iter().find(|s| **s == name) else {
            return Err(bad_argument(format!("{name} is not a signal of Sessions")));
        };
        (self.state().queues)
            .entry(grant.plugin().to_string())
            .or_default();
        let vm = Self::vm(lua);
        let mut signals = vm.signals.borrow_mut();
        if let Some(signal) = signals.get(name) {
            return Ok(signal.table());
        }
        let signal = Signal::new(lua)?;
        let table = signal.table();
        signals.insert(name, signal);
        Ok(table)
    }
}

fn push(mut args: Vec<Value>, table: mlua::Result<Table>) -> mlua::Result<Vec<Value>> {
    args.push(Value::Table(table?));
    Ok(args)
}

impl SessionsHost for SessionsService {
    fn all(&self, lua: &Lua, grant: &Grant) -> mlua::Result<Value> {
        grant.require(SERVICE, "read")?;
        let (me, grant) = (self.clone(), grant.clone());
        let get = lua.create_function(move |lua, ()| {
            let list = lua.create_table()?;
            for id in me.open_ids() {
                list.raw_push(me.handle(lua, &grant, &id)?)?;
            }
            Ok(list)
        })?;
        read_value(lua, get)
    }

    fn get(&self, lua: &Lua, grant: &Grant, id: String) -> mlua::Result<Value> {
        grant.require(SERVICE, "read")?;
        if !self.is_open(&id) {
            return Ok(Value::Nil);
        }
        Ok(Value::Table(self.handle(lua, grant, &id)?))
    }

    fn by_chat(&self, lua: &Lua, grant: &Grant, chat_id: String) -> mlua::Result<Value> {
        grant.require(SERVICE, "read")?;
        let found = {
            let st = self.state();
            let mut found = None;
            for id in &st.order {
                let info = &st.live[id].snap.info;
                if info.chat_id.as_deref() == Some(chat_id.as_str()) {
                    found = Some(id.clone());
                    break;
                }
                if found.is_none() && info.aliases.contains(&chat_id) {
                    found = Some(id.clone());
                }
            }
            found
        };
        match found {
            Some(id) => Ok(Value::Table(self.handle(lua, grant, &id)?)),
            None => Ok(Value::Nil),
        }
    }

    fn signal(&self, lua: &Lua, grant: &Grant, name: String) -> mlua::Result<Value> {
        grant.require(SERVICE, "read")?;
        Ok(Value::Table(self.signal_table(lua, grant, &name)?))
    }
}

/// Starts a turn unless one is running; `TurnStarted` if it did.
fn start_turn(live: &mut Live, id: &str) -> Option<Fired> {
    if live.turn.running {
        return None;
    }
    live.turn = Turn {
        running: true,
        interrupted: std::mem::take(&mut live.interrupt_next),
        ..Turn::default()
    };
    Some(Fired::TurnStarted(id.into()))
}

fn is_delta(event: &Event) -> bool {
    matches!(
        event,
        Event::TextDelta { .. } | Event::ThinkingDelta { .. } | Event::ToolOutput { .. }
    )
}

/// A tool call or result, top level or a subagent's (`agent`).
fn tool_event(
    live: &mut Live,
    id: &str,
    event: &Event,
    agent: Option<&String>,
    now: u64,
) -> Option<Fired> {
    match event {
        Event::ToolCall {
            id: call_id,
            name,
            input,
        } => {
            let (kind, verb, target) = tool_view(name, input);
            let subjects = super::approvals::subjects(name, input);
            if name == "TodoWrite" && agent.is_none() {
                live.todos = todos_of(input);
            }
            let call = Call {
                id: call_id.clone(),
                name: name.clone(),
                kind,
                verb,
                target,
                input: input.clone(),
                agent_id: agent.cloned(),
                at_ms: now,
                subjects,
            };
            live.calls.insert(call_id.clone(), call.clone());
            Some(Fired::ToolCalled(id.into(), call))
        }
        Event::ToolResult {
            id: call_id,
            output,
            is_error,
        } => {
            let call = live.calls.remove(call_id)?;
            let lines = output.lines().count();
            let summary = match (lines, *is_error) {
                (_, true) => "error".to_string(),
                (0, _) => "no output".to_string(),
                (1, _) => "1 line".to_string(),
                (n, _) => format!("{n} lines"),
            };
            let result = CallResult {
                summary,
                output: cut(output, OUTPUT_CAP),
                is_error: *is_error,
                duration_ms: Some(now.saturating_sub(call.at_ms)),
            };
            Some(Fired::ToolFinished(id.into(), call, result))
        }
        _ => None,
    }
}

fn todos_of(input: &serde_json::Value) -> Vec<Todo> {
    let items = input.get("todos").and_then(serde_json::Value::as_array);
    let field = |item: &serde_json::Value, key: &str| {
        item.get(key)
            .and_then(serde_json::Value::as_str)
            .map(str::to_string)
    };
    (items.into_iter().flatten())
        .filter_map(|item| {
            Some(Todo {
                content: field(item, "content")?,
                status: field(item, "status").unwrap_or_else(|| "pending".into()),
                active_form: field(item, "activeForm"),
            })
        })
        .collect()
}

/// The first `max` bytes of `text`, cut at a character boundary.
fn cut(text: &str, max: usize) -> String {
    if text.len() <= max {
        return text.to_string();
    }
    let mut end = max;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].to_string()
}

/// Stand-in for h7-backend's canonical `ToolView` (M0.6): kind, verb and
/// target of a Claude tool call.
pub fn tool_view(name: &str, input: &serde_json::Value) -> (&'static str, String, String) {
    let arg = |key: &str| {
        let s = input.get(key).and_then(serde_json::Value::as_str);
        s.unwrap_or("").lines().next().unwrap_or("").to_string()
    };
    let (kind, verb, target) = match name {
        "Bash" => ("run", "Run", arg("command")),
        "Read" => ("look", "Read", arg("file_path")),
        "Grep" | "Glob" => ("look", name, arg("pattern")),
        "Edit" | "MultiEdit" | "NotebookEdit" => ("edit", "Edit", arg("file_path")),
        "Write" => ("create", "Write", arg("file_path")),
        "WebFetch" => ("web", "Fetch", arg("url")),
        "WebSearch" => ("web", "Search", arg("query")),
        "Task" | "Agent" => ("agent", "Task", arg("description")),
        "TodoWrite" | "ExitPlanMode" => ("plan", "Plan", String::new()),
        _ if name.starts_with("mcp__") => ("mcp", name, String::new()),
        _ => ("other", name, String::new()),
    };
    (kind, verb.to_string(), target)
}

fn call_table(lua: &Lua, call: &Call) -> mlua::Result<Table> {
    use mlua::LuaSerdeExt;
    let t = lua.create_table()?;
    t.set("Id", call.id.as_str())?;
    t.set("Name", call.name.as_str())?;
    t.set("Kind", call.kind)?;
    t.set("Verb", call.verb.as_str())?;
    t.set("Target", call.target.as_str())?;
    t.set("Input", lua.to_value(&call.input)?)?;
    t.set("AgentId", call.agent_id.as_deref())?;
    t.set("AtMs", call.at_ms)?;
    let subjects = lua.create_table()?;
    for s in &call.subjects {
        subjects.raw_push(s.as_str())?;
    }
    t.set("Subjects", subjects)?;
    t.set_readonly(true);
    Ok(t)
}

#[cfg(test)]
pub(crate) mod tests;
