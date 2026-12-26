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
    PluginDeriver.derive(&plugin(), &e, &mut tx).unwrap();
    let ops = tx.into_ops();
    assert_eq!(ops[0], Op::Remove { addr: plugin() });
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
    assert!(ops.contains(&set("runs", Value::from("home"))));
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
