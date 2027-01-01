//! Derivers for thread, agent, workflow and limits nodes (Plan 8: Plan 9
//! registers derivers for its log kinds). Pure functions of one entry: they
//! read the entry, never the clock, and the tree only where a later entry
//! must not reset what earlier ones set (a mirrored subagent's
//! `thread.created`, an agent's `ordinal`) or a prop sums up other nodes
//! (a Thread's `busy` and `needs_you` read its agents and prompts).

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

use h7_backend_contract::{SubagentKind, SubagentStatus, TurnStatus};
use h7_kernel::{Address, LogEntry};
use h7_services_api::pb;
use h7_services_api::pb::tree as ts;
use h7_statetree::Value;
use h7_statetree::derive::{DeriveError, Deriver, Tx, child};
use prost::Message;

use crate::facts::{Fact, RecordFacts};
use crate::kinds::backend::stored;
use crate::kinds::{backend, limits, thread, tree};
use crate::msg::ThreadKind;
use crate::route::Route;
use crate::seed;

/// The rules number of both derivers; bump it when what they derive changes.
/// 2: the backend records as the server stores them (`thread.<record>`).
/// 3: `thread.renamed` sets the title, `thread.pinned` sets `pinned`.
/// 4: a Thread's context and cost (`context_tokens`, `context_window`,
/// `cost_micro_usd`) from its turn ends.
/// 5: a Thread's `cwd` from `thread.created`.
/// 6: `thread.queue` sets a Thread's `queued` and `queue_paused`.
/// 7: a Thread's `mode` and `effort` (`thread.mode_changed`,
/// `thread.effort_changed`, and the mode it was created with).
/// 8: `thread.backend_swapped` sets a Thread's backend, model, mode and
/// effort.
/// 9: an Agent's `action` (progress and tool calls), `tools` and
/// `started_ms`.
/// 10: a chip (`thread.context_attached`) is a Context node until
/// `thread.context_removed`.
/// 11: a `thread.created` after other entries (a mirrored subagent's, whose
/// log starts with `agent_started`) keeps the node's status, tier and name.
/// 12: the typed and derived props of contract 6.1 beside the old strings
/// (`state`, `heat`, `busy`, `needs_you`, `ended_reason`; an Agent's
/// `ended`, `ended_ms`, `ordinal`, `result`, `kind`; `Prompt.state`,
/// `Notice.tone`, `Context.form`), and a Thread whose process went while a
/// turn ran reads idle, as the actor's own state does.
/// 13: a Thread's `route` and `pending_route` (routes spec 6.5): `backend`
/// and `model` mirror the applied route, `mode` and `effort` the applied
/// settings, from `thread.route_changed` too; `thread.route_requested`
/// sets or clears the pending route.
/// 14: a Thread's `history_tokens`, H7's estimate of its history as a
/// seed, from the person's messages, the agent's texts, tool calls and
/// results, and images (routes spec 7.3). A fork counts only its own log,
/// not what it inherited: a deriver reads one log, and the parent's value
/// at replay would not be the one at the fork.
/// 15: a Thread's `turn` (plugin API v3 8.5): a turn start sets it to its
/// own seq, a turn end clears it, and so does a process gone mid-turn.
/// 16: a Thread on an added account has it in its route, and a new session
/// on the same route keeps the name of the default model.
pub const RULES: u32 = 16;

/// The kinds the thread deriver handles: every `thread.*` kind plus the
/// backend record kinds the thread, agent and workflow nodes show, both as
/// the server stores them (`backend::stored`) and as the JSON test codec
/// names them, and the tree's prompt and notice kinds, whose typed props it
/// adds to the gateway's nodes.
pub const THREAD_KINDS: [&str; 54] = [
    thread::CREATED,
    thread::TITLED,
    thread::RENAMED,
    thread::PINNED,
    thread::QUEUE,
    thread::TIER,
    thread::RULE_ADDED,
    thread::CHILD_SPAWNED,
    thread::CHILD_DONE,
    thread::IMAGES,
    thread::EFFORT_CHANGED,
    thread::BACKEND_SWAPPED,
    thread::CONTEXT_ATTACHED,
    thread::CONTEXT_REMOVED,
    thread::ROUTE_REQUESTED,
    thread::ROUTE_CHANGED,
    tree::PROMPT_OPEN,
    tree::PROMPT_CLOSED,
    tree::NOTICE,
    backend::SESSION_STARTED,
    backend::TURN_STARTED,
    backend::TURN_ENDED,
    backend::APPROVAL_NEEDED,
    backend::QUESTION,
    backend::APPROVAL_CANCELLED,
    backend::APPROVAL,
    backend::ANSWER,
    backend::MODEL_CHANGED,
    backend::AGENT_STARTED,
    backend::AGENT_REOPENED,
    backend::AGENT_ENDED,
    backend::AGENT_PROGRESS,
    backend::AGENT_USAGE,
    backend::MODE_CHANGED,
    backend::TOOL_CALL,
    stored::SESSION_STARTED,
    stored::TURN_STARTED,
    stored::TURN_ENDED,
    stored::APPROVAL_NEEDED,
    stored::QUESTION,
    stored::APPROVAL_CANCELLED,
    stored::APPROVAL,
    stored::ANSWER,
    stored::MODEL_CHANGED,
    stored::AGENT_STARTED,
    stored::AGENT_REOPENED,
    stored::AGENT_ENDED,
    stored::AGENT_PROGRESS,
    stored::AGENT_USAGE,
    stored::MODE_CHANGED,
    stored::TOOL_CALL,
    stored::USER_MESSAGE,
    stored::TEXT,
    stored::TOOL_RESULT,
];

const LIMITS_KINDS: [&str; 1] = [limits::CHANGED];

fn bad(kind: &str, e: impl std::fmt::Display) -> DeriveError {
    DeriveError::Payload {
        kind: kind.to_owned(),
        why: e.to_string(),
    }
}

/// `tree.toml`: a Thread shows `title`, an Agent or Workflow `name`.
fn name_prop(addr: &Address) -> &'static str {
    match ThreadKind::of(addr) {
        Some(ThreadKind::Thread) | None => "title",
        Some(ThreadKind::Agent | ThreadKind::Workflow) => "name",
    }
}

/// A Workflow node has no `model` property.
fn has_model(addr: &Address) -> bool {
    ThreadKind::of(addr) != Some(ThreadKind::Workflow)
}

fn parse_addr(kind: &str, text: &str) -> Result<Address, DeriveError> {
    text.parse::<Address>().map_err(|e| bad(kind, e))
}

fn agent_status(s: SubagentStatus) -> &'static str {
    match s {
        SubagentStatus::Completed => "done",
        SubagentStatus::Failed => "failed",
        SubagentStatus::Stopped | SubagentStatus::Interrupted => "stopped",
    }
}

fn agent_end(s: SubagentStatus) -> Now {
    match s {
        SubagentStatus::Completed => Now::Done,
        SubagentStatus::Failed => Now::Failed,
        SubagentStatus::Stopped | SubagentStatus::Interrupted => Now::Stopped,
    }
}

/// An enum prop as the tree stores it: its protobuf number.
fn num(n: i32) -> Value {
    Value::I64(i64::from(n))
}

fn is(v: Option<Value>, n: i32) -> bool {
    v == Some(num(n))
}

/// Where a thread, agent or workflow is. Each node kind writes it as its
/// own typed `state` (contract 6.1) beside the old `status` string.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Now {
    Idle,
    Queued,
    Starting,
    Running,
    Waiting,
    Done,
    Failed,
    Stopped,
    Refused,
    Dropped,
}

impl Now {
    /// A `thread.child_done` status (`children.rs`).
    fn of_done(s: &str) -> Option<Now> {
        let all = [
            ("done", Now::Done),
            ("failed", Now::Failed),
            ("stopped", Now::Stopped),
            ("refused", Now::Refused),
            ("dropped", Now::Dropped),
        ];
        all.into_iter()
            .find(|(name, _)| *name == s)
            .map(|(_, now)| now)
    }

    /// The turn end of an agent H7 runs: its turn is its work, so the
    /// turn's end is the agent's.
    fn of_turn(s: TurnStatus) -> Now {
        match s {
            TurnStatus::Completed => Now::Done,
            TurnStatus::Failed => Now::Failed,
            TurnStatus::Interrupted => Now::Stopped,
        }
    }

    fn ended(self) -> bool {
        matches!(
            self,
            Now::Done | Now::Failed | Now::Stopped | Now::Refused | Now::Dropped
        )
    }

    fn thread(self) -> ts::ThreadState {
        match self {
            Now::Queued | Now::Starting | Now::Running => ts::ThreadState::Running,
            Now::Waiting => ts::ThreadState::Waiting,
            Now::Failed => ts::ThreadState::Failed,
            Now::Idle | Now::Done | Now::Stopped | Now::Refused | Now::Dropped => {
                ts::ThreadState::Idle
            }
        }
    }

    fn agent(self) -> ts::AgentState {
        match self {
            Now::Queued => ts::AgentState::Queued,
            // An agent is idle only before its first turn.
            Now::Idle | Now::Starting => ts::AgentState::Starting,
            Now::Running => ts::AgentState::Running,
            Now::Waiting => ts::AgentState::Waiting,
            Now::Done => ts::AgentState::Done,
            Now::Failed => ts::AgentState::Failed,
            Now::Stopped => ts::AgentState::Stopped,
            Now::Refused => ts::AgentState::Refused,
            Now::Dropped => ts::AgentState::Dropped,
        }
    }

    fn workflow(self) -> ts::WorkflowState {
        match self {
            Now::Done => ts::WorkflowState::Done,
            Now::Failed => ts::WorkflowState::Failed,
            Now::Stopped | Now::Refused | Now::Dropped => ts::WorkflowState::Stopped,
            Now::Idle | Now::Queued | Now::Starting | Now::Running | Now::Waiting => {
                ts::WorkflowState::Running
            }
        }
    }
}

/// Sets a node's `status` string and its typed `state`; an Agent also gets
/// `ended` and `ended_ms` (the entry's time, never the clock).
fn set_status(tx: &mut Tx<'_>, addr: &Address, status: &str, now: Now, at_ms: u64) {
    tx.set(addr, "status", status);
    match ThreadKind::of(addr) {
        Some(ThreadKind::Thread) => tx.set(addr, "state", num(now.thread() as i32)),
        Some(ThreadKind::Workflow) => tx.set(addr, "state", num(now.workflow() as i32)),
        Some(ThreadKind::Agent) => {
            tx.set(addr, "state", num(now.agent() as i32));
            tx.set(addr, "ended", Value::Bool(now.ended()));
            let ended_ms = if now.ended() {
                Value::Time(at_ms)
            } else {
                Value::Null
            };
            tx.set(addr, "ended_ms", ended_ms);
        }
        None => {}
    }
}

/// A Thread's `tier` string and its typed `heat`. `cold` is parked.
fn set_tier(tx: &mut Tx<'_>, addr: &Address, tier: &str) {
    tx.set(addr, "tier", tier);
    if ThreadKind::of(addr) != Some(ThreadKind::Thread) {
        return;
    }
    let heat = match tier {
        "hot" => Some(ts::Tier::Hot),
        "warm" => Some(ts::Tier::Warm),
        "cold" | "parked" => Some(ts::Tier::Parked),
        _ => None,
    };
    tx.set(addr, "heat", heat.map_or(Value::Null, |h| num(h as i32)));
}

/// An Agent's place among its parent's agents: 1, 2, 3 in start order. Set
/// once; a later start (a reopen, the other log's copy) keeps it.
fn set_ordinal(tx: &mut Tx<'_>, agent: &Address) {
    if ThreadKind::of(agent) != Some(ThreadKind::Agent) || tx.get(agent, "ordinal").is_some() {
        return;
    }
    let Some(parent) = agent.parent() else {
        return;
    };
    let last = tx
        .children(&parent, "agent")
        .iter()
        .filter(|a| *a != agent)
        .filter_map(|a| match tx.get(a, "ordinal") {
            Some(Value::U64(n)) => Some(n),
            _ => None,
        })
        .max()
        .unwrap_or(0);
    tx.set(agent, "ordinal", Value::U64(last.saturating_add(1)));
}

fn pb_agent_kind(k: SubagentKind) -> pb::thread::AgentKind {
    match k {
        SubagentKind::Task => pb::thread::AgentKind::Task,
        SubagentKind::Workflow => pb::thread::AgentKind::Workflow,
        SubagentKind::Skill => pb::thread::AgentKind::Skill,
        SubagentKind::Peer => pb::thread::AgentKind::Peer,
        SubagentKind::Unknown => pb::thread::AgentKind::Unknown,
    }
}

fn pb_turn_status(s: TurnStatus) -> pb::thread::TurnStatus {
    match s {
        TurnStatus::Completed => pb::thread::TurnStatus::Completed,
        TurnStatus::Failed => pb::thread::TurnStatus::Failed,
        TurnStatus::Interrupted => pb::thread::TurnStatus::Interrupted,
    }
}

/// A mirrored subagent started: what started it. Only a mirrored Agent
/// gets `kind` and only a mirrored Workflow gets `mirrored`, which
/// `open_mirrored` reads.
fn set_started(tx: &mut Tx<'_>, child: &Address, kind: SubagentKind, at_ms: u64) {
    set_status(tx, child, "running", Now::Running, at_ms);
    match ThreadKind::of(child) {
        Some(ThreadKind::Agent) => {
            tx.set(child, "started_ms", Value::Time(at_ms));
            tx.set(child, "kind", num(pb_agent_kind(kind) as i32));
            set_ordinal(tx, child);
        }
        Some(ThreadKind::Workflow) => tx.set(child, "mirrored", Value::Bool(true)),
        _ => {}
    }
}

/// The last line of an agent's answer, for a one-line row.
fn last_line(result: &str) -> Option<&str> {
    result.lines().map(str::trim).rev().find(|l| !l.is_empty())
}

/// A subagent the thread's CLI runs (spec 7.2) that has not ended: an
/// Agent with a `kind` or a running Workflow marked `mirrored`
/// (`set_started`). A child H7 runs (`thread.child_spawned`) has neither:
/// the thread is not busy while only such a child works.
fn open_mirrored(me: &Address, tx: &Tx<'_>) -> bool {
    let agents = tx
        .children(me, "agent")
        .into_iter()
        .any(|a| tx.get(&a, "kind").is_some() && tx.get(&a, "ended") != Some(Value::Bool(true)));
    agents
        || tx.children(me, "workflow").into_iter().any(|w| {
            tx.get(&w, "mirrored") == Some(Value::Bool(true))
                && is(tx.get(&w, "state"), ts::WorkflowState::Running as i32)
        })
}

/// A Thread's `busy` and `needs_you` from its state, its children and its
/// prompts. Busy while a turn runs or waits, or a mirrored subagent is
/// open (routes spec 6.3: a pending route waits for it); needs you while
/// a prompt (an approval or a question) is open. A mirrored subagent runs
/// in the thread's process: once that is gone (a crash, a restart) one
/// its end never reached keeps nothing busy.
fn set_flags(me: &Address, tx: &mut Tx<'_>) {
    let state = tx.get(me, "state");
    let turn = is(state.clone(), ts::ThreadState::Running as i32)
        || is(state, ts::ThreadState::Waiting as i32);
    let hot = is(tx.get(me, "heat"), ts::Tier::Hot as i32);
    let busy = Value::Bool(turn || (hot && open_mirrored(me, tx)));
    let open = ts::PromptState::Open as i32;
    let asks = tx
        .children(me, "prompt")
        .into_iter()
        .any(|p| is(tx.get(&p, "state"), open));
    for (prop, v) in [("busy", busy), ("needs_you", Value::Bool(asks))] {
        if tx.get(me, prop).as_ref() != Some(&v) {
            tx.set(me, prop, v);
        }
    }
}

/// Entries that can change a Thread's `busy` or `needs_you`, besides the
/// facts of `fact_moves_flags`.
fn moves_flags(kind: &str) -> bool {
    [
        thread::CREATED,
        thread::TIER,
        thread::CHILD_SPAWNED,
        thread::CHILD_DONE,
        tree::PROMPT_OPEN,
        tree::PROMPT_CLOSED,
    ]
    .contains(&kind)
}

/// Facts that can change a Thread's `busy`. Tool calls, progress and usage
/// cannot, and come often.
fn fact_moves_flags(fact: &Fact) -> bool {
    matches!(
        fact,
        Fact::TurnStarted
            | Fact::TurnEnded { .. }
            | Fact::Waiting
            | Fact::Resumed
            | Fact::AgentStarted { .. }
            | Fact::AgentReopened { .. }
            | Fact::AgentEnded { .. }
    )
}

/// The kinds a seed carries, as the server stores them: each adds its
/// estimate to a Thread's `history_tokens`.
const SEEDED: [&str; 5] = [
    stored::USER_MESSAGE,
    stored::TEXT,
    stored::TOOL_CALL,
    stored::TOOL_RESULT,
    thread::IMAGES,
];

/// Adds what `entry` adds to a seed of the whole history to the Thread's
/// `history_tokens` (routes spec 7.3). A tool call's path is shown
/// relative to the Thread's `cwd`, as the seed shows it.
fn add_history(me: &Address, entry: &LogEntry, tx: &mut Tx<'_>) {
    let cwd = match tx.get(me, "cwd") {
        Some(Value::Str(cwd)) => PathBuf::from(cwd),
        _ => PathBuf::new(),
    };
    let e = seed::Entry::from_log(entry.seq, entry.kind.as_str(), entry.payload.as_ref(), &cwd);
    let tokens = seed::estimate(&e);
    if tokens > 0 {
        tx.add(
            me,
            "history_tokens",
            i64::try_from(tokens).unwrap_or(i64::MAX),
        );
    }
}

/// A Thread's `route` prop, as a `thread.Route` message.
fn route_value(route: &Route) -> Value {
    Value::Bytes(route.to_pb().encode_to_vec().into())
}

/// The route a Thread runs on, from its `route` prop.
fn applied_route(tx: &Tx<'_>, me: &Address) -> Option<Route> {
    match tx.get(me, "route")? {
        Value::Bytes(b) => pb::thread::Route::decode(b.as_ref())
            .ok()
            .map(|r| Route::of(&r)),
        _ => None,
    }
}

/// Sets the node at the log's own address (a Thread, Agent or Workflow by
/// its last address kind), and the `name` and `status` of children the log
/// names, so a queued or cold child still shows.
pub struct ThreadDeriver {
    facts: Arc<dyn RecordFacts>,
}

impl ThreadDeriver {
    pub fn new(facts: Arc<dyn RecordFacts>) -> ThreadDeriver {
        ThreadDeriver { facts }
    }

    fn fact(me: &Address, is_thread: bool, entry: &LogEntry, fact: Fact, tx: &mut Tx<'_>) {
        // Only an Agent shows its tool calls: what it does, and how many.
        if let Fact::ToolCalled { words } = fact {
            if ThreadKind::of(me) == Some(ThreadKind::Agent) {
                tx.add(me, "tools", 1);
                if !words.is_empty() {
                    tx.set(me, "action", words);
                }
            }
            return;
        }
        if is_thread {
            tx.set(me, "updated_ms", Value::Time(entry.time_ms));
        }
        match fact {
            Fact::SessionStarted {
                session_id, model, ..
            } => {
                if is_thread {
                    tx.set(me, "session_id", session_id);
                }
                // A Thread with a route shows the route's model: the full
                // id a backend reports would make the two disagree.
                let routed = is_thread && applied_route(tx, me).is_some();
                if !model.is_empty() && has_model(me) && !routed {
                    tx.set(me, "model", model);
                }
            }
            Fact::TurnStarted => {
                set_status(tx, me, "running", Now::Running, entry.time_ms);
                // The turn is known by its start's seq, whatever runs it.
                if is_thread {
                    tx.set(me, "turn", Value::U64(entry.seq));
                }
            }
            Fact::Resumed => {
                set_status(tx, me, "running", Now::Running, entry.time_ms);
            }
            Fact::TurnEnded {
                status,
                tokens,
                cost_usd,
                context_tokens,
                context_window,
            } => {
                let text = if status == TurnStatus::Failed {
                    "failed"
                } else {
                    "idle"
                };
                // A thread waits for its next message. A child H7 runs
                // ends with its turn (`report_done`); a mirrored agent or a
                // workflow ends only with its `agent_ended` or
                // `child_done`, so its turn end keeps its state.
                let mirrored = tx.get(me, "kind").is_some();
                match ThreadKind::of(me) {
                    Some(ThreadKind::Thread) => {
                        let now = if status == TurnStatus::Failed {
                            Now::Failed
                        } else {
                            Now::Idle
                        };
                        set_status(tx, me, text, now, entry.time_ms);
                    }
                    Some(ThreadKind::Agent) if !mirrored => {
                        set_status(tx, me, text, Now::of_turn(status), entry.time_ms);
                    }
                    _ => tx.set(me, "status", text),
                }
                if is_thread {
                    tx.set(me, "ended_reason", num(pb_turn_status(status) as i32));
                    tx.set(me, "turn", Value::Null);
                }
                // Every kind shows tokens (spec 7.2 "live status, tokens and
                // phase"); a workflow's turns are its agents' work.
                tx.add(me, "tokens", i64::try_from(tokens).unwrap_or(i64::MAX));
                if is_thread {
                    ThreadDeriver::usage(me, cost_usd, context_tokens, context_window, tx);
                }
            }
            Fact::Usage { .. } => {}
            Fact::Waiting => set_status(tx, me, "waiting", Now::Waiting, entry.time_ms),
            // A model change the backend reported: the applied route runs
            // it now.
            Fact::ModelChanged { model, .. } => {
                if is_thread && let Some(mut route) = applied_route(tx, me) {
                    route.model = Some(model.clone());
                    tx.set(me, "route", route_value(&route));
                }
                if has_model(me) {
                    tx.set(me, "model", model);
                }
            }
            // Only a Thread node has `mode` (tree.toml). `mode` and `effort`
            // mirror what the thread runs with, from its own log; the
            // person's pick is the catalog's Selection, which can differ
            // while a change waits (routes spec 6.5).
            Fact::ModeChanged { mode } => {
                if is_thread {
                    tx.set(me, "mode", mode);
                }
            }
            Fact::AgentStarted {
                child,
                parent,
                description,
                kind,
                ..
            } => {
                if child == *me || parent == *me {
                    tx.set(&child, name_prop(&child), description);
                    set_started(tx, &child, kind, entry.time_ms);
                }
            }
            Fact::AgentReopened { child } => {
                set_status(tx, &child, "running", Now::Running, entry.time_ms);
            }
            Fact::AgentEnded {
                child,
                status,
                result,
            } => {
                set_status(
                    tx,
                    &child,
                    agent_status(status),
                    agent_end(status),
                    entry.time_ms,
                );
                let line = last_line(&result)
                    .filter(|_| ThreadKind::of(&child) == Some(ThreadKind::Agent));
                if let Some(line) = line {
                    tx.set(&child, "result", line);
                }
            }
            Fact::AgentProgress { summary } => match ThreadKind::of(me) {
                Some(ThreadKind::Workflow) => tx.set(me, "phase", summary),
                Some(ThreadKind::Agent) if !summary.is_empty() => tx.set(me, "action", summary),
                _ => {}
            },
            Fact::AgentUsage { total_tokens } => {
                // A mirrored child's total is the CLI's running count for the
                // whole child, its agents included, so it replaces the sum.
                tx.set(me, "tokens", Value::U64(total_tokens));
            }
            Fact::ToolCalled { .. } => {}
        }
    }
}

impl ThreadDeriver {
    /// A thread's status line after a turn (0.5's status plugin): how full
    /// its context is, of how much, and what the thread has cost so far, in
    /// millionths of a dollar (an exact sum, added like `tokens`). A window
    /// the backend did not report keeps the last one known; a turn with no
    /// cost adds none.
    fn usage(
        me: &Address,
        cost_usd: Option<f64>,
        context_tokens: u64,
        context_window: u64,
        tx: &mut Tx<'_>,
    ) {
        tx.set(me, "context_tokens", Value::U64(context_tokens));
        if context_window > 0 {
            tx.set(me, "context_window", Value::U64(context_window));
        }
        if let Some(micro) = cost_usd.and_then(micro_usd) {
            tx.add(me, "cost_micro_usd", micro);
        }
    }
}

/// A turn's cost in millionths of a dollar; none for a cost that is not a
/// real positive amount.
fn micro_usd(cost: f64) -> Option<i64> {
    let micro = (cost * 1_000_000.0).round();
    // `as` saturates; the bound keeps a huge cost from reading as i64::MAX.
    (1.0..1e15).contains(&micro).then_some(micro as i64)
}

impl Deriver for ThreadDeriver {
    fn kinds(&self) -> &'static [&'static str] {
        &THREAD_KINDS
    }

    fn rules(&self) -> u32 {
        RULES
    }

    fn name(&self) -> &'static str {
        "h7-threads.thread"
    }

    fn derive(&self, me: &Address, entry: &LogEntry, tx: &mut Tx<'_>) -> Result<(), DeriveError> {
        let kind = entry.kind.as_str();
        let is_thread = ThreadKind::of(me) == Some(ThreadKind::Thread);
        let bytes = entry.payload.as_ref();
        if is_thread && SEEDED.contains(&kind) {
            add_history(me, entry, tx);
        }
        match kind {
            thread::CREATED => {
                let e = pb::thread::CreatedEvent::decode(bytes).map_err(|e| bad(kind, e))?;
                // Only a log's first entry is a thread's creation. A mirrored
                // subagent's `thread.created` follows the `agent_started` its
                // parent's CLI wrote there, so it may only fill in what the
                // node lacks: never idle a running agent or blank its name.
                let first = entry.seq == 1;
                let name = name_prop(me);
                if let Some(title) = e.title {
                    let known = tx
                        .get(me, name)
                        .is_some_and(|v| v.as_str().is_some_and(|s| !s.is_empty()));
                    if !known || (first && !title.is_empty()) {
                        tx.set(me, name, title);
                    }
                }
                if first || tx.get(me, "status").is_none() {
                    set_status(tx, me, "idle", Now::Idle, entry.time_ms);
                }
                if first || tx.get(me, "tier").is_none() {
                    set_tier(tx, me, "warm");
                }
                if is_thread {
                    if !e.cwd.is_empty() {
                        tx.set(me, "cwd", e.cwd);
                    }
                    let route = Route::on_login(&e.backend, e.model.clone());
                    tx.set(me, "route", route_value(&route));
                    tx.set(me, "backend", route.backend);
                    tx.set(me, "updated_ms", Value::Time(entry.time_ms));
                }
                if let Some(model) = e.model.filter(|_| has_model(me)) {
                    tx.set(me, "model", model);
                }
                if let Some(mode) = e.mode.filter(|m| is_thread && !m.is_empty()) {
                    tx.set(me, "mode", mode);
                }
            }
            thread::BACKEND_SWAPPED => {
                let e = pb::thread::BackendSwappedEvent::decode(bytes).map_err(|e| bad(kind, e))?;
                // Only a Thread can be swapped (a top-level one).
                if is_thread {
                    let or_null = |v: Option<String>| v.map_or(Value::Null, Value::Str);
                    let route = Route::on_login(&e.backend, e.model.clone());
                    tx.set(me, "route", route_value(&route));
                    tx.set(me, "backend", route.backend);
                    tx.set(me, "model", or_null(e.model));
                    tx.set(me, "mode", or_null(e.mode));
                    tx.set(me, "effort", Value::Null);
                    tx.set(me, "updated_ms", Value::Time(entry.time_ms));
                }
            }
            // `backend` and `model` mirror the applied route, `mode` and
            // `effort` the settings it runs with (routes spec 6.5). The
            // person's latest pick is the catalog's Selection.
            thread::ROUTE_CHANGED => {
                let e = pb::thread::RouteChangedEvent::decode(bytes).map_err(|e| bad(kind, e))?;
                let to = e.route.as_ref().map(Route::of);
                if let Some(to) = to.filter(|_| is_thread) {
                    let switch = e.kind == pb::thread::RouteChange::Session as i32
                        || applied_route(tx, me).is_some_and(|r| !r.same_session(&to));
                    let or_null = |v: Option<String>| v.map_or(Value::Null, Value::Str);
                    tx.set(me, "route", route_value(&to));
                    tx.set(me, "pending_route", Value::Null);
                    tx.set(me, "backend", to.backend.clone());
                    // A new chat in the same place runs the same default.
                    if to.model.is_some() || !e.fresh.unwrap_or(false) {
                        tx.set(me, "model", or_null(to.model));
                    }
                    if e.mode.is_some() || switch {
                        tx.set(me, "mode", or_null(e.mode));
                    }
                    tx.set(me, "effort", or_null(e.effort.filter(|x| !x.is_empty())));
                    tx.set(me, "updated_ms", Value::Time(entry.time_ms));
                }
            }
            // A route waits for the thread to be free; one that names the
            // applied route clears it.
            thread::ROUTE_REQUESTED => {
                let e = pb::thread::RouteRequestedEvent::decode(bytes).map_err(|e| bad(kind, e))?;
                let asked = e.route.as_ref().map(Route::of);
                if let Some(asked) = asked.filter(|_| is_thread) {
                    let pending = if applied_route(tx, me).as_ref() == Some(&asked) {
                        Value::Null
                    } else {
                        route_value(&asked)
                    };
                    tx.set(me, "pending_route", pending);
                    tx.set(me, "updated_ms", Value::Time(entry.time_ms));
                }
            }
            // A chip is a Context node under its thread (`context/<id>`).
            thread::CONTEXT_ATTACHED => {
                let e =
                    pb::thread::ContextAttachedEvent::decode(bytes).map_err(|e| bad(kind, e))?;
                // Only a Thread node has Context children (tree.toml).
                if let Some(chip) = e.chip.filter(|_| is_thread) {
                    let node = child(me, "context", &chip.id)?;
                    tx.set(&node, "title", chip.title);
                    let form = match chip.kind.as_str() {
                        "text" => Some(ts::ContextKind::Text),
                        "diff" => Some(ts::ContextKind::Diff),
                        "log" => Some(ts::ContextKind::Log),
                        _ => None,
                    };
                    tx.set(&node, "form", form.map_or(Value::Null, |f| num(f as i32)));
                    tx.set(&node, "kind", chip.kind);
                    tx.set(&node, "body", chip.body);
                }
            }
            thread::CONTEXT_REMOVED => {
                let e = pb::thread::ContextRemovedEvent::decode(bytes).map_err(|e| bad(kind, e))?;
                if is_thread {
                    tx.remove(&child(me, "context", &e.id)?);
                }
            }
            thread::EFFORT_CHANGED => {
                let e = pb::thread::EffortChangedEvent::decode(bytes).map_err(|e| bad(kind, e))?;
                // Only a Thread node has `effort`; empty is the default.
                if is_thread {
                    let effort = if e.effort.is_empty() {
                        Value::Null
                    } else {
                        Value::Str(e.effort)
                    };
                    tx.set(me, "effort", effort);
                    tx.set(me, "updated_ms", Value::Time(entry.time_ms));
                }
            }
            thread::TITLED => {
                let e = pb::thread::TitledEvent::decode(bytes).map_err(|e| bad(kind, e))?;
                tx.set(me, name_prop(me), e.title);
            }
            thread::RENAMED => {
                let e = pb::thread::RenamedEvent::decode(bytes).map_err(|e| bad(kind, e))?;
                tx.set(me, name_prop(me), e.title);
            }
            thread::PINNED => {
                let e = pb::thread::PinnedEvent::decode(bytes).map_err(|e| bad(kind, e))?;
                // Only a Thread node has `pinned` (tree.toml).
                if is_thread {
                    tx.set(me, "pinned", Value::Bool(e.pinned));
                }
            }
            thread::QUEUE => {
                let e = pb::thread::QueueEvent::decode(bytes).map_err(|e| bad(kind, e))?;
                // Only a Thread node has a queue (tree.toml).
                if is_thread {
                    let queued = e
                        .items
                        .iter()
                        .map(|i| {
                            let shown = pb::tree::QueuedMessage {
                                id: i.id.clone(),
                                rev: i.rev,
                                text: i.text.clone(),
                                images: u32::try_from(i.hashes.len()).unwrap_or(u32::MAX),
                            };
                            Value::Bytes(shown.encode_to_vec().into())
                        })
                        .collect();
                    tx.set(me, "queued", Value::List(queued));
                    tx.set(me, "queue_paused", Value::Bool(e.paused.unwrap_or(false)));
                }
            }
            thread::TIER => {
                let e = pb::thread::TierEvent::decode(bytes).map_err(|e| bad(kind, e))?;
                // The process went, and a turn it ran with it: the thread
                // reads idle, as the actor's state does (`process_gone`).
                let running = ts::ThreadState::Running as i32;
                let waiting = ts::ThreadState::Waiting as i32;
                let turn = is(tx.get(me, "state"), running) || is(tx.get(me, "state"), waiting);
                if is_thread && e.tier != "hot" && turn {
                    set_status(tx, me, "idle", Now::Idle, entry.time_ms);
                    tx.set(me, "turn", Value::Null);
                }
                set_tier(tx, me, &e.tier);
            }
            thread::CHILD_SPAWNED => {
                let e = pb::thread::ChildSpawnedEvent::decode(bytes).map_err(|e| bad(kind, e))?;
                let child = parse_addr(kind, &e.child)?;
                tx.set(&child, name_prop(&child), e.title);
                let (status, now) = if e.queued {
                    ("queued", Now::Queued)
                } else {
                    ("starting", Now::Starting)
                };
                set_status(tx, &child, status, now, entry.time_ms);
                set_ordinal(tx, &child);
            }
            thread::CHILD_DONE => {
                let e = pb::thread::ChildDoneEvent::decode(bytes).map_err(|e| bad(kind, e))?;
                let child = parse_addr(kind, &e.child)?;
                match Now::of_done(&e.status) {
                    Some(now) => set_status(tx, &child, &e.status, now, entry.time_ms),
                    None => tx.set(&child, "status", e.status),
                }
            }
            // The gateway's `TreeKinds` writes the prompt and notice nodes;
            // this adds their typed props (contract 6.1). A plugin's prompt
            // is the plugin host's.
            tree::PROMPT_OPEN => {
                let e = pb::tree::PromptOpenEvent::decode(bytes).map_err(|e| bad(kind, e))?;
                if ThreadKind::of(me).is_some() {
                    let node = child(me, "prompt", &e.id)?;
                    tx.set(&node, "state", num(ts::PromptState::Open as i32));
                }
            }
            tree::PROMPT_CLOSED => {
                let e = pb::tree::PromptClosedEvent::decode(bytes).map_err(|e| bad(kind, e))?;
                let state = match e.outcome.as_str() {
                    "answered" => Some(ts::PromptState::Answered),
                    "timed_out" => Some(ts::PromptState::TimedOut),
                    "cancelled" => Some(ts::PromptState::Cancelled),
                    _ => None,
                };
                if let Some(state) = state.filter(|_| ThreadKind::of(me).is_some()) {
                    let node = child(me, "prompt", &e.id)?;
                    tx.set(&node, "state", num(state as i32));
                }
            }
            tree::NOTICE => {
                let e = pb::tree::NoticeEvent::decode(bytes).map_err(|e| bad(kind, e))?;
                let tone = match e.level.as_str() {
                    "info" => Some(pb::thread::Level::Info),
                    "warn" => Some(pb::thread::Level::Warn),
                    "error" => Some(pb::thread::Level::Error),
                    _ => None,
                };
                if let Some(tone) = tone {
                    tx.set(&child(me, "notice", &e.id)?, "tone", num(tone as i32));
                }
            }
            thread::RULE_ADDED
            | thread::IMAGES
            | stored::USER_MESSAGE
            | stored::TEXT
            | stored::TOOL_RESULT => {}
            _ => {
                // Backend records the facts seam cannot read carry nothing
                // for the tree; they never fail the deriver.
                if let Some(fact) = self.facts.facts(kind, bytes) {
                    let moves = fact_moves_flags(&fact);
                    ThreadDeriver::fact(me, is_thread, entry, fact, tx);
                    if is_thread && moves {
                        set_flags(me, tx);
                    }
                }
            }
        }
        if is_thread && moves_flags(kind) {
            set_flags(me, tx);
        }
        Ok(())
    }
}

/// Sets the Limits node (`limits/{id}`) from the limits keeper's
/// `limits.changed` entries.
pub struct LimitsDeriver;

impl Deriver for LimitsDeriver {
    fn kinds(&self) -> &'static [&'static str] {
        &LIMITS_KINDS
    }

    fn rules(&self) -> u32 {
        RULES
    }

    fn name(&self) -> &'static str {
        "h7-threads.limits"
    }

    fn derive(&self, me: &Address, entry: &LogEntry, tx: &mut Tx<'_>) -> Result<(), DeriveError> {
        let e = pb::limits::ChangedEvent::decode(entry.payload.as_ref())
            .map_err(|e| bad(&entry.kind, e))?;
        tx.set(me, "hot", Value::U64(u64::from(e.hot)));
        tx.set(me, "warm", Value::U64(u64::from(e.warm)));
        tx.set(me, "parked", Value::U64(u64::from(e.parked)));
        tx.set(me, "hot_mb", Value::U64(e.hot_mb));
        tx.set(me, "budget_mb", Value::U64(e.budget_mb));
        let total: u64 = e.rate.iter().map(|r| u64::from(r.waiting)).sum();
        tx.set(me, "rate_waiting", Value::U64(total));
        let rate: BTreeMap<String, Value> = e
            .rate
            .into_iter()
            .map(|r| (r.key, Value::U64(u64::from(r.waiting))))
            .collect();
        tx.set(me, "rate", Value::Map(rate));
        tx.set(
            me,
            "spawns_waiting",
            Value::U64(u64::from(e.spawns_waiting)),
        );
        tx.set(
            me,
            "helpers_waiting",
            Value::U64(u64::from(e.helpers_waiting)),
        );
        tx.set(me, "updated_ms", Value::Time(e.at_ms));
        Ok(())
    }
}

/// The derivers to register with the replicator, in this order (the order
/// is part of `Derivers::rules`).
pub fn derivers(facts: Arc<dyn RecordFacts>) -> Vec<Arc<dyn Deriver>> {
    vec![Arc::new(ThreadDeriver::new(facts)), Arc::new(LimitsDeriver)]
}
