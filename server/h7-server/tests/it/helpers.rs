#![allow(clippy::expect_used, clippy::unwrap_used)]

//! Helper completions (`backends.complete`, Plan 9 Decision 12) as the
//! binary wires them: the node's helper queue, the backends that answer,
//! the defaults, the error codes, and the tokens charged to the caller's
//! grant, which `usage.budget` then reports, and the `h7/backend_limited` refusal
//! while the backend's plan limit is hit. A fake asker answers: no test
//! starts a CLI.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use h7_backend_runtime::BoxFuture;
use h7_backend_runtime::helper::{HelperAnswer, HelperAsk, HelperError, HelperUsage};
use h7_identity::Level;
use h7_kernel::Address;
use h7_server::systems::helpers::{Asker, DEFAULT_MAX_TOKENS, PlanLimits, QueuedHelper};
use h7_server::systems::services::GrantTokens;
use h7_services_api::pb::backends as b;
use h7_services_api::pb::thread as t;
use h7_services_api::pb::usage as u;
use h7_services_host::follow::Follower;
use h7_services_host::testing::{TestEnv, unary};
use h7_services_host::{CallCtx, Hosted, now_ms};
use h7_store::log::NewEntry;
use h7_store::store::Store;
use h7_svc_backends::{Backends, StaticCatalog};
use h7_svc_usage::PluginLedger;
use h7_threads::budgets::LogBudgets;
use h7_threads::limits::HelperQueue;
use prost::Message;

/// What [`fake_asker`] answers.
enum Says {
    Answer(&'static str, HelperUsage),
    Fail(HelperUsage),
    /// Never answers (holds its queue slot).
    Hang,
}

/// A backend's helper that keeps every ask and answers as told.
struct FakeAsker {
    says: Says,
    asked: Mutex<Vec<HelperAsk>>,
}

fn fake_asker(says: Says) -> Arc<FakeAsker> {
    Arc::new(FakeAsker {
        says,
        asked: Mutex::new(Vec::new()),
    })
}

impl Asker for FakeAsker {
    fn small_model(&self) -> &str {
        "small-1"
    }

    fn ask<'a>(&'a self, ask: &'a HelperAsk) -> BoxFuture<'a, Result<HelperAnswer, HelperError>> {
        self.asked.lock().unwrap().push(ask.clone());
        Box::pin(async move {
            match &self.says {
                Says::Answer(text, usage) => Ok(HelperAnswer {
                    text: (*text).into(),
                    usage: usage.clone(),
                }),
                Says::Fail(usage) => Err(HelperError::Failed {
                    why: "overloaded".into(),
                    usage: usage.clone(),
                }),
                Says::Hang => std::future::pending().await,
            }
        })
    }
}

fn used(input_tokens: u64, output_tokens: u64) -> HelperUsage {
    HelperUsage {
        model: None,
        input_tokens,
        output_tokens,
        cost_usd: None,
    }
}

/// Claude and Codex are listed; only Claude answers helper calls.
fn catalog() -> Arc<StaticCatalog> {
    let backend = |id: &str| b::BackendInfo {
        id: id.into(),
        name: id.into(),
        kind: "cli".into(),
        ..Default::default()
    };
    Arc::new(StaticCatalog(vec![backend("claude"), backend("codex")]))
}

struct World {
    store: Arc<Store>,
    limits: Arc<PlanLimits>,
    queue: Arc<HelperQueue>,
    backends: Backends,
    usage: h7_svc_usage::Usage,
    ctx: CallCtx,
    plugin: CallCtx,
    _env: TestEnv,
}

fn world(asker: Arc<FakeAsker>, queue: HelperQueue) -> World {
    let env = TestEnv::new();
    let budgets = Arc::new(LogBudgets::new());
    let queue = Arc::new(queue);
    let mut askers: BTreeMap<String, Arc<dyn Asker>> = BTreeMap::new();
    askers.insert("claude".into(), asker);
    let store = env.store();
    let limits = PlanLimits::new(store.clone());
    let ledger = PluginLedger::new(store.clone(), &env.node).unwrap();
    let helper = QueuedHelper::new(queue.clone(), askers, budgets.clone())
        .with_plan_limits(limits.clone())
        .with_ledger(Arc::new(ledger));
    let backends = Backends::new(catalog(), Some(Arc::new(helper)));
    let usage = h7_svc_usage::Usage::new(store.clone(), Arc::new(GrantTokens(budgets)));
    let ctx = env.i1(&["backends:complete", "usage:read"]);
    let plugin = env.ctx(
        "plugin/autotitle",
        env.limits(Level::I1, &["backends:complete"], false),
    );
    World {
        store,
        limits,
        queue,
        backends,
        usage,
        ctx,
        plugin,
        _env: env,
    }
}

fn queue() -> HelperQueue {
    HelperQueue::new(4, 32, Duration::from_secs(30))
}

fn ask(backend: Option<&str>, model: Option<&str>) -> b::CompleteRequest {
    b::CompleteRequest {
        backend: backend.map(String::from),
        model: model.map(String::from),
        system: None,
        prompt: "Name this chat".into(),
        max_tokens: None,
    }
}

async fn complete(
    w: &World,
    req: &b::CompleteRequest,
) -> Result<b::CompleteReply, h7_services_api::rt::ServiceError> {
    complete_as(w, &w.ctx, req).await
}

async fn complete_as(
    w: &World,
    ctx: &CallCtx,
    req: &b::CompleteRequest,
) -> Result<b::CompleteReply, h7_services_api::rt::ServiceError> {
    let out = unary(w.backends.dispatch(ctx, "complete", &req.encode_to_vec())).await?;
    Ok(b::CompleteReply::decode(out.as_slice()).unwrap())
}

/// `usage.budget`'s `tokens_used` for the world's caller.
async fn tokens_used(w: &World) -> Option<u64> {
    let args = u::BudgetRequest {}.encode_to_vec();
    let reply = unary(w.usage.dispatch(&w.ctx, "budget", &args))
        .await
        .unwrap();
    u::BudgetReply::decode(reply.as_slice())
        .unwrap()
        .budget
        .unwrap()
        .tokens_used
}

#[tokio::test(flavor = "multi_thread")]
async fn a_helper_call_answers_and_its_tokens_count_in_the_callers_budget() {
    let w = world(fake_asker(Says::Answer("A title", used(10, 5))), queue());
    assert_eq!(tokens_used(&w).await, Some(0));
    let reply = complete(&w, &ask(Some("claude"), None)).await.unwrap();
    assert_eq!(reply.text, "A title");
    assert_eq!((reply.input_tokens, reply.output_tokens), (10, 5));
    assert_eq!(tokens_used(&w).await, Some(15));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_call_that_names_nothing_asks_claude_for_its_small_model() {
    let asker = fake_asker(Says::Answer("ok", used(0, 0)));
    let w = world(asker.clone(), queue());
    complete(&w, &ask(None, None)).await.unwrap();
    complete(&w, &ask(None, Some("opus"))).await.unwrap();
    let asked = asker.asked.lock().unwrap().clone();
    assert_eq!(asked.len(), 2, "both went to claude");
    assert_eq!(asked[0].model, "small-1");
    assert_eq!(asked[0].max_tokens, DEFAULT_MAX_TOKENS);
    assert_eq!(asked[0].prompt, "Name this chat");
    assert_eq!(asked[1].model, "opus");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_backend_that_answers_no_helper_calls_says_so() {
    let asker = fake_asker(Says::Answer("ok", used(0, 0)));
    let w = world(asker.clone(), queue());
    let err = complete(&w, &ask(Some("codex"), None)).await.unwrap_err();
    assert_eq!(err.code, "h7/backends_no_helper");
    assert!(asker.asked.lock().unwrap().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failed_call_is_coded_and_what_it_used_is_still_charged() {
    let w = world(fake_asker(Says::Fail(used(3, 0))), queue());
    let err = complete(&w, &ask(None, None)).await.unwrap_err();
    assert_eq!(err.code, "h7/backend_helper_failed");
    assert!(err.message.contains("overloaded"), "{}", err.message);
    assert!(!err.next.is_empty(), "a next step from the registry");
    assert_eq!(tokens_used(&w).await, Some(3));
}

#[tokio::test(start_paused = true)]
async fn a_call_that_gets_no_slot_in_time_is_helper_timeout() {
    let w = Arc::new(world(
        fake_asker(Says::Hang),
        HelperQueue::new(1, 1, Duration::from_secs(30)),
    ));
    // The first call takes the only slot and never gives it back.
    let first = {
        let w = w.clone();
        tokio::spawn(async move { complete(&w, &ask(None, None)).await })
    };
    while w.queue.running() == 0 {
        tokio::task::yield_now().await;
    }
    let err = complete(&w, &ask(None, None)).await.unwrap_err();
    assert_eq!(err.code, "h7/backend_helper_timeout");
    assert_eq!(
        tokens_used(&w).await,
        Some(0),
        "nothing ran, nothing is charged"
    );
    first.abort();
}

fn limits_event(limited: bool, resets_at_ms: Option<u64>) -> t::LimitsEvent {
    t::LimitsEvent {
        session: Some(1.0),
        weekly: None,
        resets_at_ms,
        limited,
    }
}

/// Appends to `thread` and lets a plan-limits follower read it.
async fn report(w: &World, thread: &Address, entries: Vec<(&str, Vec<u8>)>) {
    for (kind, payload) in entries {
        w.store
            .logs()
            .append(thread, NewEntry::new(thread.clone(), kind, payload))
            .await
            .unwrap();
    }
    let node = Address::new("you", "laptop").unwrap();
    let follower = Follower::new(node, w.store.clone(), w.limits.clone());
    follower.appended(thread);
    follower.step().await.unwrap();
}

fn created(backend: &str) -> Vec<u8> {
    t::CreatedEvent {
        backend: backend.into(),
        cwd: "/p".into(),
        ..Default::default()
    }
    .encode_to_vec()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_call_while_the_plan_limit_is_hit_is_limited_and_runs_nothing() {
    let asker = fake_asker(Says::Answer("ok", used(0, 0)));
    let w = world(asker.clone(), queue());
    let thread: Address = "h7://you/laptop/thread/1".parse().unwrap();
    let later = now_ms() + 3_600_000;
    report(
        &w,
        &thread,
        vec![
            ("thread.created", created("claude")),
            (
                "thread.limits",
                limits_event(true, Some(later)).encode_to_vec(),
            ),
        ],
    )
    .await;
    let err = complete(&w, &ask(None, None)).await.unwrap_err();
    assert_eq!(err.code, "h7/backend_limited");
    assert!(asker.asked.lock().unwrap().is_empty(), "no CLI ran");
    // The next report lifts it.
    report(
        &w,
        &thread,
        vec![("thread.limits", limits_event(false, None).encode_to_vec())],
    )
    .await;
    complete(&w, &ask(None, None)).await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn another_backends_limit_does_not_stop_claudes_helper() {
    let w = world(fake_asker(Says::Answer("ok", used(0, 0))), queue());
    let thread: Address = "h7://you/laptop/thread/2".parse().unwrap();
    report(
        &w,
        &thread,
        vec![
            ("thread.created", created("codex")),
            ("thread.limits", limits_event(true, None).encode_to_vec()),
        ],
    )
    .await;
    assert!(w.limits.limited_until("codex", now_ms()).is_some());
    complete(&w, &ask(None, None)).await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_hit_limit_holds_until_its_reset_or_five_hours_after_the_report() {
    let env = TestEnv::new();
    let limits = PlanLimits::new(env.store());
    let hour = 3_600_000;
    limits.seen("claude", &limits_event(true, Some(10 * hour)), hour);
    assert_eq!(limits.limited_until("claude", 2 * hour), Some(10 * hour));
    assert_eq!(
        limits.limited_until("claude", 10 * hour),
        None,
        "reset passed"
    );
    limits.seen("claude", &limits_event(true, None), 20 * hour);
    assert_eq!(limits.limited_until("claude", 24 * hour), Some(25 * hour));
    assert_eq!(limits.limited_until("claude", 25 * hour), None);
    // An older report never replaces a newer one.
    limits.seen("claude", &limits_event(false, None), 19 * hour);
    assert_eq!(limits.limited_until("claude", 24 * hour), Some(25 * hour));
    assert_eq!(
        limits.limited_until("codex", 0),
        None,
        "no report, no limit"
    );
}

/// `usage.plugins` as `(plugin, model, calls, input, output)`, days summed.
async fn plugin_rows(w: &World) -> Vec<(String, String, u32, u64, u64)> {
    let args = u::PluginsRequest { since_day: None }.encode_to_vec();
    let reply = unary(w.usage.dispatch(&w.ctx, "plugins", &args))
        .await
        .unwrap();
    let mut out: Vec<(String, String, u32, u64, u64)> = Vec::new();
    for r in u::PluginsReply::decode(reply.as_slice()).unwrap().rows {
        match out.iter_mut().find(|o| o.0 == r.plugin && o.1 == r.model) {
            Some(o) => {
                o.2 += r.calls;
                o.3 += r.input_tokens;
                o.4 += r.output_tokens;
            }
            None => out.push((r.plugin, r.model, r.calls, r.input_tokens, r.output_tokens)),
        }
    }
    out
}

#[tokio::test(flavor = "multi_thread")]
async fn a_plugins_calls_are_booked_under_its_name_and_a_threads_are_not() {
    let w = world(fake_asker(Says::Answer("A title", used(10, 5))), queue());
    complete_as(&w, &w.plugin, &ask(None, None)).await.unwrap();
    complete_as(&w, &w.plugin, &ask(None, Some("opus")))
        .await
        .unwrap();
    complete(&w, &ask(None, None)).await.unwrap();
    let mut rows = plugin_rows(&w).await;
    rows.sort();
    assert_eq!(
        rows,
        vec![
            ("autotitle".into(), "opus".into(), 1, 10, 5),
            ("autotitle".into(), "small-1".into(), 1, 10, 5),
        ],
        "the model asked for when the CLI names none; the thread's call is not a plugin's"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failed_call_that_used_tokens_is_booked_too() {
    let w = world(fake_asker(Says::Fail(used(4, 0))), queue());
    complete_as(&w, &w.plugin, &ask(None, None))
        .await
        .unwrap_err();
    assert_eq!(
        plugin_rows(&w).await,
        vec![("autotitle".into(), "small-1".into(), 1, 4, 0)]
    );
}
