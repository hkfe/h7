//! `ThreadState`: everything a thread actor knows, folded from its own
//! log (spec 2.1, Decision 3). Pure; snapshots are its JSON.
//!
//! `apply` never fails: a payload it cannot read is counted in
//! `bad_entries` and skipped. Snapshots carry no head: `decode` takes it
//! from the store's snapshot position. New fields must take
//! `#[serde(default)]` so older snapshots still decode; when `decode`
//! fails the actor replays the log from seq 1.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use h7_backend_contract::{SubagentStatus, TurnStatus};
use h7_identity::Limits;
use h7_kernel::{Address, Hash, LogEntry, genesis_hash};
use h7_services_api::pb;
use prost::Message;
use serde::{Deserialize, Serialize};

use crate::ThreadError;
use crate::approval::rules::Rule;
use crate::budgets::Restored;
use crate::facts::{Fact, RecordFacts};
use crate::kinds::{backend, thread, tree};
use crate::msg::{CreateThread, ForkOf, ThreadInfo, ThreadKind, Tier};
use crate::queue::Queue;

/// The thread's first entry, as read back.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Created {
    pub kind: ThreadKind,
    pub title: String,
    pub backend: String,
    pub model: Option<String>,
    pub mode: Option<String>,
    pub cwd: PathBuf,
    pub background: bool,
    pub mirrored: bool,
    /// Grant limits of each level, root first (Plan 4 frozen JSON in the
    /// log). Tokens are re-minted from these, never stored.
    pub chain: Vec<Limits>,
    pub parent: Option<Address>,
    /// `time_ms` of the `thread.created` entry.
    pub at_ms: u64,
    /// A fork: the backend session its first heat forks.
    #[serde(default)]
    pub fork_session: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    New,
    Idle,
    Running,
    Waiting,
    Failed,
    Done,
    Stopped,
}

impl Status {
    pub fn as_str(self) -> &'static str {
        match self {
            Status::New => "new",
            Status::Idle => "idle",
            Status::Running => "running",
            Status::Waiting => "waiting",
            Status::Failed => "failed",
            Status::Done => "done",
            Status::Stopped => "stopped",
        }
    }
}

/// A child thread as its parent's log sees it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ChildInfo {
    pub kind: String,
    pub title: String,
    pub queued: bool,
    /// The status it ended with; `None` while it runs.
    pub done: Option<String>,
    /// A subagent the backend runs and H7 mirrors: it holds no spawn slot.
    pub mirrored: bool,
    pub tokens: u64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ThreadState {
    #[serde(skip)]
    pub head_seq: u64,
    #[serde(skip)]
    pub head_hash: Hash,
    pub created: Option<Created>,
    pub title: String,
    pub status: Status,
    pub tier: Tier,
    pub session_id: Option<String>,
    pub model: Option<String>,
    pub tokens: u64,
    pub child_tokens: u64,
    pub turns: u64,
    pub turn_open: bool,
    pub mirrored: bool,
    pub session_rules: Vec<Rule>,
    pub children: BTreeMap<Address, ChildInfo>,
    pub open_prompts: BTreeSet<String>,
    pub progress: Option<String>,
    pub bad_entries: u64,
    /// `thread.pinned`: kept at the top of recent chats.
    #[serde(default)]
    pub pinned: bool,
    /// The seq of the last turn start or end: a fork holds the whole
    /// conversation from here on.
    #[serde(default)]
    pub turn_seq: u64,
    /// The send queue, as the last `thread.queue` left it.
    #[serde(default)]
    pub queue: Queue,
    /// The mode the thread runs in (`thread.mode_changed`, else the one
    /// it was created with).
    #[serde(default)]
    pub mode: Option<String>,
    /// The reasoning effort (`thread.effort_changed`); `None` is the
    /// backend's default.
    #[serde(default)]
    pub effort: Option<String>,
    /// The thread moved to another backend and that backend has no
    /// session yet: its first message carries the conversation so far
    /// (the handoff). Cleared when the new session starts.
    #[serde(default)]
    pub handoff: bool,
    /// While `handoff`: the backend goes on in its earlier chat, and the
    /// handoff is what happened after this entry (its last swap away).
    /// `None`: a new chat, and the whole conversation.
    #[serde(default)]
    pub handoff_since: Option<u64>,
    /// The chats of the backends the thread left, one per backend, each
    /// with the entry it was left at (0.5's `SwapMemory::earlier`): a swap
    /// back resumes that chat with only what it missed.
    #[serde(default)]
    pub earlier: Vec<EarlierChat>,
    /// The context chips the next message takes, oldest first.
    #[serde(default)]
    pub chips: Vec<crate::context::Chip>,
    /// The highest chip id given so far.
    #[serde(default)]
    pub chip_seq: u64,
}

/// A backend's chat the thread left (`ThreadState::earlier`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EarlierChat {
    pub backend: String,
    pub session_id: String,
    /// The `thread.backend_swapped` entry that left it.
    pub seq: u64,
}

fn subagent_status(s: SubagentStatus) -> &'static str {
    match s {
        SubagentStatus::Completed => "completed",
        SubagentStatus::Failed => "failed",
        SubagentStatus::Stopped => "stopped",
        SubagentStatus::Interrupted => "interrupted",
    }
}

fn tier_of(s: &str) -> Option<Tier> {
    match s {
        "hot" => Some(Tier::Hot),
        "warm" => Some(Tier::Warm),
        "cold" => Some(Tier::Cold),
        _ => None,
    }
}

#[derive(Debug, thiserror::Error)]
#[error("a grant level could not be written as JSON")]
pub struct ChainJson(#[source] serde_json::Error);

fn state_error(me: &Address, e: impl std::error::Error + Send + Sync + 'static) -> ThreadError {
    ThreadError::State {
        addr: me.clone(),
        source: ThreadError::source_of(e),
    }
}

/// The `thread.created` payload for `c`: a `pb::thread::CreatedEvent`
/// with each grant level as its frozen JSON.
pub fn encode_created(
    c: &CreateThread,
    me: &Address,
    parent: Option<&Address>,
) -> Result<Vec<u8>, ThreadError> {
    created_event(c, me, parent).map(|e| e.encode_to_vec())
}

/// The `thread.created` payload of a fork: `encode_created`'s, naming the
/// thread it continues, the entry it ends at and the session it forks.
pub fn encode_fork(c: &CreateThread, me: &Address, of: &ForkOf) -> Result<Vec<u8>, ThreadError> {
    let mut e = created_event(c, me, None)?;
    e.forked_from = Some(of.thread.to_string());
    e.from_seq = Some(of.seq);
    e.fork_session = Some(of.session.clone());
    Ok(e.encode_to_vec())
}

fn created_event(
    c: &CreateThread,
    me: &Address,
    parent: Option<&Address>,
) -> Result<pb::thread::CreatedEvent, ThreadError> {
    let chain = c
        .chain
        .iter()
        .map(|level| serde_json::to_vec(level).map_err(ChainJson))
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| state_error(me, e))?;
    Ok(pb::thread::CreatedEvent {
        kind: Some(c.kind.as_str().to_owned()),
        title: Some(c.title.clone()),
        backend: c.backend.clone(),
        model: c.model.clone(),
        mode: c.mode.clone(),
        cwd: c.cwd.to_string_lossy().into_owned(),
        background: Some(c.background),
        chain,
        parent: parent.map(|p| p.to_string()),
        mirrored: Some(c.mirrored),
        ..Default::default()
    })
}

impl ThreadState {
    /// The state of a thread with an empty log: head `(0, genesis_hash)`.
    pub fn new(thread: &Address) -> ThreadState {
        ThreadState {
            head_seq: 0,
            head_hash: genesis_hash(thread),
            created: None,
            title: String::new(),
            status: Status::New,
            tier: Tier::Warm,
            session_id: None,
            model: None,
            tokens: 0,
            child_tokens: 0,
            turns: 0,
            turn_open: false,
            mirrored: false,
            session_rules: Vec::new(),
            children: BTreeMap::new(),
            open_prompts: BTreeSet::new(),
            progress: None,
            bad_entries: 0,
            pinned: false,
            turn_seq: 0,
            queue: Queue::default(),
            mode: None,
            effort: None,
            handoff: false,
            chips: Vec::new(),
            chip_seq: 0,
            handoff_since: None,
            earlier: Vec::new(),
        }
    }

    /// Folds one entry of this thread's log. `hash` is the entry's stored
    /// hash. Never fails: an entry it should read but cannot is counted
    /// in `bad_entries`; kinds it does not know are skipped.
    pub fn apply(&mut self, me: &Address, entry: &LogEntry, hash: Hash, facts: &dyn RecordFacts) {
        self.head_seq = entry.seq;
        self.head_hash = hash;
        let payload = entry.payload.as_ref();
        let ok = match entry.kind.as_str() {
            thread::CREATED => self.created(entry),
            thread::TITLED => pb::thread::TitledEvent::decode(payload)
                .map(|e| self.title = e.title)
                .is_ok(),
            thread::RENAMED => pb::thread::RenamedEvent::decode(payload)
                .map(|e| self.title = e.title)
                .is_ok(),
            thread::PINNED => pb::thread::PinnedEvent::decode(payload)
                .map(|e| self.pinned = e.pinned)
                .is_ok(),
            thread::QUEUE => pb::thread::QueueEvent::decode(payload)
                .map(|e| self.queue = Queue::from_event(&e))
                .is_ok(),
            thread::BACKEND_SWAPPED => pb::thread::BackendSwappedEvent::decode(payload)
                .map(|e| self.swapped(e, entry.seq))
                .is_ok(),
            thread::CONTEXT_ATTACHED => pb::thread::ContextAttachedEvent::decode(payload)
                .map(|e| self.chip_attached(e))
                .is_ok(),
            thread::CONTEXT_REMOVED => pb::thread::ContextRemovedEvent::decode(payload)
                .map(|e| self.chips.retain(|c| c.id != e.id))
                .is_ok(),
            thread::EFFORT_CHANGED => pb::thread::EffortChangedEvent::decode(payload)
                .map(|e| self.effort = Some(e.effort).filter(|x| !x.is_empty()))
                .is_ok(),
            thread::TIER => {
                let tier = pb::thread::TierEvent::decode(payload)
                    .ok()
                    .and_then(|e| tier_of(&e.tier));
                match tier {
                    Some(t) => {
                        self.tier = t;
                        true
                    }
                    None => false,
                }
            }
            thread::RULE_ADDED => {
                let rule = pb::thread::RuleAddedEvent::decode(payload)
                    .ok()
                    .and_then(|e| Rule::parse_spec(&e.rule).ok());
                match rule {
                    Some(rule) => {
                        if !self.session_rules.contains(&rule) {
                            self.session_rules.push(rule);
                        }
                        true
                    }
                    None => false,
                }
            }
            thread::CHILD_SPAWNED => self.child_spawned(payload),
            thread::CHILD_DONE => self.child_done(payload),
            thread::IMAGES => true,
            tree::PROMPT_OPEN => pb::tree::PromptOpenEvent::decode(payload)
                .map(|e| self.open_prompts.insert(e.id))
                .is_ok(),
            tree::PROMPT_CLOSED => pb::tree::PromptClosedEvent::decode(payload)
                .map(|e| self.open_prompts.remove(&e.id))
                .is_ok(),
            kind => match facts.facts(kind, payload) {
                Some(fact) => {
                    self.fact(me, fact);
                    true
                }
                // Not a kind this state reads, or unreadable: only count
                // kinds that carry a fact.
                None => {
                    let carries =
                        backend::ALL.contains(&kind) || backend::stored::ALL.contains(&kind);
                    !carries
                        || kind == backend::USER_MESSAGE
                        || kind == backend::stored::USER_MESSAGE
                }
            },
        };
        if !ok {
            self.bad_entries = self.bad_entries.saturating_add(1);
        }
    }

    fn created(&mut self, entry: &LogEntry) -> bool {
        // One `thread.created` per thread: a second one cannot reset it.
        if self.created.is_some() {
            return false;
        }
        let Ok(e) = pb::thread::CreatedEvent::decode(entry.payload.as_ref()) else {
            return false;
        };
        let kind = match e.kind.as_deref() {
            None | Some("") => ThreadKind::Thread,
            Some(k) => match ThreadKind::from_kind(k) {
                Some(kind) => kind,
                None => return false,
            },
        };
        let Ok(chain) = e
            .chain
            .iter()
            .map(|l| serde_json::from_slice::<Limits>(l))
            .collect::<Result<Vec<_>, _>>()
        else {
            return false;
        };
        let parent = match e.parent.as_deref().map(str::parse::<Address>) {
            None => None,
            Some(Ok(p)) => Some(p),
            Some(Err(_)) => return false,
        };
        let title = e.title.unwrap_or_default();
        self.title = title.clone();
        self.model = e.model.clone();
        self.mode = e.mode.clone();
        self.status = Status::Idle;
        self.created = Some(Created {
            kind,
            title,
            backend: e.backend,
            model: e.model,
            mode: e.mode,
            cwd: PathBuf::from(e.cwd),
            background: e.background.unwrap_or(false),
            mirrored: e.mirrored.unwrap_or(false),
            chain,
            parent,
            at_ms: entry.time_ms,
            fork_session: e.fork_session.filter(|s| !s.is_empty()),
        });
        true
    }

    /// A swap: `created` now names the backend the thread runs on, with
    /// the swap's model and mode (what every later start reads), and the
    /// old backend's session is gone. The effort goes back to default.
    fn chip_attached(&mut self, e: pb::thread::ContextAttachedEvent) {
        let Some(chip) = e.chip else { return };
        if let Ok(n) = chip.id.parse::<u64>() {
            self.chip_seq = self.chip_seq.max(n);
        }
        if !self.chips.iter().any(|c| c.id == chip.id) {
            self.chips.push(chip.into());
        }
    }

    fn swapped(&mut self, e: pb::thread::BackendSwappedEvent, seq: u64) {
        // The backend left keeps its chat, if it had settled on one (a
        // backend still waiting for its first session leaves no trace).
        if !self.handoff
            && let Some(session_id) = self.session_id.clone()
        {
            self.earlier.retain(|c| c.backend != e.from);
            self.earlier.push(EarlierChat {
                backend: e.from.clone(),
                session_id,
                seq,
            });
        }
        let back = self.earlier.iter().find(|c| c.backend == e.backend);
        self.handoff_since = back.map(|c| c.seq);
        let resume = back.map(|c| c.session_id.clone());
        if let Some(c) = &mut self.created {
            c.backend = e.backend;
            c.model = e.model.clone();
            c.mode = e.mode.clone();
            c.fork_session = None;
        }
        self.model = e.model;
        self.mode = e.mode;
        self.effort = None;
        self.session_id = resume;
        self.handoff = true;
    }

    fn child_spawned(&mut self, payload: &[u8]) -> bool {
        let Ok(e) = pb::thread::ChildSpawnedEvent::decode(payload) else {
            return false;
        };
        let Ok(child) = e.child.parse::<Address>() else {
            return false;
        };
        self.children.insert(
            child,
            ChildInfo {
                kind: e.kind,
                title: e.title,
                queued: e.queued,
                done: None,
                mirrored: false,
                tokens: 0,
            },
        );
        true
    }

    fn child_done(&mut self, payload: &[u8]) -> bool {
        let Ok(e) = pb::thread::ChildDoneEvent::decode(payload) else {
            return false;
        };
        let Ok(child) = e.child.parse::<Address>() else {
            return false;
        };
        match self.children.get_mut(&child) {
            // A second report of a finished child: its tokens are counted
            // already.
            Some(info) if info.done.is_some() => {}
            Some(info) => {
                self.child_tokens = self.child_tokens.saturating_add(e.tokens);
                info.done = Some(e.status);
                info.tokens = e.tokens;
            }
            None => self.child_tokens = self.child_tokens.saturating_add(e.tokens),
        }
        true
    }

    fn fact(&mut self, me: &Address, fact: Fact) {
        match fact {
            Fact::SessionStarted { session_id, model } => {
                self.session_id = Some(session_id);
                // Settled: the backend's earlier chat is its current one.
                if self.handoff
                    && let Some(c) = &self.created
                {
                    let backend = c.backend.clone();
                    self.earlier.retain(|e| e.backend != backend);
                }
                self.handoff = false;
                self.handoff_since = None;
                if !model.is_empty() {
                    self.model = Some(model);
                }
            }
            Fact::TurnStarted => {
                self.turn_open = true;
                self.turn_seq = self.head_seq;
                self.status = Status::Running;
            }
            Fact::TurnEnded { status, tokens, .. } => {
                self.turn_open = false;
                self.turn_seq = self.head_seq;
                self.turns = self.turns.saturating_add(1);
                self.tokens = self.tokens.saturating_add(tokens);
                self.status = if status == TurnStatus::Failed {
                    Status::Failed
                } else {
                    Status::Idle
                };
            }
            Fact::Usage { .. } => {}
            Fact::Waiting => self.status = Status::Waiting,
            Fact::Resumed => {
                if self.turn_open || self.mirrored {
                    self.status = Status::Running;
                }
            }
            Fact::ModelChanged { model } => self.model = Some(model),
            Fact::ModeChanged { mode } => self.mode = Some(mode),
            Fact::AgentStarted {
                child,
                parent,
                description,
                workflow,
                ..
            } => {
                if child == *me {
                    self.mirrored = true;
                    self.status = Status::Running;
                    if self.title.is_empty() {
                        self.title = description;
                    }
                } else if parent == *me {
                    let kind = if workflow { "workflow" } else { "agent" };
                    self.children.insert(
                        child,
                        ChildInfo {
                            kind: kind.into(),
                            title: description,
                            queued: false,
                            done: None,
                            mirrored: true,
                            tokens: 0,
                        },
                    );
                }
            }
            Fact::AgentReopened { child } => {
                if child == *me {
                    self.status = Status::Running;
                } else if let Some(info) = self.children.get_mut(&child) {
                    info.done = None;
                }
            }
            Fact::AgentEnded { child, status } => {
                if child == *me {
                    self.status = match status {
                        SubagentStatus::Completed => Status::Done,
                        SubagentStatus::Failed => Status::Failed,
                        SubagentStatus::Stopped | SubagentStatus::Interrupted => Status::Stopped,
                    };
                } else if let Some(info) = self.children.get_mut(&child) {
                    info.done = Some(subagent_status(status).to_owned());
                }
            }
            Fact::AgentProgress { summary } => self.progress = Some(summary),
            Fact::AgentUsage { total_tokens } => self.tokens = self.tokens.max(total_tokens),
            Fact::ToolCalled { .. } => {}
        }
    }

    /// Children that hold a spawn slot now: started, not mirrored, not done.
    pub fn open_children(&self) -> u32 {
        let open = self
            .children
            .values()
            .filter(|c| !c.queued && !c.mirrored && c.done.is_none())
            .count();
        u32::try_from(open).unwrap_or(u32::MAX)
    }

    /// What the budgets restore from this log (Task 6, Decision 6).
    pub fn restored(&self) -> Restored {
        Restored {
            tokens: self.tokens.saturating_add(self.child_tokens),
            children: self.open_children(),
            first_ms: self.created.as_ref().map_or(0, |c| c.at_ms),
        }
    }

    pub fn info(&self, me: &Address) -> ThreadInfo {
        ThreadInfo {
            thread: me.clone(),
            title: self.title.clone(),
            status: self.status.as_str().to_owned(),
            tier: self.tier,
            tokens: self.tokens,
        }
    }

    /// The snapshot: this state as JSON, without its head.
    pub fn encode(&self, me: &Address) -> Result<Vec<u8>, ThreadError> {
        serde_json::to_vec(self).map_err(|e| state_error(me, e))
    }

    /// A snapshot read back; the head is the store's snapshot position.
    pub fn decode(
        me: &Address,
        bytes: &[u8],
        seq: u64,
        hash: Hash,
    ) -> Result<ThreadState, ThreadError> {
        let mut state: ThreadState =
            serde_json::from_slice(bytes).map_err(|e| state_error(me, e))?;
        state.head_seq = seq;
        state.head_hash = hash;
        Ok(state)
    }
}
