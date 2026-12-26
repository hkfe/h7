#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::BTreeMap;

use h7_kernel::{Address, LogEntry};
use h7_plugins_host::derive::{KINDS, PluginDeriver};
use h7_plugins_host::view_value;
use h7_services_api::pb::plugins::{StartedEvent, StoppedEvent};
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
fn started_clears_old_views_and_sets_the_node() {
    let mut tree = Tree::default();
    let view: Address = "h7://you/laptop/plugin/manager/view/main".parse().unwrap();
    tree.0
        .insert((view.to_string(), "title".into()), Value::from("Manager"));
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
            .all(|op| !matches!(op, Op::Set { addr, .. } if *addr == view)),
        "the old view is not set again"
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
fn view_values_carry_place_order_and_the_tree() {
    let tree = serde_json::json!({"t": "text", "p": {"text": "main", "n": 2, "ok": true}, "c": []});
    let b = view_value::body("status", 10.0, &tree);
    let dict = b.dict.unwrap().entries;
    assert_eq!(dict["place"].text.as_deref(), Some("status"));
    assert_eq!(dict["order"].real, Some(10.0));
    let t = dict["tree"].dict.as_ref().unwrap();
    assert_eq!(t.entries["t"].text.as_deref(), Some("text"));
    let p = t.entries["p"].dict.as_ref().unwrap();
    assert_eq!(p.entries["n"].int, Some(2));
    assert_eq!(p.entries["ok"].flag, Some(true));
    assert!(t.entries["c"].items.as_ref().unwrap().items.is_empty());
}

#[test]
fn view_numbers_map_to_int_uint_and_real() {
    let v = view_value::to_pb(&serde_json::json!([-1, u64::MAX, 1.5, null]));
    let items = v.items.unwrap().items;
    assert_eq!(items[0].int, Some(-1));
    assert_eq!(items[1].uint, Some(u64::MAX));
    assert_eq!(items[1].int, None);
    assert_eq!(items[2].real, Some(1.5));
    assert_eq!(items[3], h7_services_api::pb::tree::Value::default());
}

#[test]
fn view_payloads_decode_and_are_deterministic() {
    use h7_services_api::pb::tree::{ViewRemovedEvent, ViewSetEvent};
    // Without serde_json's `preserve_order` both maps are already sorted, so
    // this only bites when a workspace dependency unifies that feature on
    // (it does in the full workspace via `indexmap`).
    let a = serde_json::json!({"z": 1, "a": 2, "m": {"y": true, "b": false}});
    let b = serde_json::json!({"a": 2, "m": {"b": false, "y": true}, "z": 1});
    let bytes = view_value::view_set("main", "Manager", "status", 10.0, &a);
    assert_eq!(
        bytes,
        view_value::view_set("main", "Manager", "status", 10.0, &b),
        "key order never changes the hashed log bytes"
    );
    let e = ViewSetEvent::decode(bytes.as_slice()).unwrap();
    assert_eq!(e.surface, "main");
    assert_eq!(e.title, "Manager");
    assert_eq!(e.body, Some(view_value::body("status", 10.0, &a)));
    let r = ViewRemovedEvent::decode(view_value::view_removed("main").as_slice()).unwrap();
    assert_eq!(r.surface, "main");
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

/// A plugin UI node `{t, p, c: [child]}`, `levels` deep, ending in a leaf.
fn node_tree(levels: u32) -> serde_json::Value {
    let mut tree = serde_json::json!({"t": "text", "p": {"text": "leaf"}});
    for _ in 0..levels {
        tree = serde_json::json!({"t": "box", "p": {}, "c": [tree]});
    }
    tree
}

fn nested_arrays(levels: u32) -> serde_json::Value {
    let mut tree = serde_json::json!(1);
    for _ in 0..levels {
        tree = serde_json::json!([tree]);
    }
    tree
}

#[test]
fn nesting_counts_prost_decode_levels() {
    assert_eq!(view_value::nesting(&serde_json::json!("x")), 4);
    assert_eq!(view_value::nesting(&serde_json::json!([1])), 6);
    assert_eq!(view_value::nesting(&serde_json::json!({"a": 1})), 7);
    // leaf {t, p: {..}} is 6; each node level adds 5 (object 3 + array 2).
    assert_eq!(view_value::nesting(&node_tree(0)), 10);
    assert_eq!(view_value::nesting(&node_tree(3)), 25);
}

#[test]
fn a_view_at_the_nesting_limit_decodes() {
    use h7_services_api::pb::tree::ViewSetEvent;
    let exact = nested_arrays(46);
    assert_eq!(view_value::nesting(&exact), view_value::MAX_NESTING);
    let bytes = view_value::view_set("main", "Deep", "status", 1.0, &exact);
    let e = ViewSetEvent::decode(bytes.as_slice()).expect("decodes at the limit");
    assert_eq!(e.body, Some(view_value::body("status", 1.0, &exact)));

    let deepest_nodes = node_tree(17);
    assert!(view_value::nesting(&deepest_nodes) <= view_value::MAX_NESTING);
    let bytes = view_value::view_set("main", "Deep", "status", 1.0, &deepest_nodes);
    ViewSetEvent::decode(bytes.as_slice()).expect("a 17-level node tree decodes");
}

#[test]
fn a_view_past_the_nesting_limit_is_reported() {
    use h7_services_api::pb::tree::ViewSetEvent;
    assert!(view_value::nesting(&node_tree(18)) > view_value::MAX_NESTING);
    assert!(view_value::nesting(&nested_arrays(47)) > view_value::MAX_NESTING);
    // What the check prevents: far enough past it, the reader cannot decode.
    let too_deep = nested_arrays(60);
    let bytes = view_value::view_set("main", "Deep", "status", 1.0, &too_deep);
    assert!(ViewSetEvent::decode(bytes.as_slice()).is_err());
}
