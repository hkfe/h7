#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::Arc;

use h7_identity::Level;
use h7_kernel::Address;
use h7_services_api::pb::{thread as t, usage as u};
use h7_services_host::follow::{FollowSink, Follower};
use h7_services_host::own_log::read_all;
use h7_services_host::testing::{TestEnv, unary};
use h7_services_host::{CallCtx, Hosted};
use h7_store::log::NewEntry;
use h7_store::store::Store;
use h7_svc_usage::{NoBudgets, Usage, UsageSink, day_of};
use prost::Message;

#[test]
fn days_are_utc_dates() {
    assert_eq!(day_of(0), "1970-01-01");
    assert_eq!(day_of(951_782_400_000), "2000-02-29");
    assert_eq!(day_of(1_798_761_599_000), "2026-12-31");
}

fn turn(input: u64, output: u64, cost: f64) -> Vec<u8> {
    let usage = t::Usage {
        input_tokens: input,
        output_tokens: output,
        cache_read_tokens: 1,
        cache_write_tokens: 2,
        raw_json: "{}".into(),
    };
    t::TurnEndedEvent {
        status: t::TurnStatus::Completed as i32,
        usage: Some(usage),
        context_tokens: 0,
        context_window: 0,
        cost_usd: Some(cost),
        duration_ms: 5,
    }
    .encode_to_vec()
}

fn created(model: &str) -> Vec<u8> {
    t::CreatedEvent {
        title: None,
        backend: "claude".into(),
        model: Some(model.into()),
        cwd: "/p".into(),
        workspace: None,
        parent: None,
        forked_from: None,
        from_seq: None,
        ..Default::default()
    }
    .encode_to_vec()
}

async fn append(store: &Store, thread: &Address, entries: Vec<(&str, Vec<u8>)>) {
    for (kind, payload) in entries {
        store
            .logs()
            .append(thread, NewEntry::new(thread.clone(), kind, payload))
            .await
            .unwrap();
    }
}

async fn days(svc: &Usage, ctx: &CallCtx) -> Vec<u::DayUsage> {
    let args = u::DaysRequest { since_day: None }.encode_to_vec();
    let reply = unary(svc.dispatch(ctx, "days", &args)).await.unwrap();
    u::DaysReply::decode(reply.as_slice()).unwrap().rows
}

/// `(model, input_tokens, turns)` per row, sorted so a run that crosses UTC
/// midnight between two turns (two days) still checks the same thing.
fn seen(rows: &[u::DayUsage]) -> Vec<(String, u64, u32)> {
    let mut seen: Vec<_> = rows
        .iter()
        .map(|r| (r.model.clone(), r.input_tokens, r.turns))
        .collect();
    seen.sort();
    seen
}

fn rows(list: &[(&str, u64, u32)]) -> Vec<(String, u64, u32)> {
    list.iter()
        .map(|(m, i, n)| ((*m).to_owned(), *i, *n))
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn sums_turns_by_day_and_model_and_survives_a_reset() {
    let env = TestEnv::new();
    let store = env.store();
    let thread = env.addr("thread/1");
    let changed = t::ModelChangedEvent {
        model: "haiku".into(),
    }
    .encode_to_vec();
    append(
        &store,
        &thread,
        vec![
            ("thread.created", created("opus")),
            ("thread.turn_ended", turn(10, 20, 0.5)),
            ("thread.model_changed", changed),
            ("thread.turn_ended", turn(1, 2, 0.1)),
        ],
    )
    .await;
    let follower = Follower::new(
        env.node.clone(),
        store.clone(),
        UsageSink::new(store.clone()),
    );
    follower.appended(&thread);
    follower.step().await.unwrap();
    let svc = Usage::new(store.clone(), Arc::new(NoBudgets));
    let ctx = env.i1(&["usage:read"]);
    let first = days(&svc, &ctx).await;
    assert_eq!(seen(&first), rows(&[("haiku", 1, 1), ("opus", 10, 1)]));
    let tokens: u64 = first
        .iter()
        .map(|r| r.output_tokens + r.cache_read_tokens + r.cache_write_tokens)
        .sum();
    assert_eq!(
        tokens,
        20 + 2 + 2 * (1 + 2),
        "output and cache tokens are summed too"
    );
    let since = u::DaysRequest {
        since_day: Some("9999-01-01".into()),
    }
    .encode_to_vec();
    let later = unary(svc.dispatch(&ctx, "days", &since)).await.unwrap();
    assert!(
        u::DaysReply::decode(later.as_slice())
            .unwrap()
            .rows
            .is_empty(),
        "since_day filters"
    );

    follower.reset(&thread).await.unwrap();
    follower.step().await.unwrap();
    assert_eq!(
        days(&svc, &ctx).await,
        first,
        "a reset forgets the thread, then feeds it again"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn entries_fed_again_are_counted_once() {
    let env = TestEnv::new();
    let store = env.store();
    let thread = env.addr("thread/1");
    append(
        &store,
        &thread,
        vec![
            ("thread.created", created("opus")),
            ("thread.turn_ended", turn(10, 20, 0.5)),
        ],
    )
    .await;
    let entries = read_all(&store, &thread, 100).await.unwrap();
    let sink = UsageSink::new(store.clone());
    let svc = Usage::new(store.clone(), Arc::new(NoBudgets));
    let ctx = env.i1(&["usage:read"]);

    // A round that fails after feeding (no `done`) leaves the thread's
    // position where it was, so the next round feeds the same entries.
    sink.entries(&thread, &entries).await.unwrap();
    sink.entries(&thread, &entries).await.unwrap();
    sink.done().await.unwrap();
    assert_eq!(seen(&days(&svc, &ctx).await), rows(&[("opus", 10, 1)]));

    // A crash after `done` but before the follower saves the position:
    // a fresh sink is fed the same entries again.
    let sink = UsageSink::new(store.clone());
    sink.entries(&thread, &entries).await.unwrap();
    sink.done().await.unwrap();
    assert_eq!(seen(&days(&svc, &ctx).await), rows(&[("opus", 10, 1)]));

    // A new entry is still counted.
    append(
        &store,
        &thread,
        vec![("thread.turn_ended", turn(5, 0, 0.0))],
    )
    .await;
    let entries = read_all(&store, &thread, 100).await.unwrap();
    sink.entries(&thread, &entries).await.unwrap();
    sink.done().await.unwrap();
    assert_eq!(seen(&days(&svc, &ctx).await), rows(&[("opus", 15, 2)]));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_later_round_books_turns_under_the_stored_model() {
    let env = TestEnv::new();
    let store = env.store();
    let thread = env.addr("thread/1");
    let other = env.addr("thread/2");
    append(
        &store,
        &thread,
        vec![
            ("thread.created", created("opus")),
            ("thread.turn_ended", turn(10, 0, 0.0)),
        ],
    )
    .await;
    // A thread with no model event books its turns as "unknown".
    append(&store, &other, vec![("thread.turn_ended", turn(3, 0, 0.0))]).await;
    let follower = Follower::new(
        env.node.clone(),
        store.clone(),
        UsageSink::new(store.clone()),
    );
    follower.appended(&thread);
    follower.appended(&other);
    follower.step().await.unwrap();

    // Round two has no `created`: the model comes from the stored value,
    // and a session_started with no model does not replace it.
    let started = t::SessionStartedEvent {
        model: String::new(),
        ..Default::default()
    }
    .encode_to_vec();
    append(
        &store,
        &thread,
        vec![
            ("thread.session_started", started),
            ("thread.turn_ended", turn(1, 0, 0.0)),
        ],
    )
    .await;
    let follower = Follower::new(
        env.node.clone(),
        store.clone(),
        UsageSink::new(store.clone()),
    );
    follower.appended(&thread);
    follower.step().await.unwrap();
    let svc = Usage::new(store.clone(), Arc::new(NoBudgets));
    let ctx = env.i1(&["usage:read"]);
    assert_eq!(
        seen(&days(&svc, &ctx).await),
        rows(&[("opus", 11, 2), ("unknown", 3, 1)])
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_reset_forgets_the_model_too() {
    let env = TestEnv::new();
    let store = env.store();
    let thread = env.addr("thread/1");
    append(
        &store,
        &thread,
        vec![
            ("thread.created", created("opus")),
            ("thread.turn_ended", turn(10, 0, 0.0)),
        ],
    )
    .await;
    let entries = read_all(&store, &thread, 100).await.unwrap();
    let sink = UsageSink::new(store.clone());
    sink.entries(&thread, &entries).await.unwrap();
    sink.done().await.unwrap();

    // A fork whose new chain has a turn before any model entry: that turn
    // is not booked under the pre-fork model.
    sink.reset(&thread).await.unwrap();
    sink.entries(&thread, &entries[1..]).await.unwrap();
    sink.done().await.unwrap();
    let svc = Usage::new(store.clone(), Arc::new(NoBudgets));
    let ctx = env.i1(&["usage:read"]);
    assert_eq!(seen(&days(&svc, &ctx).await), rows(&[("unknown", 10, 1)]));
}

#[tokio::test(flavor = "multi_thread")]
async fn bad_input_and_a_bad_index_are_usage_failed() {
    let env = TestEnv::new();
    let store = env.store();
    let svc = Usage::new(store.clone(), Arc::new(NoBudgets));
    let ctx = env.i1(&["usage:read"]);
    let args = u::DaysRequest {
        since_day: Some("2026-1-5".into()),
    }
    .encode_to_vec();
    let err = unary(svc.dispatch(&ctx, "days", &args)).await.unwrap_err();
    assert_eq!(
        err.code, "h7/usage_failed",
        "a date that is not zero-padded"
    );

    store
        .index()
        .put_state("usage/threads", &[0xff, 0xff, 0xff])
        .unwrap();
    let args = u::DaysRequest { since_day: None }.encode_to_vec();
    let err = unary(svc.dispatch(&ctx, "days", &args)).await.unwrap_err();
    assert_eq!(err.code, "h7/usage_failed", "an undecodable index");
}

#[tokio::test(flavor = "multi_thread")]
async fn budget_reports_the_grant() {
    let env = TestEnv::new();
    let store = env.store();
    let svc = Usage::new(store, Arc::new(NoBudgets));
    let mut limits = env.limits(Level::I1, &["usage:read"], false);
    limits.token_budget = Some(5_000);
    limits.wall_budget_ms = Some(60_000);
    limits.concurrency = Some(2);
    let expires_at = limits.expires_at;
    let ctx = env.ctx("thread/t1", limits);
    let args = u::BudgetRequest {}.encode_to_vec();
    let reply = unary(svc.dispatch(&ctx, "budget", &args)).await.unwrap();
    let b = u::BudgetReply::decode(reply.as_slice())
        .unwrap()
        .budget
        .unwrap();
    assert_eq!(b.token_budget, Some(5_000));
    assert_eq!(b.wall_budget_ms, Some(60_000));
    assert_eq!(b.concurrency, Some(2));
    assert_eq!(b.expires_at, expires_at * 1000, "seconds become ms");
    assert_eq!((b.isolation.as_str(), b.tokens_used), ("I1", None));
}
