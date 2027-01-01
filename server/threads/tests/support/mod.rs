#![allow(dead_code, clippy::unwrap_used, clippy::expect_used)]

//! Shared by the thread system's integration tests: a kernel over a real
//! store in a temp folder, a fake backend host, and recording sinks.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use bytes::Bytes;
use h7_backend_contract::{Approval, BackendEvent, EventBody, Precheck, TurnStatus};
use h7_backend_runtime::codec::{CodecError, EntryCodec};
use h7_backend_runtime::hot::Children;
use h7_backend_runtime::mirror::{MirrorState, RecordBody};
use h7_backend_runtime::warm::WarmState;
use h7_backend_runtime::{BoxFuture, EngineError, Input, RunEnd, SessionEvent, SessionStart};
use h7_config::{Isolation, Level};
use h7_identity::{KeyKind, Keypair, Limits, TrustedIssuers};
use h7_kernel::gate::Gate;
use h7_kernel::notice::{Notice, NoticeSink};
use h7_kernel::store::{ActorStore, NewEntry};
use h7_kernel::{
    ActorFault, AddrPattern, Address, Behaviour, Body, Ctx, Envelope, Factory, Kernel,
    KernelConfig, Kind, Letter, MsgId,
};
use h7_services_api::pb;
use h7_store::StoreConfig;
use h7_store::catchup::CatchUp;
use h7_store::store::Store;
use h7_threads::ThreadError;
use h7_threads::actor::{ThreadDeps, ThreadFactory, thread_pattern};
use h7_threads::grants::{NodeGrants, root_limits};
use h7_threads::msg::{CreateThread, ThreadKind, ThreadMsg, ThreadReply};
use h7_threads::session::{BackendState, HeatRequest, HotSession, SessionHost};
use h7_threads::signals::{TierEvent, TierSink};
use prost::Message as _;
use tokio::sync::mpsc;

pub fn a(s: &str) -> Address {
    s.parse().unwrap()
}

pub fn home() -> Address {
    Address::new("you", "laptop").unwrap()
}

pub fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs()
}

pub fn iso() -> Isolation {
    Isolation {
        default: Level::I0,
        swarm_workers: Level::I2,
        max: Level::I3,
    }
}

pub fn root_chain() -> Vec<Limits> {
    vec![Limits {
        token_budget: Some(1_000_000),
        concurrency: Some(2),
        ..root_limits("you", None, &iso(), now_secs()).unwrap()
    }]
}

pub fn create(title: &str) -> ThreadMsg {
    ThreadMsg::Create(CreateThread {
        kind: ThreadKind::Thread,
        title: title.into(),
        backend: "fake".into(),
        model: None,
        mode: None,
        cwd: std::env::temp_dir(),
        background: false,
        mirrored: false,
        chain: root_chain(),
        seen: Vec::new(),
    })
}

/// `create` with the root level's concurrency and isolation chosen
/// (Task 15's spawn tests).
pub fn create_with(title: &str, concurrency: Option<u32>, isolation: Level) -> ThreadMsg {
    let mut chain = root_chain();
    chain[0].concurrency = concurrency;
    chain[0].isolation = isolation;
    ThreadMsg::Create(CreateThread {
        kind: ThreadKind::Thread,
        title: title.into(),
        backend: "fake".into(),
        model: None,
        mode: None,
        cwd: std::env::temp_dir(),
        background: false,
        mirrored: false,
        chain,
        seen: Vec::new(),
    })
}

pub struct AllowAll;

impl<P> Gate<P> for AllowAll {
    fn admit(
        &self,
        env: Envelope<P>,
        _remote: Option<(u64, [u8; 32])>,
    ) -> Result<Envelope<P>, (&'static str, String)> {
        Ok(env)
    }
}

struct Inbox(mpsc::UnboundedSender<Letter>);

impl Behaviour for Inbox {
    fn start<'a>(&'a mut self, _ctx: &'a Ctx) -> BoxFuture<'a, Result<(), ActorFault>> {
        Box::pin(async { Ok(()) })
    }
    fn handle<'a>(
        &'a mut self,
        _ctx: &'a Ctx,
        letter: Letter,
    ) -> BoxFuture<'a, Result<(), ActorFault>> {
        let _ = self.0.send(letter);
        Box::pin(async { Ok(()) })
    }
}

#[derive(Default)]
pub struct RecTiers(pub Mutex<Vec<TierEvent>>);

impl TierSink for RecTiers {
    fn tier(&self, event: TierEvent) {
        self.0.lock().unwrap().push(event);
    }
}

impl RecTiers {
    pub fn has(&self, f: impl Fn(&TierEvent) -> bool) -> bool {
        self.0.lock().unwrap().iter().any(f)
    }
}

#[derive(Default)]
pub struct RecNotices(pub Mutex<Vec<Notice>>);

impl NoticeSink for RecNotices {
    fn notice(&self, notice: Notice) {
        self.0.lock().unwrap().push(notice);
    }
}

impl RecNotices {
    pub fn codes(&self) -> Vec<&'static str> {
        self.0.lock().unwrap().iter().map(|n| n.code).collect()
    }
}

/// What the fake backend saw.
#[derive(Default)]
pub struct Seen {
    pub heats: AtomicUsize,
    pub starts: Mutex<Vec<SessionStart>>,
    /// Whether each heat was given a warm state.
    pub warms: Mutex<Vec<bool>>,
    pub inputs: Mutex<Vec<String>>,
    /// The taint each message was sent with (`send_marked`), in order.
    pub taints: Mutex<Vec<u32>>,
    pub approvals: Mutex<Vec<(String, Approval)>>,
    /// The thread's answers to prechecks (Claude's `PreToolUse`).
    pub prechecks: Mutex<Vec<(String, Precheck)>>,
    /// The thread log's head seq when each approval reached the CLI.
    pub approval_heads: Mutex<Vec<u64>>,
    pub answers: Mutex<Vec<(String, std::collections::BTreeMap<String, String>)>>,
    pub stops: AtomicUsize,
    pub interrupts: AtomicUsize,
    /// Live settings a running session took: `model:<m>`, `mode:<m>`,
    /// `effort:<e>`.
    pub settings: Mutex<Vec<String>>,
    /// The model the backend reports it resolved, kept in the warm state.
    pub resolved: Mutex<Option<String>>,
}

/// A backend that answers each user message with one turn: it records
/// `turn_started` and `turn_ended` (Plan 6B's JSON shape) into the
/// thread's log and sends the same events on the tap. A message `ask:<tool>`
/// asks for approval of `<tool>` instead (request id `r1`); `pre:<tool>`
/// asks H7's hooks first, as Claude's `PreToolUse` does (request id `h1`,
/// the same call `tu1`), and an ask answer then asks for approval as
/// `ask:` does; `question`
/// asks a question (request id `q1`); `exit` makes the process exit;
/// `gone` makes the write itself fail (`EngineError::Gone`); `askcancel`
/// asks for `Bash` and takes the ask back; `askexit` asks for `Bash` and
/// then exits; `wait` starts a turn that runs until interrupted (an
/// interrupt ends it); `sub` opens the mirrored subagent `agent/x` (Plan 6B
/// `Children::opened`) and ends the turn; `failturn` ends its turn failed;
/// `say:<text>` answers `<text>` and ends the turn.
pub struct FakeHost {
    pub store: Arc<dyn ActorStore>,
    pub seen: Arc<Seen>,
    pub fail: std::sync::atomic::AtomicBool,
}

impl FakeHost {
    pub fn new(store: Arc<dyn ActorStore>) -> FakeHost {
        FakeHost {
            store,
            seen: Arc::new(Seen::default()),
            fail: std::sync::atomic::AtomicBool::new(false),
        }
    }
}

/// The manifest of a fake backend with `capabilities` (TOML lines) and
/// the modes `default` and `bypassPermissions` (bypass).
fn fake_manifest(id: &str, capabilities: &str) -> h7_backend_contract::BackendManifest {
    let text = format!(
        "[backend]\nid = \"{id}\"\nname = \"{id}\"\nkind = \"cli\"\nprotocol = \"fake\"\n\
         [capabilities]\n{capabilities}\n\
         [[modes]]\nid = \"default\"\nname = \"Default\"\n\
         [[modes]]\nid = \"bypassPermissions\"\nname = \"Bypass permissions\"\nbypass = true\n"
    );
    toml::from_str(&text).unwrap()
}

impl SessionHost for FakeHost {
    /// Every backend forks but `nofork`.
    fn can_fork(&self, backend: &str) -> bool {
        backend != "nofork"
    }

    /// `launch` takes its effort at launch (Claude), `turn` per turn
    /// (Codex), `noeffort` none; each switches model and mode live and
    /// takes `low` and `high`. `listed` lists the models `m1` and `m2`,
    /// takes a model only at launch and its effort per turn. `fake` and
    /// others: no manifest.
    fn manifest(&self, backend: &str) -> Option<h7_backend_contract::BackendManifest> {
        if backend == "listed" {
            let mut m = fake_manifest(
                backend,
                "mode_live = true\nefforts = [\"low\", \"high\"]\neffort = \"per-turn\"",
            );
            let model = |id: &str| -> h7_backend_contract::ModelSpec {
                toml::from_str(&format!(
                    "id = \"{id}\"\nname = \"{id}\"\ncontext = 1000\nmax_output = 100"
                ))
                .unwrap()
            };
            m.models = vec![model("m1"), model("m2")];
            return Some(m);
        }
        let live = "mode_live = true\nmodel_live = true\nefforts = [\"low\", \"high\"]";
        let effort = match backend {
            "launch" => "at-launch",
            "turn" => "per-turn",
            "noeffort" => "none",
            _ => return None,
        };
        Some(fake_manifest(
            backend,
            &format!("{live}\neffort = \"{effort}\""),
        ))
    }

    /// `offbackend` is off (with the 0.5 hint), `missing` is not here.
    fn backend_state(&self, backend: &str) -> BackendState {
        match backend {
            "offbackend" => BackendState::Off(
                "experimental: set enabled = true under [backends.offbackend] in config.toml"
                    .into(),
            ),
            "missing" => BackendState::Missing,
            _ => BackendState::On,
        }
    }

    fn heat(
        &self,
        req: HeatRequest,
    ) -> BoxFuture<'static, Result<Box<dyn HotSession>, ThreadError>> {
        self.seen.heats.fetch_add(1, Ordering::SeqCst);
        self.seen.starts.lock().unwrap().push(req.start.clone());
        self.seen.warms.lock().unwrap().push(req.warm.is_some());
        let fail = self.fail.load(Ordering::SeqCst);
        let session = FakeSession {
            store: self.store.clone(),
            seen: self.seen.clone(),
            thread: req.thread.clone(),
            start: req.start,
            children: req.children,
            tap: req.tap,
        };
        Box::pin(async move {
            if fail {
                return Err(ThreadError::Session {
                    addr: session.thread.clone(),
                    code: "h7/backend_spawn_failed",
                    source: ThreadError::source_of(std::io::Error::other("no such program")),
                });
            }
            Ok(Box::new(session) as Box<dyn HotSession>)
        })
    }
}

pub struct FakeSession {
    store: Arc<dyn ActorStore>,
    seen: Arc<Seen>,
    thread: Address,
    start: SessionStart,
    children: Arc<dyn Children>,
    tap: mpsc::Sender<SessionEvent>,
}

impl FakeSession {
    async fn record(&self, kind: &str, v: serde_json::Value) {
        let e = NewEntry::new(
            self.thread.clone(),
            kind,
            Bytes::from(serde_json::to_vec(&v).unwrap()),
        );
        self.store.append(&self.thread, &e).await.unwrap();
    }

    async fn emit(&self, body: EventBody) {
        let _ = self
            .tap
            .send(SessionEvent::Backend(BackendEvent { agent: None, body }))
            .await;
    }
}

impl HotSession for FakeSession {
    fn pid(&self) -> Option<u32> {
        Some(4242)
    }

    fn send_marked(
        &self,
        input: Input,
        cause: Option<MsgId>,
        taint: u32,
    ) -> BoxFuture<'_, Result<(), EngineError>> {
        if matches!(input, Input::User { .. }) {
            self.seen.taints.lock().unwrap().push(taint);
        }
        self.send(input, cause)
    }

    fn send(&self, input: Input, _cause: Option<MsgId>) -> BoxFuture<'_, Result<(), EngineError>> {
        Box::pin(async move {
            match input {
                Input::User { text, images } => {
                    self.seen.inputs.lock().unwrap().push(text.clone());
                    if text == "gone" || text.ends_with("</context>\n\ngone") {
                        // The write to the CLI fails: no turn starts. Chips
                        // go before the text.
                        return Err(EngineError::Gone);
                    }
                    // As Plan 6B's session does: the message is logged
                    // before the CLI reads it.
                    let said = h7_services_api::pb::thread::UserMessageEvent {
                        text: text.clone(),
                        images: u32::try_from(images.len()).unwrap(),
                    };
                    let e = NewEntry::new(
                        self.thread.clone(),
                        "thread.user_message",
                        Bytes::from(prost::Message::encode_to_vec(&said)),
                    );
                    self.store.append(&self.thread, &e).await.unwrap();
                    if text == "exit" {
                        let _ = self
                            .tap
                            .send(SessionEvent::Exited {
                                code: Some(1),
                                expected: false,
                                stderr_tail: "boom".into(),
                            })
                            .await;
                        return Ok(());
                    }
                    if text == "sub" {
                        let child = self.thread.child("agent", "x").unwrap();
                        self.children.opened(&child, &self.thread, false);
                        self.record(
                            "agent_started",
                            serde_json::json!({"record": "agent_started", "child": child.to_string(),
                                "parent": self.thread.to_string(), "kind": "agent", "description": "explore",
                                "subagent_type": null, "background": false, "implicit": false, "opaque": false}),
                        )
                        .await;
                        self.end_turn().await;
                        return Ok(());
                    }
                    self.record(
                        "turn_started",
                        serde_json::json!({"record": "event", "type": "turn_started"}),
                    )
                    .await;
                    self.emit(fake_turn_started()).await;
                    if let Some(tool) = text.strip_prefix("ask:") {
                        let input =
                            serde_json::json!({"command": "cargo test", "file_path": "src/a.rs"});
                        self.record(
                            "approval_needed",
                            serde_json::json!({"record": "event", "type": "approval_needed"}),
                        )
                        .await;
                        self.emit(EventBody::ApprovalNeeded {
                            request_id: "r1".into(),
                            tool: tool.into(),
                            input,
                            tool_use_id: Some("tu1".into()),
                        })
                        .await;
                        return Ok(());
                    }
                    if let Some(tool) = text.strip_prefix("pre:") {
                        self.emit(EventBody::ToolPrecheck {
                            request_id: "h1".into(),
                            tool: tool.into(),
                            input: serde_json::json!({"command": "cargo test", "file_path": "src/a.rs"}),
                            tool_use_id: Some("tu1".into()),
                        })
                        .await;
                        return Ok(());
                    }
                    if text == "askcancel" || text == "askexit" {
                        self.emit(EventBody::ApprovalNeeded {
                            request_id: "r1".into(),
                            tool: "Bash".into(),
                            input: serde_json::json!({"command": "cargo test"}),
                            tool_use_id: Some("tu1".into()),
                        })
                        .await;
                        if text == "askcancel" {
                            self.emit(EventBody::ApprovalCancelled {
                                request_id: "r1".into(),
                            })
                            .await;
                        } else {
                            let _ = self
                                .tap
                                .send(SessionEvent::Exited {
                                    code: Some(1),
                                    expected: false,
                                    stderr_tail: "boom".into(),
                                })
                                .await;
                        }
                        return Ok(());
                    }
                    if text == "wait" {
                        return Ok(());
                    }
                    if text == "failturn" {
                        self.end_turn_as("failed").await;
                        return Ok(());
                    }
                    if let Some(said) = text.strip_prefix("say:") {
                        self.emit(EventBody::Text { text: said.into() }).await;
                    }
                    if text == "question" {
                        self.record(
                            "question",
                            serde_json::json!({"record": "event", "type": "question"}),
                        )
                        .await;
                        self.emit(fake_question()).await;
                        return Ok(());
                    }
                    self.end_turn().await;
                }
                Input::Approval {
                    request_id,
                    approval,
                    ..
                } => {
                    let head = self.store.head(&self.thread).await.unwrap().seq;
                    self.seen.approval_heads.lock().unwrap().push(head);
                    self.seen
                        .approvals
                        .lock()
                        .unwrap()
                        .push((request_id, approval));
                    self.end_turn().await;
                }
                Input::Precheck {
                    request_id,
                    precheck,
                } => {
                    let ask = precheck == Precheck::Ask;
                    self.seen
                        .prechecks
                        .lock()
                        .unwrap()
                        .push((request_id, precheck));
                    if ask {
                        // As Claude does: it asks for approval of the call.
                        self.emit(EventBody::ApprovalNeeded {
                            request_id: "r1".into(),
                            tool: "Bash".into(),
                            input: serde_json::json!({"command": "cargo test", "file_path": "src/a.rs"}),
                            tool_use_id: Some("tu1".into()),
                        })
                        .await;
                    } else {
                        self.end_turn().await;
                    }
                }
                Input::SetModel { model } if model == "refused" => {
                    return Err(EngineError::Gone);
                }
                Input::SetModel { model } => {
                    self.seen
                        .settings
                        .lock()
                        .unwrap()
                        .push(format!("model:{model}"));
                }
                Input::SetMode { mode } => {
                    self.seen
                        .settings
                        .lock()
                        .unwrap()
                        .push(format!("mode:{mode}"));
                }
                Input::SetEffort { effort } => {
                    self.seen
                        .settings
                        .lock()
                        .unwrap()
                        .push(format!("effort:{effort}"));
                }
                Input::Answer {
                    request_id,
                    answers,
                } => {
                    self.seen
                        .answers
                        .lock()
                        .unwrap()
                        .push((request_id, answers));
                    self.end_turn().await;
                }
                Input::Interrupt => {
                    self.seen.interrupts.fetch_add(1, Ordering::SeqCst);
                    self.end_turn().await;
                }
                _ => {}
            }
            Ok(())
        })
    }

    fn stop(
        self: Box<Self>,
        _grace: Duration,
    ) -> BoxFuture<'static, Result<WarmState, ThreadError>> {
        self.seen.stops.fetch_add(1, Ordering::SeqCst);
        let end = RunEnd {
            session_id: Some("s-1".into()),
            model: self.seen.resolved.lock().unwrap().clone(),
            ..RunEnd::default()
        };
        let warm = WarmState::new(self.start.clone(), end, MirrorState::default(), 1);
        Box::pin(async move { Ok(warm) })
    }
}

impl FakeSession {
    async fn end_turn(&self) {
        self.end_turn_as("completed").await;
    }

    /// Ends the turn with `status` (`completed`, `failed`, `interrupted`).
    async fn end_turn_as(&self, status: &str) {
        let ended = serde_json::json!({"type": "turn_ended", "status": status,
            "usage": {"input_tokens": 100, "output_tokens": 20, "cache_read_tokens": 0, "cache_write_tokens": 0, "raw": null},
            "context_tokens": 0, "context_window": 0, "cost_usd": null, "duration_ms": 1});
        let mut record = ended.clone();
        record["record"] = serde_json::json!("event");
        self.record("turn_ended", record).await;
        self.emit(body(ended)).await;
    }
}

/// Builds the `TurnStarted`, `TurnEnded` and `Question` bodies from the
/// same JSON the recorder writes, so the test does not depend on the
/// contract's struct literals.
fn body(v: serde_json::Value) -> EventBody {
    serde_json::from_value(v).unwrap()
}

pub fn fake_turn_started() -> EventBody {
    body(serde_json::json!({"type": "turn_started"}))
}

pub fn fake_turn_ended() -> EventBody {
    body(
        serde_json::json!({"type": "turn_ended", "status": "completed",
        "usage": {"input_tokens": 100, "output_tokens": 20, "cache_read_tokens": 0, "cache_write_tokens": 0, "raw": null},
        "context_tokens": 0, "context_window": 0, "cost_usd": null, "duration_ms": 1}),
    )
}

pub fn fake_question() -> EventBody {
    body(
        serde_json::json!({"type": "question", "request_id": "q1", "input": {}, "tool_use_id": null,
        "questions": [{"question": "Which?", "header": "Pick", "multi_select": false,
                       "options": [{"label": "A", "description": ""}, {"label": "B", "description": ""}]}]}),
    )
}

pub fn turn_status_completed() -> TurnStatus {
    TurnStatus::Completed
}

pub struct Rig {
    pub kernel: Kernel,
    /// The test client's grant: a wide root token from the rig's node key,
    /// attached to every call (a `Create` needs a verified sender grant).
    pub grant: h7_kernel::Grant,
    pub store: Arc<Store>,
    pub host: Arc<FakeHost>,
    pub tiers: Arc<RecTiers>,
    pub notices: Arc<RecNotices>,
    pub deps: Arc<ThreadDeps>,
    pub replies: mpsc::UnboundedReceiver<Letter>,
    pub dir: tempfile::TempDir,
}

pub fn grants() -> Arc<NodeGrants> {
    let key = Keypair::from_seed(KeyKind::Node, &[9; 32]);
    let mut issuers = TrustedIssuers::new();
    issuers.trust(key.public());
    Arc::new(NodeGrants::new(key, issuers))
}

/// A wide grant for a test sender (what Plan 7's threads service holds).
pub fn client_grant(grants: &NodeGrants) -> h7_kernel::Grant {
    let wide = root_limits("you", None, &iso(), now_secs()).unwrap();
    let issued = grants.issue(&Rig::client(), &wide).unwrap();
    h7_kernel::Grant::Token(Bytes::from(issued.token.as_bytes().to_vec()))
}

/// A rig with the default deps, changed by `tweak` (Tasks 14 to 18 swap
/// in their own sinks and seams).
pub async fn rig_with(tweak: impl FnOnce(ThreadDeps) -> ThreadDeps) -> Rig {
    rig_over(|store| store, tweak).await
}

/// `rig_with` whose actors append through what `wrap` makes of the store.
pub async fn rig_over(
    wrap: impl FnOnce(Arc<dyn ActorStore>) -> Arc<dyn ActorStore>,
    tweak: impl FnOnce(ThreadDeps) -> ThreadDeps,
) -> Rig {
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(Store::open(StoreConfig::new(dir.path())).unwrap());
    let actor_store: Arc<dyn ActorStore> = Arc::new(store.logs().clone());
    let host = Arc::new(FakeHost::new(actor_store.clone()));
    let tiers = Arc::new(RecTiers::default());
    let notices = Arc::new(RecNotices::default());
    let deps = ThreadDeps::new(store.clone(), dir.path(), grants(), host.clone())
        .with_tiers(tiers.clone())
        .with_notices(notices.clone())
        .with_isolation(iso())
        .with_grace(Duration::from_millis(10))
        .with_open_wait(Duration::from_millis(100));
    let deps = Arc::new(tweak(deps));
    let grant = client_grant(&deps.grants);
    let kernel = Kernel::start(KernelConfig::new(wrap(actor_store), Arc::new(AllowAll))).unwrap();
    let factory: Arc<dyn Factory> = Arc::new(ThreadFactory::new(deps.clone()));
    kernel.register(thread_pattern(&home()), factory);
    let (tx, replies) = mpsc::unbounded_channel();
    let inbox: Arc<dyn Factory> =
        Arc::new(move |_a: &Address| -> Box<dyn Behaviour> { Box::new(Inbox(tx.clone())) });
    kernel.register(
        "h7://you/laptop/client/*".parse::<AddrPattern>().unwrap(),
        inbox.clone(),
    );
    // The gateway's prompt desk sends `prompt.reply` from here (Plan 8).
    kernel.register(
        "h7://you/laptop/gateway/*".parse::<AddrPattern>().unwrap(),
        inbox.clone(),
    );
    // The threads service calls `init` from here (`threads.create`).
    kernel.register(
        "h7://you/laptop/svc/*".parse::<AddrPattern>().unwrap(),
        inbox,
    );
    Rig {
        kernel,
        grant,
        store,
        host,
        tiers,
        notices,
        deps,
        replies,
        dir,
    }
}

pub async fn rig() -> Rig {
    rig_with(|d| d).await
}

impl Rig {
    pub fn client() -> Address {
        a("h7://you/laptop/client/test")
    }

    /// Sends `body` as a call and waits (at most 5 s) for the reply.
    pub async fn call_body(&mut self, to: &Address, body: Body) -> Body {
        let grant = self.grant.clone();
        self.call_body_as(to, body, grant).await
    }

    /// `call_body` with a chosen grant (tests of the create check).
    pub async fn call_body_as(
        &mut self,
        to: &Address,
        body: Body,
        grant: h7_kernel::Grant,
    ) -> Body {
        self.call_body_from(&Rig::client(), to, body, grant).await
    }

    /// `call_body_as` from a chosen sender (a client or the gateway).
    pub async fn call_body_from(
        &mut self,
        from: &Address,
        to: &Address,
        body: Body,
        grant: h7_kernel::Grant,
    ) -> Body {
        let mut env = Envelope::new(Kind::Call, from.clone(), to.clone(), body);
        env.grant = grant;
        self.kernel.router().send(env).unwrap();
        let letter = tokio::time::timeout(Duration::from_secs(5), self.replies.recv())
            .await
            .expect("a reply in time")
            .unwrap();
        assert_eq!(letter.kind, Kind::Reply);
        letter.payload
    }

    /// Sends `msg` as a call from `from` (a thread, so its reply goes
    /// there, not to the test). Follow with a `call` to the same thread to
    /// know it was handled.
    pub fn send_from(&self, from: &Address, to: &Address, msg: ThreadMsg) {
        let mut env = Envelope::new(Kind::Call, from.clone(), to.clone(), Body::local(msg));
        env.grant = self.grant.clone();
        self.kernel.router().send(env).unwrap();
    }

    pub async fn call(&mut self, to: &Address, msg: ThreadMsg) -> ThreadReply {
        self.call_body(to, Body::local(msg))
            .await
            .take::<ThreadReply>()
            .unwrap()
    }

    /// Polls `f` every 10 ms for up to 5 s.
    pub async fn until(&self, what: &str, f: impl Fn() -> bool) {
        for _ in 0..500 {
            if f() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("timed out waiting for {what}");
    }

    /// Every entry kind of a thread's log, oldest first.
    pub async fn kinds(&self, thread: &Address) -> Vec<String> {
        match self
            .store
            .logs()
            .catch_up(thread, 0, h7_kernel::genesis_hash(thread), 10_000)
            .await
            .unwrap()
        {
            CatchUp::Entries { entries, .. } => entries.into_iter().map(|e| e.entry.kind).collect(),
            other => panic!("unexpected {other:?}"),
        }
    }
}

/// The log's encoding of what a fake engine says and is told. The real
/// codec is beside the backends, which this crate must not name; its own
/// tests hold it to the schema.
pub struct SwapCodec;

impl EntryCodec for SwapCodec {
    fn encode(&self, body: &RecordBody) -> Result<Bytes, CodecError> {
        let bytes = match body {
            RecordBody::UserMessage { text, images } => pb::thread::UserMessageEvent {
                text: text.clone(),
                images: *images as u32,
            }
            .encode_to_vec(),
            RecordBody::Event(EventBody::Started { session_id, .. }) => {
                pb::thread::SessionStartedEvent {
                    session_id: session_id.clone(),
                    ..Default::default()
                }
                .encode_to_vec()
            }
            RecordBody::Event(EventBody::TurnStarted) => {
                pb::thread::TurnStartedEvent::default().encode_to_vec()
            }
            RecordBody::Event(EventBody::Text { text }) => pb::thread::TextEvent {
                text: text.clone(),
                ..Default::default()
            }
            .encode_to_vec(),
            RecordBody::Event(EventBody::TurnEnded { status, .. }) => pb::thread::TurnEndedEvent {
                status: match status {
                    TurnStatus::Completed => pb::thread::TurnStatus::Completed,
                    TurnStatus::Failed => pb::thread::TurnStatus::Failed,
                    TurnStatus::Interrupted => pb::thread::TurnStatus::Interrupted,
                } as i32,
                ..Default::default()
            }
            .encode_to_vec(),
            RecordBody::Event(EventBody::Notice { text, code, .. }) => pb::thread::NoticeEvent {
                text: text.clone(),
                code: code.clone(),
                ..Default::default()
            }
            .encode_to_vec(),
            other => panic!("no fake engine says {other:?}"),
        };
        Ok(Bytes::from(bytes))
    }

    fn kind(&self, record_kind: &'static str) -> String {
        format!("thread.{record_kind}")
    }
}
