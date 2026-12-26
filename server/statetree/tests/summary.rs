#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support;

use h7_statetree::Value;
use h7_statetree::summary::{Summary, summarize};
use h7_statetree::tree::StateTree;
use support::*;

#[test]
fn counts_states_and_sums_tokens_under_a_pattern() {
    let mut t = StateTree::new(types());
    for i in 0..10u64 {
        let ag = format!("h7://you/laptop/thread/1/agent/{i}");
        t.set(
            &a(&ag),
            "status",
            if i < 7 { "running" } else { "done" }.into(),
            None,
        )
        .unwrap();
        t.set(&a(&ag), "tokens", Value::U64(i), None).unwrap();
    }
    t.set(
        &a("h7://you/laptop/thread/1"),
        "status",
        "running".into(),
        None,
    )
    .unwrap();
    t.set(
        &a("h7://you/laptop/thread/2/agent/1"),
        "tokens",
        Value::U64(1000),
        None,
    )
    .unwrap();
    t.set(&a("h7://you/laptop/vault/v"), "key", "k".into(), None)
        .unwrap();
    let s = summarize(&t, &pat("h7://you/laptop/thread/1/**"));
    assert_eq!(s.nodes, 11);
    assert_eq!(s.by_type.get("Agent"), Some(&10));
    assert_eq!(s.by_type.get("Thread"), Some(&1));
    assert_eq!(s.by_status.get("running"), Some(&8));
    assert_eq!(s.by_status.get("done"), Some(&3));
    assert_eq!(s.tokens, 45);
    let all = summarize(&t, &pat("h7://you/laptop/**"));
    assert_eq!(all.tokens, 1045);
    assert!(
        !all.by_type.contains_key("Vault"),
        "server-only nodes are not counted"
    );
    assert_eq!(
        summarize(&t, &pat("h7://you/laptop/workflow/*")),
        Summary::default()
    );
}

#[test]
fn server_only_props_are_not_counted() {
    let mut t = StateTree::new(types());
    t.set(
        &a("h7://you/laptop/thread/1"),
        "session_id",
        "s".into(),
        None,
    )
    .unwrap();
    let s = summarize(&t, &pat("h7://you/laptop/**"));
    assert_eq!(s.nodes, 1);
    assert!(s.by_status.is_empty());
    assert_eq!(s.tokens, 0);
}
