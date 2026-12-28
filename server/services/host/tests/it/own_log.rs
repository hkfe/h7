#![cfg(feature = "testing")]
#![allow(clippy::unwrap_used, clippy::expect_used)]

use h7_services_api::pb;
use h7_services_host::own_log::{append_event, folded, read_all};
use h7_services_host::testing::TestEnv;
use h7_store::frame::StoredEntry;
use prost::Message;

#[tokio::test(flavor = "multi_thread")]
async fn appended_events_read_back_in_order() {
    let env = TestEnv::new();
    let store = env.store();
    let log = env.addr("svc/approvals");
    assert!(read_all(&store, &log, 10).await.unwrap().is_empty());
    for id in ["a", "b"] {
        append_event(
            &store,
            &log,
            &log,
            "approvals.rule_removed",
            &pb::approvals::RuleRemovedEvent { id: id.into() },
            None,
            0,
        )
        .await
        .unwrap();
    }
    let all = read_all(&store, &log, 10).await.unwrap();
    assert_eq!(
        all.iter()
            .map(|e| e.entry.kind.as_str())
            .collect::<Vec<_>>(),
        ["approvals.rule_removed", "approvals.rule_removed"]
    );
    assert_eq!(
        pb::approvals::RuleRemovedEvent::decode(all[1].entry.payload.as_ref())
            .unwrap()
            .id,
        "b"
    );
    assert_eq!(
        read_all(&store, &log, 1).await.unwrap_err().code,
        "h7/svc_log_too_long"
    );
}

/// Counts the entries folded so far into `rule.id` (a stand-in state).
fn count(state: &mut pb::approvals::RuleRemovedEvent, _: &StoredEntry) {
    let n: u64 = state.id.parse().unwrap_or(0);
    state.id = (n + 1).to_string();
}

#[tokio::test(flavor = "multi_thread")]
async fn folded_keeps_its_position_and_folds_only_new_entries() {
    let env = TestEnv::new();
    let store = env.store();
    let log = env.addr("svc/approvals");
    for _ in 0..3 {
        append_event(
            &store,
            &log,
            &log,
            "approvals.rule_removed",
            &pb::approvals::RuleRemovedEvent { id: "x".into() },
            None,
            0,
        )
        .await
        .unwrap();
    }
    let first: pb::approvals::RuleRemovedEvent =
        folded(&store, &log, "test/count", count).await.unwrap();
    assert_eq!(first.id, "3");
    append_event(
        &store,
        &log,
        &log,
        "approvals.rule_removed",
        &pb::approvals::RuleRemovedEvent { id: "x".into() },
        None,
        0,
    )
    .await
    .unwrap();
    let second: pb::approvals::RuleRemovedEvent =
        folded(&store, &log, "test/count", count).await.unwrap();
    assert_eq!(
        second.id, "4",
        "only the new entry was folded onto the saved value"
    );
    store.index().put_state("test/count", b"junk").unwrap();
    let rebuilt: pb::approvals::RuleRemovedEvent =
        folded(&store, &log, "test/count", count).await.unwrap();
    assert_eq!(
        rebuilt.id, "4",
        "an unreadable saved value is refolded from #1"
    );
}
