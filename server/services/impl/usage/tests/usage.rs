#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::Arc;

use h7_services_api::pb::{thread as t, usage as u};
use h7_services_host::Hosted;
use h7_services_host::follow::Follower;
use h7_services_host::testing::{TestEnv, unary};
use h7_store::log::NewEntry;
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

#[tokio::test(flavor = "multi_thread")]
async fn sums_turns_by_day_and_model_and_survives_a_reset() {
    let env = TestEnv::new();
    let store = env.store();
    let thread = env.addr("thread/1");
    let created = t::CreatedEvent {
        title: None,
        backend: "claude".into(),
        model: Some("opus".into()),
        cwd: "/p".into(),
        workspace: None,
        parent: None,
        forked_from: None,
        from_seq: None,
    }
    .encode_to_vec();
    let changed = t::ModelChangedEvent { model: "haiku".into() }.encode_to_vec();
    for (kind, payload) in [
        ("thread.created", created),
        ("thread.turn_ended", turn(10, 20, 0.5)),
        ("thread.model_changed", changed),
        ("thread.turn_ended", turn(1, 2, 0.1)),
    ] {
        store
            .logs()
            .append(&thread, NewEntry::new(thread.clone(), kind, payload))
            .await
            .unwrap();
    }
    let follower = Follower::new(env.node.clone(), store.clone(), UsageSink::new(store.clone()));
    follower.appended(&thread);
    follower.step().await.unwrap();
    let svc = Usage::new(store.clone(), Arc::new(NoBudgets));
    let ctx = env.i1(&["usage:read"]);
    let days = || async {
        let args = u::DaysRequest { since_day: None }.encode_to_vec();
        let reply = unary(svc.dispatch(&ctx, "days", &args)).await.unwrap();
        u::DaysReply::decode(reply.as_slice()).unwrap().rows
    };
    let rows = days().await;
    // Sorted by model too, so a run that crosses UTC midnight between the
    // two turns (two days, opus first) still checks the same thing.
    let mut seen: Vec<_> = rows
        .iter()
        .map(|r| (r.model.as_str(), r.input_tokens, r.turns))
        .collect();
    seen.sort();
    assert_eq!(seen, [("haiku", 1, 1), ("opus", 10, 1)]);
    let tokens: u64 = rows.iter().map(|r| r.output_tokens + r.cache_read_tokens + r.cache_write_tokens).sum();
    assert_eq!(tokens, 20 + 2 + 2 * (1 + 2), "output and cache tokens are summed too");
    let since = u::DaysRequest { since_day: Some("9999-01-01".into()) }.encode_to_vec();
    let later = unary(svc.dispatch(&ctx, "days", &since)).await.unwrap();
    assert!(u::DaysReply::decode(later.as_slice()).unwrap().rows.is_empty(), "since_day filters");

    follower.reset(&thread).await.unwrap();
    follower.step().await.unwrap();
    assert_eq!(days().await, rows, "a reset subtracts the thread, then feeds it again");

    let args = u::BudgetRequest {}.encode_to_vec();
    let reply = unary(svc.dispatch(&ctx, "budget", &args)).await.unwrap();
    let b = u::BudgetReply::decode(reply.as_slice()).unwrap().budget.unwrap();
    assert_eq!((b.isolation.as_str(), b.tokens_used), ("I1", None));
}
