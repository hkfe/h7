//! Agents (apis/agents, design spec 5.5): the subagents inside threads, and
//! threads a plugin starts in the background.
//!
//! - The primitive is h7-core's [`h7_core::agents`] tracker. It folds each
//!   thread's events into [`Agent`]s; with the canonical ToolView (M0.6) an
//!   agent's action is its latest call's ToolView summary, so nothing here
//!   reads a CLI's tool names. The hub hands each thread's [`Change`]s to
//!   [`AgentsHost::changed`].
//! - `For`, `Get` and `Watch` are live values (`tokio::sync::watch`, the
//!   stand-in for ReadValue until M3.3). A subagent is one value: the Luau
//!   glue makes its live fields (`State`, `Action`, ...) from `Watch`.
//! - Signals queue per listening plugin, and the runtime takes them after
//!   the entry that fired them ([`AgentsHost::take`]), never inside it.
//! - Reads need scope `read`; `Start` needs `start` (which implies `read`),
//!   and starting with approvals off also needs Sessions' `bypass`.

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard};

use h7_core::{Agent, AgentState, Change, Todo};
use h7_lua::PluginId;
use h7_lua::error::H7Error;
use tokio::sync::watch;

use super::{Caller, SCOPE_DENIED, TOO_MANY, UNAVAILABLE, bad_argument, error, need_scope};

/// The service's key in plugin.toml.
pub const SERVICE: &str = "agents";

/// `start` implies `read` (apis/agents/service.toml).
pub const IMPLIES: &[(&str, &str)] = &[("start", "read")];

/// Signals waiting for one plugin. Past this, the oldest go.
const QUEUE_CAP: usize = 1024;

/// Ids a thread may be watched for before H7 has registered them.
const EARLY_WATCH_CAP: usize = 256;

/// A subagent as plugins see it: the fields of `apis/agents` `Subagent`.
#[derive(Debug, Clone, PartialEq)]
pub struct Subagent {
    /// The tool call that started it (the transcript row's id).
    pub id: String,
    /// 1, 2, ... within the thread.
    pub n: u32,
    pub name: String,
    pub kind: String,
    pub started_at_ms: u64,
    /// The parent's todo in progress when it started.
    pub todo: Option<String>,
    /// `running`, `waiting`, `done` or `failed`.
    pub state: &'static str,
    pub action: Option<String>,
    pub ended_at_ms: Option<u64>,
    pub tools: u32,
    pub tokens: u64,
    pub todos: Vec<Todo>,
    /// The first line of its result, once done.
    pub result: Option<String>,
}

impl Subagent {
    fn of(agent: &Agent) -> Subagent {
        Subagent {
            id: agent.id.clone(),
            n: agent.n,
            name: agent.name.clone(),
            kind: agent.kind.clone(),
            started_at_ms: agent.started_at,
            todo: agent.todo.clone(),
            state: state_name(agent.state),
            action: agent.action.clone(),
            ended_at_ms: agent.ended_at,
            tools: agent.tools,
            tokens: agent.tokens,
            todos: agent.todos.clone(),
            result: agent.result.clone(),
        }
    }

    /// Done or failed.
    pub fn ended(&self) -> bool {
        matches!(self.state, "done" | "failed")
    }
}

/// `SubagentState`'s name of a core state.
pub fn state_name(state: AgentState) -> &'static str {
    match state {
        AgentState::Running => "running",
        AgentState::Waiting => "waiting",
        AgentState::Done => "done",
        AgentState::Failed => "failed",
    }
}

/// `Agents:Start(spec)`, as Luau gives it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct StartSpec {
    pub cwd: String,
    pub prompt: String,
    /// On the threads list.
    pub name: String,
    pub model: Option<String>,
    pub mode: Option<String>,
    pub backend: Option<String>,
    /// Reserved (Baude F10, 0.5.x): a value is refused for now.
    pub notify_session: Option<String>,
}

/// How a background thread's first turn (or its process) ended: the
/// fields of Sessions' `TurnResult`. Use `sessions::TurnResult` once M4.5
/// lands.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TurnResult {
    pub is_error: bool,
    pub interrupted: bool,
    pub duration_ms: Option<u64>,
    pub cost_usd: Option<f64>,
    pub output_tokens: Option<u64>,
    pub last_text: Option<String>,
}

/// One signal fired, the thread's id first.
#[derive(Debug, Clone, PartialEq)]
pub enum Fired {
    SubagentStarted(String, Subagent),
    SubagentFinished(String, Subagent),
    /// Only to the plugin that started the thread.
    BackgroundEnded(String, TurnResult),
}

/// The hub's seam for starting a thread (D3). Two steps, so the host
/// records who started the thread before its first turn can end.
pub trait Starter: Send + Sync {
    /// Whether the thread `spec` would open runs without asking: the
    /// backend's `Catalog::bypasses` for `spec.mode`, or for the mode it
    /// inherits when `spec.mode` is `None`. Never compare mode ids.
    fn bypasses(&self, spec: &StartSpec) -> bool;
    /// Opens a thread for `spec` without sending its prompt: the thread's
    /// id. `from` names the plugin, for the threads list.
    fn open(&self, from: &str, spec: &StartSpec) -> Result<String, String>;
    /// Sends the opened thread `id` its first prompt. On `Err` the hub
    /// closes the thread.
    fn send(&self, id: &str, prompt: &str) -> Result<(), String>;
}

/// One thread's subagents.
struct Thread {
    list: watch::Sender<Vec<Subagent>>,
    /// Per id; `None` while watched before H7 registered it.
    one: HashMap<String, watch::Sender<Option<Subagent>>>,
    finished: HashSet<String>,
    /// Per plugin, the ids it watched before H7 registered them.
    early: HashMap<PluginId, HashSet<String>>,
}

impl Thread {
    fn new() -> Thread {
        Thread {
            list: watch::channel(Vec::new()).0,
            one: HashMap::new(),
            finished: HashSet::new(),
            early: HashMap::new(),
        }
    }

    /// Frees early slots: an id no one watches any more goes, and one H7
    /// registered no longer counts.
    fn prune_early(&mut self) {
        (self.one).retain(|_, v| v.borrow().is_some() || v.receiver_count() > 0);
        let one = &self.one;
        for ids in self.early.values_mut() {
            ids.retain(|id| one.get(id).is_some_and(|v| v.borrow().is_none()));
        }
        self.early.retain(|_, ids| !ids.is_empty());
    }
}

/// A value for a thread H7 does not know: it keeps its value and never
/// changes, and nothing is stored for it.
fn detached<T>(value: T) -> watch::Receiver<T> {
    watch::channel(value).1
}

#[derive(Default)]
struct Inner {
    threads: HashMap<String, Thread>,
    /// Threads that closed, so a late change does not bring one back.
    /// `opened` clears a thread from it. One id per closed thread.
    closed: HashSet<String>,
    /// Threads a plugin started whose first turn has not ended.
    started: HashMap<String, PluginId>,
    /// Listening plugins and their signals.
    queues: HashMap<PluginId, VecDeque<Fired>>,
}

impl Inner {
    fn fire_all(&mut self, fired: Fired) {
        for queue in self.queues.values_mut() {
            push(queue, fired.clone());
        }
    }
}

fn push(queue: &mut VecDeque<Fired>, fired: Fired) {
    if queue.len() >= QUEUE_CAP {
        queue.pop_front();
    }
    queue.push_back(fired);
}

/// The Agents host.
#[derive(Clone)]
pub struct AgentsHost {
    starter: Arc<dyn Starter>,
    inner: Arc<Mutex<Inner>>,
}

impl AgentsHost {
    pub fn new(starter: Arc<dyn Starter>) -> AgentsHost {
        AgentsHost {
            starter,
            inner: Arc::default(),
        }
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// `Agents:For(session)`: its subagents in start order, live. A thread
    /// with none yet is an empty list that fills; one H7 does not know is
    /// an empty list that stays empty.
    pub fn for_(
        &self,
        caller: &Caller,
        scopes: &[&str],
        session: &str,
    ) -> Result<watch::Receiver<Vec<Subagent>>, H7Error> {
        need_scope(caller, SERVICE, scopes, "read", IMPLIES, "Agents:For")?;
        let inner = self.lock();
        Ok(match inner.threads.get(session) {
            Some(thread) => thread.list.subscribe(),
            None => detached(Vec::new()),
        })
    }

    /// `Agents:Get(session, id)`.
    pub fn get(
        &self,
        caller: &Caller,
        scopes: &[&str],
        session: &str,
        id: &str,
    ) -> Result<Option<Subagent>, H7Error> {
        need_scope(caller, SERVICE, scopes, "read", IMPLIES, "Agents:Get")?;
        let inner = self.lock();
        Ok((inner.threads.get(session))
            .and_then(|t| t.list.borrow().iter().find(|a| a.id == id).cloned()))
    }

    /// `Agents:Watch(session, id)`: `None` until H7 has registered it (its
    /// row can show first), then the subagent, live. In a thread H7 does
    /// not know it stays `None`. Each plugin may watch at most
    /// [`EARLY_WATCH_CAP`] ids per thread before they register.
    pub fn watch(
        &self,
        caller: &Caller,
        scopes: &[&str],
        session: &str,
        id: &str,
    ) -> Result<watch::Receiver<Option<Subagent>>, H7Error> {
        need_scope(caller, SERVICE, scopes, "read", IMPLIES, "Agents:Watch")?;
        if id.trim().is_empty() {
            return Err(bad_argument("Agents:Watch needs a subagent id"));
        }
        let mut inner = self.lock();
        let Some(thread) = inner.threads.get_mut(session) else {
            return Ok(detached(None));
        };
        thread.prune_early();
        if let Some(value) = thread.one.get(id) {
            return Ok(value.subscribe());
        }
        let known = thread.list.borrow().iter().find(|a| a.id == id).cloned();
        if known.is_none() {
            let plugin = caller.id();
            let mine = thread.early.get(&plugin).map_or(0, HashSet::len);
            if mine >= EARLY_WATCH_CAP {
                return Err(error(
                    TOO_MANY,
                    format!("at most {EARLY_WATCH_CAP} subagents are watched before they start"),
                ));
            }
            thread
                .early
                .entry(plugin)
                .or_default()
                .insert(id.to_string());
        }
        let value = watch::channel(known).0;
        let rx = value.subscribe();
        thread.one.insert(id.to_string(), value);
        Ok(rx)
    }

    /// `Agents:Start(spec)`: the new thread's id once it exists (not when
    /// it ends). `bypass`: the plugin holds Sessions' `bypass` scope.
    pub fn start(
        &self,
        caller: &Caller,
        scopes: &[&str],
        bypass: bool,
        spec: StartSpec,
    ) -> Result<String, H7Error> {
        need_scope(caller, SERVICE, scopes, "start", IMPLIES, "Agents:Start")?;
        if spec.prompt.trim().is_empty() {
            return Err(bad_argument("Agents:Start needs a Prompt"));
        }
        if spec.name.trim().is_empty() {
            return Err(bad_argument("Agents:Start needs a Name"));
        }
        if !Path::new(&spec.cwd).is_absolute() {
            return Err(bad_argument(format!(
                "Cwd is a full folder path, not {:?}",
                spec.cwd
            )));
        }
        for (field, value) in [
            ("Model", &spec.model),
            ("Mode", &spec.mode),
            ("Backend", &spec.backend),
        ] {
            if value.as_deref().is_some_and(|v| v.trim().is_empty()) {
                return Err(bad_argument(format!("{field} is a name, not empty")));
            }
        }
        if !bypass && self.starter.bypasses(&spec) {
            return Err(error(
                SCOPE_DENIED,
                format!(
                    "{} may not start a thread with approvals off: add bypass to [services] sessions in plugin.toml",
                    caller.plugin
                ),
            ));
        }
        if spec.notify_session.is_some() {
            return Err(error(
                UNAVAILABLE,
                "NotifySession is reserved: this H7 cannot send an answer back yet",
            ));
        }
        let id = (self.starter.open(&caller.plugin, &spec)).map_err(|e| error(UNAVAILABLE, e))?;
        {
            // Recorded before the prompt goes out, so an end that comes
            // at once still finds who started it.
            let mut inner = self.lock();
            inner.started.insert(id.clone(), caller.id());
            inner.threads.entry(id.clone()).or_insert_with(Thread::new);
        }
        if let Err(e) = self.starter.send(&id, &spec.prompt) {
            // Start never returns this id, so nothing of it stays: not the
            // claim, the thread, or an end fired while it was sent.
            let mut inner = self.lock();
            inner.started.remove(&id);
            inner.threads.remove(&id);
            inner.closed.insert(id.clone());
            if let Some(queue) = inner.queues.get_mut(&caller.id()) {
                queue.retain(|f| !matches!(f, Fired::BackgroundEnded(s, _) if *s == id));
            }
            return Err(error(UNAVAILABLE, e));
        }
        Ok(id)
    }

    /// The plugin connected a signal: from now on its signals queue.
    pub fn listen(&self, caller: &Caller, scopes: &[&str]) -> Result<(), H7Error> {
        need_scope(caller, SERVICE, scopes, "read", IMPLIES, "Agents signals")?;
        self.lock().queues.entry(caller.id()).or_default();
        Ok(())
    }

    /// The plugin's signals since it last took them, oldest first.
    pub fn take(&self, caller: &Caller) -> Vec<Fired> {
        let mut inner = self.lock();
        (inner.queues.get_mut(&caller.id()))
            .map(|q| q.drain(..).collect())
            .unwrap_or_default()
    }

    /// The plugin unloaded: its signals go. A thread it started still
    /// runs, and its end is told to no one.
    pub fn unload(&self, caller: &Caller) {
        let id = caller.id();
        let mut inner = self.lock();
        inner.queues.remove(&id);
        inner.started.retain(|_, by| *by != id);
        for thread in inner.threads.values_mut() {
            thread.early.remove(&id);
        }
    }

    /// H7 opened thread `session` (the hub's seam): `For` and `Watch` of it
    /// fill from now on. Threads H7 does not know store nothing.
    pub fn opened(&self, session: &str) {
        let mut inner = self.lock();
        inner.closed.remove(session);
        (inner.threads)
            .entry(session.to_string())
            .or_insert_with(Thread::new);
    }

    /// What thread `session`'s tracker changed (the hub's delivery seam).
    /// A thread that closed takes no more changes until it opens again.
    pub fn changed(&self, session: &str, changes: &[Change]) {
        let mut inner = self.lock();
        if inner.closed.contains(session) {
            return;
        }
        let mut fired = Vec::new();
        for change in changes {
            let Change::Agent(agent) = change else {
                continue;
            };
            let thread = (inner.threads)
                .entry(session.to_string())
                .or_insert_with(Thread::new);
            let now = Subagent::of(agent);
            let mut new = false;
            thread
                .list
                .send_modify(|list| match list.iter_mut().find(|a| a.id == now.id) {
                    Some(old) => *old = now.clone(),
                    None => {
                        new = true;
                        list.push(now.clone());
                    }
                });
            if let Some(one) = thread.one.get(&now.id) {
                one.send_replace(Some(now.clone()));
            }
            if new {
                fired.push(Fired::SubagentStarted(session.to_string(), now.clone()));
            }
            if now.ended() && thread.finished.insert(now.id.clone()) {
                fired.push(Fired::SubagentFinished(session.to_string(), now));
            }
        }
        for f in fired {
            inner.fire_all(f);
        }
    }

    /// Thread `session`'s turn ended: if a plugin started it and this was
    /// its first, that plugin gets `BackgroundEnded`.
    pub fn turn_ended(&self, session: &str, result: TurnResult) {
        let mut inner = self.lock();
        let Some(by) = inner.started.remove(session) else {
            return;
        };
        if let Some(queue) = inner.queues.get_mut(&by) {
            push(queue, Fired::BackgroundEnded(session.to_string(), result));
        }
    }

    /// Thread `session`'s process ended before its first turn did.
    pub fn process_ended(&self, session: &str) {
        self.turn_ended(
            session,
            TurnResult {
                is_error: true,
                ..TurnResult::default()
            },
        );
    }

    /// Thread `session` closed: a background thread still in its first
    /// turn ends interrupted. Values already handed out keep their last
    /// state; a new `For` starts empty.
    pub fn closed(&self, session: &str) {
        self.turn_ended(
            session,
            TurnResult {
                interrupted: true,
                ..TurnResult::default()
            },
        );
        let mut inner = self.lock();
        inner.threads.remove(session);
        inner.closed.insert(session.to_string());
    }
}

#[cfg(test)]
mod tests;
