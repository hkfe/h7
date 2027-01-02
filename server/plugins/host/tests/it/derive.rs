#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::BTreeMap;

use h7_kernel::{Address, LogEntry};
use h7_plugins_host::derive::{KINDS, PluginDeriver, capability};
use h7_services_api::pb::plugins::{
    HealthItem, HealthSetEvent, PanelElement, PanelElementKind, PanelRemovedEvent, PanelSetEvent,
    PluginState, Refusal, RefusedEvent, StartedEvent, StoppedEvent, Trust,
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
            trust: None,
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
            trust: None,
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
        problem: None,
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
fn a_stop_sets_its_problem_beside_the_old_strings() {
    let tree = Tree::default();
    let problem = h7_services_api::problem::notice_problem(
        "h7/plugin_error",
        "manager stopped",
        "",
        None,
        "plugin:manager",
    );
    let stop = StoppedEvent {
        name: "manager".into(),
        code: "h7/plugin_error".into(),
        message: "manager stopped".into(),
        cause: String::new(),
        restarts: 1,
        problem: Some(problem.clone()),
    }
    .encode_to_vec();
    let mut tx = Tx::new(&tree);
    PluginDeriver
        .derive(&plugin(), &entry("plugins.stopped", stop), &mut tx)
        .unwrap();
    let ops = tx.into_ops();
    assert!(ops.contains(&set("code", Value::from("h7/plugin_error"))));
    assert!(ops.contains(&set(
        "problem",
        Value::Bytes(bytes::Bytes::from(problem.encode_to_vec()))
    )));
    assert_eq!(
        (problem.code.as_str(), problem.from.as_str()),
        ("h7/plugin_error", "plugin:manager")
    );
    // A stop with no envelope (an older entry) sets none.
    let mut tx = Tx::new(&tree);
    PluginDeriver
        .derive(&plugin(), &stopped(), &mut tx)
        .unwrap();
    assert!(
        !tx.into_ops()
            .iter()
            .any(|op| matches!(op, Op::Set { prop, .. } if prop == "problem"))
    );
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
            trust: None,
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
            trust: None,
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

fn enum_value(n: i32) -> Value {
    Value::I64(i64::from(n))
}

fn started(version: &str, trust: Option<Trust>) -> LogEntry {
    let e = StartedEvent {
        name: "manager".into(),
        version: version.into(),
        runs: "home".into(),
        trust: trust.map(|t| t as i32),
    };
    entry("plugins.started", e.encode_to_vec())
}

fn stopped() -> LogEntry {
    let e = StoppedEvent {
        name: "manager".into(),
        code: "h7/plugin_error".into(),
        message: "manager stopped".into(),
        cause: String::new(),
        restarts: 1,
        problem: None,
    };
    entry("plugins.stopped", e.encode_to_vec())
}

/// Applies `ops` to `tree`, as the replicator would.
fn apply(tree: &mut Tree, ops: Vec<Op>) {
    for op in ops {
        match op {
            Op::Set { addr, prop, value } => {
                tree.0.insert((addr.to_string(), prop), value);
            }
            Op::Remove { addr } => {
                let a = addr.to_string();
                tree.0
                    .retain(|(at, _), _| *at != a && !at.starts_with(&format!("{a}/")));
            }
            Op::Add { .. } => {}
        }
    }
}

fn derive_into(tree: &mut Tree, e: &LogEntry) {
    let mut tx = Tx::new(&*tree);
    PluginDeriver.derive(&plugin(), e, &mut tx).unwrap();
    let ops = tx.into_ops();
    apply(tree, ops);
}

fn prop(tree: &Tree, name: &str) -> Option<Value> {
    tree.get(&plugin(), name).cloned()
}

#[test]
fn state_follows_start_and_stop_beside_status() {
    let mut tree = Tree::default();
    derive_into(&mut tree, &started("1.2.0", None));
    assert_eq!(
        prop(&tree, "state"),
        Some(enum_value(PluginState::Running as i32))
    );
    assert_eq!(prop(&tree, "status"), Some(Value::from("running")));
    derive_into(&mut tree, &stopped());
    assert_eq!(
        prop(&tree, "state"),
        Some(enum_value(PluginState::Stopped as i32))
    );
    assert_eq!(prop(&tree, "status"), Some(Value::from("stopped")));
    derive_into(&mut tree, &started("1.2.0", None));
    assert_eq!(
        prop(&tree, "state"),
        Some(enum_value(PluginState::Running as i32)),
        "a restart runs again"
    );
}

#[test]
fn trust_comes_from_the_started_entry_and_stays_after_a_stop() {
    for trust in [Trust::Official, Trust::Community, Trust::Dev, Trust::Agent] {
        let mut tree = Tree::default();
        derive_into(&mut tree, &started("1.2.0", Some(trust)));
        assert_eq!(prop(&tree, "trust"), Some(enum_value(trust as i32)));
        derive_into(&mut tree, &stopped());
        assert_eq!(
            prop(&tree, "trust"),
            Some(enum_value(trust as i32)),
            "{trust:?} stays"
        );
    }
    let mut tree = Tree::default();
    derive_into(&mut tree, &started("1.2.0", None));
    assert_eq!(prop(&tree, "trust"), None, "an unknown source is unset");
}

#[test]
fn the_capability_is_set_on_start_and_cleared_on_stop() {
    let mut tree = Tree::default();
    derive_into(&mut tree, &started("2.4.1", None));
    assert_eq!(
        prop(&tree, "capability"),
        Some(Value::from("plugin:manager.v2"))
    );
    derive_into(&mut tree, &stopped());
    assert_eq!(prop(&tree, "capability"), None);
}

#[test]
fn a_capability_takes_the_major_of_a_semver_version() {
    assert_eq!(capability("git", "1.0.0").as_deref(), Some("plugin:git.v1"));
    assert_eq!(
        capability("git", "0.3.0-dev").as_deref(),
        Some("plugin:git.v0")
    );
    assert_eq!(capability("git", "latest"), None);
}

fn refused(name: &str, count: u64) -> LogEntry {
    let e = RefusedEvent {
        name: name.into(),
        refusals: vec![Refusal {
            tool: "git:write".into(),
            code: "h7/tool_not_granted".into(),
            count,
            scope_hint: "declare scopes = [\"write\"] for git in [services] in plugin.toml".into(),
            first_ms: 1,
            last_ms: 2,
        }],
    };
    entry("plugins.refused", e.encode_to_vec())
}

/// The `refusals` rows, decoded.
fn refusals(tree: &Tree) -> Vec<Refusal> {
    match prop(tree, "refusals") {
        Some(Value::List(items)) => (items.iter())
            .map(|v| match v {
                Value::Bytes(b) => Refusal::decode(b.as_ref()).unwrap(),
                other => panic!("not bytes: {other:?}"),
            })
            .collect(),
        None => Vec::new(),
        other => panic!("not a list: {other:?}"),
    }
}

#[test]
fn refusals_are_set_whole_kept_on_stop_and_cleared_on_start() {
    let mut tree = Tree::default();
    derive_into(&mut tree, &started("1.2.0", None));
    derive_into(&mut tree, &refused("manager", 1));
    derive_into(&mut tree, &refused("manager", 312));
    let rows = refusals(&tree);
    assert_eq!(rows.len(), 1);
    assert_eq!((rows[0].tool.as_str(), rows[0].count), ("git:write", 312));
    derive_into(&mut tree, &stopped());
    assert_eq!(refusals(&tree)[0].count, 312, "a stop keeps them");
    derive_into(&mut tree, &started("1.2.0", None));
    assert!(refusals(&tree).is_empty(), "the host writes them again");
}

#[test]
fn refusals_for_another_plugin_are_refused() {
    let tree = Tree::default();
    let mut tx = Tx::new(&tree);
    let err = PluginDeriver
        .derive(&plugin(), &refused("git", 1), &mut tx)
        .unwrap_err();
    assert!(matches!(err, DeriveError::Payload { .. }), "{err:?}");
}

fn health(name: &str, level: &str, at_ms: u64) -> LogEntry {
    let e = HealthSetEvent {
        name: name.into(),
        items: vec![HealthItem {
            level: level.into(),
            text: "offline".into(),
            next: Some("check your connection".into()),
            code: Some("h7/net_unreachable".into()),
            class: Some("network".into()),
        }],
        at_ms,
    };
    entry("plugins.health_set", e.encode_to_vec())
}

/// The `health` items, decoded.
fn health_items(tree: &Tree) -> Vec<HealthItem> {
    match prop(tree, "health") {
        Some(Value::List(items)) => (items.iter())
            .map(|v| match v {
                Value::Bytes(b) => HealthItem::decode(b.as_ref()).unwrap(),
                other => panic!("not bytes: {other:?}"),
            })
            .collect(),
        None => Vec::new(),
        other => panic!("not a list: {other:?}"),
    }
}

#[test]
fn health_items_reach_the_node_with_their_class_and_go_at_a_stop() {
    let mut tree = Tree::default();
    derive_into(&mut tree, &started("1.2.0", None));
    derive_into(&mut tree, &health("manager", "warn", 7));
    derive_into(&mut tree, &health("manager", "error", 9));
    let items = health_items(&tree);
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].level, "error");
    assert_eq!(items[0].class.as_deref(), Some("network"));
    assert_eq!(prop(&tree, "health_ms"), Some(Value::Time(9)));
    derive_into(&mut tree, &stopped());
    assert!(health_items(&tree).is_empty(), "a stop clears them");
    assert_eq!(prop(&tree, "health_ms"), None);
    derive_into(&mut tree, &health("manager", "ok", 11));
    derive_into(&mut tree, &started("1.2.0", None));
    assert!(health_items(&tree).is_empty(), "a start clears them");
}

#[test]
fn health_for_another_plugin_is_refused() {
    let tree = Tree::default();
    let mut tx = Tx::new(&tree);
    let err = PluginDeriver
        .derive(&plugin(), &health("git", "ok", 1), &mut tx)
        .unwrap_err();
    assert!(matches!(err, DeriveError::Payload { .. }), "{err:?}");
}
