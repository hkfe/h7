//! The thread actor (spec 7.2 to 7.4): one per thread address, at any
//! depth, owning one backend session. Its state is a fold of its log.

use std::collections::{BTreeMap, VecDeque};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use bytes::Bytes;
use h7_accounts::{Shield, is_main};
use h7_backend_contract::codes::{LOGIN_REFUSED, SESSION_NOT_FOUND};
use h7_backend_contract::{BackendEvent, EventBody, Image, TurnStatus};
use h7_backend_runtime::helper::{Helpers, NoHelpers};
use h7_backend_runtime::hot::Children;
use h7_backend_runtime::login::SignedIn;
use h7_backend_runtime::warm::WarmState;
use h7_backend_runtime::{EngineError, Input, SessionEvent, SessionStart};
use h7_config::{Effective, Enforce, Isolation, Level};
use h7_kernel::notice::{Notice, NoticeSink, TracingNotices};
use h7_kernel::store::{BoxFuture, NewEntry};
use h7_kernel::{
    ActorFault, AddrPattern, Address, Behaviour, Body, Ctx, Factory, Grant, Hash, Kind, Letter,
    MsgId, Timer,
};
use h7_services_api::pb::thread::SendOrigin;
use h7_services_api::{pb, problem, rt};
use h7_store::blob::{BlobSpace, BlobStore};
use h7_store::catchup::CatchUp;
use h7_store::log::Appended;
use h7_store::store::Store;
use h7_warden::{Budgets, Taint, budget_chain};
use prost::Message;
use tokio::sync::{mpsc, oneshot};

use crate::ThreadError;
use crate::approval::gate::{ApprovalHooks, Decided, coverage_gap};
use crate::approval::kept::{KeptRules, RULES_FILE, SharedRules};
use crate::approval::plugins::GateHooks;
use crate::budgets::LogBudgets;
use crate::children::{Opened, Place, ThreadChildren};
use crate::codes;
use crate::facts::{RecordFacts, SchemaFacts};
use crate::grants::{IssuedGrant, NodeGrants, check_create};
use crate::hooks::{HookChains, NoChains, Sending};
use crate::kinds::thread as tk;
use crate::msg::{CreateThread, ForkOf, GateTool, Gated, Say, ThreadKind, ThreadMsg, ThreadReply};
use crate::route::{NoFollower, Route, RouteFollower};
use crate::seed;
use crate::session::{
    GrantTools, HeatRequest, HotSession, SessionHost, TAP_CAPACITY, TAP_TICK, ToolCheck,
};
use crate::signals::{NullTier, TierEvent, TierSink};
use crate::spawnq::SpawnQueue;
use crate::state::{
    Carries, ChildInfo, REFUSED, RESTART, ThreadState, encode_created, encode_fork,
};
use crate::stops::Stops;
use crate::summarize::Summarize;

/// After a turn's end, a message that was sent before it and still has no
/// turn of its own after this long was answered in that turn: a CLI can take
/// two messages together.
const FOLDED: Duration = Duration::from_secs(5);

/// How long an interrupted turn has to end when its account was removed.
const LEAVE: Duration = Duration::from_secs(3);

pub struct ThreadDeps {
    pub store: Arc<Store>,
    pub facts: Arc<dyn RecordFacts>,
    pub grants: Arc<NodeGrants>,
    pub budgets: Arc<LogBudgets>,
    pub host: Arc<dyn SessionHost>,
    pub tiers: Arc<dyn TierSink>,
    pub notices: Arc<dyn NoticeSink>,
    pub tools: Arc<dyn ToolCheck>,
    /// The gate's hooks: the approvals service's rules and plugins'
    /// `tool.check` ([`GateHooks`]).
    pub hooks: Arc<dyn ApprovalHooks>,
    /// The plugin host as the thread runs its own hook points
    /// (`turn.on_stop`).
    pub chains: Arc<dyn HookChains>,
    /// How many times `turn.on_stop` may keep the agent going after one
    /// message of the person's (`[hooks] max_continues`).
    pub max_continues: u32,
    pub rules: Arc<SharedRules>,
    pub kept: Arc<KeptRules>,
    pub isolation: Isolation,
    pub spawn_queue: usize,
    pub grace: Duration,
    /// How long a send waits for a resumed session to say whether it
    /// opened the chat asked for (`OPEN_WAIT`).
    pub open_wait: Duration,
    pub keep_rules: bool,
    /// How long an approval prompt stays open before it denies (spec 9.3
    /// "with a timeout"; `[approvals] prompt_timeout_s`).
    pub prompt_timeout: Duration,
    /// What the stops of the threads' processes left open.
    pub stops: Arc<Stops>,
    /// Keeps the user's logins from tools, and their folders out of texts.
    pub shield: Option<Arc<Shield>>,
    /// Where a thread names its route for the catalog
    /// (`catalog.follow_route`).
    pub follower: Arc<dyn RouteFollower>,
    /// The helper CLIs a summary may come from when the outgoing session
    /// cannot write one (routes spec 8.3).
    pub helpers: Arc<dyn Helpers>,
    /// How long a summary turn may run before it is stopped and the next
    /// maker is asked (`SUMMARY_WAIT`).
    pub summary_wait: Duration,
    /// The session file trial (routes spec 7.8): set only while the
    /// config-only setting `claude_session_file` is on.
    pub session_files: Option<Arc<dyn seed::file::SessionFiles>>,
}

impl ThreadDeps {
    pub fn new(
        store: Arc<Store>,
        home: &Path,
        grants: Arc<NodeGrants>,
        host: Arc<dyn SessionHost>,
    ) -> ThreadDeps {
        ThreadDeps {
            store,
            facts: Arc::new(SchemaFacts),
            grants,
            budgets: Arc::new(LogBudgets::new()),
            host,
            tiers: Arc::new(NullTier),
            notices: Arc::new(TracingNotices),
            tools: Arc::new(GrantTools),
            hooks: Arc::new(GateHooks::none()),
            chains: Arc::new(NoChains),
            max_continues: h7_config::Hooks::MAX_CONTINUES,
            rules: Arc::new(SharedRules::open(home.join(RULES_FILE))),
            kept: Arc::new(KeptRules::default()),
            isolation: Isolation {
                default: h7_config::Level::I0,
                swarm_workers: h7_config::Level::I2,
                max: h7_config::Level::I3,
            },
            spawn_queue: 1024,
            grace: Duration::from_secs(5),
            open_wait: OPEN_WAIT,
            keep_rules: true,
            prompt_timeout: crate::approval::kept::ApprovalsConfig::DEFAULT_PROMPT_TIMEOUT,
            stops: Arc::new(Stops::default()),
            shield: None,
            follower: Arc::new(NoFollower),
            helpers: Arc::new(NoHelpers),
            summary_wait: SUMMARY_WAIT,
            session_files: None,
        }
    }
    pub fn with_shield(mut self, shield: Arc<Shield>) -> Self {
        self.shield = Some(shield);
        self
    }
    /// `text` without the folders of the user's logins.
    pub(crate) fn no_folders(&self, text: String) -> String {
        let cut = self.shield.as_ref().map(|s| s.without_folders(&text));
        match cut {
            Some(std::borrow::Cow::Owned(cut)) => cut,
            _ => text,
        }
    }
    pub fn with_facts(mut self, facts: Arc<dyn RecordFacts>) -> Self {
        self.facts = facts;
        self
    }
    pub fn with_budgets(mut self, budgets: Arc<LogBudgets>) -> Self {
        self.budgets = budgets;
        self
    }
    pub fn with_tiers(mut self, tiers: Arc<dyn TierSink>) -> Self {
        self.tiers = tiers;
        self
    }
    pub fn with_notices(mut self, notices: Arc<dyn NoticeSink>) -> Self {
        self.notices = notices;
        self
    }
    pub fn with_tools(mut self, tools: Arc<dyn ToolCheck>) -> Self {
        self.tools = tools;
        self
    }
    pub fn with_hooks(mut self, hooks: Arc<dyn ApprovalHooks>) -> Self {
        self.hooks = hooks;
        self
    }
    pub fn with_chains(mut self, chains: Arc<dyn HookChains>) -> Self {
        self.chains = chains;
        self
    }
    pub fn with_max_continues(mut self, max: u32) -> Self {
        self.max_continues = max;
        self
    }
    pub fn with_kept(mut self, kept: KeptRules) -> Self {
        self.kept = Arc::new(kept);
        self
    }
    pub fn with_isolation(mut self, isolation: Isolation) -> Self {
        self.isolation = isolation;
        self
    }
    pub fn with_grace(mut self, grace: Duration) -> Self {
        self.grace = grace;
        self
    }
    pub fn with_open_wait(mut self, wait: Duration) -> Self {
        self.open_wait = wait;
        self
    }
    pub fn with_prompt_timeout(mut self, timeout: Duration) -> Self {
        self.prompt_timeout = timeout;
        self
    }
    pub fn with_follower(mut self, follower: Arc<dyn RouteFollower>) -> Self {
        self.follower = follower;
        self
    }
    pub fn with_helpers(mut self, helpers: Arc<dyn Helpers>) -> Self {
        self.helpers = helpers;
        self
    }
    pub fn with_summary_wait(mut self, wait: Duration) -> Self {
        self.summary_wait = wait;
        self
    }
    pub fn with_session_files(mut self, files: Arc<dyn seed::file::SessionFiles>) -> Self {
        self.session_files = Some(files);
        self
    }
}

/// `h7://<owner>/<node>/thread/*/**`: every thread, agent and workflow.
pub fn thread_pattern(home: &Address) -> AddrPattern {
    match AddrPattern::parse("thread/*/**", home) {
        Ok(pattern) => pattern,
        Err(e) => {
            // Cannot happen (owner and node are checked segments), but a
            // fallback must never widen the route: match nothing useful.
            tracing::error!(home = %home, error = %e, "thread pattern did not parse");
            AddrPattern::exact(&home.node_address())
        }
    }
}

pub struct ThreadFactory {
    deps: Arc<ThreadDeps>,
}

impl ThreadFactory {
    pub fn new(deps: Arc<ThreadDeps>) -> ThreadFactory {
        ThreadFactory { deps }
    }
}

impl Factory for ThreadFactory {
    fn make(&self, addr: &Address) -> Box<dyn Behaviour> {
        if ThreadKind::of(addr).is_none() {
            return Box::new(NotAThread(addr.clone()));
        }
        Box::new(ThreadActor::new(addr.clone(), self.deps.clone()))
    }
}

/// `thread/*/**` also matches prompt, notice and view paths under a
/// thread; those are not threads, so calls to them are refused here.
struct NotAThread(Address);

impl Behaviour for NotAThread {
    fn start<'a>(&'a mut self, _ctx: &'a Ctx) -> BoxFuture<'a, Result<(), ActorFault>> {
        Box::pin(async { Ok(()) })
    }

    fn handle<'a>(
        &'a mut self,
        ctx: &'a Ctx,
        letter: Letter,
    ) -> BoxFuture<'a, Result<(), ActorFault>> {
        Box::pin(async move {
            if letter.kind == Kind::Call {
                let e = ThreadError::BadMessage {
                    addr: self.0.clone(),
                    what: "not a thread address",
                };
                if let Err(err) = ctx.reply(&letter, Body::local(ThreadReply::failed(&e))) {
                    tracing::warn!(addr = %self.0, error = %err, "reply not delivered");
                }
            }
            Ok(())
        })
    }
}

#[derive(Debug)]
pub(crate) enum SelfMsg {
    Drain,
    /// An approval prompt's own deadline (`approve.rs` posts and answers it).
    PromptTimeout(String),
}

/// Version byte of the snapshot frame.
const SNAPSHOT: u8 = 6;
/// The state in such a frame lacks what later fields hold of the entries
/// before it: it is read from the log again. The warm state is as good.
const SNAPSHOT_OLD: [u8; 5] = [1, 2, 3, 4, 5];

/// The snapshot a thread keeps (Plan 2 stores the bytes in one redb value):
/// `[6][u32 LE state length][state][warm state bytes, empty for none]`.
/// A frame, not JSON, so a 1 MiB warm state stays 1 MiB.
fn encode_snapshot(state: &[u8], warm: Option<&[u8]>) -> Option<Vec<u8>> {
    let len = u32::try_from(state.len()).ok()?;
    let warm = warm.unwrap_or_default();
    let mut out = Vec::with_capacity(5 + state.len() + warm.len());
    out.push(SNAPSHOT);
    out.extend_from_slice(&len.to_le_bytes());
    out.extend_from_slice(state);
    out.extend_from_slice(warm);
    Some(out)
}

/// The state bytes (`None` in an old frame: the actor then replays from
/// genesis) and the warm bytes of a snapshot.
type SnapshotParts<'a> = (Option<&'a [u8]>, Option<&'a [u8]>);

/// The parts of a snapshot frame; `None` for a short frame or an unknown
/// version (the actor then replays from genesis).
fn decode_snapshot(bytes: &[u8]) -> Option<SnapshotParts<'_>> {
    let (&v, rest) = bytes.split_first()?;
    if (v != SNAPSHOT && !SNAPSHOT_OLD.contains(&v)) || rest.len() < 4 {
        return None;
    }
    let (len, rest) = rest.split_at(4);
    let len = usize::try_from(u32::from_le_bytes([len[0], len[1], len[2], len[3]])).ok()?;
    if rest.len() < len {
        return None;
    }
    let (state, warm) = rest.split_at(len);
    Some((
        (v == SNAPSHOT).then_some(state),
        (!warm.is_empty()).then_some(warm),
    ))
}

/// One thread's log as the seed reads it (`ThreadActor::read_log`), and
/// the thread it was forked from with the entry it was forked at.
type LogPart = (Vec<seed::Entry>, Option<(Address, u64)>);

/// What became of a message (`ThreadActor::say`).
#[derive(Debug)]
pub(crate) enum Delivery {
    /// It went to the session; `seq` is its `thread.user_message` entry
    /// (0 when unknown).
    Sent { seq: u64 },
    /// It waits in the send queue as item `id`.
    Queued { id: String },
    /// It was refused, and why.
    Refused(ThreadError),
}

pub struct ThreadActor {
    pub(crate) me: Address,
    pub(crate) deps: Arc<ThreadDeps>,
    pub(crate) state: ThreadState,
    pub(crate) grant: Option<IssuedGrant>,
    pub(crate) hot: Option<Box<dyn HotSession>>,
    pub(crate) warm: Option<WarmState>,
    /// The warm states of the routes the thread moved from, by native
    /// session key, so a quick switch back resumes one (routes spec 6.3).
    /// Memory only: after a restart the log's session ids still resume.
    pub(crate) parked: BTreeMap<String, WarmState>,
    pub(crate) tap: Option<mpsc::Receiver<SessionEvent>>,
    /// Events read from the tap while a send waited for its session to
    /// say whether it opened the chat asked for (`opened`): the next
    /// drain or cool takes them first.
    pub(crate) early: VecDeque<SessionEvent>,
    /// The hot session went on from an earlier one (a resume or a fork),
    /// so it holds part of the history.
    pub(crate) went_on: bool,
    /// A session file written for the next heat to resume (routes spec
    /// 7.8).
    filed: Option<String>,
    pub(crate) ticker: Option<Timer>,
    /// Open approvals and questions: prompt id to backend request (Task 14).
    pub(crate) asks: BTreeMap<String, crate::approve::OpenAsk>,
    /// Each open prompt's own deadline, cancelled when it is answered.
    pub(crate) prompt_timers: BTreeMap<String, Timer>,
    /// The gate's one decision per tool call (plugin API v3 8.6). Memory
    /// only: it ends with the call's result or the session.
    pub(crate) decided: Decided,
    /// The MCP endpoint's calls waiting for the gate, by their request
    /// id (`tool_gate.rs`). Memory only: they end with the session.
    pub(crate) gated: BTreeMap<String, oneshot::Sender<Gated>>,
    /// The last MCP request id's number.
    pub(crate) gated_next: u64,
    /// The backend's own asks about H7's tools and their answers, for the
    /// MCP calls that follow them.
    pub(crate) h7_asked: crate::tool_gate::Asked,
    /// Set while `cool` reads what is left on the tap: asks then deny at
    /// once instead of opening a prompt that the stop would cancel.
    pub(crate) cooling: bool,
    /// Set while a summary turn runs: the gate denies every tool call
    /// (routes spec 8.2).
    pub(crate) summarizing: bool,
    /// Subagents the CLI opened, created on the next drain (Task 15).
    pub(crate) opened: Arc<Mutex<Opened>>,
    /// Spawns waiting for a free slot (memory only, Decision 7).
    pub(crate) spawns: SpawnQueue,
    /// Where each of those starts, as it was when they were asked for.
    pub(crate) places: BTreeMap<Address, Place>,
    /// This child already told its parent it is done (Task 15).
    pub(crate) reported: bool,
    /// The main agent's turn ended in this drain; report after the fold.
    pub(crate) turn_done: Option<TurnStatus>,
    /// Forks waiting for the new thread's answer, by the id of the
    /// `Fork` letter sent to it (memory only: a restart drops them and
    /// the caller's call times out).
    pub(crate) forks: BTreeMap<MsgId, crate::calls::PendingFork>,
    /// The `thread.user_message` entry of the last message `send_say`
    /// sent (0 when unknown).
    pub(crate) sent_seq: u64,
    /// A message went to the session and its turn has not ended: the
    /// next one waits in the queue (`queue.rs`).
    pub(crate) asked: bool,
    /// A setting the running session takes only at launch (an effort on
    /// Claude, a mode a backend cannot switch live) changed: the next
    /// message restarts the session, resuming it, before it is sent (as
    /// 0.5 did). Memory only: after a restart no session runs.
    pub(crate) relaunch: bool,
    /// The person was told that the relaunch waits for running agents
    /// (0.5's `relaunch_told`): once per wait.
    relaunch_told: bool,
    /// The queue waits for a pending route to apply: it goes on, on the
    /// new route, once it has (routes spec 6.3 step 6).
    pub(crate) held: bool,
    /// A message went out with only what the backend's earlier chat
    /// lacks: the person is told once if that chat is lost.
    pub(crate) returning: bool,
    /// The hot session's pid the keeper was told: a backend that starts
    /// its process again (a lost chat's fallback) runs under a new one.
    told_pid: Option<u32>,
    /// The provider refused the login in the turn that runs.
    pub(crate) login_refused: bool,
    /// Since when what runs on a removed account is asked to end.
    leaving: Option<Instant>,
    /// When the last turn of the process that runs ended.
    turn_over: Option<Instant>,
    /// How many times `turn.on_stop` kept the agent going since the
    /// person's last message. Memory only: a restart starts it again.
    pub(crate) continues: u32,
    /// The end of the running turn's agent text, for `turn.on_stop`.
    pub(crate) turn_text: String,
    /// The context the agent fetched in the running turn.
    pub(crate) pulled: crate::context::Pulled,
}

/// Told when a command goes to a backend that lacks the conversation
/// (0.5's words).
const COMMAND_ALONE: &str = "This command was sent without the earlier conversation: your next \
     ordinary message brings it along.";

/// How long a send waits for a resumed session to say whether it opened
/// the chat asked for (routes spec 7.2 step 2). A CLI that says so only
/// with its first reply (Claude, when its chat is there) is not waited
/// for past this: the delta goes, and if the chat turns out lost the seed
/// stays due.
pub const OPEN_WAIT: Duration = Duration::from_secs(3);

/// How long a summary turn may run (routes spec 8.2). Past this it is
/// interrupted and the next maker writes the summary.
pub const SUMMARY_WAIT: Duration = Duration::from_secs(300);

/// Whether `text` is a slash command: `/`, a name of letters, digits, `_`,
/// `-`, `:` and `.`, then white space or the end (0.5's rule).
/// `/usr/lib is broken` is an ordinary message.
fn is_command(text: &str) -> bool {
    let Some(rest) = text.strip_prefix('/') else {
        return false;
    };
    let name = rest.split(char::is_whitespace).next().unwrap_or_default();
    !name.is_empty()
        && name
            .chars()
            .all(|c| c.is_alphanumeric() || "_-:.".contains(c))
}

fn fault(code: &'static str, e: impl std::error::Error + Send + Sync + 'static) -> ActorFault {
    ActorFault::failed(code, e)
}

/// The blob of a hash as the log keeps it; `None` for one of the wrong
/// length.
fn blob_hash(hash: &[u8]) -> Option<Hash> {
    <[u8; 32]>::try_from(hash).ok().map(Hash)
}

/// Fills each image's size from its blob, for the seed's 20 MB cap.
fn sized(blobs: &BlobStore, entries: &mut [seed::Entry]) {
    for e in entries {
        let seed::Body::Images(list) = &mut e.body else {
            continue;
        };
        for image in list {
            if let Some(Ok(Some(bytes))) = blob_hash(&image.hash).map(|h| blobs.get(&h)) {
                image.bytes = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
            }
        }
    }
}

/// An image of a seed as the session takes it; `None` when its blob is
/// gone.
fn image_of(blobs: &BlobStore, image: &seed::Image) -> Option<Image> {
    let bytes = blobs.get(&blob_hash(&image.hash)?).ok()??;
    Some(Image {
        media_type: image.media_type.clone(),
        data: String::from_utf8(bytes).ok()?,
    })
}

/// The seed of a history with no turn to send (a thread that moved
/// before anything was said, or back with nothing missed): no text, and
/// a `seed_sent` that says so.
fn empty_seed(entries: &[seed::Entry], target: &seed::Target, since: Option<u64>) -> seed::Seed {
    let to_seq = entries.last().map_or(0, |e| e.seq);
    let kind = if since.is_some() {
        pb::thread::SeedKind::Delta
    } else {
        pb::thread::SeedKind::Full
    };
    seed::Seed {
        text: String::new(),
        images: Vec::new(),
        sent: pb::thread::SeedSentEvent {
            kind: kind as i32,
            route: Some(target.route.clone()),
            from_seq: to_seq,
            to_seq,
            ..Default::default()
        },
    }
}

/// The store still answers `Fork` or `Ahead` after a replay from genesis.
#[derive(Debug, thiserror::Error)]
#[error("the log of {0} does not fit even after a replay from genesis")]
struct LogMismatch(Address);

/// What `e` says, and each cause below it.
pub(crate) fn causes(e: &(dyn std::error::Error + 'static)) -> String {
    let mut out = e.to_string();
    let mut next = e.source();
    while let Some(cause) = next {
        let text = cause.to_string();
        // A transparent error repeats its source.
        if !out.ends_with(&text) {
            out = format!("{out}: {text}");
        }
        next = cause.source();
    }
    out
}

/// Most characters of a CLI's stderr line a notice carries.
const STDERR_NOTICE_CHARS: usize = 200;

/// The last non-empty line of a CLI's stderr, cut to
/// `STDERR_NOTICE_CHARS`: notices reach clients, and CLIs print auth
/// errors (sometimes with key prefixes) there (spec 6).
fn last_line(stderr_tail: &str) -> String {
    let line = stderr_tail
        .lines()
        .rev()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("");
    let mut out: String = line.chars().take(STDERR_NOTICE_CHARS).collect();
    if line.chars().nth(STDERR_NOTICE_CHARS).is_some() {
        out.push_str("...");
    }
    out
}

impl ThreadActor {
    pub fn new(me: Address, deps: Arc<ThreadDeps>) -> ThreadActor {
        let state = ThreadState::new(&me);
        let spawns = SpawnQueue::new(deps.spawn_queue);
        ThreadActor {
            me,
            deps,
            state,
            grant: None,
            hot: None,
            warm: None,
            parked: BTreeMap::new(),
            tap: None,
            early: VecDeque::new(),
            went_on: false,
            filed: None,
            ticker: None,
            asks: BTreeMap::new(),
            prompt_timers: BTreeMap::new(),
            decided: Decided::default(),
            gated: BTreeMap::new(),
            gated_next: 0,
            h7_asked: crate::tool_gate::Asked::default(),
            cooling: false,
            summarizing: false,
            opened: Arc::new(Mutex::new(Opened::default())),
            spawns,
            places: BTreeMap::new(),
            reported: false,
            turn_done: None,
            forks: BTreeMap::new(),
            sent_seq: 0,
            asked: false,
            relaunch: false,
            relaunch_told: false,
            held: false,
            returning: false,
            told_pid: None,
            login_refused: false,
            leaving: None,
            turn_over: None,
            continues: 0,
            turn_text: String::new(),
            pulled: crate::context::Pulled::default(),
        }
    }

    fn user_facing(&self) -> bool {
        self.state.created.as_ref().is_some_and(|c| !c.background)
    }

    pub(crate) fn notice(&self, code: &'static str, detail: String) {
        self.deps.notices.notice(Notice {
            code,
            addr: self.me.clone(),
            detail: self.deps.no_folders(detail),
            next: codes::next_step(code),
            id: None,
        });
    }

    /// Folds every entry after the state's head (Plan 2 wake protocol).
    pub(crate) async fn sync_state(&mut self) -> Result<(), ActorFault> {
        let mut reset = false;
        loop {
            let got = self
                .deps
                .store
                .logs()
                .catch_up(&self.me, self.state.head_seq, self.state.head_hash, 512)
                .await
                .map_err(|e| fault(codes::THREAD_STATE, e))?;
            match got {
                CatchUp::Entries { entries, more } => {
                    for stored in entries {
                        self.state.apply(
                            &self.me,
                            &stored.entry,
                            stored.hash,
                            self.deps.facts.as_ref(),
                        );
                    }
                    if !more {
                        return Ok(());
                    }
                }
                CatchUp::Fork { .. } | CatchUp::Ahead { .. } => {
                    // One replay from genesis; a store that still does not
                    // fit is a fault, not a loop.
                    if reset {
                        return Err(fault(codes::THREAD_STATE, LogMismatch(self.me.clone())));
                    }
                    reset = true;
                    self.state = ThreadState::new(&self.me);
                    self.warm = None;
                }
            }
        }
    }

    pub(crate) async fn append(
        &mut self,
        ctx: &Ctx,
        kind: &str,
        payload: Vec<u8>,
    ) -> Result<(), ActorFault> {
        self.append_tainted(ctx, kind, payload, h7_kernel::taint::CLEAN)
            .await
    }

    /// `append`, with the `taint::*` bits of where the payload came from.
    pub(crate) async fn append_tainted(
        &mut self,
        ctx: &Ctx,
        kind: &str,
        payload: Vec<u8>,
        taint: u32,
    ) -> Result<(), ActorFault> {
        let entry = NewEntry::new(self.me.clone(), kind, Bytes::from(payload)).with_taint(taint);
        // The request's id, so `h7 debug --cause` finds what it led to.
        let entry = match ctx.trace() {
            Some(cause) => entry.caused_by(cause),
            None => entry,
        };
        ctx.append(&entry).await?;
        self.sync_state().await
    }

    pub(crate) async fn set_tier(
        &mut self,
        ctx: &Ctx,
        tier: &str,
        reason: &str,
    ) -> Result<(), ActorFault> {
        // A login that nobody took over has no count.
        let person = self.deps.host.person(&self.state.login());
        let ev = pb::thread::TierEvent {
            tier: tier.into(),
            reason: reason.into(),
            person: person.filter(|n| tier == "hot" && *n > 0),
        };
        self.append(ctx, tk::TIER, ev.encode_to_vec()).await
    }

    /// A turn that was running when the actor stopped (a crash, a server
    /// restart) never logged its end: it ends `interrupted` now, so the
    /// thread reads idle and stops being busy (contract 8.10). A spawned
    /// child also tells its parent, so the parent frees its slot. Not for
    /// a mirrored subagent: its parent's CLI runs its turn, which may
    /// still be going.
    async fn end_lost_turn(&mut self, ctx: &Ctx) -> Result<(), ActorFault> {
        let Some(created) = &self.state.created else {
            return Ok(());
        };
        if created.mirrored || !self.state.turn_open {
            return Ok(());
        }
        let ev = pb::thread::TurnEndedEvent {
            status: pb::thread::TurnStatus::Interrupted as i32,
            ..Default::default()
        };
        let kind = crate::kinds::backend::stored::TURN_ENDED;
        self.append(ctx, kind, ev.encode_to_vec()).await?;
        self.report_done(ctx, TurnStatus::Interrupted).await;
        Ok(())
    }

    /// Re-mints the grant from the logged chain and restores this level's
    /// budget (Decisions 5 and 6).
    pub(crate) fn grant_up(&mut self, ctx: &Ctx) {
        let Some(created) = &self.state.created else {
            return;
        };
        match self.deps.grants.grant_for(&self.me, &created.chain) {
            Ok(g) => {
                ctx.set_grant(Grant::Token(Bytes::from(g.token.as_bytes().to_vec())));
                if let Some(level) = budget_chain(&g.verified).last() {
                    self.deps.budgets.restore(level, self.state.restored());
                }
                self.grant = Some(g);
            }
            Err(e) => self.notice(e.code(), e.to_string()),
        }
    }

    pub(crate) async fn snapshot(&mut self, force: bool) {
        if self.state.head_seq == 0 {
            return;
        }
        let due = force
            || self
                .deps
                .store
                .snapshot_due(&self.me, self.state.head_seq)
                .unwrap_or(false);
        if !due {
            return;
        }
        let Ok(state) = self.state.encode(&self.me) else {
            return;
        };
        let warm = self
            .warm
            .as_ref()
            .and_then(|w| w.encode_fitting().ok())
            .map(|(b, _)| b);
        let Some(bytes) = encode_snapshot(&state, warm.as_deref()) else {
            return;
        };
        let at = Appended {
            seq: self.state.head_seq,
            hash: self.state.head_hash,
        };
        if let Err(e) = self.deps.store.put_snapshot(&self.me, at, bytes).await {
            tracing::warn!(thread = %self.me, code = %e.code(), error = %e, "snapshot not kept");
        }
    }

    fn load_snapshot(&mut self) {
        let Ok(Some(snap)) = self.deps.store.latest_snapshot(&self.me) else {
            return;
        };
        let Some((state, warm)) = decode_snapshot(&snap.state) else {
            return;
        };
        if let Some(state) = state {
            let Ok(state) = ThreadState::decode(&self.me, state, snap.seq, snap.hash) else {
                return;
            };
            self.state = state;
        }
        self.warm = warm.and_then(|b| WarmState::decode(b).ok());
    }

    pub(crate) fn children_hook(&self) -> Arc<dyn Children> {
        Arc::new(ThreadChildren::new(self.opened.clone()))
    }

    /// Starts the session. `resume` false: a new native session, never
    /// the earlier one, for a seed that brings the whole history (routes
    /// spec 7.2 step 1).
    pub(crate) async fn heat(&mut self, ctx: &Ctx, resume: bool) -> Result<(), ThreadError> {
        if self.hot.is_some() {
            return Ok(());
        }
        let Some(created) = self.state.created.clone() else {
            return Err(ThreadError::NotCreated {
                addr: self.me.clone(),
            });
        };
        let login = self.state.login();
        if let Err(why) = self.settle_stop(ctx).await {
            let addr = self.me.clone();
            return Err(ThreadError::NotStopped { addr, why });
        }
        // The warm state comes from the last snapshot (usually the last
        // cool). After a crash while hot the log can name a newer session;
        // the log wins, so a warm state for another session is dropped.
        let resume = self.state.resume().map(str::to_owned).filter(|_| resume);
        if let (Some(w), Some(id)) = (&self.warm, &resume)
            && w.session_id.as_ref() != Some(id)
        {
            self.warm = None;
        }
        // Nor is a chat that did not get the conversation yet.
        if self.state.handoff() && resume.is_none() {
            self.warm = None;
        }
        // A warm state of the backend the thread moved from (a snapshot
        // older than the swap) is not resumed on the new one.
        if self.warm.as_ref().is_some_and(|w| w.start.backend != login) {
            self.warm = None;
        }
        let (mut start, mut fresh) = match (&self.warm, &resume) {
            (Some(w), _) => (w.resume_start(), false),
            (None, Some(id)) => {
                let mut s = SessionStart::new(login.clone(), created.cwd.clone());
                s.resume = Some(id.clone());
                (s, false)
            }
            // A fork's first heat forks the session it was made from.
            (None, None) if created.fork_session.is_some() => {
                let mut s = SessionStart::new(login.clone(), created.cwd.clone());
                s.resume = created.fork_session.clone();
                s.fork = true;
                (s, false)
            }
            (None, None) => (SessionStart::new(login.clone(), created.cwd.clone()), true),
        };
        // The log's model, mode and effort win over the warm state's: a
        // change made while the thread was not running is only there. An
        // unset model stays unset: the warm state's is the name the backend
        // resolved, not a pick, and the route keeps the default.
        start.model = self.state.route().and_then(|r| r.model.clone());
        if let Some(mode) = self.state.mode.clone().or(created.mode.clone()) {
            start.mode = Some(mode);
        }
        start.effort = self.state.effort.clone();
        // A session file written for this start: the CLI opens it as its
        // own chat (routes spec 7.8).
        if let Some(id) = self.filed.take() {
            start.resume = Some(id);
            start.fork = false;
            fresh = false;
        }
        let went_on = start.resume.is_some();
        let (tx, rx) = mpsc::channel(TAP_CAPACITY);
        // A clone: a failed heat must not lose the warm state.
        let req = HeatRequest {
            thread: self.me.clone(),
            start,
            warm: self.warm.clone(),
            fresh,
            children: self.children_hook(),
            tap: tx,
            shield: self.deps.shield.clone(),
        };
        let session = self.deps.host.heat(req).await?;
        self.warm = None;
        let pid = session.pid();
        self.deps.stops.started(&self.me, session.life());
        self.hot = Some(session);
        self.tap = Some(rx);
        self.early.clear();
        self.went_on = went_on;
        // Somebody can have signed in there while it started: which login it
        // read is not known then, and a chat of the person before must get
        // nothing from another one.
        let held = self.hot.as_ref().map(|hot| hot.login());
        let another = match self.deps.host.login(&self.me, &login).await {
            Ok(now) => held.is_some_and(|held| held != now),
            Err(e) => e.login_gone(),
        };
        let person = self.deps.host.person(&login);
        if another || went_on && person.is_some_and(|now| now != self.state.person) {
            self.unheat().await;
            return Err(self.login_changed());
        }
        self.arm_drain(ctx);
        if let Err(e) = self.set_tier(ctx, "hot", "message").await {
            // The log does not say hot, so the process must not run: stop
            // it and keep what it leaves, as a cool would.
            self.unheat().await;
            return Err(ThreadError::State {
                addr: self.me.clone(),
                source: ThreadError::source_of(e),
            });
        }
        self.told_pid = pid;
        self.deps.tiers.tier(TierEvent::Heated {
            thread: self.me.clone(),
            user_facing: self.user_facing(),
            pid,
        });
        Ok(())
    }

    /// Tells the keeper the hot session's pid again when it changed, so
    /// its memory is measured on the process that runs.
    fn retell_pid(&mut self) {
        let Some(pid) = self.hot.as_ref().map(|h| h.pid()) else {
            return;
        };
        if pid != self.told_pid {
            self.told_pid = pid;
            self.deps.tiers.tier(TierEvent::Heated {
                thread: self.me.clone(),
                user_facing: self.user_facing(),
                pid,
            });
        }
    }

    /// Stops a session that never became hot in the log (no tier entry,
    /// no tier signal): drops the tap and the drain, keeps the warm state.
    async fn unheat(&mut self) {
        if let Some(t) = self.ticker.take() {
            t.cancel();
        }
        self.tap = None;
        self.early.clear();
        self.stop_hot().await;
    }

    /// Stops the process; `false` without one. What the stop leaves open
    /// is kept in [`Stops`].
    pub(crate) async fn stop_hot(&mut self) -> bool {
        let Some(hot) = self.hot.take() else {
            return false;
        };
        let life = hot.life();
        match hot.stop(self.deps.grace).await {
            Ok(w) => self.warm = Some(w),
            Err(e) => {
                self.notice(codes::THREAD_COOL_FAILED, e.to_string());
                // The error itself names the thread's session, not the cause.
                let why = std::error::Error::source(&e).map(causes);
                let why = why.unwrap_or_else(|| e.to_string());
                self.deps.stops.set_unsaved(&self.me, why);
            }
        }
        if life.is_some_and(|l| !l.over()) {
            self.notice(codes::THREAD_NOT_STOPPED, self.not_ended().to_string());
        }
        true
    }

    /// One `Drain` at a time: each drain arms the next while hot, so a slow
    /// handler never piles ticks up in the mailbox.
    fn arm_drain(&mut self, ctx: &Ctx) {
        if let Some(t) = self.ticker.take() {
            t.cancel();
        }
        if self.hot.is_some() {
            self.ticker = Some(ctx.timer_after(TAP_TICK, Body::local(SelfMsg::Drain)));
        }
    }

    /// Stops the session and keeps its warm state (spec 7.3 warm tier).
    pub(crate) async fn cool(&mut self, ctx: &Ctx, reason: &str) -> Result<(), ActorFault> {
        if let Some(t) = self.ticker.take() {
            t.cancel();
        }
        // What the session already said (a last `TurnEnded`) still counts,
        // and so does what it says while this reads (an ask answered here
        // ends its turn on the same tap). Bounded: a chatty session cannot
        // hold a cool open. Asks read here are denied at once (`gate`).
        self.cooling = true;
        for _ in 0..TAP_CAPACITY {
            let read = self.early.pop_front();
            let Some(ev) = read.or_else(|| self.tap.as_mut().and_then(|rx| rx.try_recv().ok()))
            else {
                break;
            };
            match ev {
                SessionEvent::Backend(BackendEvent { agent, body }) => {
                    self.on_event(ctx, agent.map(|a| a.0), body).await?;
                }
                SessionEvent::Exited {
                    expected,
                    stderr_tail,
                    ..
                } => {
                    // Already cooling: no second cool, but never silent.
                    if !expected {
                        self.notice(codes::THREAD_SESSION_FAILED, last_line(&stderr_tail));
                    }
                    self.exited_unreported();
                }
            }
        }
        self.cooling = false;
        self.tap = None;
        self.early.clear();
        // Subagents opened since the last drain still get their thread.
        self.open_mirrored(ctx).await?;
        // A turn that ended on what was read here still reports, and so does
        // one that this cuts off.
        self.sync_state().await?;
        let cut = (self.asked || self.state.turn_open).then_some(TurnStatus::Interrupted);
        let ended = self.turn_done.take().or(cut);
        if let Some(status) = ended {
            self.report_done(ctx, status).await;
        }
        self.asked = false;
        if !self.stop_hot().await {
            return Ok(());
        }
        self.cancel_asks(ctx).await?;
        self.end_mirrored(ctx).await?;
        self.set_tier(ctx, "warm", reason).await?;
        if ended.is_some() {
            // No turn's end sends what waits, so it says so.
            self.pause_queue(ctx).await?;
        }
        self.snapshot(true).await;
        self.deps.tiers.tier(TierEvent::Cooled {
            thread: self.me.clone(),
        });
        Ok(())
    }

    async fn store_images(&mut self, ctx: &Ctx, say: &Say) -> Result<(), ThreadError> {
        if say.images.is_empty() {
            return Ok(());
        }
        let cwd = self
            .state
            .created
            .as_ref()
            .map(|c| c.cwd.clone())
            .unwrap_or_default();
        let blobs = self
            .deps
            .store
            .blobs(&BlobSpace::Imported(cwd))
            .map_err(|e| ThreadError::State {
                addr: self.me.clone(),
                source: ThreadError::source_of(e),
            })?;
        let mut ev = pb::thread::ImagesEvent::default();
        for img in &say.images {
            let bytes = img.data.as_bytes();
            let hash = blobs.put(bytes).map_err(|e| ThreadError::State {
                addr: self.me.clone(),
                source: ThreadError::source_of(e),
            })?;
            ev.hashes.push(hash.0.to_vec());
            ev.media_types.push(img.media_type.clone());
        }
        self.append(ctx, tk::IMAGES, ev.encode_to_vec())
            .await
            .map_err(|e| ThreadError::State {
                addr: self.me.clone(),
                source: ThreadError::source_of(e),
            })
    }

    async fn on_create(
        &mut self,
        ctx: &Ctx,
        c: CreateThread,
        fork: Option<ForkOf>,
        from: &Address,
        grant: &Grant,
    ) -> Result<ThreadReply, ActorFault> {
        if self.state.created.is_some() {
            return Ok(ThreadReply::failed(&ThreadError::Exists {
                addr: self.me.clone(),
            }));
        }
        if ThreadKind::of(&self.me) != Some(c.kind) || c.chain.len() != self.me.depth() {
            return Ok(ThreadReply::failed(&ThreadError::BadMessage {
                addr: self.me.clone(),
                what: "kind or limits chain does not fit the address",
            }));
        }
        // Never trust the chain as sent (spec 8): check it against the
        // sender's verified grant before it is logged and minted from.
        let sender = self.deps.grants.verify_letter(grant);
        if let Err(e) = check_create(&self.me, &c.chain, c.mirrored, from, sender.as_ref()) {
            return Ok(ThreadReply::failed(&e));
        }
        let parent = if c.chain.len() > 1 {
            self.me.parent()
        } else {
            None
        };
        if fork.is_some() && (parent.is_some() || c.mirrored) {
            return Ok(ThreadReply::failed(&ThreadError::BadMessage {
                addr: self.me.clone(),
                what: "only a top-level thread can be a fork",
            }));
        }
        self.log_created(ctx, c, fork, parent).await
    }

    /// Logs `thread.created` for a create already checked, mints the
    /// thread's grant and tells the tiers. A new top-level thread starts on
    /// the user's default login of its backend.
    pub(crate) async fn log_created(
        &mut self,
        ctx: &Ctx,
        mut c: CreateThread,
        fork: Option<ForkOf>,
        parent: Option<Address>,
    ) -> Result<ThreadReply, ActorFault> {
        // Written out in full: another default later moves no thread. A
        // child or a fork comes with its login.
        if fork.is_none() && parent.is_none() && !c.mirrored && is_main(&c.backend) {
            c.backend = match self.default_login(&c.backend).await {
                Ok(login) => login,
                Err(e) => return Ok(ThreadReply::failed(&e)),
            };
        }
        let payload = match &fork {
            Some(of) => encode_fork(&c, &self.me, of),
            None => encode_created(&c, &self.me, parent.as_ref()),
        };
        let payload = match payload {
            Ok(p) => p,
            Err(e) => return Ok(ThreadReply::failed(&e)),
        };
        self.append(ctx, tk::CREATED, payload).await?;
        // On an added account from the start: a pick that comes later is
        // checked against it.
        let on = crate::route::Route::on_login(&c.backend, c.model.clone());
        if on.account.is_some() && !c.mirrored {
            self.follow(&on, c.mode.clone(), None);
        }
        self.grant_up(ctx);
        // A mirrored subagent has its parent's level: the parent told.
        if !c.mirrored
            && let Some(own) = c.chain.last()
        {
            self.tell_fell_back(ctx, own.isolation, None).await?;
        }
        self.deps.tiers.tier(TierEvent::Woke {
            thread: self.me.clone(),
            user_facing: !c.background,
        });
        Ok(ThreadReply::Created {
            thread: self.me.clone(),
        })
    }

    async fn on_say(
        &mut self,
        ctx: &Ctx,
        say: Say,
        cause: MsgId,
    ) -> Result<ThreadReply, ActorFault> {
        Ok(match self.say(ctx, say, cause, SendOrigin::Person).await? {
            Delivery::Refused(e) => ThreadReply::failed(&e),
            Delivery::Sent { .. } | Delivery::Queued { .. } => ThreadReply::Accepted,
        })
    }

    /// A message for the session from `origin`: sent now, or queued
    /// behind the running turn (or older queued messages). A plugin may
    /// hold it back as it goes: then it waits in the queue (`hooks.rs`).
    pub(crate) async fn say(
        &mut self,
        ctx: &Ctx,
        say: Say,
        cause: MsgId,
        origin: SendOrigin,
    ) -> Result<Delivery, ActorFault> {
        if let Some(refused) = self.say_checks() {
            return Ok(Delivery::Refused(refused));
        }
        // A turn runs, older messages wait, or a route waits to apply:
        // this one waits behind them.
        let route_waits = self.state.pending_route.is_some();
        if self.asked || !self.state.queue.is_empty() || route_waits {
            let id = match self.hold(ctx, say).await? {
                Ok(id) => id,
                Err(refused) => return Ok(Delivery::Refused(refused)),
            };
            if route_waits {
                self.held = true;
            } else if !self.asked {
                // A paused queue goes on: its first message goes now. One
                // that cannot go is put back (and told) by `send_next`;
                // this one stays queued either way.
                let _ = self.send_next(ctx, cause).await?;
            }
            return Ok(Delivery::Queued { id });
        }
        self.send_now(ctx, say, cause, origin).await
    }

    /// Sends a message at once, unless `prompt.before_send` holds it
    /// back: then it waits in the queue, paused.
    pub(crate) async fn send_now(
        &mut self,
        ctx: &Ctx,
        say: Say,
        cause: MsgId,
        origin: SendOrigin,
    ) -> Result<Delivery, ActorFault> {
        let (say, taint, chips) = match self.before_send(ctx, say, origin).await? {
            Sending::Go(say, taint, chips) => (say, taint, chips),
            Sending::Held(say) => return self.hold_back(ctx, say).await,
        };
        let sent = self.send_say(ctx, say, cause, origin, taint).await?;
        Ok(match sent {
            Err(e) => {
                self.chips_unsent(ctx, &chips).await?;
                Delivery::Refused(e)
            }
            Ok(()) => Delivery::Sent { seq: self.sent_seq },
        })
    }

    /// Queues a message a plugin held back. When it is the only one
    /// waiting, or the queue was paused already, the queue pauses, so it
    /// waits until the person sends it again. Else the messages before
    /// it still go: the queue runs the point again when it comes to this
    /// one, and pauses there if the plugin still holds it back.
    pub(crate) async fn hold_back(&mut self, ctx: &Ctx, say: Say) -> Result<Delivery, ActorFault> {
        let paused = self.state.queue.is_paused();
        let id = match self.hold(ctx, say).await? {
            Ok(id) => id,
            Err(refused) => return Ok(Delivery::Refused(refused)),
        };
        if paused || self.state.queue.len() <= 1 {
            self.pause_queue(ctx).await?;
        }
        Ok(Delivery::Queued { id })
    }

    /// Why this thread takes no message: it was never created, or it is a
    /// mirrored subagent its parent's CLI drives.
    pub(crate) fn say_checks(&self) -> Option<ThreadError> {
        let Some(created) = &self.state.created else {
            return Some(ThreadError::NotCreated {
                addr: self.me.clone(),
            });
        };
        if created.mirrored {
            let what = "a mirrored subagent is driven by its parent's CLI";
            return Some(ThreadError::BadMessage {
                addr: self.me.clone(),
                what,
            });
        }
        None
    }

    /// Sends a message to the session (heated first) and marks the turn
    /// asked for. The session logs it as `thread.user_message` before the
    /// CLI gets it; `sent_seq` is that entry (0 when it cannot be found).
    /// A message from anyone but a `turn.on_stop` hook starts the count
    /// of continues again. `taint` marks the entry: a message a plugin
    /// rewrote carries the plugin taint.
    pub(crate) async fn send_say(
        &mut self,
        ctx: &Ctx,
        say: Say,
        cause: MsgId,
        origin: SendOrigin,
        taint: Taint,
    ) -> Result<Result<(), ThreadError>, ActorFault> {
        self.sent_seq = 0;
        if let Err(e) = self.check_login(ctx).await? {
            return Ok(Err(e));
        }
        self.sync_state().await?;
        // Whom everything below is asked about.
        let person = self.deps.host.person(&self.state.login());
        self.leave_old_login(ctx).await?;
        let hands = !self.takes_command(&say.text) && self.hands_over(&self.state.login()).await?;
        if let Err(e) = self.may_send(hands).await {
            return Ok(Err(e));
        }
        self.relaunch_now(ctx).await?;
        // The chips go before the text; they go once the session has it.
        let (chips, text) = self.take_chips(&say.text);
        let mut say = Say { text, ..say };
        // A thread that moved to another native session owes it the
        // conversation (routes spec 7.2): the next message carries it as
        // a seed, and so does each one after it until a turn that had it
        // completes, as a turn can fail. A command would no longer be
        // one: it goes alone, and the next message brings the seed.
        let owed = self.state.handoff();
        let alone = owed && self.takes_command(&say.text);
        let mut seeding = None;
        if owed
            && !alone
            && let Some(route) = self.state.route().cloned()
        {
            let known = self.deps.follower.catalog().await;
            let manifest = self.deps.host.manifest(&route.backend);
            let target = known.target(&route.to_pb(), manifest.as_ref());
            // Step 1: go on in the earlier session only when what it
            // missed fits uncut. Else a new session takes the whole
            // history, so a full seed never lands in a session that holds
            // part of it.
            let resume = match self.state.handoff_since() {
                None => true,
                Some(since) => match self.history().await? {
                    Some(entries) => seed::delta_fits(&entries, &target, since),
                    None => return Ok(Err(self.unreadable())),
                },
            };
            seeding = Some((known, target, resume));
        }
        let resume = seeding.as_ref().is_none_or(|(_, _, resume)| *resume);
        // A session that went on from an earlier chat holds part of the
        // history: a full seed goes to a new one.
        if !resume && self.hot.is_some() && self.went_on {
            self.cool(ctx, "seed").await?;
        }
        let heated = self.hot.is_none();
        // The session file trial (routes spec 7.8): a full seed to a new
        // session may go as a chat file the CLI resumes.
        let delta = seeding.is_some() && resume && self.state.handoff_since().is_some();
        let mut filed = match &seeding {
            Some((_, target, _)) if heated && !delta => self.seed_file(target).await?,
            _ => None,
        };
        self.filed = filed.as_ref().map(|(id, _)| id.clone());
        let heat = self.heat(ctx, resume).await;
        self.filed = None;
        if let Err(e) = heat {
            if let Some((id, _)) = &filed {
                self.discard_file(id).await;
            }
            return Ok(Err(e));
        }
        if heated && self.deps.host.person(&self.state.login()) != person {
            self.cool(ctx, "account").await?;
            if let Some((id, _)) = &filed {
                self.discard_file(id).await;
            }
            return Ok(Err(self.login_changed()));
        }
        // Step 2: whether the session opened the chat a delta or a
        // session file needs.
        let opened = if heated && (delta || filed.is_some()) && self.went_on {
            self.opened().await
        } else {
            None
        };
        let mut seeded = None;
        if let Some((known, target, resume)) = seeding {
            // Step 3: the seed is built after the heat, so a resume that
            // did not open never leaves the new session with only a
            // delta. One that fails later (a CLI that says so only with
            // its first reply) leaves the seed due, and the next message
            // brings the whole history. It is built before this message's
            // images are logged, so they are not history.
            self.sync_state().await?;
            let resumed = resume && opened != Some(false);
            let since = self.state.handoff_since().filter(|_| resumed);
            let built = match filed.take() {
                // The CLI opened the file, or has not said it could not:
                // the history is in its chat. One that says so later
                // leaves the seed due (`Carries::File`).
                Some((_, file)) if opened != Some(false) => Some((file, Vec::new())),
                Some((id, _)) => {
                    // H7 wrote it and the CLI did not open it: it goes.
                    self.discard_file(&id).await;
                    self.build_seed(ctx, &known, &target, since).await?
                }
                None => self.build_seed(ctx, &known, &target, since).await?,
            };
            let Some((history, images)) = built else {
                return Ok(Err(self.unreadable()));
            };
            seeded = Some((history, images, since));
        }
        if let Err(e) = self.store_images(ctx, &say).await {
            return Ok(Err(e));
        }
        if let Some((history, mut images, since)) = seeded {
            // No account gets to read where the others' folders are.
            let history_text = self.deps.no_folders(history.text);
            say.text = format!("{history_text}{}", say.text);
            // The seed's images go before the person's own.
            images.append(&mut say.images);
            say.images = images;
            // Step 4: logged just before the message it goes with.
            self.append(ctx, tk::SEED_SENT, history.sent.encode_to_vec())
                .await?;
            self.returning |= since.is_some();
        } else if alone {
            self.log_carries(ctx, Carries::Nothing.as_str()).await?;
        }
        let before = (self.state.head_seq, self.state.head_hash);
        let input = Input::User {
            text: say.text,
            images: say.images,
        };
        if let Some(hot) = &self.hot
            && let Err(e) = hot.send_marked(input, Some(cause), taint.bits()).await
        {
            // No turn started, so the thread is not busy: a `Busy` sent
            // before the write would never be cleared (no `TurnEnded`).
            let unrecorded = matches!(e, EngineError::Unrecorded);
            let err = ThreadError::Session {
                addr: self.me.clone(),
                code: e.code(),
                source: ThreadError::source_of(e),
            };
            if self.user_message_after(before.0, before.1).await != 0 {
                self.log_carries(ctx, REFUSED).await?;
            }
            // It took nothing and runs nothing: end it, so that the next
            // message gets a new process.
            self.sync_state().await?;
            if !unrecorded && !self.asked && !self.state.turn_open {
                self.cool(ctx, "refused").await?;
                self.tell_lost(ctx).await?;
            }
            return Ok(Err(err));
        }
        self.sent_seq = self.user_message_after(before.0, before.1).await;
        self.chips_sent(ctx, &chips).await?;
        self.asked = true;
        if origin != SendOrigin::Continue {
            self.continues = 0;
        }
        self.deps.tiers.tier(TierEvent::Busy {
            thread: self.me.clone(),
            busy: true,
        });
        if alone {
            self.tell(ctx, COMMAND_ALONE.into()).await?;
        }
        self.tell_coverage(ctx).await?;
        Ok(Ok(()))
    }

    /// Before a message: whether the thread's login may still be used, and is
    /// the one the process has that runs. If not, the process stops, unless
    /// it is in the middle of something. Before anything else is asked: a
    /// removed account takes no agreement.
    pub(crate) async fn check_login(
        &mut self,
        ctx: &Ctx,
    ) -> Result<Result<(), ThreadError>, ActorFault> {
        let now = self.deps.host.login(&self.me, &self.state.login()).await;
        self.sync_state().await?;
        let Some(login) = self.hot.as_ref().map(|hot| hot.login()) else {
            return Ok(now.map(drop));
        };
        match &now {
            Ok(now) if *now == login => return Ok(Ok(())),
            Err(e) if !e.login_gone() => {}
            _ if self.at_rest() => self.cool(ctx, "account").await?,
            Ok(_) => {
                return Ok(Err(ThreadError::NotStopped {
                    addr: self.me.clone(),
                    why: self.old_login(),
                }));
            }
            Err(_) => {}
        }
        Ok(now.map(drop))
    }

    /// A message still waits for its turn: one that was sent into the turn
    /// before. If none begins soon, that turn took it along.
    pub(crate) fn waits(&self) -> bool {
        let soon = |over: Instant| over.elapsed() < FOLDED;
        self.hot.is_some() && !self.state.waiting.is_empty() && self.turn_over.is_none_or(soon)
    }

    /// Another person signed in on the thread's login (`h7 account login`),
    /// or the user accepted another folder for the main one (`h7 account
    /// main`), and the chat the thread would go on in is from before. It
    /// starts a new one, as `ThreadMsg::Fresh` does; then the conversation
    /// goes there as to any login that does not have it.
    pub(crate) async fn leave_old_login(&mut self, ctx: &Ctx) -> Result<(), ActorFault> {
        let on = self.state.login();
        let (Some(now), Some(created)) = (self.deps.host.person(&on), &self.state.created) else {
            return Ok(());
        };
        let chat = self.state.resume().is_some() || created.fork_session.is_some();
        if self.hot.is_some() || !chat || now == self.state.person {
            return Ok(());
        }
        self.start_over(ctx, crate::route::SERVER).await?;
        let text = format!(
            "{} has another login now, and this chat belongs to the one before. The thread \
             goes on in a new chat, and the first message there also sends the conversation \
             so far.",
            self.backend_name()
        );
        self.tell(ctx, text).await
    }

    /// Nothing runs in the process that a stop would cut off, or is waited
    /// for.
    fn at_rest(&self) -> bool {
        let subagent = |c: &ChildInfo| c.mirrored && c.done.is_none();
        !self.asked
            && !self.waits()
            && !self.state.turn_open
            && self.asks.is_empty()
            && !self.state.children.values().any(subagent)
    }

    /// The process has a login that is no longer the thread's: the account
    /// was removed, or somebody signs in again.
    fn login_over(&self) -> bool {
        let over = |hot: &dyn HotSession| !(self.deps.host).holds(&self.state.login(), hot.login());
        self.hot.as_deref().is_some_and(over)
    }

    /// Stops a process whose login is no longer the thread's; `false` while
    /// it goes on. A turn may end on the login it began on, unless the user
    /// removed the account: then it is interrupted, as `h7 account remove`
    /// said, and what still runs after [`LEAVE`] is cut off.
    async fn leave_login(&mut self, ctx: &Ctx) -> Result<bool, ActorFault> {
        if !self.login_over() {
            self.leaving = None;
            return Ok(false);
        }
        // The session tells of a turn's end before it logs it.
        self.sync_state().await?;
        if !self.at_rest() {
            if !self.deps.host.removed(&self.state.login()) {
                return Ok(false);
            }
            let Some(since) = self.leaving else {
                self.leaving = Some(Instant::now());
                if let Some(hot) = &self.hot
                    && let Err(e) = hot.send(Input::Interrupt, None).await
                {
                    self.notice(codes::THREAD_SESSION_FAILED, e.to_string());
                }
                return Ok(false);
            };
            if since.elapsed() < LEAVE {
                return Ok(false);
            }
            self.exited_unreported();
            self.deps.tiers.tier(TierEvent::Busy {
                thread: self.me.clone(),
                busy: false,
            });
        }
        let cut = self.leaving.take().is_some();
        self.cool(ctx, "account").await?;
        if cut {
            // What waits was meant for it as well.
            self.pause_queue(ctx).await?;
            let text = format!(
                "{} was removed, so what still ran on it was stopped.",
                self.backend_name()
            );
            self.tell(ctx, text).await?;
        }
        Ok(true)
    }

    /// Whether the session just heated with a resume opened that chat
    /// (routes spec 7.2 step 2). The main agent's `Started` says so, and
    /// a lost chat's notice says no. `None` when nothing says so within
    /// `open_wait`, or the session ends first. What is read here waits in
    /// `early` for the next drain.
    pub(crate) async fn opened(&mut self) -> Option<bool> {
        let deadline = tokio::time::Instant::now() + self.deps.open_wait;
        let rx = self.tap.as_mut()?;
        loop {
            let Ok(Some(ev)) = tokio::time::timeout_at(deadline, rx.recv()).await else {
                return None;
            };
            let said = match &ev {
                SessionEvent::Backend(BackendEvent { agent: None, body }) => match body {
                    EventBody::Started { resumed, .. } => Some(*resumed),
                    EventBody::Notice {
                        code: Some(code), ..
                    } if code.as_str() == SESSION_NOT_FOUND => Some(Some(false)),
                    _ => None,
                },
                SessionEvent::Exited { .. } => Some(None),
                SessionEvent::Backend(_) => None,
            };
            self.early.push_back(ev);
            if let Some(said) = said {
                return said;
            }
        }
    }

    /// The answer when the conversation a seed needs cannot be read.
    fn unreadable(&self) -> ThreadError {
        ThreadError::BadMessage {
            addr: self.me.clone(),
            what: "the conversation before this message cannot be read",
        }
    }

    /// The session file trial (routes spec 7.8): the whole history
    /// written as a new chat of `target`'s CLI, when the setting is on,
    /// the backend takes one and the history fits uncut. The chat's id and
    /// the seed to log (`kind = session_file`, no text). `None` on any
    /// error: the text seed goes.
    async fn seed_file(
        &self,
        target: &seed::Target,
    ) -> Result<Option<(String, seed::Seed)>, ActorFault> {
        let Some(files) = self.deps.session_files.clone() else {
            return Ok(None);
        };
        let route = target.route.clone();
        let Some(created) = &self.state.created else {
            return Ok(None);
        };
        if !files.takes(&route.backend) {
            return Ok(None);
        }
        let Some(entries) = self.history().await? else {
            return Ok(None);
        };
        if seed::plan(&entries, target, &[]) != seed::Plan::Fits {
            return Ok(None);
        }
        let mut items = seed::file::items(&entries, &route.backend);
        // No account gets to read where the others' folders are.
        for item in &mut items {
            let text = item.text_mut();
            *text = self.deps.no_folders(std::mem::take(text));
        }
        if !items.iter().any(|i| matches!(i, seed::file::Item::User(_))) {
            return Ok(None);
        }
        let sent = seed::file::sent(&entries, target, &items);
        let cwd = created.cwd.clone();
        let written = tokio::task::spawn_blocking(move || files.write(&route, &cwd, &items)).await;
        let why = match written {
            Ok(Ok(id)) => {
                let seed = seed::Seed {
                    text: String::new(),
                    images: Vec::new(),
                    sent,
                };
                return Ok(Some((id, seed)));
            }
            Ok(Err(why)) => why.to_string(),
            Err(e) => e.to_string(),
        };
        tracing::warn!(thread = %self.me, "a text seed goes: the session file was not written: {why}");
        Ok(None)
    }

    /// Removes the session file `id` this thread wrote and its CLI did
    /// not use, so it does not show as an empty chat in the CLI's list.
    async fn discard_file(&self, id: &str) {
        let (Some(files), Some(created)) = (self.deps.session_files.clone(), &self.state.created)
        else {
            return;
        };
        let cwd = created.cwd.clone();
        let id = id.to_owned();
        let _ = tokio::task::spawn_blocking(move || files.discard(&cwd, &id)).await;
    }

    /// The seed for the next message on `target` (routes spec 7.3): a
    /// delta of every entry after `since`, else the full history. A full
    /// seed that does not fit takes the latest summary whose tail fits,
    /// or a new one (8.3), logged first. The outgoing session has cooled
    /// by now, so its helper CLI or H7's cut writes it. Also the images
    /// it attaches. `None`: the log cannot be read.
    async fn build_seed(
        &mut self,
        ctx: &Ctx,
        known: &seed::Catalog,
        target: &seed::Target,
        since: Option<u64>,
    ) -> Result<Option<(seed::Seed, Vec<Image>)>, ActorFault> {
        let Some(mut entries) = self.history().await? else {
            return Ok(None);
        };
        let mut summary = None;
        if since.is_none() {
            let summaries = seed::summaries(&entries);
            match seed::plan(&entries, target, &summaries) {
                seed::Plan::Fits | seed::Plan::Capped => {}
                seed::Plan::WithSummary(at) => {
                    summary = summaries.into_iter().find(|s| s.seq == at);
                }
                seed::Plan::NeedsSummary { up_to } => {
                    // The route the thread moved away from.
                    let to = Route::of(&target.route);
                    let from = (self.state.routes.all().iter().rev())
                        .map(|r| r.route.clone())
                        .find(|r| !r.same_session(&to))
                        .unwrap_or(to);
                    let input = Summarize {
                        known,
                        from: &from,
                        target,
                        entries: &entries,
                        up_to,
                    };
                    self.summarize(ctx, &input, false).await?;
                    let Some(again) = self.history().await? else {
                        return Ok(None);
                    };
                    entries = again;
                    summary = seed::summaries(&entries).pop();
                }
            }
        }
        let blobs = self.image_blobs(target.images);
        if let Some(blobs) = &blobs {
            sized(blobs, &mut entries);
        }
        let label = |r: &seed::Route| known.label(r);
        let input = seed::Input {
            entries: &entries,
            target,
            since,
            summary: summary.as_ref(),
            label: &label,
        };
        let built = seed::render(&input).unwrap_or_else(|| empty_seed(&entries, target, since));
        let images = match &blobs {
            Some(blobs) => (built.images.iter())
                .filter_map(|i| image_of(blobs, i))
                .collect(),
            None => Vec::new(),
        };
        Ok(Some((built, images)))
    }

    /// Where `store_images` keeps the person's images, when the target
    /// takes images and the store opens it.
    fn image_blobs(&self, images: bool) -> Option<Arc<BlobStore>> {
        if !images {
            return None;
        }
        let cwd = self.state.created.as_ref()?.cwd.clone();
        self.deps.store.blobs(&BlobSpace::Imported(cwd)).ok()
    }

    async fn log_carries(&mut self, ctx: &Ctx, carries: &str) -> Result<(), ActorFault> {
        let ev = pb::thread::HandoffEvent {
            carries: carries.to_owned(),
        };
        self.append(ctx, tk::HANDOFF, ev.encode_to_vec()).await
    }

    /// Whether `text` is a command of the thread's backend.
    pub(crate) fn takes_command(&self, text: &str) -> bool {
        let manifest = self.deps.host.manifest(&self.state.login());
        is_command(text) && manifest.is_some_and(|m| m.capabilities.commands)
    }

    /// Says once that the backend's earlier chat is lost.
    async fn tell_lost(&mut self, ctx: &Ctx) -> Result<(), ActorFault> {
        if !self.state.handoff() {
            self.returning = false;
        }
        if !self.returning || self.state.handoff_since().is_some() {
            return Ok(());
        }
        self.returning = false;
        let name = self.backend_name();
        let text = format!(
            "{name} could not open its earlier chat. Your next message sends it the \
             conversation so far."
        );
        self.tell(ctx, text).await
    }

    /// The first `thread.user_message` entry after `(seq, hash)`: the one
    /// the session logged for the message it was just given. 0 when none
    /// is found (a store error is not the sender's failure).
    async fn user_message_after(&self, seq: u64, hash: Hash) -> u64 {
        use crate::kinds::backend::{USER_MESSAGE, stored};
        match self
            .deps
            .store
            .logs()
            .catch_up(&self.me, seq, hash, 64)
            .await
        {
            Ok(CatchUp::Entries { entries, .. }) => entries
                .iter()
                .find(|e| e.entry.kind == stored::USER_MESSAGE || e.entry.kind == USER_MESSAGE)
                .map_or(0, |e| e.entry.seq),
            _ => 0,
        }
    }

    /// A setting the session takes only at launch changed: between turns,
    /// stop it (its warm state kept) so the next heat resumes the same
    /// chat with the setting. Not while a turn or a mirrored subagent
    /// runs: stopping would kill it; the change waits for the next
    /// message after they end, and the person is told once (0.5's
    /// notices, word for word).
    async fn relaunch_now(&mut self, ctx: &Ctx) -> Result<(), ActorFault> {
        if !self.relaunch || self.hot.is_none() {
            self.relaunch = false;
            self.relaunch_told = false;
            return Ok(());
        }
        let subagents = self
            .state
            .children
            .values()
            .any(|c| c.mirrored && c.done.is_none());
        if self.state.turn_open {
            return Ok(());
        }
        if subagents {
            if !self.relaunch_told {
                self.relaunch_told = true;
                self.tell(
                    ctx,
                    "The new setting applies to the first message after the running agents \
                     finish."
                        .into(),
                )
                .await?;
            }
            return Ok(());
        }
        self.relaunch = false;
        self.relaunch_told = false;
        let name = self.backend_name();
        self.tell(ctx, format!("Restarting {name} for the new setting…"))
            .await?;
        self.cool(ctx, "setting").await
    }

    /// The thread's backend as people know it (its manifest's name).
    pub(crate) fn backend_name(&self) -> String {
        let id = &self.state.login();
        let manifest = self.deps.host.manifest(id);
        manifest.map_or_else(|| id.to_owned(), |m| m.backend.name)
    }

    /// Says so when `level` runs looser than asked (I2 as I1 in 0.6.0), so
    /// it never does silently: a warning in this thread's conversation
    /// (`thread.notice`, code `h7/isolation_fell_back`). About this thread
    /// itself (`child` is `None`) it also raises the coded notice, which
    /// the keeper records as a node notice and writes to server.log. The
    /// Warden's audit entries show the level each envelope ran at.
    pub(crate) async fn tell_fell_back(
        &mut self,
        ctx: &Ctx,
        level: Level,
        child: Option<&Address>,
    ) -> Result<(), ActorFault> {
        let Some(e) = level.enforce(Enforce::V0_6).filter(Effective::fell_back) else {
            return Ok(());
        };
        let who = match child {
            None => "this thread".to_owned(),
            Some(c) => format!("child {c}"),
        };
        let Some(text) = e.fell_back_text(&who) else {
            return Ok(());
        };
        let code = codes::ISOLATION_FELL_BACK;
        let next = codes::next_step(code);
        let ev = pb::thread::NoticeEvent {
            level: pb::thread::Level::Warn as i32,
            code: Some(problem::legacy_code(code).into()),
            text: text.clone(),
            cause: None,
            next: Some(next.into()),
            problem: Some(problem::notice_problem(
                code,
                &text,
                next,
                None,
                problem::FROM_SERVER,
            )),
        };
        self.append(
            ctx,
            crate::kinds::backend::stored::NOTICE,
            ev.encode_to_vec(),
        )
        .await?;
        if child.is_none() {
            self.notice(code, text);
        }
        Ok(())
    }

    /// Says once per thread that a guard cannot see every tool call
    /// (`h7/thread_hook_coverage`, plugin API v3 8.6): a plugin holds
    /// `tool.check`, and the backend the thread runs on lets H7 see only
    /// the calls it asks about. It is read again with each message, so a
    /// move to another backend is caught at the next message. The chain
    /// is the same on every backend: nothing registers again.
    pub(crate) async fn tell_coverage(&mut self, ctx: &Ctx) -> Result<(), ActorFault> {
        let backend = self.state.created.as_ref().map(|c| c.backend.clone());
        let Some(manifest) = backend.and_then(|b| self.deps.host.manifest(&b)) else {
            return Ok(());
        };
        let (guarded, told) = (self.deps.hooks.guarded(), self.state.coverage_told);
        if !coverage_gap(guarded, manifest.hooks.tool_check, told) {
            return Ok(());
        }
        let code = codes::THREAD_HOOK_COVERAGE;
        let text = format!(
            "tool.check sees only the tools {} asks about in this mode",
            manifest.backend.name
        );
        let next = codes::next_step(code);
        let ev = pb::thread::NoticeEvent {
            level: pb::thread::Level::Warn as i32,
            code: Some(problem::legacy_code(code).into()),
            text: text.clone(),
            cause: None,
            next: Some(next.into()),
            problem: Some(problem::notice_problem(
                code,
                &text,
                next,
                None,
                problem::FROM_SERVER,
            )),
        };
        self.append(
            ctx,
            crate::kinds::backend::stored::NOTICE,
            ev.encode_to_vec(),
        )
        .await?;
        self.notice(code, text);
        Ok(())
    }

    /// An info notice in the thread's conversation (`thread.notice`).
    pub(crate) async fn tell(&mut self, ctx: &Ctx, text: String) -> Result<(), ActorFault> {
        let ev = pb::thread::NoticeEvent {
            level: pb::thread::Level::Info as i32,
            code: None,
            text,
            cause: None,
            next: None,
            problem: None,
        };
        self.append(
            ctx,
            crate::kinds::backend::stored::NOTICE,
            ev.encode_to_vec(),
        )
        .await
    }

    /// The thread's log as the seed reads it, oldest first (routes spec
    /// 7.1). A fork's conversation begins in the thread it was forked
    /// from: those entries come first, at seq 0, so no seq of this log
    /// names them, and a cut never ends among them (`seed::plan`). Their
    /// summaries go: what they cover is counted in the parent's seqs.
    /// `None`: a log cannot be read.
    pub(crate) async fn history(&self) -> Result<Option<Vec<seed::Entry>>, ActorFault> {
        let Some((mut entries, mut parent)) = self.read_log(&self.me, u64::MAX).await? else {
            return Ok(None);
        };
        while let Some((thread, last)) = parent {
            // A fork is newer than its parent, so this ends.
            let Some((mut earlier, next)) = self.read_log(&thread, last).await? else {
                return Ok(None);
            };
            for e in &mut earlier {
                e.seq = 0;
                if matches!(e.body, seed::Body::Summary(_)) {
                    e.body = seed::Body::Other;
                }
            }
            earlier.append(&mut entries);
            entries = earlier;
            parent = next;
        }
        Ok(Some(entries))
    }

    /// The log of `thread` up to the entry `last`; `None` when there is
    /// no such log.
    async fn read_log(&self, thread: &Address, last: u64) -> Result<Option<LogPart>, ActorFault> {
        let cwd = self
            .state
            .created
            .as_ref()
            .map(|c| c.cwd.clone())
            .unwrap_or_default();
        let mut forked_from = None;
        let mut entries = Vec::new();
        let (mut seq, mut hash) = (0, h7_kernel::genesis_hash(thread));
        loop {
            let got = self
                .deps
                .store
                .logs()
                .catch_up(thread, seq, hash, 512)
                .await
                .map_err(|e| fault(codes::THREAD_STATE, e))?;
            let CatchUp::Entries { entries: got, more } = got else {
                return Ok(None);
            };
            for item in got.iter().take_while(|e| e.entry.seq <= last) {
                let payload = item.entry.payload.as_ref();
                if item.entry.kind == tk::CREATED
                    && let Ok(e) = pb::thread::CreatedEvent::decode(payload)
                {
                    let from = e.forked_from.and_then(|t| t.parse::<Address>().ok());
                    forked_from = from.zip(e.from_seq);
                }
                let kind = item.entry.kind.as_str();
                entries.push(seed::Entry::from_log(item.entry.seq, kind, payload, &cwd));
            }
            if let Some(end) = got.last() {
                (seq, hash) = (end.entry.seq, end.hash);
            }
            if !more || got.is_empty() || seq >= last {
                break;
            }
        }
        Ok((seq > 0).then_some((entries, forked_from)))
    }

    /// Reads the tap: turn ends charge budgets, exits go warm, asks go to
    /// the approval flow.
    pub(crate) async fn drain(&mut self, ctx: &Ctx) -> Result<(), ActorFault> {
        // Before the tap is read, so it runs even when the tap is empty.
        self.open_mirrored(ctx).await?;
        let mut events: Vec<SessionEvent> = self.early.drain(..).collect();
        if let Some(rx) = self.tap.as_mut() {
            while let Ok(ev) = rx.try_recv() {
                events.push(ev);
            }
        }
        if events.is_empty() {
            if !self.leave_login(ctx).await? {
                self.arm_drain(ctx);
            }
            return Ok(());
        }
        let mut failed = false;
        for ev in events {
            match ev {
                SessionEvent::Backend(BackendEvent { agent, body }) => {
                    failed |= matches!(&body, EventBody::TurnEnded { status, .. }
                        if agent.is_none() && *status == TurnStatus::Failed);
                    self.on_event(ctx, agent.map(|a| a.0), body).await?
                }
                SessionEvent::Exited {
                    expected,
                    stderr_tail,
                    ..
                } => {
                    if !expected {
                        self.notice(codes::THREAD_SESSION_FAILED, last_line(&stderr_tail));
                    }
                    failed |= !expected;
                    self.exited_unreported();
                    self.deps.tiers.tier(TierEvent::Busy {
                        thread: self.me.clone(),
                        busy: false,
                    });
                    self.cool(ctx, if expected { "exited" } else { "crashed" })
                        .await?;
                }
            }
        }
        self.sync_state().await?;
        self.tell_lost(ctx).await?;
        if failed {
            // The program's own error may not name the cause.
            let host = self.deps.host.clone();
            let why = host.not_writable(&self.me, &self.state.login()).await;
            if let Some(why) = why {
                self.tell(ctx, format!("{why}.")).await?;
            }
            self.tell_sign_in(ctx).await?;
        }
        if let Some(status) = self.turn_done.take() {
            self.report_done(ctx, status).await;
            self.turn_ended(ctx, status).await?;
        }
        self.snapshot(false).await;
        // Also here: a process that never falls silent must end too.
        if !self.leave_login(ctx).await? {
            self.arm_drain(ctx);
        }
        Ok(())
    }

    /// After a turn failed: how to sign in again, if the login is why. The
    /// provider's own error says so whatever its program says, as a login
    /// that was revoked elsewhere still looks saved.
    async fn tell_sign_in(&mut self, ctx: &Ctx) -> Result<(), ActorFault> {
        let refused = std::mem::take(&mut self.login_refused);
        let on = self.state.login();
        if !self.deps.host.has_accounts(&on) {
            return Ok(());
        }
        // Main can be paid in ways H7 does not see.
        let what = if refused {
            "was refused"
        } else if !is_main(&on) && self.deps.host.signed_in(&on).await == SignedIn::No {
            "is not there any more"
        } else {
            return Ok(());
        };
        let text = format!(
            "The login of {} {what}. Sign in again on the computer H7 runs on: h7 account \
             login {}",
            self.backend_name(),
            self.login_words(&on)
        );
        self.tell(ctx, text).await
    }

    pub(crate) async fn on_event(
        &mut self,
        ctx: &Ctx,
        agent: Option<String>,
        body: EventBody,
    ) -> Result<(), ActorFault> {
        match body {
            EventBody::Started { .. } if agent.is_none() => self.retell_pid(),
            EventBody::TurnStarted if agent.is_none() => {
                self.turn_text.clear();
                // The cap on pulled context is per turn.
                self.pulled = crate::context::Pulled::default();
                self.deps.tiers.tier(TierEvent::Busy {
                    thread: self.me.clone(),
                    busy: true,
                });
            }
            EventBody::TurnEnded {
                status,
                usage,
                context_window,
                ..
            } if agent.is_none() => {
                // The window the backend ran this turn with: the catalog
                // gives it to the model when nothing else names one.
                let route = self.state.route().cloned().or_else(|| {
                    let c = self.state.created.as_ref()?;
                    Some(Route::new(c.backend.clone(), c.model.clone()))
                });
                if let Some(route) = route.filter(|_| context_window > 0) {
                    self.deps.follower.window(&self.me, &route, context_window);
                }
                let tokens = usage.input_tokens.saturating_add(usage.output_tokens);
                if let Some(g) = &self.grant {
                    self.deps
                        .budgets
                        .record_tokens(&budget_chain(&g.verified), tokens);
                }
                if let Err(e) = self.deps.store.end_turn(&self.me).await {
                    self.notice(codes::STORE_TROUBLE, e.to_string());
                }
                self.deps.tiers.tier(TierEvent::Busy {
                    thread: self.me.clone(),
                    busy: false,
                });
                self.deps.tiers.tier(TierEvent::Active {
                    thread: self.me.clone(),
                });
                self.asked = false;
                self.login_refused &= status == TurnStatus::Failed;
                self.turn_over = Some(Instant::now());
                // A backend's answer about one of H7's tools is for a
                // call of this turn.
                self.h7_asked.clear();
                self.turn_done = Some(status);
            }
            EventBody::Notice {
                code: Some(code), ..
            } if agent.is_none() && code == LOGIN_REFUSED => self.login_refused = true,
            body @ (EventBody::ApprovalNeeded { .. }
            | EventBody::ToolPrecheck { .. }
            | EventBody::Question { .. }
            | EventBody::ApprovalCancelled { .. }) => {
                self.ask(ctx, agent, body).await?;
            }
            EventBody::Text { text } if agent.is_none() => {
                crate::hooks::keep_text(&mut self.turn_text, &text);
            }
            // The call ran: a later request is another call.
            EventBody::ToolResult { id, .. } => self.decided.end(&id),
            _ => {}
        }
        Ok(())
    }

    /// Approvals and questions go through the gate (`approve.rs`).
    pub(crate) async fn ask(
        &mut self,
        ctx: &Ctx,
        agent: Option<String>,
        body: EventBody,
    ) -> Result<(), ActorFault> {
        self.gate(ctx, agent, body).await
    }

    /// Open prompts die with the session (Decision 8).
    pub(crate) async fn cancel_asks(&mut self, ctx: &Ctx) -> Result<(), ActorFault> {
        self.cancel_open(ctx).await
    }

    /// A prompt's deadline passed: deny and close it.
    pub(crate) async fn on_prompt_timeout(
        &mut self,
        ctx: &Ctx,
        id: String,
    ) -> Result<(), ActorFault> {
        self.prompt_deadline(ctx, id).await
    }

    /// Spawns and finished children (`children.rs`); `from` is the
    /// letter's sender (only a child reports itself done).
    pub(crate) async fn on_children(
        &mut self,
        ctx: &Ctx,
        msg: ThreadMsg,
        from: &Address,
    ) -> Result<ThreadReply, ActorFault> {
        self.children_msg(ctx, msg, from).await
    }

    /// Bodies that are not thread messages: the thread service's calls
    /// served here (`calls.rs`), else prompt replies.
    pub(crate) async fn on_other(
        &mut self,
        ctx: &Ctx,
        letter: &Letter,
        body: Body,
    ) -> Result<Option<Body>, ActorFault> {
        if let Some(call) = crate::calls::served(&body) {
            return self.service_call(ctx, letter, call).await;
        }
        self.prompt_reply(ctx, letter, body).await
    }

    /// One thread message; an `Err` is a fault the kernel restarts on.
    async fn on_msg(
        &mut self,
        ctx: &Ctx,
        msg: ThreadMsg,
        letter: &Letter,
    ) -> Result<ThreadReply, ActorFault> {
        Ok(match msg {
            ThreadMsg::Create(c) => {
                self.on_create(ctx, c, None, &letter.from, &letter.grant)
                    .await?
            }
            ThreadMsg::Fork { create, of } => {
                self.on_create(ctx, create, Some(of), &letter.from, &letter.grant)
                    .await?
            }
            ThreadMsg::Say(s) => self.on_say(ctx, s, letter.trace()).await?,
            ThreadMsg::Interrupt | ThreadMsg::Cool | ThreadMsg::Fresh
                if self.state.created.is_none() =>
            {
                ThreadReply::failed(&ThreadError::NotCreated {
                    addr: self.me.clone(),
                })
            }
            ThreadMsg::Interrupt => {
                self.pause_queue(ctx).await?;
                if let Some(hot) = &self.hot
                    && let Err(e) = hot.send(Input::Interrupt, Some(letter.trace())).await
                {
                    self.notice(codes::THREAD_SESSION_FAILED, e.to_string());
                }
                ThreadReply::Accepted
            }
            ThreadMsg::Cool => {
                self.cool(ctx, "cooled").await?;
                // `false` when the stop failed or the thread never ran.
                ThreadReply::Cooled {
                    warm: self.warm.is_some(),
                }
            }
            ThreadMsg::Fresh => match self.go_fresh(ctx, Vec::new()).await? {
                Ok(()) => ThreadReply::Accepted,
                Err(why) => {
                    let (code, message) = self.refused(why);
                    ThreadReply::Failed { code, message }
                }
            },
            ThreadMsg::Status => ThreadReply::Info(self.state.info(&self.me)),
            msg @ (ThreadMsg::Spawn(_) | ThreadMsg::ChildDone(_)) => {
                self.on_children(ctx, msg, &letter.from).await?
            }
        })
    }
}

impl Behaviour for ThreadActor {
    fn start<'a>(&'a mut self, ctx: &'a Ctx) -> BoxFuture<'a, Result<(), ActorFault>> {
        Box::pin(async move {
            self.load_snapshot();
            self.sync_state().await?;
            self.grant_up(ctx);
            // Before the tier and the queue reset, so the turn's end is
            // logged while the log still says it ran.
            self.end_lost_turn(ctx).await?;
            self.cancel_asks(ctx).await?;
            // Before the entry that says so: until then it is known which
            // subagents the process had.
            self.end_mirrored(ctx).await?;
            if self.state.tier == crate::msg::Tier::Hot {
                self.set_tier(ctx, "warm", RESTART).await?;
            }
            self.drop_queued(ctx).await?;
            self.ask_children(ctx);
            // A restart sends nothing by itself (`queue.rs`).
            self.pause_queue(ctx).await?;
            // A route that waited applies now the thread is idle.
            self.settle_route(ctx).await?;
            // An address that was never created is no thread to count
            // (`on_create` signals `Woke` when it is created).
            if self.state.created.is_some() {
                self.deps.tiers.tier(TierEvent::Woke {
                    thread: self.me.clone(),
                    user_facing: self.user_facing(),
                });
            }
            Ok(())
        })
    }

    fn handle<'a>(
        &'a mut self,
        ctx: &'a Ctx,
        letter: Letter,
    ) -> BoxFuture<'a, Result<(), ActorFault>> {
        Box::pin(async move {
            self.handle_letter(ctx, letter).await?;
            // A route that waited applies once the thread is not busy.
            self.settle_route(ctx).await
        })
    }
}

impl ThreadActor {
    async fn handle_letter(&mut self, ctx: &Ctx, mut letter: Letter) -> Result<(), ActorFault> {
        let body = std::mem::replace(&mut letter.payload, Body::local(()));
        let body = match body.take::<SelfMsg>() {
            Ok(SelfMsg::Drain) => return self.drain(ctx).await,
            Ok(SelfMsg::PromptTimeout(id)) => return self.on_prompt_timeout(ctx, id).await,
            Err(body) => body,
        };
        // Answers to this thread's own sends (a child's `Create` and
        // `Say`, a parent's `ChildDone`): only a child's failure acts.
        if letter.kind == Kind::Reply {
            if let Some(pending) = letter.cause.and_then(|c| self.forks.remove(&c)) {
                self.fork_answered(ctx, pending, &letter.from, body);
                return Ok(());
            }
            return self.child_reply(ctx, &letter.from, body).await;
        }
        // The MCP endpoint's plugin tool calls (`tool_gate.rs`).
        let body = match body.take::<GateTool>() {
            Ok(call) => {
                let reply = self.gate_tool(ctx, call).await?;
                if letter.kind == Kind::Call
                    && let Err(e) = ctx.reply(&letter, Body::local(reply))
                {
                    tracing::warn!(thread = %self.me, error = %e, "thread reply not delivered");
                }
                return Ok(());
            }
            Err(body) => body,
        };
        // Context the agent fetches through H7's context tools
        // (`context.rs`): whether the turn has room, then the item.
        let body = match body.take::<crate::context::PullRoom>() {
            Ok(_) => {
                let reply = self.pull_room().await;
                if letter.kind == Kind::Call
                    && let Err(e) = ctx.reply(&letter, Body::local(reply))
                {
                    tracing::warn!(thread = %self.me, error = %e, "thread reply not delivered");
                }
                return Ok(());
            }
            Err(body) => body,
        };
        let body = match body.take::<crate::context::PullContext>() {
            Ok(pull) => {
                let reply = self.pull_context(ctx, pull).await?;
                if letter.kind == Kind::Call
                    && let Err(e) = ctx.reply(&letter, Body::local(reply))
                {
                    tracing::warn!(thread = %self.me, error = %e, "thread reply not delivered");
                }
                return Ok(());
            }
            Err(body) => body,
        };
        let reply = match body.take::<ThreadMsg>() {
            Ok(msg) => {
                // Use, not reads: a client polling `Status` must not
                // keep a thread at the head of the LRU (spec 7.3).
                let used = matches!(
                    msg,
                    ThreadMsg::Say(_)
                        | ThreadMsg::Create(_)
                        | ThreadMsg::Fork { .. }
                        | ThreadMsg::Interrupt
                );
                match self.on_msg(ctx, msg, &letter).await {
                    Ok(r) => {
                        // Only a created thread is in the tier book.
                        if used && self.state.created.is_some() {
                            self.deps.tiers.tier(TierEvent::Active {
                                thread: self.me.clone(),
                            });
                        }
                        Some(Body::local(r))
                    }
                    Err(fault) => {
                        // The kernel restarts the actor, but the caller
                        // still gets a coded answer, not a silence.
                        if letter.kind == Kind::Call {
                            let r = ThreadReply::Failed {
                                code: codes::THREAD_STATE,
                                message: fault.to_string(),
                            };
                            if let Err(e) = ctx.reply(&letter, Body::local(r)) {
                                tracing::warn!(thread = %self.me, error = %e, "thread reply not delivered");
                            }
                        }
                        return Err(fault);
                    }
                }
            }
            Err(body) => {
                let service = crate::calls::served(&body).is_some();
                match self.on_other(ctx, &letter, body).await {
                    Ok(reply) => reply,
                    Err(fault) => {
                        // As above: a full disk is no silence.
                        let answer = crate::calls::failed(rt::ServiceError::new(
                            codes::THREAD_STATE,
                            self.deps.no_folders(causes(&fault)),
                            codes::next_step(codes::THREAD_STATE),
                        ));
                        if let Some(answer) = answer.filter(|_| service)
                            && letter.kind == Kind::Call
                            && let Err(e) = ctx.reply(&letter, answer)
                        {
                            tracing::warn!(thread = %self.me, error = %e, "thread reply not delivered");
                        }
                        return Err(fault);
                    }
                }
            }
        };
        if let Some(reply) = reply
            && letter.kind == Kind::Call
            && let Err(e) = ctx.reply(&letter, reply)
        {
            tracing::warn!(thread = %self.me, error = %e, "thread reply not delivered");
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::{
        SNAPSHOT, SNAPSHOT_OLD, STDERR_NOTICE_CHARS, decode_snapshot, encode_snapshot, is_command,
        last_line,
    };

    #[test]
    fn a_snapshot_frame_round_trips() {
        let bytes = encode_snapshot(b"state", Some(b"warm")).unwrap();
        assert_eq!(bytes[0], SNAPSHOT);
        assert_eq!(
            decode_snapshot(&bytes),
            Some((Some(&b"state"[..]), Some(&b"warm"[..])))
        );
        // An old one: only its warm state is used.
        let mut old = bytes;
        for version in SNAPSHOT_OLD {
            old[0] = version;
            assert_eq!(decode_snapshot(&old), Some((None, Some(&b"warm"[..]))));
        }
        let bytes = encode_snapshot(b"state", None).unwrap();
        assert_eq!(decode_snapshot(&bytes), Some((Some(&b"state"[..]), None)));
        let bytes = encode_snapshot(b"", Some(b"warm")).unwrap();
        assert_eq!(
            decode_snapshot(&bytes),
            Some((Some(&b""[..]), Some(&b"warm"[..])))
        );
    }

    #[test]
    fn a_short_or_unknown_snapshot_frame_is_refused() {
        let good = encode_snapshot(b"state", Some(b"warm")).unwrap();
        assert_eq!(decode_snapshot(&[]), None, "empty");
        assert_eq!(decode_snapshot(&good[..3]), None, "cut in the length");
        assert_eq!(decode_snapshot(&good[..7]), None, "cut in the state");
        let mut next = good;
        next[0] = SNAPSHOT + 1;
        assert_eq!(decode_snapshot(&next), None, "unknown version");
    }

    #[test]
    fn only_a_slash_and_a_name_is_a_command() {
        for text in ["/compact", "/model opus", "/mcp__x \nmore"] {
            assert!(is_command(text), "{text}");
        }
        for text in [
            "",
            "/",
            "/ x",
            "hi /compact",
            "/usr/bin is missing",
            "//x",
            " /compact",
        ] {
            assert!(!is_command(text), "{text}");
        }
    }

    #[test]
    fn a_notice_carries_only_a_short_last_stderr_line() {
        assert_eq!(last_line("one\ntwo\n\n"), "two");
        assert_eq!(last_line(""), "");
        let long = "k".repeat(STDERR_NOTICE_CHARS + 50);
        let cut = last_line(&format!("first\n{long}"));
        assert_eq!(cut.chars().count(), STDERR_NOTICE_CHARS + 3);
        assert!(cut.ends_with("..."));
        let wide = "\u{e9}".repeat(STDERR_NOTICE_CHARS + 1);
        assert_eq!(last_line(&wide).chars().count(), STDERR_NOTICE_CHARS + 3);
    }
}
