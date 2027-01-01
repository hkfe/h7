#![allow(clippy::unwrap_used, clippy::expect_used)]

//! The thread system end to end (Plan 9 Task 18): the kernel, the thread
//! factory, the placement actor and the limits keeper wired by
//! `ThreadSystem::start`, over a real store in a temp folder and the fake
//! backend host. Layer 1 runs on tokio's paused clock: `until` polls on
//! virtual time, and nothing asserts how long a step took.

use crate::support;

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use h7_config::{Config, Host, Layer};
use h7_identity::{KeyKind, Keypair, Keyring, TrustedIssuers};
use h7_kernel::gate::Gate;
use h7_kernel::store::{ActorStore, BoxFuture};
use h7_kernel::{
    ActorFault, AddrPattern, Address, Behaviour, Body, Ctx, Envelope, Factory, Kernel,
    KernelConfig, Letter, Presence,
};
use h7_placement::{NodeAdvert, PlacementMsg, PlacementReply};
use h7_services_api::pb;
use h7_store::StoreConfig;
use h7_store::catchup::CatchUp;
use h7_store::store::Store;
use h7_threads::actor::ThreadDeps;
use h7_threads::approval::kept::ApprovalsConfig;
use h7_threads::approve::WardenTools;
use h7_threads::budgets::LogBudgets;
use h7_threads::codes;
use h7_threads::grants::{NodeGrants, root_limits};
use h7_threads::keeper::{KeeperConfig, MemoryProbe, limits_address};
use h7_threads::kinds::{limits as limits_kinds, tree};
use h7_threads::msg::{ChildAsk, Say, SpawnChild, ThreadKind, ThreadMsg, ThreadReply, Tier};
use h7_threads::signals::{AppendHook, NotifyingStore};
use h7_threads::system::{Caller, SystemConfig, SystemGrant, ThreadSystem, caller_address};
use h7_warden::{Action, Classify, NullAudit, StaticWorkspaces, Warden, WardenConfig, WardenGate};
use prost::Message;
use support::{AllowAll, FakeHost, a, create, grants, home, iso, now_secs};

const MB: u64 = 1024 * 1024;

#[derive(Default)]
struct RecHook(Mutex<Vec<Address>>);

impl AppendHook for RecHook {
    fn appended(&self, thread: &Address) {
        self.0.lock().unwrap().push(thread.clone());
    }
}

/// Every backend process measures 10 MB.
struct Probe;

impl MemoryProbe for Probe {
    fn rss(&mut self, pids: &[u32]) -> HashMap<u32, u64> {
        pids.iter().map(|p| (*p, 10 * MB)).collect()
    }
}

struct Silent;

impl h7_statetree::replicator::NoticeSink for Silent {
    fn notice(&self, _code: &'static str, _message: String) {}
}

struct Sys {
    sys: ThreadSystem,
    store: Arc<Store>,
    host: Arc<FakeHost>,
    hook: Arc<RecHook>,
    grants: Arc<NodeGrants>,
    budgets: Arc<LogBudgets>,
    _dir: tempfile::TempDir,
}

/// The thread messages' Warden actions (the server binary chains Plan 5's
/// generated classifier first; thread letters are local bodies).
struct ByThreadMsg;

impl Classify<Body> for ByThreadMsg {
    fn action(&self, env: &Envelope<Body>) -> Action {
        h7_threads::msg::action_of(&env.payload).unwrap_or(Action::Call)
    }
}

/// The real gate: a Warden over the node key the grants use, sharing the
/// thread deps' `LogBudgets` (so restored budgets and Warden charges meet).
fn warden_gate(
    dir: &std::path::Path,
    budgets: Arc<LogBudgets>,
) -> (Arc<dyn Gate<Body>>, Arc<Warden>) {
    let key = Keypair::from_seed(KeyKind::Node, &[9; 32]);
    let mut issuers = TrustedIssuers::new();
    issuers.trust(key.public());
    let keyring = Keyring::open(&dir.join("keys")).unwrap();
    let warden = Arc::new(Warden::new(
        issuers,
        keyring,
        Arc::new(StaticWorkspaces::new()),
        budgets,
        Arc::new(NullAudit),
        WardenConfig::default(),
    ));
    let gate = WardenGate::new(warden.clone(), Arc::new(ByThreadMsg));
    (Arc::new(gate), warden)
}

fn limits() -> h7_config::Limits {
    let layer = Layer::inline("test", "").unwrap();
    Config::from_layers(
        &[layer],
        Host {
            total_ram_mb: 16_384,
        },
    )
    .unwrap()
    .limits()
    .clone()
}

async fn system(keeper: KeeperConfig) -> Sys {
    system_with(keeper, false, ApprovalsConfig::default()).await
}

async fn system_with(keeper: KeeperConfig, warden: bool, approvals: ApprovalsConfig) -> Sys {
    system_on(keeper, warden, approvals, grants(), now_secs).await
}

/// `system_with` over the given grants, whose clock is `clock` (the
/// system grant uses the same clock).
async fn system_on(
    keeper: KeeperConfig,
    warden: bool,
    approvals: ApprovalsConfig,
    g: Arc<NodeGrants>,
    clock: fn() -> u64,
) -> Sys {
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(Store::open(StoreConfig::new(dir.path())).unwrap());
    let hook = Arc::new(RecHook::default());
    let logs: Arc<dyn ActorStore> = Arc::new(store.logs().clone());
    let actor_store: Arc<dyn ActorStore> = Arc::new(NotifyingStore::new(logs, hook.clone()));
    let host = Arc::new(FakeHost::new(actor_store.clone()));
    let budgets = Arc::new(LogBudgets::new());
    let mut deps = ThreadDeps::new(store.clone(), dir.path(), g.clone(), host.clone())
        .with_budgets(budgets.clone())
        .with_isolation(iso())
        .with_grace(Duration::from_millis(10));
    let gate: Arc<dyn Gate<Body>> = if warden {
        let (gate, w) = warden_gate(dir.path(), budgets.clone());
        deps = deps.with_tools(Arc::new(WardenTools::new(w)));
        gate
    } else {
        Arc::new(AllowAll)
    };
    let wide = root_limits("you", None, &iso(), clock()).unwrap();
    let grant = SystemGrant::new(g.clone(), &home(), wide)
        .unwrap()
        .with_clock(clock);
    let cfg = SystemConfig {
        home: home(),
        limits: limits(),
        keeper,
        grant: Arc::new(grant),
        // Virtual time: a lost reply fails the test after 60 s of the
        // paused clock, which costs no real time.
        call_timeout: Duration::from_secs(60),
        approvals,
    };
    let sys = ThreadSystem::start(
        cfg,
        actor_store,
        gate,
        deps,
        Box::new(Probe),
        Arc::new(Silent),
        |k| k.with_backends(vec!["fake".into()]),
    )
    .unwrap();
    Sys {
        sys,
        store,
        host,
        hook,
        grants: g,
        budgets,
        _dir: dir,
    }
}

fn quick() -> KeeperConfig {
    KeeperConfig {
        tick: Duration::from_millis(20),
        ..KeeperConfig::default()
    }
}

fn say(text: &str) -> ThreadMsg {
    ThreadMsg::Say(Say {
        text: text.into(),
        images: vec![],
    })
}

fn create_msg(title: &str) -> h7_threads::msg::CreateThread {
    let ThreadMsg::Create(c) = create(title) else {
        unreachable!()
    };
    c
}

/// Polls `f` on the paused clock (20 ms of virtual time apart) and fails
/// after 1,000 polls. Counts polls, never wall time.
async fn until(what: &str, mut f: impl AsyncFnMut() -> bool) {
    for _ in 0..1000 {
        if f().await {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("gave up waiting for {what}");
}

/// Every entry of `limits/main` as (kind, payload), oldest first.
async fn limits_entries(store: &Store) -> Vec<(String, Vec<u8>)> {
    let limits = limits_address(&home());
    match store
        .logs()
        .catch_up(&limits, 0, h7_kernel::genesis_hash(&limits), 10_000)
        .await
        .unwrap()
    {
        CatchUp::Entries { entries, .. } => entries
            .into_iter()
            .map(|e| (e.entry.kind, e.entry.payload.to_vec()))
            .collect(),
        _ => Vec::new(),
    }
}

/// Every `limits.changed` in `limits/main`, oldest first.
async fn changed_events(store: &Store) -> Vec<pb::limits::ChangedEvent> {
    limits_entries(store)
        .await
        .iter()
        .filter(|(kind, _)| kind == limits_kinds::CHANGED)
        .map(|(_, payload)| pb::limits::ChangedEvent::decode(payload.as_slice()).unwrap())
        .collect()
}

async fn tier_of(s: &Sys, t: &Address) -> Option<Tier> {
    match s.sys.call(t, ThreadMsg::Status).await {
        Ok(ThreadReply::Info(i)) => Some(i.tier),
        _ => None,
    }
}

#[test]
fn the_caller_lives_under_system_threads_of_the_home_node() {
    assert_eq!(
        caller_address(&home()).unwrap(),
        a("h7://you/laptop/system/threads")
    );
}

#[tokio::test(start_paused = true)]
async fn a_thread_is_placed_at_home_runs_and_reaches_the_replicator() {
    let s = system(quick()).await;
    let t = s.sys.create(None, "1", create_msg("fix")).await.unwrap();
    assert_eq!(t, a("h7://you/laptop/thread/1"));
    assert_eq!(
        s.sys.call(&t, say("hi")).await.unwrap(),
        ThreadReply::Accepted
    );
    until("the turn", async || {
        s.host
            .seen
            .inputs
            .lock()
            .unwrap()
            .contains(&"hi".to_string())
    })
    .await;
    assert!(
        s.hook.0.lock().unwrap().contains(&t),
        "every append reaches the hook"
    );
    s.sys.shutdown().await;
}

#[tokio::test(start_paused = true)]
async fn another_node_is_refused_until_node_links_exist() {
    let s = system(quick()).await;
    let err = s
        .sys
        .create(Some("desk".into()), "1", create_msg("x"))
        .await
        .unwrap_err();
    assert_eq!(err.code(), "h7/placement_unknown_node");
    let ad = NodeAdvert {
        node: a("h7://you/desk"),
        backends: vec!["fake".into()],
        hot: 0,
        warm: 0,
        hot_mb: 0,
        budget_mb: 1,
        at_ms: now_ms(),
    };
    let reply = s.sys.placement(PlacementMsg::Advertise(ad)).await.unwrap();
    assert!(matches!(reply, PlacementReply::Advertised), "{reply:?}");
    let err = s
        .sys
        .create(Some("desk".into()), "1", create_msg("x"))
        .await
        .unwrap_err();
    assert_eq!(err.code(), "h7/placement_remote");
    let t = s
        .sys
        .create(Some("laptop".into()), "2", create_msg("x"))
        .await
        .unwrap();
    assert_eq!(
        t,
        a("h7://you/laptop/thread/2"),
        "naming the home node is home"
    );
    s.sys.shutdown().await;
}

#[tokio::test(start_paused = true)]
async fn a_new_thread_does_not_name_an_account() {
    let s = system(quick()).await;
    let mut msg = create_msg("x");
    msg.backend = "fake.k7fm2q9x".into();
    assert!(s.sys.create(None, "1", msg).await.is_err());
    assert!(
        !s.hook
            .0
            .lock()
            .unwrap()
            .contains(&a("h7://you/laptop/thread/1"))
    );
    s.sys.shutdown().await;
}

#[tokio::test(start_paused = true)]
async fn a_bad_thread_id_is_refused_before_any_letter() {
    let s = system(quick()).await;
    let err = s
        .sys
        .create(None, "not/an id", create_msg("x"))
        .await
        .unwrap_err();
    assert_eq!(err.code(), codes::THREAD_BAD_MESSAGE);
    // An unknown node would fail at placement: the id is checked first.
    let err = s
        .sys
        .create(Some("desk".into()), "not/an id", create_msg("x"))
        .await
        .unwrap_err();
    assert_eq!(err.code(), codes::THREAD_BAD_MESSAGE);
    s.sys.shutdown().await;
}

#[tokio::test(start_paused = true)]
async fn the_keeper_cools_over_budget_and_tells_clients() {
    // Every change is recorded at once, so the hot moment shows too.
    let s = system(KeeperConfig {
        budget_bytes: MB,
        limits_every: Duration::from_millis(1),
        ..quick()
    })
    .await;
    let t = s.sys.create(None, "1", create_msg("x")).await.unwrap();
    s.sys.call(&t, say("hi")).await.unwrap();
    until("the cool", async || {
        tier_of(&s, &t).await == Some(Tier::Warm)
    })
    .await;
    // Clients saw the thread hot, then the cool: the last numbers show it warm.
    until("limits.changed after the cool", async || {
        let all = changed_events(&s.store).await;
        let was_hot = all.iter().any(|e| e.hot == 1);
        let last = all.last().map(|e| (e.hot, e.warm));
        was_hot && last == Some((0, 1))
    })
    .await;
    let mut ads = None;
    until("the home advert", async || {
        if let Ok(PlacementReply::Adverts(list)) = s.sys.placement(PlacementMsg::List).await {
            ads = list.into_iter().find(|ad| ad.node == home());
        }
        ads.is_some()
    })
    .await;
    assert_eq!(ads.unwrap().backends, ["fake"]);
    s.sys.shutdown().await;
}

/// Spec 7.3: a cold thread costs nothing, and any letter wakes it from its
/// log. How fast (spec 1.2 "< 50 ms") is a layer 2 bench, not this test.
#[tokio::test(start_paused = true)]
async fn a_parked_thread_wakes_on_its_next_letter() {
    let s = system(quick()).await;
    let t = s.sys.create(None, "1", create_msg("x")).await.unwrap();
    for _ in 0..20 {
        s.sys.kernel().park(&t).await.unwrap();
        assert!(matches!(s.sys.kernel().presence(&t), Presence::Parked));
        let ThreadReply::Info(info) = s.sys.call(&t, ThreadMsg::Status).await.unwrap() else {
            panic!("info")
        };
        assert_eq!(info.title, "x", "the state comes back from the log");
    }
    assert_eq!(
        s.host.seen.heats.load(std::sync::atomic::Ordering::SeqCst),
        0,
        "a wake starts no backend process"
    );
    s.sys.shutdown().await;
}

/// Heavy: 1,000 creates, each minting and attenuating a grant. The real
/// 1,000-agent and 100,000-cold numbers are layer 3 (spec 17.4).
#[ignore = "nightly"]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_thousand_threads_stay_within_warm_threads() {
    let s = system(KeeperConfig {
        warm_max: 100,
        ..quick()
    })
    .await;
    let mut all = Vec::new();
    for i in 0..1000 {
        let t = s
            .sys
            .create(None, &format!("t{i}"), create_msg("x"))
            .await
            .unwrap();
        all.push(t);
    }
    until("the keeper to park the rest", async || {
        all.iter()
            .filter(|t| matches!(s.sys.kernel().presence(t), Presence::Parked))
            .count()
            >= 900
    })
    .await;
    let started = std::time::Instant::now();
    for t in &all {
        let reply = s.sys.call(t, ThreadMsg::Status).await.unwrap();
        assert!(matches!(reply, ThreadReply::Info(_)), "{reply:?}");
    }
    eprintln!(
        "1000 status calls over mostly parked threads: {:?}",
        started.elapsed()
    );
    assert_eq!(
        s.host.seen.heats.load(std::sync::atomic::Ordering::SeqCst),
        0,
        "no status call starts a backend"
    );
    s.sys.shutdown().await;
}

fn spawn(id: &str, prompt: &str) -> ThreadMsg {
    ThreadMsg::Spawn(SpawnChild {
        kind: ThreadKind::Agent,
        id: id.into(),
        title: format!("helper {id}"),
        backend: "fake".into(),
        model: None,
        prompt: prompt.into(),
        ask: ChildAsk {
            token_budget: Some(10_000_000),
            ..ChildAsk::default()
        },
    })
}

#[tokio::test(start_paused = true)]
async fn the_whole_flow_runs_through_the_warden_with_config_rules() {
    let approvals = ApprovalsConfig {
        allow: vec!["Bash(cargo test)".into(), "Bash(a && b)".into()],
        ..ApprovalsConfig::default()
    };
    // A 1 MB hot budget: the turn's 10 MB process must be cooled, and the
    // keeper's letters pass the Warden too.
    let keeper = KeeperConfig {
        budget_bytes: MB,
        ..quick()
    };
    let s = system_with(keeper, true, approvals).await;
    let t = s.sys.create(None, "1", create_msg("fix")).await.unwrap();

    // Budgets: the turn's tokens land on the root level the Warden charges.
    s.sys.call(&t, say("hi")).await.unwrap();
    let root_key = h7_warden::budget_chain(&s.grants.cached(&t).expect("a grant").verified)[0].key;
    until("tokens on the shared budget", async || {
        s.budgets.tokens_used(&root_key) >= 120
    })
    .await;

    // A spawn passes the Warden's Spawn charge and the child is never looser.
    let ThreadReply::Spawned {
        child,
        queued: false,
    } = s.sys.call(&t, spawn("a1", "go")).await.unwrap()
    else {
        panic!("spawned")
    };
    until("the child's grant", async || {
        s.grants.cached(&child).is_some()
    })
    .await;
    let child_grant = s.grants.cached(&child).unwrap();
    assert_eq!(
        child_grant.verified.effective.token_budget,
        Some(1_000_000),
        "clamped to the parent's budget"
    );

    // [approvals] allow: a config rule answers without a prompt.
    s.sys.call(&t, say("ask:Bash")).await.unwrap();
    until("the allow", async || {
        !s.host.seen.approvals.lock().unwrap().is_empty()
    })
    .await;
    assert!(matches!(
        s.host.seen.approvals.lock().unwrap()[0].1,
        h7_backend_contract::Approval::Allow
    ));

    // An invalid [approvals] spec is a coded notice in limits/main.
    until("the rule notice", async || {
        limits_entries(&s.store)
            .await
            .iter()
            .filter(|(kind, _)| kind == tree::NOTICE)
            .any(|(_, payload)| {
                pb::tree::NoticeEvent::decode(payload.as_slice())
                    .unwrap()
                    .code
                    == codes::RULE_INVALID
            })
    })
    .await;

    // Keeper letters are admitted: the thread is cooled through the Warden.
    until("the cool through the Warden", async || {
        tier_of(&s, &t).await == Some(Tier::Warm)
    })
    .await;
    s.sys.shutdown().await;
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64
}

/// Clocks the tests move, one per test (tests run in parallel).
static CLOCK: AtomicU64 = AtomicU64::new(0);
static SYSTEM_CLOCK: AtomicU64 = AtomicU64::new(0);

fn moved_clock() -> u64 {
    CLOCK.load(Ordering::SeqCst)
}

fn system_clock() -> u64 {
    SYSTEM_CLOCK.load(Ordering::SeqCst)
}

fn grants_on(clock: fn() -> u64) -> Arc<NodeGrants> {
    let key = Keypair::from_seed(KeyKind::Node, &[9; 32]);
    let mut issuers = TrustedIssuers::new();
    issuers.trust(key.public());
    Arc::new(NodeGrants::new(key, issuers).with_clock(clock))
}

fn token(grant: &h7_kernel::Grant) -> Vec<u8> {
    match grant {
        h7_kernel::Grant::Token(bytes) => bytes.to_vec(),
        _ => panic!("a token"),
    }
}

#[test]
fn the_system_grant_is_renewed_before_it_expires() {
    let g = grants_on(moved_clock);
    CLOCK.store(now_secs(), Ordering::SeqCst);
    let wide = root_limits("you", None, &iso(), moved_clock()).unwrap();
    let source = SystemGrant::new(g.clone(), &home(), wide)
        .unwrap()
        .with_clock(moved_clock);
    let first = source.refresh().unwrap();
    assert!(g.verify_letter(&first).is_some());
    assert_eq!(
        token(&source.refresh().unwrap()),
        token(&first),
        "a fresh token is reused"
    );
    CLOCK.fetch_add(31 * 86_400, Ordering::SeqCst);
    assert!(g.verify_letter(&first).is_none(), "the first token expired");
    let second = source.refresh().unwrap();
    let verified = g
        .verify_letter(&second)
        .expect("the renewed token verifies");
    assert!(verified.effective.expires_at > moved_clock() + 29 * 86_400);
}

/// The system outlives one grant: 31 days on, creates still pass.
#[tokio::test(start_paused = true)]
async fn creates_still_work_after_the_first_grant_expired() {
    SYSTEM_CLOCK.store(now_secs(), Ordering::SeqCst);
    let s = system_on(
        quick(),
        false,
        ApprovalsConfig::default(),
        grants_on(system_clock),
        system_clock,
    )
    .await;
    s.sys.create(None, "1", create_msg("x")).await.unwrap();
    SYSTEM_CLOCK.fetch_add(31 * 86_400, Ordering::SeqCst);
    let t = s.sys.create(None, "2", create_msg("y")).await.unwrap();
    assert_eq!(t, a("h7://you/laptop/thread/2"));
    s.sys.shutdown().await;
}

/// Never drains: `handle` waits forever.
struct Stuck;

impl Behaviour for Stuck {
    fn start<'a>(&'a mut self, _ctx: &'a Ctx) -> BoxFuture<'a, Result<(), ActorFault>> {
        Box::pin(async { Ok(()) })
    }

    fn handle<'a>(
        &'a mut self,
        _ctx: &'a Ctx,
        _letter: Letter,
    ) -> BoxFuture<'a, Result<(), ActorFault>> {
        Box::pin(std::future::pending())
    }
}

/// One deadline covers the whole call: a mailbox that stays full is
/// `h7/thread_no_reply` after the timeout, not a wait without end.
#[tokio::test(start_paused = true)]
async fn a_call_to_a_full_mailbox_gives_up_at_the_timeout() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(StoreConfig::new(dir.path())).unwrap();
    let logs: Arc<dyn ActorStore> = Arc::new(store.logs().clone());
    let kernel =
        Kernel::start(KernelConfig::new(logs, Arc::new(AllowAll)).with_mailbox(1)).unwrap();
    let stuck = a("h7://you/laptop/stuck/1");
    let factory: Arc<dyn Factory> =
        Arc::new(|_a: &Address| -> Box<dyn Behaviour> { Box::new(Stuck) });
    kernel.register(AddrPattern::exact(&stuck), factory);
    let caller = Caller::register(&kernel, caller_address(&home()).unwrap());
    // The first is taken and never answered, the next fill the mailbox,
    // and the last ones meet a full mailbox for the whole timeout.
    for _ in 0..4 {
        let err = caller
            .call(
                &stuck,
                Body::local(ThreadMsg::Status),
                h7_kernel::Grant::None,
                Duration::from_secs(5),
            )
            .await
            .unwrap_err();
        assert_eq!(err.code(), codes::THREAD_NO_REPLY);
    }
}

#[tokio::test(start_paused = true)]
async fn a_call_to_limits_main_gets_a_coded_refusal() {
    let s = system(quick()).await;
    let reply = s
        .sys
        .call(&limits_address(&home()), ThreadMsg::Status)
        .await
        .unwrap();
    let ThreadReply::Failed { code, .. } = reply else {
        panic!("a refusal: {reply:?}")
    };
    assert_eq!(code, codes::THREAD_BAD_MESSAGE);
    s.sys.shutdown().await;
}

/// Dropped without `shutdown`: the keeper stops and lets go of the kernel.
#[tokio::test(start_paused = true)]
async fn dropping_the_system_stops_the_keeper() {
    let s = system(quick()).await;
    let kernel = Arc::downgrade(s.sys.kernel());
    drop(s);
    until("the kernel to be dropped", async || {
        kernel.upgrade().is_none()
    })
    .await;
}
