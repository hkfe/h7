#![allow(clippy::unwrap_used, clippy::expect_used)]

use crate::support;

use h7_statetree::schema::{Lifetime, NodeType, NodeTypes, PropDef, Visibility};
use h7_statetree::summary::{Summary, summarize};
use h7_statetree::tree::StateTree;
use h7_statetree::{Value, ValueKind};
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

// A Workflow-like type for these tests only: `phases_done` and `phases_total`
// are shown to clients, while `status` and `tokens` are server-only, so a
// summary that ignored visibility would count them.
static WORKFLOW_PROPS: [PropDef; 4] = [
    PropDef {
        name: "status",
        n: 1,
        kind: ValueKind::Str,
        visibility: Visibility::ServerOnly,
        coalesce: false,
    },
    PropDef {
        name: "tokens",
        n: 2,
        kind: ValueKind::U64,
        visibility: Visibility::ServerOnly,
        coalesce: true,
    },
    PropDef {
        name: "phases_done",
        n: 3,
        kind: ValueKind::U64,
        visibility: Visibility::Replicated,
        coalesce: true,
    },
    PropDef {
        name: "phases_total",
        n: 4,
        kind: ValueKind::U64,
        visibility: Visibility::Replicated,
        coalesce: true,
    },
];
static WORKFLOW: NodeType = NodeType {
    name: "Workflow",
    kind: "workflow",
    visibility: Visibility::Replicated,
    lifetime: Lifetime::Derived,
    props: &WORKFLOW_PROPS,
};

fn summary_types() -> NodeTypes {
    NodeTypes::new(&[&THREAD, &AGENT, &VAULT, &WORKFLOW]).unwrap()
}

#[test]
fn server_only_props_are_not_counted() {
    let mut t = StateTree::new(summary_types());
    for w in ["h7://you/laptop/workflow/a", "h7://you/laptop/workflow/b"] {
        t.set(&a(w), "status", "running".into(), None).unwrap();
        t.set(&a(w), "tokens", Value::U64(500), None).unwrap();
    }
    t.set(
        &a("h7://you/laptop/thread/1"),
        "session_id",
        "s".into(),
        None,
    )
    .unwrap();
    let s = summarize(&t, &pat("h7://you/laptop/**"));
    assert_eq!(s.nodes, 3);
    assert!(
        s.by_status.is_empty(),
        "server-only status is not counted: {:?}",
        s.by_status
    );
    assert_eq!(s.tokens, 0, "server-only tokens are not summed");
}

#[test]
fn sums_phase_progress() {
    let mut t = StateTree::new(summary_types());
    let wa = a("h7://you/laptop/workflow/a");
    let wb = a("h7://you/laptop/workflow/b");
    t.set(&wa, "phases_done", Value::U64(2), None).unwrap();
    t.set(&wa, "phases_total", Value::U64(5), None).unwrap();
    t.set(&wb, "phases_done", Value::U64(3), None).unwrap();
    t.set(&wb, "phases_total", Value::U64(4), None).unwrap();
    let s = summarize(&t, &pat("h7://you/laptop/workflow/*"));
    assert_eq!(s.nodes, 2);
    assert_eq!(s.by_type.get("Workflow"), Some(&2));
    assert_eq!(s.phases_done, 5);
    assert_eq!(s.phases_total, 9);
    let one = summarize(&t, &pat("h7://you/laptop/workflow/a"));
    assert_eq!((one.phases_done, one.phases_total), (2, 5));
}
