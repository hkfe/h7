#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::BTreeMap;

use h7_kernel::{Address, LogEntry};
use h7_plugins_host::derive::{KINDS, PluginDeriver};
use h7_services_api::pb::plugins::{
    PanelElement, PanelElementKind, PanelRemovedEvent, PanelSetEvent, StartedEvent, StoppedEvent,
};
use h7_statetree::Value;
use h7_statetree::derive::{DeriveError, Deriver, Op, Tx};
use h7_statetree::traits::TreeRead;
use prost::Message;

#[derive(Default)]
struct Tree(BTreeMap<(String, String), Value>);

impl TreeRead for Tree {
    fn get(&self, addr: &Address, prop: &str) -> Option<&Value> {
        self.0.get(&(addr.to_string(), prop.to_string()))
    }

    fn exists(&self, addr: &Address) -> bool {
        self.0.keys().any(|(a, _)| *a == addr.to_string())
    }
}

fn plugin() -> Address {
    "h7://you/laptop/plugin/manager".parse().unwrap()
}

fn entry(kind: &str, payload: Vec<u8>) -> LogEntry {
    LogEntry {
        seq: 1,
        prev_hash: h7_kernel::Hash::default(),
        time_ms: 0,
        cause: None,
        actor: plugin(),
        kind: kind.into(),
        taint: h7_kernel::taint::PLUGIN,
        payload: payload.into(),
    }
}

fn set(prop: &str, value: Value) -> Op {
    Op::Set {
        addr: plugin(),
        prop: prop.into(),
        value,
    }
}

#[test]
fn the_kinds_are_the_schemas_log_kinds() {
    for k in KINDS {
        assert!(
            h7_services_api::registry::event_by_log_kind(k).is_some(),
            "{k}"
        );
    }
    assert_eq!(PluginDeriver.kinds(), &KINDS);
}

#[test]
fn the_deriver_has_a_fixed_name() {
    assert_eq!(PluginDeriver.name(), "h7-plugins-host/plugin");
}

#[test]
fn started_clears_the_old_subtree_and_sets_the_node() {
    let mut tree = Tree::default();
    let notice: Address = "h7://you/laptop/plugin/manager/notice/n1".parse().unwrap();
    tree.0
        .insert((notice.to_string(), "message".into()), Value::from("old"));
    let mut tx = Tx::new(&tree);
    let e = entry(
        "plugins.started",
        StartedEvent {
            name: "manager".into(),
            version: "1.2.0".into(),
            runs: "home".into(),
        }
        .encode_to_vec(),
    );
    PluginDeriver.derive(&plugin(), &e, &mut tx).unwrap();
    let ops = tx.into_ops();
    assert_eq!(ops[0], Op::Remove { addr: plugin() });
    assert_eq!(
        ops.iter()
            .filter(|op| matches!(op, Op::Remove { .. }))
            .count(),
        1,
        "one remove, before every set: {ops:?}"
    );
    assert!(
        ops.iter()
            .all(|op| !matches!(op, Op::Set { addr, .. } if *addr == notice)),
        "the old notice is not set again"
    );
    assert!(ops.contains(&set("status", Value::from("running"))));
    assert!(ops.contains(&set("version", Value::from("1.2.0"))));
    assert!(ops.contains(&set("runs", Value::from("home"))));
    assert!(ops.contains(&set("restarts", Value::U64(0))));
    assert!(ops.contains(&set("code", Value::from(""))));
    assert!(ops.contains(&set("message", Value::from(""))));
    assert!(ops.contains(&set("cause", Value::from(""))));
}

#[test]
fn started_keeps_the_restart_count() {
    let mut tree = Tree::default();
    tree.0
        .insert((plugin().to_string(), "restarts".into()), Value::U64(3));
    let mut tx = Tx::new(&tree);
    let e = entry(
        "plugins.started",
        StartedEvent {
            name: "manager".into(),
            version: "1.2.0".into(),
            runs: "home".into(),
        }
        .encode_to_vec(),
    );
    PluginDeriver.derive(&plugin(), &e, &mut tx).unwrap();
    assert!(tx.into_ops().contains(&set("restarts", Value::U64(3))));
}

#[test]
fn stopped_keeps_the_version_and_shows_code_message_cause_and_restarts() {
    let mut tree = Tree::default();
    tree.0.insert(
        (plugin().to_string(), "version".into()),
        Value::from("1.2.0"),
    );
    tree.0.insert(
        (plugin().to_string(), "runs".into()),
        Value::from("with-thread"),
    );
    let stop = StoppedEvent {
        name: "manager".into(),
        code: "h7/plugin_error".into(),
        message: "manager stopped after 5 errors in a minute".into(),
        cause: "src/profile.luau:38 floor() got nil".into(),
        restarts: 2,
    }
    .encode_to_vec();
    let mut tx = Tx::new(&tree);
    PluginDeriver
        .derive(&plugin(), &entry("plugins.stopped", stop), &mut tx)
        .unwrap();
    let ops = tx.into_ops();
    assert_eq!(
        ops[0],
        Op::Remove { addr: plugin() },
        "views of the dead incarnation go"
    );
    assert!(ops.contains(&set("status", Value::from("stopped"))));
    assert!(ops.contains(&set("version", Value::from("1.2.0"))));
    assert!(ops.contains(&set("runs", Value::from("with-thread"))));
    assert!(ops.contains(&set("code", Value::from("h7/plugin_error"))));
    assert!(ops.contains(&set(
        "message",
        Value::from("manager stopped after 5 errors in a minute")
    )));
    assert!(ops.contains(&set(
        "cause",
        Value::from("src/profile.luau:38 floor() got nil")
    )));
    assert!(ops.contains(&set("restarts", Value::U64(2))));
}

#[test]
fn a_bad_payload_is_a_payload_error() {
    let tree = Tree::default();
    let mut tx = Tx::new(&tree);
    let err = PluginDeriver
        .derive(
            &plugin(),
            &entry("plugins.started", vec![0xff, 0xff]),
            &mut tx,
        )
        .unwrap_err();
    assert!(matches!(err, DeriveError::Payload { ref kind, .. } if kind == "plugins.started"));
}

#[test]
fn another_kind_is_a_payload_error() {
    let tree = Tree::default();
    let mut tx = Tx::new(&tree);
    let err = PluginDeriver
        .derive(&plugin(), &entry("thread.turn", Vec::new()), &mut tx)
        .unwrap_err();
    assert!(matches!(err, DeriveError::Payload { ref kind, .. } if kind == "thread.turn"));
    assert!(tx.into_ops().is_empty());
}

#[test]
fn a_log_that_is_not_a_plugins_is_an_address_error_with_no_ops() {
    let svc: Address = "h7://you/laptop/svc/plugins".parse().unwrap();
    let tree = Tree::default();
    let mut tx = Tx::new(&tree);
    let e = entry(
        "plugins.started",
        StartedEvent {
            name: "manager".into(),
            version: "1.2.0".into(),
            runs: "home".into(),
        }
        .encode_to_vec(),
    );
    let err = PluginDeriver.derive(&svc, &e, &mut tx).unwrap_err();
    assert!(matches!(err, DeriveError::Address(_)), "{err:?}");
    assert!(
        tx.into_ops().is_empty(),
        "svc/plugins' subtree is untouched"
    );
}

fn panel(id: &str) -> Address {
    plugin().child("panel", id).unwrap()
}

fn panel_set(name: &str, id: &str) -> LogEntry {
    let e = PanelSetEvent {
        name: name.into(),
        id: id.into(),
        title: "Sync".into(),
        elements: vec![PanelElement {
            id: "state".into(),
            kind: PanelElementKind::Text as i32,
            text: "up to date".into(),
            tone: "ok".into(),
            ..PanelElement::default()
        }],
    };
    entry("plugins.panel_set", e.encode_to_vec())
}

fn panel_removed(name: &str, id: &str) -> LogEntry {
    let e = PanelRemovedEvent {
        name: name.into(),
        id: id.into(),
    };
    entry("plugins.panel_removed", e.encode_to_vec())
}

#[test]
fn panel_set_sets_the_panel_node_title_and_encoded_elements() {
    let tree = Tree::default();
    let mut tx = Tx::new(&tree);
    PluginDeriver
        .derive(&plugin(), &panel_set("manager", "status"), &mut tx)
        .unwrap();
    let element = PanelElement {
        id: "state".into(),
        kind: PanelElementKind::Text as i32,
        text: "up to date".into(),
        tone: "ok".into(),
        ..PanelElement::default()
    };
    assert_eq!(
        tx.into_ops(),
        vec![
            Op::Set {
                addr: panel("status"),
                prop: "title".into(),
                value: Value::from("Sync"),
            },
            Op::Set {
                addr: panel("status"),
                prop: "elements".into(),
                value: Value::List(vec![Value::Bytes(element.encode_to_vec().into())]),
            },
        ]
    );
}

#[test]
fn panel_removed_removes_the_panel_node() {
    let tree = Tree::default();
    let mut tx = Tx::new(&tree);
    PluginDeriver
        .derive(&plugin(), &panel_removed("manager", "status"), &mut tx)
        .unwrap();
    assert_eq!(
        tx.into_ops(),
        vec![Op::Remove {
            addr: panel("status")
        }]
    );
}

#[test]
fn a_panel_event_for_another_plugin_is_refused_with_no_ops() {
    for e in [
        panel_set("other", "status"),
        panel_removed("other", "status"),
    ] {
        let tree = Tree::default();
        let mut tx = Tx::new(&tree);
        let err = PluginDeriver.derive(&plugin(), &e, &mut tx).unwrap_err();
        assert!(matches!(err, DeriveError::Payload { .. }), "{err:?}");
        assert!(tx.into_ops().is_empty());
    }
}

#[test]
fn a_panel_id_that_is_not_one_segment_is_an_address_error() {
    for e in [panel_set("manager", "a/b"), panel_removed("manager", "")] {
        let tree = Tree::default();
        let mut tx = Tx::new(&tree);
        let err = PluginDeriver.derive(&plugin(), &e, &mut tx).unwrap_err();
        assert!(matches!(err, DeriveError::Address(_)), "{err:?}");
        assert!(tx.into_ops().is_empty());
    }
}

#[test]
fn a_start_removes_the_last_incarnations_panels() {
    let mut tree = Tree::default();
    tree.0.insert(
        (panel("status").to_string(), "title".into()),
        Value::from("Sync"),
    );
    let mut tx = Tx::new(&tree);
    let e = entry(
        "plugins.started",
        StartedEvent {
            name: "manager".into(),
            version: "1.2.0".into(),
            runs: "home".into(),
        }
        .encode_to_vec(),
    );
    PluginDeriver.derive(&plugin(), &e, &mut tx).unwrap();
    let ops = tx.into_ops();
    assert_eq!(ops[0], Op::Remove { addr: plugin() }, "the subtree goes");
    assert!(
        ops.iter()
            .all(|op| !matches!(op, Op::Set { addr, .. } if *addr == panel("status"))),
        "the panel is not set again: {ops:?}"
    );
}
