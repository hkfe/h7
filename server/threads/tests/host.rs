#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use h7_backend_contract::{Backend, BackendManifest, ParserOptions, StreamParser};
use h7_backend_runtime::hot::NoChildren;
use h7_backend_runtime::mirror::kinds as m;
use h7_backend_runtime::testing::{JsonCodec, MemStore};
use h7_backend_runtime::{
    BoxFuture, CliBackend, CliDriver, DriverError, Engine, EngineError, Input, NoTaint, RunEnd,
    SessionEvent, SessionStart, TaintPolicy,
};
use h7_kernel::Address;
use h7_threads::host::{BackendHost, CliFactory, EngineFactory};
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

/// Records every input. Holds the sender of its event channel so the
/// session's pump ends when the engine stops (dropping the sender), as a
/// real process's reader does.
struct FakeEngine {
    inputs: Arc<Mutex<Vec<String>>>,
    _events: Option<mpsc::Sender<SessionEvent>>,
}

impl Engine for FakeEngine {
    fn send(&self, input: Input) -> BoxFuture<'_, Result<(), EngineError>> {
        let line = match input {
            Input::User { text, .. } => format!("user:{text}"),
            Input::SetModel { model } => format!("model:{model}"),
            Input::SetMode { mode } => format!("mode:{mode}"),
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
}

impl FakeFactory {
    fn new(model_live: bool) -> Arc<FakeFactory> {
        Arc::new(FakeFactory {
            manifest: manifest(model_live),
            starts: AtomicUsize::new(0),
            inputs: Arc::default(),
            dead_next: AtomicBool::new(false),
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

    fn start(&self, _start: &SessionStart) -> BoxFuture<'static, Result<Prestarted, ThreadError>> {
        self.starts.fetch_add(1, Ordering::SeqCst);
        let inputs = self.inputs.clone();
        let dead = self.dead_next.swap(false, Ordering::SeqCst);
        Box::pin(async move {
            let (tx, events) = mpsc::channel::<SessionEvent>(16);
            Ok(Prestarted {
                engine: Box::new(FakeEngine {
                    inputs,
                    _events: (!dead).then_some(tx),
                }),
                events,
                pid: Some(7),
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

/// A CLI backend whose program is not installed.
struct MissingCli(BackendManifest);

impl Backend for MissingCli {
    fn manifest(&self) -> &BackendManifest {
        &self.0
    }

    fn parser(&self, _options: &ParserOptions) -> Option<Box<dyn StreamParser>> {
        None
    }
}

impl CliBackend for MissingCli {
    fn driver(&self, _start: &SessionStart) -> Result<Box<dyn CliDriver>, DriverError> {
        Err(DriverError::Unsupported("a driver"))
    }
}

#[tokio::test]
async fn a_missing_cli_is_checked_again_on_the_next_start() {
    let program = format!("h7-no-such-cli-{}", std::process::id());
    let manifest = BackendManifest::parse(&format!(
        "[backend]\nid = \"missing\"\nname = \"Missing\"\nkind = \"cli\"\nprotocol = \"fake-json\"\n\n[install]\nprogram = \"{program}\"\n"
    ))
    .unwrap();
    let factory = CliFactory::new(Arc::new(MissingCli(manifest)), Arc::new(Vault::new()));
    let start = SessionStart::new("missing", std::env::temp_dir());
    for _ in 0..2 {
        let Err(e) = factory.start(&start).await else {
            panic!("the CLI is not installed")
        };
        assert_eq!(e.code(), "h7/backend_spawn_failed");
    }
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
    ];
    assert_eq!(backend::ALL, theirs);
}
