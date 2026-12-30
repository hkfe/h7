//! `ThreadState`: everything a thread actor knows, folded from its own
//! log (spec 2.1, Decision 3). Pure; snapshots are its JSON.
//!
//! `apply` never fails: a payload it cannot read is counted in
//! `bad_entries` and skipped. Snapshots carry no head: `decode` takes it
//! from the store's snapshot position. New fields must take
//! `#[serde(default)]` so older snapshots still decode; when `decode`
//! fails the actor replays the log from seq 1.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::PathBuf;

use h7_accounts::is_main;
use h7_backend_contract::codes::SESSION_NOT_FOUND;
use h7_backend_contract::{SubagentKind, SubagentStatus, TurnStatus};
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
    /// A fork from a log that does not say whose text it starts with: the
    /// thread it came from, and the entry it ends at there.
    #[serde(default)]
    pub seen_in: Option<(Address, u64)>,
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
    /// It was started with a first message.
    #[serde(default)]
    pub prompted: bool,
    /// A mirrored one that the process which runs, or ran last, had.
    #[serde(default)]
    pub ran: bool,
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
    /// The model to show: the one last asked for or reported.
    pub model: Option<String>,
    /// The model somebody chose for the backend it is on: when the thread
    /// was created or moved, or since. Never what the backend reported,
    /// which can be a default or a fallback. A new process starts with it.
    #[serde(default)]
    pub asked_model: Option<String>,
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
    /// The thread moved to another backend and no turn there completed
    /// yet that brought the conversation so far (the handoff): each
    /// message carries it, and a new process starts over.
    #[serde(default)]
    pub handoff: bool,
    /// While `handoff`: the backend goes on in its earlier chat, and the
    /// handoff is what happened after this entry ([`EarlierChat::seq`]).
    /// `None`: a new chat, and the whole conversation.
    #[serde(default)]
    pub handoff_since: Option<u64>,
    /// Messages up to `handoff_since` that the earlier chat may lack.
    #[serde(default)]
    pub handoff_lacks: BTreeSet<u64>,
    /// The chats of the backends the thread left, one per backend, each
    /// with the entry it was left at (0.5's `SwapMemory::earlier`): a swap
    /// back resumes that chat with only what it missed.
    #[serde(default)]
    pub earlier: Vec<EarlierChat>,
    /// What the next message carries, once the actor logged it
    /// (`thread.handoff`).
    #[serde(default)]
    pub carries: Option<Carries>,
    /// The messages no turn has started for yet, oldest first.
    #[serde(default)]
    pub waiting: VecDeque<SentMessage>,
    /// The message whose turn runs.
    #[serde(default)]
    pub answering: Option<SentMessage>,
    /// The messages the backend it is on may lack: their turns did not
    /// complete, or its process died first. 0: one of the thread that
    /// this one was forked from.
    #[serde(default)]
    pub unheard: BTreeSet<u64>,
    /// When the last turn ended, and whether it completed.
    #[serde(default)]
    pub turn_over: Option<(u64, bool)>,
    /// Whose login the session was started on (`Accounts::person`): the
    /// folder of a main login can become another one, and another person
    /// can sign in on an account. A chat goes on only where it was made.
    #[serde(default)]
    pub person: u32,
    /// Per provider, the login the thread was on last.
    #[serde(default)]
    pub last: BTreeMap<String, String>,
    /// Every login that may have some of the conversation: a message was
    /// sent there, though its turn may have failed. With those of the
    /// thread this one was forked from or started by.
    #[serde(default)]
    pub seen: BTreeSet<String>,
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
    /// The `thread.backend_swapped` entry that left it. What came before,
    /// it is known to have, but for `lacks`.
    pub seq: u64,
    /// The messages whose turns there did not complete.
    #[serde(default)]
    pub lacks: BTreeSet<u64>,
    /// As [`ThreadState::person`].
    #[serde(default)]
    pub person: u32,
}

/// What a backend's earlier chat already has of the conversation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Known<'a> {
    /// Everything up to this entry,
    pub seq: u64,
    /// but maybe not these messages and what followed each.
    pub lacks: &'a BTreeSet<u64>,
}

impl EarlierChat {
    pub fn known(&self) -> Known<'_> {
        Known {
            seq: self.seq,
            lacks: &self.lacks,
        }
    }
}

/// After a turn's end, a message that was sent before it and still has no
/// turn of its own after this long was answered in that turn: a CLI can take
/// two messages together.
pub const FOLDED_MS: u64 = 5_000;

/// `thread.tier` reasons of a process that ended without this server: the
/// time until the entry says nothing about it.
pub const RESTART: &str = "restart";
pub const UNSAVED: &str = "unsaved";

/// `thread.handoff` after a message that the backend did not take.
pub const REFUSED: &str = "refused";

/// What a message brings to the backend the thread moved to.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Carries {
    /// Nothing: no swap waits for it, or it is a slash command.
    Nothing,
    /// What the backend's earlier chat lacks.
    Missed,
    /// The conversation so far.
    Whole,
}

impl Carries {
    pub fn as_str(self) -> &'static str {
        match self {
            Carries::Nothing => "nothing",
            Carries::Missed => "missed",
            Carries::Whole => "whole",
        }
    }

    fn read(s: &str) -> Option<Carries> {
        let all = [Carries::Nothing, Carries::Missed, Carries::Whole];
        all.into_iter().find(|c| c.as_str() == s)
    }
}

/// A message the session was given.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SentMessage {
    /// Its `thread.user_message` entry.
    pub seq: u64,
    pub carries: Carries,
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
    e.fork_behind = of.behind.then_some(true);
    e.person = Some(of.person).filter(|n| *n > 0);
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
        seen: c.seen.clone(),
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
            asked_model: None,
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
            handoff_lacks: BTreeSet::new(),
            earlier: Vec::new(),
            carries: None,
            waiting: VecDeque::new(),
            answering: None,
            unheard: BTreeSet::new(),
            turn_over: None,
            person: 0,
            last: BTreeMap::new(),
            seen: BTreeSet::new(),
        }
    }

    /// Folds one entry of this thread's log. `hash` is the entry's stored
    /// hash. Never fails: an entry it should read but cannot is counted
    /// in `bad_entries`; kinds it does not know are skipped.
    pub fn apply(&mut self, me: &Address, entry: &LogEntry, hash: Hash, facts: &dyn RecordFacts) {
        self.head_seq = entry.seq;
        self.head_hash = hash;
        let settles = match entry.kind.as_str() {
            backend::stored::USER_MESSAGE | thread::BACKEND_SWAPPED => true,
            // Nobody knows when a process ended that did so unseen: before
            // it began the next turn, maybe.
            thread::TIER => pb::thread::TierEvent::decode(entry.payload.as_ref())
                .is_ok_and(|e| e.reason != RESTART && e.reason != UNSAVED),
            _ => false,
        };
        if settles {
            self.folded(entry.time_ms);
        }
        if entry.kind == backend::stored::USER_MESSAGE {
            self.message_sent(entry.seq);
            let on = self.backend().to_owned();
            self.seen.insert(on);
        }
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
            thread::HANDOFF => match pb::thread::HandoffEvent::decode(payload) {
                Ok(e) if e.carries == REFUSED => {
                    let message = self.waiting.pop_back();
                    self.may_lack(message);
                    true
                }
                Ok(e) => {
                    self.carries = Carries::read(&e.carries);
                    self.carries.is_some()
                }
                Err(_) => false,
            },
            backend::stored::NOTICE => pb::thread::NoticeEvent::decode(payload)
                .map(|e| {
                    if e.code.as_deref() == Some(SESSION_NOT_FOUND) {
                        self.earlier_lost();
                    }
                })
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
                let read = pb::thread::TierEvent::decode(payload).ok();
                match read.and_then(|e| Some((tier_of(&e.tier)?, e.person))) {
                    Some((t, person)) => {
                        self.tier = t;
                        self.person = person.unwrap_or(self.person);
                        if t != Tier::Hot {
                            self.process_gone();
                        }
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
                    self.fact(me, fact, entry.time_ms);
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
        self.asked_model = e.model.clone().filter(|m| !m.is_empty());
        self.mode = e.mode.clone();
        self.status = Status::Idle;
        let from = e.forked_from.and_then(|t| t.parse::<Address>().ok());
        let mut seen_in = None;
        if let Some(from) = from.filter(|_| e.seen.is_empty()) {
            // Its session has text already, whoever else's there is.
            self.seen.insert(e.backend.clone());
            seen_in = Some((from, e.from_seq.unwrap_or(u64::MAX)));
        }
        self.seen.extend(e.seen);
        self.on_login(&e.backend);
        self.unheard = BTreeSet::from_iter((e.fork_behind == Some(true)).then_some(0));
        self.person = e.person.unwrap_or(0);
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
            seen_in,
        });
        true
    }

    /// The backend the thread is on, or the account of one; empty before it
    /// was created.
    pub fn backend(&self) -> &str {
        self.created.as_ref().map_or("", |c| &c.backend)
    }

    fn on_login(&mut self, id: &str) {
        let provider = id.split('.').next().unwrap_or_default();
        self.last.insert(provider.to_owned(), id.to_owned());
    }

    fn chip_attached(&mut self, e: pb::thread::ContextAttachedEvent) {
        let Some(chip) = e.chip else { return };
        if let Ok(n) = chip.id.parse::<u64>() {
            self.chip_seq = self.chip_seq.max(n);
        }
        if !self.chips.iter().any(|c| c.id == chip.id) {
            self.chips.push(chip.into());
        }
    }

    /// The session was given a message.
    fn message_sent(&mut self, seq: u64) {
        let carries = match (self.carries.take(), self.handoff) {
            (Some(carries), true) => carries,
            (_, false) => Carries::Nothing,
            // A log from before `thread.handoff`: each one carried it.
            (None, true) if self.handoff_since.is_some() => Carries::Missed,
            (None, true) => Carries::Whole,
        };
        // No process was asked: the conversation was imported.
        if self.tier != Tier::Hot {
            return;
        }
        self.waiting.push_back(SentMessage { seq, carries });
    }

    /// Messages that waited when the last turn ended, and that no turn began
    /// for since, were part of that turn.
    fn folded(&mut self, now_ms: u64) {
        let Some((over, completed)) = self.turn_over else {
            return;
        };
        if self.turn_open || now_ms.saturating_sub(over) < FOLDED_MS {
            return;
        }
        while let Some(m) = self.waiting.pop_front_if(|m| m.seq < self.turn_seq) {
            match completed {
                true => self.heard(m),
                false => self.may_lack(Some(m)),
            }
        }
    }

    /// The thread's process ended, and its turn with it.
    fn process_gone(&mut self) {
        if std::mem::take(&mut self.turn_open)
            && matches!(self.status, Status::Running | Status::Waiting)
        {
            self.status = Status::Idle;
        }
        self.unanswered();
        for child in self.children.values_mut() {
            child.ran = false;
        }
    }

    /// No turn of the messages so far can complete any more.
    fn unanswered(&mut self) {
        let waiting = std::mem::take(&mut self.waiting);
        for message in self.answering.take().into_iter().chain(waiting) {
            self.may_lack(Some(message));
        }
    }

    /// Whether the backend may lack a message.
    pub fn behind(&self) -> bool {
        !self.unheard.is_empty() || self.answering.is_some() || !self.waiting.is_empty()
    }

    /// [`Self::behind`] at `now_ms`: a message that the last turn took along
    /// has been heard by then.
    pub fn behind_at(&self, now_ms: u64) -> bool {
        let mut now = self.clone();
        now.folded(now_ms);
        now.behind()
    }

    /// The backend may lack this message, and what it said to it.
    fn may_lack(&mut self, message: Option<SentMessage>) {
        self.unheard.extend(message.map(|m| m.seq));
    }

    /// While the thread waits for its handoff in an earlier chat: what that
    /// chat has.
    pub fn handoff_known(&self) -> Option<Known<'_>> {
        let seq = self.handoff_since?;
        let lacks = &self.handoff_lacks;
        Some(Known { seq, lacks })
    }

    /// The backend does not have its earlier chat: it needs all of the
    /// conversation. A thread that waits for no handoff keeps its session,
    /// as one that never changed its backend.
    fn earlier_lost(&mut self) {
        if self.handoff && self.handoff_since.take().is_some() {
            self.handoff_lacks.clear();
            self.forget_earlier();
            self.session_id = None;
        }
    }

    fn forget_earlier(&mut self) {
        if let Some(c) = &self.created {
            let backend = c.backend.clone();
            self.earlier.retain(|e| e.backend != backend);
        }
    }

    /// The turn of `message` completed: what it carried has arrived.
    fn heard(&mut self, message: SentMessage) {
        let arrived = match message.carries {
            Carries::Nothing => false,
            // Without its earlier chat it needs the rest too.
            Carries::Missed => self.handoff_since.is_some(),
            Carries::Whole => true,
        };
        if !self.handoff || !arrived {
            return;
        }
        // Its earlier chat is its current one now.
        self.forget_earlier();
        self.handoff = false;
        self.handoff_since = None;
        self.handoff_lacks.clear();
        // It had every message before this one. A later one can have failed
        // already.
        self.unheard.retain(|seq| *seq >= message.seq);
    }

    /// The chat a new process goes on in: of a backend that waits for its
    /// handoff only one from before, as a first turn that failed can leave
    /// a chat that does not open.
    pub fn resume(&self) -> Option<&str> {
        if !self.handoff {
            return self.session_id.as_deref();
        }
        let backend = &self.created.as_ref()?.backend;
        let back = self.earlier.iter().find(|c| c.backend == *backend);
        back.map(|c| c.session_id.as_str())
    }

    /// A swap: `created` now names the backend the thread runs on, with
    /// the swap's model and mode (what every later start reads), and the
    /// old backend's session is gone. The effort goes back to default, but
    /// stays between accounts of one backend. `fresh` starts a new session,
    /// also on the backend it is on.
    fn swapped(&mut self, e: pb::thread::BackendSwappedEvent, seq: u64) {
        self.unanswered();
        self.carries = None;
        let lacks = std::mem::take(&mut self.unheard);
        let stays = e.from == e.backend;
        let provider = |id: &str| id.split('.').next().unwrap_or_default().to_owned();
        let same = provider(&e.from) == provider(&e.backend);
        // The backend left keeps its chat, if it had settled on one (a
        // backend still waiting for its handoff is left as it was found).
        // One that lacks messages from before the fork would need more than
        // this log holds: coming back, it starts a new chat.
        if !self.handoff
            && !stays
            && !lacks.contains(&0)
            && let Some(session_id) = self.session_id.clone()
        {
            self.earlier.retain(|c| c.backend != e.from);
            self.earlier.push(EarlierChat {
                backend: e.from.clone(),
                session_id,
                seq,
                lacks,
                person: self.person,
            });
        }
        if e.fresh.unwrap_or(false) {
            self.earlier.retain(|c| c.backend != e.backend);
        }
        let back = self.earlier.iter().find(|c| c.backend == e.backend);
        self.handoff_since = back.map(|c| c.seq);
        self.handoff_lacks = back.map(|c| c.lacks.clone()).unwrap_or_default();
        let person = back.map(|c| c.person);
        let resume = back.map(|c| c.session_id.clone());
        // An approval given in the thread was given to that login.
        if !stays && !(is_main(&e.from) && is_main(&e.backend)) {
            self.session_rules.clear();
        }
        self.on_login(&e.backend);
        self.asked_model = e.model.clone();
        if let Some(c) = &mut self.created {
            c.backend = e.backend;
            c.model = e.model.clone();
            c.mode = e.mode.clone();
            c.fork_session = None;
        }
        self.person = person.unwrap_or(0);
        // In the same place the one it reported last is still the best guess.
        if !stays || e.model.is_some() {
            self.model = e.model;
        }
        self.mode = e.mode;
        if !same {
            self.effort = None;
        }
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
                prompted: e.prompted.unwrap_or(false),
                ran: false,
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

    fn fact(&mut self, me: &Address, fact: Fact, at_ms: u64) {
        match fact {
            Fact::SessionStarted { session_id, model } => {
                // Another chat than the earlier one it was asked for: that
                // one is lost.
                if self.handoff && self.resume().is_some_and(|id| id != session_id) {
                    self.earlier_lost();
                }
                self.session_id = Some(session_id);
                if !model.is_empty() {
                    self.model = Some(model);
                }
            }
            Fact::TurnStarted => {
                let last = self.answering.take();
                self.may_lack(last);
                self.answering = self.waiting.pop_front();
                self.turn_open = true;
                self.turn_seq = self.head_seq;
                self.status = Status::Running;
            }
            Fact::TurnEnded { status, tokens, .. } => {
                // A backend need not say that the turn began.
                let begun = self.turn_open;
                let message = self.answering.take();
                let next = || self.waiting.pop_front_if(|_| !begun);
                match message.or_else(next) {
                    Some(m) if status == TurnStatus::Completed => self.heard(m),
                    lost => self.may_lack(lost),
                }
                self.turn_open = false;
                self.turn_seq = self.head_seq;
                self.turn_over = Some((at_ms, status == TurnStatus::Completed));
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
            Fact::ModelChanged { model, asked } => {
                // An older log does not say. There a process was started with
                // the last model either way.
                if asked.unwrap_or(true) {
                    self.asked_model = Some(model.clone());
                }
                self.model = Some(model);
            }
            Fact::ModeChanged { mode } => self.mode = Some(mode),
            Fact::AgentStarted {
                child,
                parent,
                description,
                kind,
                ..
            } => {
                if child == *me {
                    self.mirrored = true;
                    self.status = Status::Running;
                    if self.title.is_empty() {
                        self.title = description;
                    }
                } else if parent == *me {
                    let kind = if kind == SubagentKind::Workflow {
                        "workflow"
                    } else {
                        "agent"
                    };
                    self.children.insert(
                        child,
                        ChildInfo {
                            kind: kind.into(),
                            title: description,
                            queued: false,
                            done: None,
                            mirrored: true,
                            tokens: 0,
                            prompted: false,
                            ran: true,
                        },
                    );
                }
            }
            Fact::AgentReopened { child } => {
                if child == *me {
                    self.status = Status::Running;
                } else if let Some(info) = self.children.get_mut(&child) {
                    info.done = None;
                    info.ran = true;
                }
            }
            Fact::AgentEnded { child, status, .. } => {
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
            asked: self.turns > 0 || self.behind(),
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
