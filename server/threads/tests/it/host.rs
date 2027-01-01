#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::error::Error as _;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use h7_backend_contract::{Backend, BackendManifest, ParserOptions, Reach, StreamParser};
use h7_backend_runtime::hot::NoChildren;
use h7_backend_runtime::mirror::kinds as m;
use h7_backend_runtime::testing::{JsonCodec, MemStore};
use h7_backend_runtime::{
    BoxFuture, CliBackend, CliDriver, DriverError, Engine, EngineError, Input, McpServer, NoTaint,
    RunEnd, SessionEvent, SessionStart, TaintPolicy,
};
use h7_kernel::Address;
use h7_threads::host::{ADOPT_SEND_TIMEOUT, BackendHost, CliFactory, EngineFactory, McpSessions};
use h7_threads::kinds::backend;
use h7_threads::pool::{PoolConfig, PoolKey, Prestarted, ProcessPool};
use h7_threads::session::{HeatRequest, SessionHost};
use h7_threads::{ThreadError, codes};
use h7_warden::Vault;
use tokio::sync::mpsc;

fn manifest(model_live: bool) -> BackendManifest {
    BackendManifest::parse(&format!(
        "[backend]\nid = \"fake\"\nname = \"Fake\"\nkind = \"cli\"\nprotocol = \"fake-json\"\n\n[capabilities]\nresume = true\nmodel_live = {model_live}\n"
    ))
    .unwrap()
}

/// A CLI backend that takes its effort on every turn.
fn per_turn_manifest() -> BackendManifest {
    BackendManifest::parse(
        "[backend]\nid = \"fake\"\nname = \"Fake\"\nkind = \"cli\"\nprotocol = \"fake-json\"\n\n[capabilities]\nresume = true\neffort = \"per-turn\"\n",
    )
    .unwrap()
}

/// An API backend: it runs no process, so it is never pooled.
fn api_manifest() -> BackendManifest {
    BackendManifest::parse(
        "[backend]\nid = \"fake\"\nname = \"Fake\"\nkind = \"api\"\nprotocol = \"fake-json\"\n\n[capabilities]\nmodel_live = true\n\n[[models]]\nid = \"m1\"\nname = \"M1\"\ncontext = 1000\nmax_output = 100\n",
    )
    .unwrap()
}

/// How a fake process answers `send`.
const ACCEPTS: u8 = 0;
/// Every `send` fails, like a pooled CLI that refuses a setting.
const REFUSES: u8 = 1;
/// No `send` ever finishes, like a live but wedged process.
const HANGS: u8 = 2;

/// Records every input. Holds the sender of its event channel so the
/// session's pump ends when the engine stops (dropping the sender), as a
/// real process's reader does.
struct FakeEngine {
    inputs: Arc<Mutex<Vec<String>>>,
    _events: Option<mpsc::Sender<SessionEvent>>,
    answer: u8,
}

impl Engine for FakeEngine {
    fn send(&self, input: Input) -> BoxFuture<'_, Result<(), EngineError>> {
        match self.answer {
            REFUSES => {
                return Box::pin(async {
                    Err(EngineError::Driver(DriverError::Unsupported("a setting")))
                });
            }
            HANGS => return Box::pin(std::future::pending()),
            _ => {}
        }
        let line = match input {
            Input::User { text, .. } => format!("user:{text}"),
            Input::SetModel { model } => format!("model:{model}"),
            Input::SetMode { mode } => format!("mode:{mode}"),
            Input::SetEffort { effort } => format!("effort:{effort}"),
            other => format!("{other:?}"),
        };
        self.inputs.lock().unwrap().push(line);
        Box::pin(async { Ok(()) })
    }

    fn stop(self: Box<Self>, _grace: Duration) -> BoxFuture<'static, RunEnd> {
        Box::pin(async { RunEnd::default() })
    }
}

struct FakeFactory {
    manifest: BackendManifest,
    starts: AtomicUsize,
    inputs: Arc<Mutex<Vec<String>>>,
    /// When set, the next started process has already ended (its event
    /// channel is closed), like a pooled CLI that died while idle.
    dead_next: AtomicBool,
    /// How the next started process answers `send` (`ACCEPTS` after it).
    answer_next: AtomicU8,
    /// The MCP endpoint each start named, in order.
    mcp_seen: Mutex<Vec<Option<McpServer>>>,
}

impl FakeFactory {
    fn new(model_live: bool) -> Arc<FakeFactory> {
        FakeFactory::with_manifest(manifest(model_live))
    }

    fn with_manifest(manifest: BackendManifest) -> Arc<FakeFactory> {
        Arc::new(FakeFactory {
            manifest,
            starts: AtomicUsize::new(0),
            inputs: Arc::default(),
            dead_next: AtomicBool::new(false),
            answer_next: AtomicU8::new(ACCEPTS),
            mcp_seen: Mutex::default(),
        })
    }
}

impl EngineFactory for FakeFactory {
    fn manifest(&self) -> &BackendManifest {
        &self.manifest
    }

    fn taint(&self) -> Arc<dyn TaintPolicy> {
        Arc::new(NoTaint)
    }

    fn start(&self, start: &SessionStart) -> BoxFuture<'static, Result<Prestarted, ThreadError>> {
        self.starts.fetch_add(1, Ordering::SeqCst);
        self.mcp_seen.lock().unwrap().push(start.mcp.clone());
        let inputs = self.inputs.clone();
        let dead = self.dead_next.swap(false, Ordering::SeqCst);
        let answer = self.answer_next.swap(ACCEPTS, Ordering::SeqCst);
        Box::pin(async move {
            let (tx, events) = mpsc::channel::<SessionEvent>(16);
            Ok(Prestarted {
                engine: Box::new(FakeEngine {
                    inputs,
                    _events: (!dead).then_some(tx),
                    answer,
                }),
                events,
                pid: Some(7),
                paid_by: Vec::new(),
            })
        })
    }
}

fn thread() -> Address {
    "h7://you/laptop/thread/1".parse().unwrap()
}

fn request(start: SessionStart, fresh: bool) -> (HeatRequest, mpsc::Receiver<SessionEvent>) {
    let (tap, rx) = mpsc::channel(16);
    (
        HeatRequest {
            thread: thread(),
            start,
            warm: None,
            fresh,
            children: Arc::new(NoChildren),
            tap,
            shield: None,
        },
        rx,
    )
}

fn start(model: Option<&str>) -> SessionStart {
    let mut s = SessionStart::new("fake", std::env::temp_dir());
    s.model = model.map(str::to_owned);
    s
}

#[tokio::test]
async fn heat_runs_the_named_backend_and_records_inputs() {
    let store = Arc::new(MemStore::default());
    let factory = FakeFactory::new(false);
    let host = BackendHost::new(store.clone(), Arc::new(JsonCodec)).with_backend(factory.clone());
    assert_eq!(host.backends(), ["fake"]);
    let (req, _tap) = request(start(None), true);
    let hot = host.heat(req).await.unwrap();
    assert_eq!(hot.pid(), Some(7));
    hot.send(
        Input::User {
            text: "hi".into(),
            images: vec![],
        },
        None,
    )
    .await
    .unwrap();
    assert_eq!(factory.inputs.lock().unwrap().as_slice(), ["user:hi"]);
    assert!(
        store
            .kinds(&thread())
            .contains(&m::USER_MESSAGE.to_string())
    );
    hot.stop(Duration::from_millis(10)).await.unwrap();
}

#[tokio::test]
async fn an_unknown_backend_fails_with_a_code() {
    let host = BackendHost::new(Arc::new(MemStore::default()), Arc::new(JsonCodec));
    let (req, _tap) = request(start(None), true);
    let Err(e) = host.heat(req).await else {
        panic!("no backend")
    };
    assert_eq!(e.code(), codes::THREAD_SESSION_FAILED);
}

#[tokio::test]
async fn an_off_backend_fails_with_how_to_turn_it_on() {
    let why = "experimental: set enabled = true under [backends.fake] in config.toml";
    let host = BackendHost::new(Arc::new(MemStore::default()), Arc::new(JsonCodec))
        .with_off_backend("fake", why);
    assert!(host.backends().is_empty());
    let (req, _tap) = request(start(None), true);
    let Err(e) = host.heat(req).await else {
        panic!("the backend is off")
    };
    assert_eq!(e.code(), codes::THREAD_SESSION_FAILED);
    assert!(chain(&e).contains(why), "{}", chain(&e));
    assert!(!chain(&e).contains("installed"), "{}", chain(&e));
}

fn pooled(factory: &Arc<FakeFactory>) -> (BackendHost, Arc<ProcessPool>) {
    let host = BackendHost::new(Arc::new(MemStore::default()), Arc::new(JsonCodec))
        .with_backend(factory.clone());
    let pool = Arc::new(ProcessPool::new(PoolConfig::default(), host.prestarter()));
    (host.with_pool(pool.clone()), pool)
}

fn key() -> PoolKey {
    PoolKey {
        backend: "fake".into(),
        cwd: std::env::temp_dir(),
        login: Default::default(),
    }
}

#[tokio::test]
async fn a_fresh_start_takes_a_pooled_process_and_sets_its_model() {
    let factory = FakeFactory::new(true);
    let (host, pool) = pooled(&factory);
    pool.want(&key());
    pool.refill().await;
    assert_eq!(factory.starts.load(Ordering::SeqCst), 1);
    let (req, _tap) = request(start(Some("opus")), true);
    let _hot = host.heat(req).await.unwrap();
    assert_eq!(
        factory.starts.load(Ordering::SeqCst),
        1,
        "no second process"
    );
    assert_eq!(pool.stats().taken, 1);
    assert_eq!(factory.inputs.lock().unwrap().as_slice(), ["model:opus"]);
}

#[tokio::test]
async fn resumes_and_fixed_models_start_their_own_process() {
    let factory = FakeFactory::new(false);
    let (host, pool) = pooled(&factory);
    pool.want(&key());
    pool.refill().await;
    let (req, _tap) = request(start(Some("opus")), true);
    let _a = host.heat(req).await.unwrap();
    let mut resumed = start(None);
    resumed.resume = Some("s1".into());
    let (req, _tap2) = request(resumed, false);
    let _b = host.heat(req).await.unwrap();
    assert_eq!(
        factory.starts.load(Ordering::SeqCst),
        3,
        "the pooled process stays for a fresh start it can serve"
    );
    assert_eq!(pool.stats().taken, 0);
}

#[tokio::test]
async fn a_start_with_an_effort_or_context_starts_its_own_process() {
    let factory = FakeFactory::new(true);
    let (host, pool) = pooled(&factory);
    pool.want(&key());
    pool.refill().await;
    let mut effort = start(None);
    effort.effort = Some("high".into());
    let (req, _tap) = request(effort, true);
    let _a = host.heat(req).await.unwrap();
    let mut context = start(None);
    context.context_tokens = 1000;
    let (req, _tap2) = request(context, true);
    let _b = host.heat(req).await.unwrap();
    assert_eq!(pool.stats().taken, 0, "a pooled process has no effort set");
    assert_eq!(factory.starts.load(Ordering::SeqCst), 3);
}

#[tokio::test]
async fn a_dead_pooled_process_is_skipped() {
    let factory = FakeFactory::new(true);
    let (host, pool) = pooled(&factory);
    factory.dead_next.store(true, Ordering::SeqCst);
    pool.want(&key());
    pool.refill().await;
    let (req, _tap) = request(start(Some("opus")), true);
    let hot = host.heat(req).await.unwrap();
    assert_eq!(pool.stats().taken, 1);
    assert_eq!(
        factory.starts.load(Ordering::SeqCst),
        2,
        "the host starts its own process"
    );
    hot.send(
        Input::User {
            text: "hi".into(),
            images: vec![],
        },
        None,
    )
    .await
    .unwrap();
    let inputs = factory.inputs.lock().unwrap().clone();
    assert_eq!(
        inputs,
        ["user:hi"],
        "a model is set only on a pooled process"
    );
}

/// A CLI backend whose driver always refuses: a start that reaches the
/// driver has passed the version check.
struct DriverlessCli(BackendManifest);

impl Backend for DriverlessCli {
    fn manifest(&self) -> &BackendManifest {
        &self.0
    }

    fn parser(&self, _options: &ParserOptions) -> Option<Box<dyn StreamParser>> {
        None
    }
}

impl CliBackend for DriverlessCli {
    fn driver(&self, _start: &SessionStart) -> Result<Box<dyn CliDriver>, DriverError> {
        Err(DriverError::Unsupported("a driver"))
    }
}

/// Not a real test: the "CLI" the detect tests run. This test binary,
/// started with `HELPER_ARGS`, prints a version like a CLI does. It stays
/// out of the pull request gate as every ignored test does; the nightly
/// runs it too, and it passes there.
#[test]
#[ignore = "nightly"]
fn helper_prints_version() {
    println!("fake 9.9.9");
}

const HELPER_ARGS: &str =
    "[\"--exact\", \"host::helper_prints_version\", \"--nocapture\", \"--include-ignored\"]";

/// A CLI factory whose installed program is `program` (missing unless a
/// start names this test binary) and whose version check runs the helper.
fn cli_factory(program: &str, min_version: Option<&str>) -> CliFactory {
    let min = min_version
        .map(|v| format!("min_version = \"{v}\"\n"))
        .unwrap_or_default();
    let manifest = BackendManifest::parse(&format!(
        "[backend]\nid = \"missing\"\nname = \"Missing\"\nkind = \"cli\"\nprotocol = \"fake-json\"\n\n[install]\nprogram = \"{program}\"\nversion_args = {HELPER_ARGS}\nhint = \"install the fake CLI\"\n{min}"
    ))
    .unwrap();
    CliFactory::new(Arc::new(DriverlessCli(manifest)), Arc::new(Vault::new()))
}

fn missing_program() -> String {
    format!("h7-no-such-cli-{}", std::process::id())
}

/// The text of the error's whole source chain.
fn chain(e: &ThreadError) -> String {
    let mut text = e.to_string();
    let mut next = e.source();
    while let Some(s) = next {
        text.push_str(": ");
        text.push_str(&s.to_string());
        next = s.source();
    }
    text
}

#[tokio::test]
async fn a_missing_cli_is_checked_again_on_the_next_start() {
    let factory = cli_factory(&missing_program(), None);
    let missing = SessionStart::new("missing", std::env::temp_dir());
    let Err(e) = factory.start(&missing).await else {
        panic!("the CLI is not installed")
    };
    assert_eq!(e.code(), "h7/backend_spawn_failed");
    assert!(chain(&e).contains("install the fake CLI"), "{}", chain(&e));

    // The person installs the CLI: the next start checks again and passes.
    let mut installed = missing.clone();
    installed.program = Some(std::env::current_exe().unwrap());
    let Err(e) = factory.start(&installed).await else {
        panic!("the fake driver refuses")
    };
    assert_eq!(
        e.code(),
        "h7/backend_input_refused",
        "detect passed, so the start reached the driver: {}",
        chain(&e)
    );

    // A passed check is kept: the next start does not run it again.
    let Err(e) = factory.start(&missing).await else {
        panic!("the fake driver refuses")
    };
    assert_eq!(e.code(), "h7/backend_input_refused", "{}", chain(&e));
}

#[tokio::test]
async fn a_too_old_cli_is_refused_with_its_install_hint() {
    let factory = cli_factory(&missing_program(), Some("10.0.0"));
    let mut start = SessionStart::new("missing", std::env::temp_dir());
    start.program = Some(std::env::current_exe().unwrap());
    let Err(e) = factory.start(&start).await else {
        panic!("9.9.9 is older than 10.0.0")
    };
    assert_eq!(e.code(), "h7/backend_version");
    let text = chain(&e);
    assert!(text.contains("9.9.9"), "{text}");
    assert!(text.contains("next: install the fake CLI"), "{text}");
}

#[tokio::test]
async fn an_api_backend_never_uses_the_process_pool() {
    let factory = FakeFactory::with_manifest(api_manifest());
    let (host, pool) = pooled(&factory);
    let (req, _tap) = request(start(Some("m1")), true);
    let _hot = host.heat(req).await.unwrap();
    let stats = pool.stats();
    assert_eq!(stats.wanted, 0, "an API agent needs no process");
    assert_eq!(stats.taken, 0);
    // The pool cannot be made to start one either.
    pool.want(&key());
    let errors = pool.refill().await;
    assert_eq!(errors.len(), 1);
    assert_eq!(errors[0].code(), codes::THREAD_SESSION_FAILED);
    assert_eq!(pool.stats().ready, 0);
    assert_eq!(
        factory.starts.load(Ordering::SeqCst),
        1,
        "only the thread's own start"
    );
}

#[tokio::test]
async fn a_pooled_process_that_refuses_a_setting_is_replaced() {
    let factory = FakeFactory::new(true);
    let (host, pool) = pooled(&factory);
    factory.answer_next.store(REFUSES, Ordering::SeqCst);
    pool.want(&key());
    pool.refill().await;
    let (req, _tap) = request(start(Some("opus")), true);
    let hot = host.heat(req).await.unwrap();
    assert_eq!(pool.stats().taken, 1);
    assert_eq!(
        factory.starts.load(Ordering::SeqCst),
        2,
        "the host starts its own process"
    );
    hot.send(
        Input::User {
            text: "hi".into(),
            images: vec![],
        },
        None,
    )
    .await
    .unwrap();
    assert_eq!(factory.inputs.lock().unwrap().as_slice(), ["user:hi"]);
}

#[tokio::test(start_paused = true)]
async fn a_wedged_pooled_process_is_replaced_after_a_timeout() {
    let factory = FakeFactory::new(true);
    let (host, pool) = pooled(&factory);
    factory.answer_next.store(HANGS, Ordering::SeqCst);
    pool.want(&key());
    pool.refill().await;
    let began = tokio::time::Instant::now();
    let (req, _tap) = request(start(Some("opus")), true);
    let _hot = host.heat(req).await.unwrap();
    assert!(began.elapsed() >= ADOPT_SEND_TIMEOUT);
    assert_eq!(pool.stats().taken, 1);
    assert_eq!(
        factory.starts.load(Ordering::SeqCst),
        2,
        "the host starts its own process"
    );
}

#[tokio::test]
async fn a_per_turn_effort_is_sent_to_a_pooled_process() {
    let factory = FakeFactory::with_manifest(per_turn_manifest());
    let (host, pool) = pooled(&factory);
    pool.want(&key());
    pool.refill().await;
    let mut s = start(None);
    s.effort = Some("high".into());
    let (req, _tap) = request(s, true);
    let _hot = host.heat(req).await.unwrap();
    assert_eq!(pool.stats().taken, 1);
    assert_eq!(
        factory.starts.load(Ordering::SeqCst),
        1,
        "no second process"
    );
    assert_eq!(factory.inputs.lock().unwrap().as_slice(), ["effort:high"]);
}

#[tokio::test]
async fn fresh_starts_ask_the_pool_for_their_folder_and_resumes_do_not() {
    let factory = FakeFactory::new(false);
    let (host, pool) = pooled(&factory);
    let mut resumed = start(None);
    resumed.resume = Some("s1".into());
    let (req, _tap) = request(resumed, false);
    let _a = host.heat(req).await.unwrap();
    assert_eq!(
        pool.stats().wanted,
        0,
        "a resume cannot use a pooled process"
    );
    let (req, _tap2) = request(start(None), true);
    let _b = host.heat(req).await.unwrap();
    assert_eq!(pool.stats().wanted, 1);
}

/// A CLI backend that takes plugin tools over MCP, with `tool_check`
/// coverage `reach`.
fn mcp_manifest(reach: &str) -> BackendManifest {
    BackendManifest::parse(&format!(
        "[backend]\nid = \"fake\"\nname = \"Fake\"\nkind = \"cli\"\nprotocol = \"fake-json\"\n\n[capabilities]\nresume = true\nmodel_live = true\n\n[hooks]\ntool_check = \"{reach}\"\n\n[tools]\nplugin_tools = \"mcp\"\n"
    ))
    .unwrap()
}

/// H7's MCP endpoint as a list of the sessions it opened and closed.
#[derive(Default)]
struct FakeMcp {
    opened: Mutex<Vec<(Address, Reach, String)>>,
    closed: Mutex<Vec<String>>,
    /// Gives no session, like an endpoint that did not start.
    down: AtomicBool,
}

impl McpSessions for FakeMcp {
    fn open(&self, thread: &Address, reach: Reach) -> Option<McpServer> {
        if self.down.load(Ordering::SeqCst) {
            return None;
        }
        let mut opened = self.opened.lock().unwrap();
        let token = format!("token-{}", opened.len() + 1);
        opened.push((thread.clone(), reach, token.clone()));
        Some(McpServer {
            url: "http://127.0.0.1:4000/mcp/k1".into(),
            token,
        })
    }

    fn close(&self, token: &str) {
        self.closed.lock().unwrap().push(token.to_owned());
    }
}

#[tokio::test]
async fn an_mcp_backend_gets_a_session_per_start_that_ends_with_it() {
    let factory = FakeFactory::with_manifest(mcp_manifest("asked"));
    let mcp = Arc::new(FakeMcp::default());
    let host = BackendHost::new(Arc::new(MemStore::default()), Arc::new(JsonCodec))
        .with_backend(factory.clone())
        .with_mcp(mcp.clone());
    for round in 1..=2 {
        let (req, _tap) = request(start(None), true);
        let hot = host.heat(req).await.unwrap();
        let token = format!("token-{round}");
        let seen = factory.mcp_seen.lock().unwrap().last().cloned().flatten();
        assert_eq!(
            seen,
            Some(McpServer {
                url: "http://127.0.0.1:4000/mcp/k1".into(),
                token: token.clone(),
            }),
            "each start, a swap's new session too, gets the thread's endpoint"
        );
        let opened = mcp.opened.lock().unwrap().last().cloned().unwrap();
        assert_eq!(opened, (thread(), Reach::Asked, token.clone()));
        assert_eq!(
            mcp.closed.lock().unwrap().len(),
            round - 1,
            "open while hot"
        );
        hot.stop(Duration::from_millis(10)).await.unwrap();
        assert_eq!(mcp.closed.lock().unwrap().last(), Some(&token));
    }
}

#[tokio::test]
async fn the_session_carries_the_backends_coverage() {
    let factory = FakeFactory::with_manifest(mcp_manifest("all"));
    let mcp = Arc::new(FakeMcp::default());
    let host = BackendHost::new(Arc::new(MemStore::default()), Arc::new(JsonCodec))
        .with_backend(factory)
        .with_mcp(mcp.clone());
    let (req, _tap) = request(start(None), true);
    let _hot = host.heat(req).await.unwrap();
    assert_eq!(mcp.opened.lock().unwrap()[0].1, Reach::All);
}

#[tokio::test]
async fn a_backend_without_mcp_tools_gets_no_session() {
    let factory = FakeFactory::new(false);
    let mcp = Arc::new(FakeMcp::default());
    let host = BackendHost::new(Arc::new(MemStore::default()), Arc::new(JsonCodec))
        .with_backend(factory.clone())
        .with_mcp(mcp.clone());
    let (req, _tap) = request(start(None), true);
    let _hot = host.heat(req).await.unwrap();
    assert!(mcp.opened.lock().unwrap().is_empty());
    assert_eq!(factory.mcp_seen.lock().unwrap().as_slice(), [None]);
}

#[tokio::test]
async fn a_start_with_the_endpoint_never_takes_or_wants_a_pooled_process() {
    let factory = FakeFactory::with_manifest(mcp_manifest("asked"));
    let (host, pool) = pooled(&factory);
    let mcp = Arc::new(FakeMcp::default());
    let host = host.with_mcp(mcp.clone());
    let (req, _tap) = request(start(None), true);
    let _first = host.heat(req).await.unwrap();
    assert_eq!(pool.stats().wanted, 0, "no pooled process is wanted for it");
    pool.want(&key());
    pool.refill().await;
    assert_eq!(factory.starts.load(Ordering::SeqCst), 2);
    let (req, _tap1) = request(start(None), true);
    let _hot = host.heat(req).await.unwrap();
    assert_eq!(pool.stats().taken, 0, "a pooled process has no endpoint");
    assert_eq!(factory.starts.load(Ordering::SeqCst), 3);
    // With the endpoint down, the pool serves the start as before.
    mcp.down.store(true, Ordering::SeqCst);
    let (req, _tap2) = request(start(None), true);
    let _cold = host.heat(req).await.unwrap();
    assert_eq!(pool.stats().taken, 1);
}

#[test]
fn the_thread_reads_the_kinds_plan_6b_writes() {
    let theirs = [
        m::SESSION_STARTED,
        m::TURN_STARTED,
        m::TURN_ENDED,
        m::USAGE,
        m::APPROVAL_NEEDED,
        m::QUESTION,
        m::APPROVAL_CANCELLED,
        m::APPROVAL,
        m::ANSWER,
        m::MODEL_CHANGED,
        m::AGENT_STARTED,
        m::AGENT_REOPENED,
        m::AGENT_ENDED,
        m::AGENT_PROGRESS,
        m::AGENT_USAGE,
        m::USER_MESSAGE,
        m::MODE_CHANGED,
    ];
    assert_eq!(backend::ALL, theirs);
}

/// A CLI backend whose process writes its environment beside its program.
#[cfg(unix)]
mod environment {
    use std::collections::BTreeMap;
    use std::path::Path;

    use h7_backend_contract::BackendEvent;
    use h7_backend_contract::rpc::RpcResponse;
    use h7_backend_runtime::{LaunchSpec, Reaction, RpcOutbox, Sent};

    use super::*;

    const CHILD: &str = "H7_THREADS_ENV_TEST_CHILD";

    struct Quiet(SessionStart);

    impl CliDriver for Quiet {
        fn launch(&self) -> Result<LaunchSpec, DriverError> {
            let program = self.0.program.clone().unwrap();
            Ok(LaunchSpec::from_start(program, Vec::new(), &self.0))
        }
        fn hello(&mut self, _rpc: &mut RpcOutbox) -> Vec<String> {
            Vec::new()
        }
        fn feed(&mut self, _bytes: &[u8]) -> Vec<BackendEvent> {
            Vec::new()
        }
        fn finish(&mut self) -> Vec<BackendEvent> {
            Vec::new()
        }
        fn take_lines(&mut self) -> Vec<String> {
            Vec::new()
        }
        fn take_responses(&mut self) -> Vec<RpcResponse> {
            Vec::new()
        }
        fn on_response(&mut self, _: Sent, _: RpcResponse, _: &mut RpcOutbox) -> Reaction {
            Reaction::default()
        }
        fn input(&mut self, _: Input, _: &mut RpcOutbox) -> Result<Reaction, DriverError> {
            Ok(Reaction::default())
        }
    }

    struct QuietCli(BackendManifest);

    impl Backend for QuietCli {
        fn manifest(&self) -> &BackendManifest {
            &self.0
        }
        fn parser(&self, _options: &ParserOptions) -> Option<Box<dyn StreamParser>> {
            None
        }
    }

    impl CliBackend for QuietCli {
        fn driver(&self, start: &SessionStart) -> Result<Box<dyn CliDriver>, DriverError> {
            Ok(Box::new(Quiet(start.clone())))
        }
    }

    fn accounts_manifest() -> BackendManifest {
        BackendManifest::parse(
            r#"
[backend]
id = "agent"
name = "Agent"
kind = "cli"
protocol = "agent-json"
[install]
program = "agent"
nested_env = ["AGENTCODE"]
[accounts]
folder_env = "AGENT_HOME"
login = ["login"]
logout = ["logout"]
status = ["status"]
login_files = ["auth.json"]
clear_env = ["VENDOR_*"]
"#,
        )
        .unwrap()
    }

    /// The program: it writes the variables of this test to `<args>.env`
    /// (`--version` for the version check, `` for a session), prints a
    /// version, and ends.
    fn agent(dir: &Path) -> std::path::PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let file = dir.join("agent");
        let script =
            "#!/bin/sh\nenv | grep -E '^(AGENT|VENDOR_)' > \"$0$1.env\"\necho agent 1.2.3\n";
        std::fs::write(&file, script).unwrap();
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755)).unwrap();
        file
    }

    /// Starts `start` and returns what the version check and the session
    /// saw. Each call has a factory of its own, so each runs the check.
    async fn seen(dir: &Path, start: &SessionStart) -> [BTreeMap<String, String>; 2] {
        let backend = Arc::new(QuietCli(accounts_manifest()));
        let factory = CliFactory::new(backend, Arc::new(Vault::new()));
        let mut run = factory.start(start).await.unwrap();
        while let Some(event) = run.events.recv().await {
            if matches!(event, SessionEvent::Exited { .. }) {
                break;
            }
        }
        ["agent--version.env", "agent.env"].map(|name| {
            let text = std::fs::read_to_string(dir.join(name)).unwrap();
            text.lines()
                .filter_map(|line| line.split_once('='))
                .map(|(name, value)| (name.to_owned(), value.to_owned()))
                .collect()
        })
    }

    // Real processes, in a child of this test binary that has the variables
    // set: this process's own environment never changes.
    #[tokio::test]
    async fn main_keeps_the_servers_environment_and_an_account_gets_its_own() {
        let vars = [
            ("AGENTCODE", "1"),
            ("AGENT_HOME", "/main/login"),
            ("VENDOR_API_KEY", "main-key"),
            ("VENDOR_NEW_THING", "x"),
        ];
        if std::env::var_os(CHILD).is_none() {
            let mut child = std::process::Command::new(std::env::current_exe().unwrap());
            // The machine's own, such as AGENT_TOOLSDIRECTORY on GitHub.
            for (name, _) in std::env::vars_os() {
                let name = name.to_string_lossy();
                if name.starts_with("AGENT") || name.starts_with("VENDOR_") {
                    child.env_remove(&*name);
                }
            }
            let out = child
                .args([
                    "--exact",
                    "host::environment::main_keeps_the_servers_environment_and_an_account_gets_its_own",
                ])
                .env(CHILD, "1")
                .envs(vars)
                .output()
                .unwrap();
            let said = String::from_utf8_lossy(&out.stdout);
            assert!(out.status.success() && said.contains("1 passed"), "{said}");
            return;
        }
        let map = |pairs: &[(&str, &str)]| -> BTreeMap<String, String> {
            pairs
                .iter()
                .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
                .collect()
        };
        let dir = tempfile::tempdir().unwrap();
        let mut main = SessionStart::new("agent", dir.path());
        main.program = Some(agent(dir.path()));
        // All but the nested session's own.
        let want = map(&vars[1..]);
        assert_eq!(seen(dir.path(), &main).await, [want.clone(), want]);

        let folder = dir.path().join("work login");
        let names = std::env::vars_os().map(|(name, _)| name);
        let (work, left_out) = main
            .on_account(&accounts_manifest(), &folder, names)
            .unwrap();
        let want = map(&[("AGENT_HOME", folder.to_str().unwrap())]);
        assert_eq!(seen(dir.path(), &work).await, [want.clone(), want]);
        assert_eq!(left_out, ["VENDOR_API_KEY", "VENDOR_NEW_THING"]);
    }
}
