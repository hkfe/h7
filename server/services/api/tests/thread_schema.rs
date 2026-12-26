#![allow(clippy::unwrap_used, clippy::expect_used)]

//! Plan 9 Task 3: the thread and limits entries exist with the log kinds
//! the thread system writes, and the Limits node and tier props exist.
//! The Limits node is declared in tree.toml (node children must be nodes
//! of the same service, and Notice is a tree node); props added to locked
//! node messages, and fields added to the locked thread.created, are
//! optional (fields.lock rule).

use h7_services_api::pb;
use h7_services_api::registry::{NODES, event_by_log_kind};
use prost::Message;

#[test]
fn thread_kinds_are_logged_events() {
    for kind in [
        "thread.created",
        "thread.titled",
        "thread.tier",
        "thread.rule_added",
        "thread.child_spawned",
        "thread.child_done",
        "thread.images",
        "limits.changed",
    ] {
        let info =
            event_by_log_kind(kind).unwrap_or_else(|| panic!("{kind} is not a logged event"));
        assert!(info.log, "{kind}");
    }
}

#[test]
fn created_round_trips() {
    let ev = pb::thread::CreatedEvent {
        kind: Some("agent".into()),
        title: Some("t".into()),
        backend: "claude".into(),
        model: Some("m".into()),
        mode: None,
        cwd: "/w".into(),
        background: Some(true),
        chain: vec![b"{}".to_vec(), b"{}".to_vec()],
        parent: Some("h7://you/laptop/thread/1".into()),
        mirrored: Some(true),
        ..Default::default()
    };
    assert_eq!(
        pb::thread::CreatedEvent::decode(ev.encode_to_vec().as_slice()).unwrap(),
        ev
    );
    let changed = pb::limits::ChangedEvent {
        hot: 1,
        warm: 2,
        parked: 3,
        hot_mb: 300,
        budget_mb: 4000,
        rate: vec![pb::limits::RateWait {
            key: "work/opus".into(),
            waiting: 3,
        }],
        spawns_waiting: 1,
        helpers_waiting: 0,
        at_ms: 9,
    };
    assert_eq!(
        pb::limits::ChangedEvent::decode(changed.encode_to_vec().as_slice()).unwrap(),
        changed
    );
    let _ = pb::thread::TitledEvent { title: "t".into() };
    let _ = pb::thread::TierEvent {
        tier: "hot".into(),
        reason: "send".into(),
    };
    let _ = pb::thread::RuleAddedEvent {
        scope: "session".into(),
        rule: "Bash(git status)".into(),
    };
    let _ = pb::thread::ChildSpawnedEvent {
        child: "h7://you/laptop/thread/2".into(),
        kind: "agent".into(),
        title: "c".into(),
        queued: false,
    };
    let _ = pb::thread::ChildDoneEvent {
        child: "h7://you/laptop/thread/2".into(),
        status: "completed".into(),
        tokens: 5,
    };
    let _ = pb::thread::ImagesEvent {
        hashes: vec![vec![0; 32]],
        media_types: vec!["image/png".into()],
    };
}

#[test]
fn the_limits_node_and_tier_props_exist() {
    let limits = NODES
        .iter()
        .find(|n| n.node == "Limits")
        .expect("a Limits node");
    assert_eq!(limits.service, "tree");
    assert_eq!(limits.path, "limits/{id}");
    assert!(limits.children.contains(&"Notice"));
    let thread = NODES.iter().find(|n| n.node == "Thread").unwrap();
    assert!(thread.children.contains(&"Workflow"));
    for node in ["Thread", "Agent", "Workflow"] {
        let info = NODES.iter().find(|n| n.node == node).unwrap();
        assert!(
            info.children.contains(&"Agent") && info.children.contains(&"Prompt"),
            "{node} holds agents and prompts"
        );
    }
    let _ = pb::tree::ThreadNode {
        tier: Some("hot".into()),
        model: Some("m".into()),
        ..Default::default()
    };
    let _ = pb::tree::AgentNode {
        tier: Some("warm".into()),
        ..Default::default()
    };
    let _ = pb::tree::WorkflowNode {
        tier: Some("cold".into()),
        tokens: Some(12),
        ..Default::default()
    };
    let _ = pb::tree::LimitsNode {
        hot: 1,
        rate_waiting: 3,
        ..Default::default()
    };
}
