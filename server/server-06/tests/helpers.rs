#![allow(clippy::expect_used, clippy::unwrap_used)]

//! Helper completions (`backends.complete`, Plan 9 Decision 12) as the
//! binary wires them: the node's helper queue, the backends that answer,
//! the defaults, the error codes, and the tokens charged to the caller's
//! grant, which `usage.budget` then reports. A fake asker answers: no test
//! starts a CLI.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use h7_backend_runtime::BoxFuture;
use h7_backend_runtime::helper::{HelperAnswer, HelperAsk, HelperError, HelperUsage};
use h7_server_06::systems::helpers::{Asker, DEFAULT_MAX_TOKENS, QueuedHelper};
use h7_server_06::systems::services::GrantTokens;
use h7_services_api::pb::backends as b;
use h7_services_api::pb::usage as u;
use h7_services_host::testing::{TestEnv, unary};
use h7_services_host::{CallCtx, Hosted};
use h7_svc_backends::{Backends, StaticCatalog};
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
    queue: Arc<HelperQueue>,
    backends: Backends,
    usage: h7_svc_usage::Usage,
    ctx: CallCtx,
    _env: TestEnv,
}

fn world(asker: Arc<FakeAsker>, queue: HelperQueue) -> World {
    let env = TestEnv::new();
    let budgets = Arc::new(LogBudgets::new());
    let queue = Arc::new(queue);
    let mut askers: BTreeMap<String, Arc<dyn Asker>> = BTreeMap::new();
    askers.insert("claude".into(), asker);
    let helper = QueuedHelper::new(queue.clone(), askers, budgets.clone());
    let backends = Backends::new(catalog(), Some(Arc::new(helper)));
    let usage = h7_svc_usage::Usage::new(env.store(), Arc::new(GrantTokens(budgets)));
    let ctx = env.i1(&["backends:complete", "usage:read"]);
    World {
        queue,
        backends,
        usage,
        ctx,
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
    let out = unary(
        w.backends
            .dispatch(&w.ctx, "complete", &req.encode_to_vec()),
    )
    .await?;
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
    assert_eq!(err.code, "h7/helper_timeout");
    assert_eq!(
        tokens_used(&w).await,
        Some(0),
        "nothing ran, nothing is charged"
    );
    first.abort();
}
