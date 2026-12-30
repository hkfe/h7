//! Derivers for thread, agent, workflow and limits nodes (Plan 8: Plan 9
//! registers derivers for its log kinds). Pure functions of one entry: they
//! read the entry, never the clock, and the tree only where a later entry
//! must not reset what earlier ones set (a mirrored subagent's
//! `thread.created`).

use std::collections::BTreeMap;
use std::sync::Arc;

use h7_backend_contract::{SubagentStatus, TurnStatus};
use h7_kernel::{Address, LogEntry};
use h7_services_api::pb;
use h7_statetree::Value;
use h7_statetree::derive::{DeriveError, Deriver, Tx, child};
use prost::Message;

use crate::facts::{Fact, RecordFacts};
use crate::kinds::backend::stored;
use crate::kinds::{backend, limits, thread};
use crate::msg::ThreadKind;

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
/// 12: a move within one provider keeps the effort, and a new chat in the
/// same place the model too.
pub const RULES: u32 = 12;

/// The kinds the thread deriver handles: every `thread.*` kind plus the
/// backend record kinds the thread, agent and workflow nodes show, both as
/// the server stores them (`backend::stored`) and as the JSON test codec
/// names them.
pub const THREAD_KINDS: [&str; 46] = [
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
            Fact::SessionStarted { session_id, model } => {
                if is_thread {
                    tx.set(me, "session_id", session_id);
                }
                if !model.is_empty() && has_model(me) {
                    tx.set(me, "model", model);
                }
            }
            Fact::TurnStarted | Fact::Resumed => tx.set(me, "status", "running"),
            Fact::TurnEnded {
                status,
                tokens,
                cost_usd,
                context_tokens,
                context_window,
            } => {
                let status = if status == TurnStatus::Failed {
                    "failed"
                } else {
                    "idle"
                };
                tx.set(me, "status", status);
                // Every kind shows tokens (spec 7.2 "live status, tokens and
                // phase"); a workflow's turns are its agents' work.
                tx.add(me, "tokens", i64::try_from(tokens).unwrap_or(i64::MAX));
                if is_thread {
                    ThreadDeriver::usage(me, cost_usd, context_tokens, context_window, tx);
                }
            }
            Fact::Usage { .. } => {}
            Fact::Waiting => tx.set(me, "status", "waiting"),
            Fact::ModelChanged { model, .. } => {
                if has_model(me) {
                    tx.set(me, "model", model);
                }
            }
            // Only a Thread node has `mode` (tree.toml).
            Fact::ModeChanged { mode } => {
                if is_thread {
                    tx.set(me, "mode", mode);
                }
            }
            Fact::AgentStarted {
                child,
                parent,
                description,
                ..
            } => {
                let started = Value::Time(entry.time_ms);
                if child == *me {
                    tx.set(me, "status", "running");
                    tx.set(me, name_prop(me), description);
                    if ThreadKind::of(me) == Some(ThreadKind::Agent) {
                        tx.set(me, "started_ms", started);
                    }
                } else if parent == *me {
                    tx.set(&child, name_prop(&child), description);
                    tx.set(&child, "status", "running");
                    if ThreadKind::of(&child) == Some(ThreadKind::Agent) {
                        tx.set(&child, "started_ms", started);
                    }
                }
            }
            Fact::AgentReopened { child } => tx.set(&child, "status", "running"),
            Fact::AgentEnded { child, status } => tx.set(&child, "status", agent_status(status)),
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
                    tx.set(me, "status", "idle");
                }
                if first || tx.get(me, "tier").is_none() {
                    tx.set(me, "tier", "warm");
                }
                if is_thread {
                    if !e.cwd.is_empty() {
                        tx.set(me, "cwd", e.cwd);
                    }
                    tx.set(me, "backend", e.backend);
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
                    let provider = |id: &str| id.split('.').next().unwrap_or_default().to_owned();
                    // As the thread's state: a new chat in the same place
                    // keeps the model, another account the effort.
                    if e.from != e.backend || e.model.is_some() {
                        tx.set(me, "model", or_null(e.model));
                    }
                    if provider(&e.from) != provider(&e.backend) {
                        tx.set(me, "effort", Value::Null);
                    }
                    tx.set(me, "backend", e.backend);
                    tx.set(me, "mode", or_null(e.mode));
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
                tx.set(me, "tier", e.tier);
            }
            thread::CHILD_SPAWNED => {
                let e = pb::thread::ChildSpawnedEvent::decode(bytes).map_err(|e| bad(kind, e))?;
                let child = parse_addr(kind, &e.child)?;
                tx.set(&child, name_prop(&child), e.title);
                let status = if e.queued { "queued" } else { "starting" };
                tx.set(&child, "status", status);
            }
            thread::CHILD_DONE => {
                let e = pb::thread::ChildDoneEvent::decode(bytes).map_err(|e| bad(kind, e))?;
                let child = parse_addr(kind, &e.child)?;
                tx.set(&child, "status", e.status);
            }
            thread::RULE_ADDED | thread::IMAGES => {}
            _ => {
                // Backend records the facts seam cannot read carry nothing
                // for the tree; they never fail the deriver.
                if let Some(fact) = self.facts.facts(kind, bytes) {
                    ThreadDeriver::fact(me, is_thread, entry, fact, tx);
                }
            }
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
