//! The last plan limits per backend and account (`systems::plan_limits`).
#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

use h7_kernel::Address;
use h7_server::systems::plan_limits::PlanLimits;
use h7_services_api::pb::thread as t;
use h7_services_host::follow::{FollowSink, Follower};
use h7_services_host::now_ms;
use h7_services_host::own_log::read_all;
use h7_services_host::testing::TestEnv;
use h7_store::log::NewEntry;
use h7_store::store::Store;
use h7_svc_usage::LimitsReader;
use prost::Message;

const HOUR: u64 = 3_600_000;
const WORK: &str = "claude.k7fm2q9x";

fn limits(limited: bool, resets_at_ms: Option<u64>) -> t::LimitsEvent {
    t::LimitsEvent {
        limited,
        resets_at_ms,
        ..Default::default()
    }
}

fn created(backend: &str) -> (&'static str, Vec<u8>) {
    let ev = t::CreatedEvent {
        backend: backend.into(),
        cwd: "/p".into(),
        ..Default::default()
    };
    ("thread.created", ev.encode_to_vec())
}

fn swapped(from: &str, backend: &str) -> (&'static str, Vec<u8>) {
    let ev = t::BackendSwappedEvent {
        from: from.into(),
        backend: backend.into(),
        ..Default::default()
    };
    ("thread.backend_swapped", ev.encode_to_vec())
}

fn hit(until: u64) -> (&'static str, Vec<u8>) {
    ("thread.limits", limits(true, Some(until)).encode_to_vec())
}

async fn append(store: &Store, thread: &Address, log: Vec<(&str, Vec<u8>)>) {
    for (kind, payload) in log {
        let entry = NewEntry::new(thread.clone(), kind, payload);
        store.logs().append(thread, entry).await.unwrap();
    }
}

#[tokio::test]
async fn a_hit_limit_holds_until_its_reset_or_five_hours_after_the_report() {
    let env = TestEnv::new();
    let last = PlanLimits::new(env.store());
    last.seen("claude", &limits(true, Some(10 * HOUR)), HOUR);
    assert_eq!(last.limited_until("claude", 2 * HOUR), Some(10 * HOUR));
    assert_eq!(last.limited_until("claude", 10 * HOUR), None, "reset");
    assert_eq!(last.limited_until(WORK, 2 * HOUR), None, "another account");
    last.seen("claude", &limits(true, None), 20 * HOUR);
    assert_eq!(last.limited_until("claude", 24 * HOUR), Some(25 * HOUR));
    assert_eq!(last.limited_until("claude", 25 * HOUR), None);
    // An older report never replaces a newer one.
    last.seen("claude", &limits(false, None), 19 * HOUR);
    assert_eq!(last.limited_until("claude", 24 * HOUR), Some(25 * HOUR));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_report_belongs_to_the_account_the_thread_was_on() {
    let env = TestEnv::new();
    let store = env.store();
    let thread = env.addr("thread/1");
    let now = now_ms();
    let (first, second) = (now + HOUR, now + 2 * HOUR);
    append(
        &store,
        &thread,
        vec![
            created("claude"),
            hit(first),
            swapped("claude", WORK),
            hit(second),
        ],
    )
    .await;
    let last = Arc::new(PlanLimits::new(store.clone()));
    let follower = Follower::new(env.node.clone(), store.clone(), last.clone());
    follower.appended(&thread);
    follower.step().await.unwrap();
    assert_eq!(last.limited_until("claude", now), Some(first));
    assert_eq!(last.limited_until(WORK, now), Some(second));

    // A server that starts again looks up where the thread is.
    let third = now + 3 * HOUR;
    append(&store, &thread, vec![hit(third)]).await;
    let last = Arc::new(PlanLimits::new(store.clone()));
    let follower = Follower::new(env.node.clone(), store.clone(), last.clone());
    follower.appended(&thread);
    follower.step().await.unwrap();
    assert_eq!(last.limited_until("claude", now), Some(first), "kept");
    assert_eq!(last.limited_until(WORK, now), Some(third));
}

#[tokio::test(flavor = "multi_thread")]
async fn entries_fed_again_after_a_move_still_count_for_the_account_before_it() {
    let env = TestEnv::new();
    let store = env.store();
    let thread = env.addr("thread/1");
    let now = now_ms();
    let until = now + HOUR;
    let log = vec![created("claude"), hit(until), swapped("claude", WORK)];
    append(&store, &thread, log).await;
    let entries = read_all(&store, &thread, 100).await.unwrap();
    let last = PlanLimits::new(store);
    // The round before failed after it was fed: the next one starts at the
    // report.
    last.entries(&thread, &entries[2..]).await.unwrap();
    last.entries(&thread, &entries[1..2]).await.unwrap();
    assert_eq!(last.limited_until("claude", now), Some(until));
    assert_eq!(last.limited_until(WORK, now), None);
}

#[tokio::test(flavor = "multi_thread")]
async fn clients_are_told_once_of_a_report_that_says_something_new() {
    let env = TestEnv::new();
    let store = env.store();
    let told = Arc::new(AtomicU32::new(0));
    let count = told.clone();
    let last = PlanLimits::new(store.clone()).telling(move || {
        count.fetch_add(1, Ordering::Relaxed);
    });
    let follower = Follower::new(env.node.clone(), store.clone(), Arc::new(last));
    let until = now_ms() + HOUR;
    // Two threads of one login report the same limit.
    for (id, want) in [("thread/1", 1), ("thread/2", 1)] {
        let thread = env.addr(id);
        append(&store, &thread, vec![created("claude"), hit(until)]).await;
        follower.appended(&thread);
        follower.step().await.unwrap();
        assert_eq!(told.load(Ordering::Relaxed), want, "{id}");
    }
    let thread = env.addr("thread/1");
    append(&store, &thread, vec![hit(until + 1)]).await;
    follower.appended(&thread);
    follower.step().await.unwrap();
    assert_eq!(told.load(Ordering::Relaxed), 2);
}

#[tokio::test]
async fn a_report_from_before_a_reset_is_not_given_out() {
    let env = TestEnv::new();
    let last = PlanLimits::new(env.store());
    let used = t::LimitsEvent {
        session: Some(0.5),
        ..Default::default()
    };
    last.seen("codex", &used, HOUR);
    last.seen("claude", &limits(true, Some(10 * HOUR)), HOUR);
    last.seen(WORK, &limits(true, None), HOUR);
    let at = |now| -> Vec<String> {
        let all = last.plan_limits(now).into_iter();
        all.map(|l| l.backend).collect()
    };
    assert_eq!(at(2 * HOUR), ["claude", WORK, "codex"]);
    assert_eq!(at(6 * HOUR), ["claude", "codex"], "five hours after it");
    assert_eq!(at(10 * HOUR), ["codex"]);
}
