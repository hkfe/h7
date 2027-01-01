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
use crate::codes::THREAD_HOOK_COVERAGE;
use crate::facts::{Fact, RecordFacts};
use crate::kinds::{backend, thread, tree};
use crate::msg::{CreateThread, ForkOf, ThreadInfo, ThreadKind, Tier};
use crate::queue::Queue;
use crate::route::{Native, Pending, Route, Routes, SeedDue, native_key};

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
    /// The seq of the last turn start: the turn `turn.on_stop` names.
    #[serde(default)]
    pub turn_start: u64,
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
    /// The routes the thread ran on; the last is the applied one
    /// (routes spec 6.5).
    #[serde(default)]
    pub routes: Routes,
    /// A route asked for while the thread was busy, with its mode and
    /// effort. It applies when the thread is no longer busy.
    #[serde(default)]
    pub pending_route: Option<Pending>,
    /// Each backend's own session, keyed by backend and account
    /// ([`native_key`]): a move back resumes it with only what it missed
    /// (routes spec 7.1).
    #[serde(default)]
    pub native: BTreeMap<String, Native>,
    /// The thread moved to another native session and no message brought
    /// it the conversation yet: the next one carries it. While set, the
    /// target's `synced_to` stays where it was.
    #[serde(default)]
    pub seed_due: Option<SeedDue>,
    /// What the next message carries, once the actor logged it
    /// (`thread.seed_sent`, or `thread.handoff` in older logs and for a
    /// command that goes alone).
    #[serde(default)]
    pub carries: Option<Carries>,
    /// The messages no turn has started for yet, oldest first.
    #[serde(default)]
    pub waiting: VecDeque<SentMessage>,
    /// The message whose turn runs.
    #[serde(default)]
    pub answering: Option<SentMessage>,
    /// The first message the backend it is on may lack: its turn did not
    /// complete, or its process died first. 0: one of the thread that
    /// this one was forked from.
    #[serde(default)]
    pub unheard: Option<u64>,
    /// Whose login the applied session was started on (`Accounts::person`):
    /// another person can sign in on an account. A chat goes on only where
    /// it was made.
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
    /// The thread said once that a guard cannot see every tool call
    /// (`h7/thread_hook_coverage`, plugin API v3 8.6).
    #[serde(default)]
    pub coverage_told: bool,
}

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
    /// The conversation so far, as a session file the CLI resumed
    /// (routes spec 7.8). If the CLI then says it lacks that chat, the
    /// message carried nothing.
    File,
}

impl Carries {
    pub fn as_str(self) -> &'static str {
        match self {
            Carries::Nothing => "nothing",
            Carries::Missed => "missed",
            Carries::Whole => "whole",
            Carries::File => "file",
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
            turn_start: 0,
            queue: Queue::default(),
            mode: None,
            effort: None,
            chips: Vec::new(),
            chip_seq: 0,
            routes: Routes::default(),
            pending_route: None,
            native: BTreeMap::new(),
            seed_due: None,
            carries: None,
            waiting: VecDeque::new(),
            answering: None,
            unheard: None,
            person: 0,
            last: BTreeMap::new(),
            seen: BTreeSet::new(),
            coverage_told: false,
        }
    }

    /// Folds one entry of this thread's log. `hash` is the entry's stored
    /// hash. Never fails: an entry it should read but cannot is counted
    /// in `bad_entries`; kinds it does not know are skipped.
    pub fn apply(&mut self, me: &Address, entry: &LogEntry, hash: Hash, facts: &dyn RecordFacts) {
        self.head_seq = entry.seq;
        self.head_hash = hash;
        self.synced(entry.seq);
        // An import writes answers without turns: those messages were heard.
        if entry.kind == backend::stored::TEXT && self.turns == 0 && !self.turn_open {
            self.waiting.clear();
        }
        if entry.kind == backend::stored::USER_MESSAGE {
            self.message_sent(entry.seq);
            self.seen.insert(self.login());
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
            thread::ROUTE_CHANGED => pb::thread::RouteChangedEvent::decode(payload)
                .is_ok_and(|e| self.route_changed(e, entry.seq)),
            thread::ROUTE_REQUESTED => pb::thread::RouteRequestedEvent::decode(payload)
                .is_ok_and(|e| self.route_requested(e)),
            thread::SEED_SENT => {
                pb::thread::SeedSentEvent::decode(payload).is_ok_and(|e| self.seed_sent(&e))
            }
            thread::CONTEXT_SUMMARY => true,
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
                .map(|e| match e.code.as_deref() {
                    Some(SESSION_NOT_FOUND) => self.earlier_lost(),
                    Some(THREAD_HOOK_COVERAGE) => self.coverage_told = true,
                    _ => {}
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
        let route = Route::on_login(&e.backend, e.model.clone());
        let from = e.forked_from.and_then(|t| t.parse::<Address>().ok());
        let mut seen_in = None;
        if let Some(from) = from.filter(|_| e.seen.is_empty()) {
            // Its session has text already, whoever else's there is.
            self.seen.insert(route.login());
            seen_in = Some((from, e.from_seq.unwrap_or(u64::MAX)));
        }
        self.seen.extend(e.seen);
        self.person = e.person.unwrap_or(0);
        self.last.insert(route.backend.clone(), route.login());
        self.routes.push(entry.seq, route.clone());
        self.mode = e.mode.clone();
        self.status = Status::Idle;
        self.unheard = (e.fork_behind == Some(true)).then_some(0);
        self.created = Some(Created {
            kind,
            title,
            backend: route.backend,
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
        let carries = match (self.carries.take(), self.handoff()) {
            (Some(carries), true) => carries,
            (_, false) => Carries::Nothing,
            // A log from before `thread.handoff`: each one carried it.
            (None, true) if self.handoff_since().is_some() => Carries::Missed,
            (None, true) => Carries::Whole,
        };
        self.waiting.push_back(SentMessage { seq, carries });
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
        let first = self.answering.take().or(waiting.front().copied());
        self.may_lack(first);
    }

    /// Whether the backend may lack a message.
    pub fn behind(&self) -> bool {
        self.unheard.is_some() || self.answering.is_some() || !self.waiting.is_empty()
    }

    /// The backend may lack the conversation from this message on.
    fn may_lack(&mut self, message: Option<SentMessage>) {
        let known = self.unheard.into_iter().chain(message.map(|m| m.seq));
        self.unheard = known.min();
    }

    /// The route the thread runs on now.
    pub fn route(&self) -> Option<&Route> {
        self.routes.applied()
    }

    /// The route that wrote the entry `seq`, for one that names none.
    pub fn origin_at(&self, seq: u64) -> Option<&Route> {
        self.routes.origin_at(seq)
    }

    /// The login the thread is on: a backend's own id for its main one, else
    /// the id of an account. Empty before it was created.
    pub fn login(&self) -> String {
        self.route().map(Route::login).unwrap_or_default()
    }

    fn applied_key(&self) -> Option<String> {
        self.route().map(Route::key)
    }

    /// The applied route's native session.
    pub fn native_session(&self) -> Option<&Native> {
        self.native.get(&self.applied_key()?)
    }

    /// The applied route's native session id.
    pub fn session_id(&self) -> Option<&str> {
        self.native_session().map(|n| n.session_id.as_str())
    }

    /// Whether the next message carries the conversation to a native
    /// session that lacks it (the handoff).
    pub fn handoff(&self) -> bool {
        self.seed_due.is_some()
    }

    /// While a seed is due: the backend goes on in its earlier session,
    /// and the seed is what happened after this entry. `None`: a new
    /// session, and the whole conversation.
    pub fn handoff_since(&self) -> Option<u64> {
        self.seed_due.as_ref().and_then(|d| d.since)
    }

    /// While no seed is due, the applied native session took part in
    /// every entry.
    fn synced(&mut self, seq: u64) {
        if self.seed_due.is_some() {
            return;
        }
        if let Some(key) = self.applied_key()
            && let Some(n) = self.native.get_mut(&key)
        {
            n.synced_to = seq;
        }
    }

    /// The backend does not have its earlier session: it needs all of the
    /// conversation. A thread that waits for no seed keeps its session,
    /// as one that never changed its backend.
    fn earlier_lost(&mut self) {
        // A session file it did not open brought nothing.
        let sent = (self.waiting.iter_mut())
            .chain(self.answering.as_mut())
            .map(|m| &mut m.carries)
            .chain(self.carries.as_mut());
        for carries in sent.filter(|c| **c == Carries::File) {
            *carries = Carries::Nothing;
        }
        let lost = self.seed_due.as_mut().and_then(|d| d.since.take());
        if lost.is_some()
            && let Some(key) = self.applied_key()
        {
            self.native.remove(&key);
        }
    }

    /// The turn of `message` completed: what it carried has arrived.
    fn heard(&mut self, message: SentMessage) {
        let arrived = match message.carries {
            Carries::Nothing => false,
            // Without its earlier session it needs the rest too.
            Carries::Missed => self.handoff_since().is_some(),
            Carries::Whole | Carries::File => true,
        };
        if !self.handoff() || !arrived {
            return;
        }
        // Its session has the conversation now.
        self.seed_due = None;
        self.synced(self.head_seq);
        // It had every message before this one. A later one can have failed
        // already.
        self.unheard.take_if(|seq| *seq < message.seq);
    }

    /// The session a new process goes on in: of a backend that waits for
    /// its seed only one from before, as a first turn that failed can leave
    /// a session that does not open.
    pub fn resume(&self) -> Option<&str> {
        if self.handoff() && self.handoff_since().is_none() {
            return None;
        }
        self.session_id()
    }

    /// An old swap (`thread.backend_swapped`, still read): a move to the
    /// backend's default login, with the swap's model and mode and the
    /// default effort.
    fn swapped(&mut self, e: pb::thread::BackendSwappedEvent, seq: u64) {
        self.switch(Route::on_login(&e.backend, e.model), seq, seq);
        self.set_mode(e.mode);
        self.effort = None;
    }

    /// `thread.route_changed`. A change of model goes on in the same
    /// native session; any other change is a switch, frozen at the entry
    /// before it.
    fn route_changed(&mut self, e: pb::thread::RouteChangedEvent, seq: u64) -> bool {
        let Some(to) = e.route.as_ref().map(Route::of) else {
            return false;
        };
        let switch = e.kind == pb::thread::RouteChange::Session as i32
            || self.route().is_some_and(|r| !r.same_session(&to));
        if switch {
            let key = to.key();
            let named = self.model.clone().filter(|_| to.model.is_none());
            self.switch(to, seq, seq.saturating_sub(1));
            if e.fresh.unwrap_or(false) {
                // A new session there, whatever it had before.
                self.native.remove(&key);
                self.model = named.or(self.model.take());
                self.person = 0;
                if let Some(d) = &mut self.seed_due {
                    d.since = None;
                }
            }
            self.set_mode(e.mode);
        } else {
            // Starts read the created model when none is set: it moves too.
            if let Some(c) = &mut self.created {
                c.model = to.model.clone();
            }
            self.model = to.model.clone();
            if let Some(d) = &mut self.seed_due {
                d.route = to.clone();
            }
            self.routes.push(seq, to);
            self.pending_route = None;
            if e.mode.is_some() {
                self.set_mode(e.mode);
            }
        }
        self.effort = e.effort.filter(|x| !x.is_empty());
        true
    }

    /// The mode every later start reads.
    fn set_mode(&mut self, mode: Option<String>) {
        if let Some(c) = &mut self.created {
            c.mode = mode.clone();
        }
        self.mode = mode;
    }

    /// `thread.route_requested`: a route waits, or asking for the applied
    /// one clears the one that waited.
    fn route_requested(&mut self, e: pb::thread::RouteRequestedEvent) -> bool {
        let Some(route) = e.route.as_ref().map(Route::of) else {
            return false;
        };
        self.pending_route = (self.route() != Some(&route)).then(|| Pending {
            route,
            mode: e.mode.filter(|m| !m.is_empty()),
            effort: e.effort.filter(|x| !x.is_empty()),
            by: Some(e.by).filter(|b| !b.is_empty()),
        });
        true
    }

    /// `thread.seed_sent`: the next message carries the seed. A delta is
    /// what the earlier session missed, a full seed the whole history.
    /// The seed is paid, and its session synced, once a turn of a message
    /// that had it completes (`heard`): a turn can fail, or
    /// its process die, and then the next message carries it again.
    fn seed_sent(&mut self, e: &pb::thread::SeedSentEvent) -> bool {
        let Some(route) = e.route.as_ref().map(Route::of) else {
            return false;
        };
        if self
            .seed_due
            .as_ref()
            .is_some_and(|d| d.route.same_session(&route))
        {
            self.carries = Some(match pb::thread::SeedKind::try_from(e.kind) {
                Ok(pb::thread::SeedKind::Delta) => Carries::Missed,
                Ok(pb::thread::SeedKind::SessionFile) => Carries::File,
                _ => Carries::Whole,
            });
        }
        true
    }

    /// A move to another native session (routes spec 6.3): the outgoing
    /// one keeps what it had seen, up to `at`, and the next message seeds
    /// `to`. The effort goes back to default.
    fn switch(&mut self, to: Route, seq: u64, at: u64) {
        self.unanswered();
        self.carries = None;
        let unheard = self.unheard.take();
        // The session left keeps what it had seen, if it had settled (one
        // still waiting for its seed is left as it was found, and a new one
        // that never got it is dropped). One that lacks messages from before
        // the fork would need more than this log holds: coming back, it
        // starts a new session.
        let keep = match &self.seed_due {
            Some(due) => due.since.is_some(),
            None => unheard != Some(0),
        };
        let settled = self.seed_due.is_none();
        if let Some(out) = self.applied_key() {
            if !keep {
                self.native.remove(&out);
            } else if settled && let Some(n) = self.native.get_mut(&out) {
                n.synced_to = unheard.map_or(at, |first| first.saturating_sub(1));
            }
        }
        // An approval given in the thread was given to that login.
        let accounts = |r: &Route| r.account.is_some();
        if accounts(&to) || self.route().is_some_and(accounts) {
            self.session_rules.clear();
        }
        self.last.insert(to.backend.clone(), to.login());
        self.person = self.native.get(&to.key()).map_or(0, |n| n.person);
        let since = self.native.get(&to.key()).map(|n| n.synced_to);
        if let Some(c) = &mut self.created {
            c.backend = to.backend.clone();
            c.model = to.model.clone();
            c.fork_session = None;
        }
        self.model = to.model.clone();
        self.seed_due = Some(SeedDue {
            route: to.clone(),
            since,
        });
        self.routes.push(seq, to);
        self.pending_route = None;
        self.effort = None;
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

    fn fact(&mut self, me: &Address, fact: Fact) {
        match fact {
            Fact::SessionStarted {
                session_id,
                model,
                backend,
                account,
            } => self.session_started(session_id, model, backend, account),
            Fact::TurnStarted => {
                let last = self.answering.take();
                self.may_lack(last);
                self.answering = self.waiting.pop_front();
                self.turn_open = true;
                self.turn_seq = self.head_seq;
                self.turn_start = self.head_seq;
                self.status = Status::Running;
            }
            Fact::TurnEnded { status, tokens, .. } => {
                match self.answering.take() {
                    Some(m) if status == TurnStatus::Completed => self.heard(m),
                    lost => self.may_lack(lost),
                }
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
            Fact::ModelChanged { model, asked } => self.model_changed(model, asked),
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

    /// A native session started. An older entry names no backend: it is
    /// the applied route's.
    fn session_started(
        &mut self,
        session_id: String,
        model: String,
        backend: Option<String>,
        account: Option<String>,
    ) {
        let applied = self.applied_key();
        let key = match backend {
            Some(backend) => native_key(&backend, account.as_deref()),
            None => match &applied {
                Some(key) => key.clone(),
                None => return,
            },
        };
        let model = Some(model).filter(|m| !m.is_empty());
        if applied.as_ref() == Some(&key) {
            // Another session than the earlier one it was asked for: that
            // one is lost.
            if self.handoff() && self.resume().is_some_and(|id| id != session_id) {
                self.earlier_lost();
            }
            if model.is_some() {
                self.model = model.clone();
            }
        }
        let due = self.seed_due.is_some() && applied.as_ref() == Some(&key);
        let seq = self.head_seq;
        let person = self.person;
        let n = self.native.entry(key).or_insert_with(|| Native {
            session_id: session_id.clone(),
            synced_to: 0,
            model: None,
            person,
        });
        n.person = person;
        if n.session_id != session_id {
            n.session_id = session_id;
            n.synced_to = 0;
        }
        // A new session that waits for its seed has seen nothing yet.
        if !due {
            n.synced_to = n.synced_to.max(seq);
        }
        if model.is_some() {
            n.model = model;
        }
    }

    /// A model change the backend reported: the applied route runs it now.
    fn model_changed(&mut self, model: String, asked: Option<bool>) {
        self.model = Some(model.clone());
        // The name of a default is no choice. Nor is what an account's plan
        // fell back to: the next process would start with it. One that was
        // asked for and waits is.
        let waits = self.pending_route.as_ref().map(|p| p.route.clone());
        let chosen = |r: &&Route| {
            asked == Some(true)
                || (r.model.is_some() && r.account.is_none())
                || (waits.as_ref()).is_some_and(|w| w.same_session(r) && w.model == self.model)
        };
        if let Some(route) = self.route().filter(chosen) {
            let mut route = route.clone();
            route.model = Some(model);
            if let Some(d) = &mut self.seed_due {
                d.route = route.clone();
            }
            self.routes.push(self.head_seq, route);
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
