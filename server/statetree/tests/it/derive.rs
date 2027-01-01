#![allow(clippy::unwrap_used, clippy::expect_used)]

use crate::support;

use std::sync::Arc;

use bytes::Bytes;
use h7_kernel::{Address, Hash, LogEntry};
use std::collections::HashMap;

use h7_statetree::Value;
use h7_statetree::derive::{DeriveError, Deriver, Derivers, Op, Tx, child};
use h7_statetree::traits::TreeRead;
use h7_statetree::tree::StateTree;
use support::*;

/// A tiny `TreeRead`, so this task does not wait for Task 3's `StateTree` (review C6).
#[derive(Default)]
struct Stub(HashMap<(Address, String), Value>);
impl TreeRead for Stub {
    fn get(&self, addr: &Address, prop: &str) -> Option<&Value> {
        self.0.get(&(addr.clone(), prop.to_owned()))
    }
    fn exists(&self, addr: &Address) -> bool {
        self.0.keys().any(|(a, _)| a == addr)
    }
}

fn entry(seq: u64, kind: &str, payload: &[u8]) -> LogEntry {
    LogEntry {
        seq,
        prev_hash: Hash::ZERO,
        time_ms: 1000 + seq,
        cause: None,
        actor: a("h7://you/laptop/thread/1"),
        kind: kind.into(),
        taint: 0,
        payload: Bytes::copy_from_slice(payload),
    }
}

struct Tokens;
impl Deriver for Tokens {
    fn kinds(&self) -> &'static [&'static str] {
        &["usage"]
    }
    fn rules(&self) -> u32 {
        1
    }
    fn derive(&self, thread: &Address, e: &LogEntry, tx: &mut Tx<'_>) -> Result<(), DeriveError> {
        let n: [u8; 8] = e.payload[..].try_into().map_err(|_| DeriveError::Payload {
            kind: e.kind.clone(),
            why: "want 8 bytes".into(),
        })?;
        tx.add(thread, "tokens", i64::from_le_bytes(n));
        if tx.get(thread, "status").is_none() {
            tx.set(thread, "status", "running");
        }
        Ok(())
    }
}

struct Spawn;
impl Deriver for Spawn {
    fn kinds(&self) -> &'static [&'static str] {
        &["spawn", "usage"]
    }
    fn rules(&self) -> u32 {
        3
    }
    fn derive(&self, thread: &Address, e: &LogEntry, tx: &mut Tx<'_>) -> Result<(), DeriveError> {
        if e.kind == "spawn" {
            let id = std::str::from_utf8(&e.payload).map_err(|err| DeriveError::Payload {
                kind: e.kind.clone(),
                why: err.to_string(),
            })?;
            tx.set(&child(thread, "agent", id)?, "status", "running");
        }
        Ok(())
    }
}

#[test]
fn tx_sees_its_own_pending_ops() {
    let mut tree = Stub::default();
    let t = a("h7://you/laptop/thread/1");
    tree.0.insert((t.clone(), "tokens".into()), Value::U64(5));
    let mut tx = Tx::new(&tree);
    assert_eq!(tx.get(&t, "tokens"), Some(Value::U64(5)));
    tx.add(&t, "tokens", 3);
    assert_eq!(tx.get(&t, "tokens"), Some(Value::U64(8)));
    tx.set(&t, "tokens", Value::U64(1));
    tx.add(&t, "tokens", -4);
    assert_eq!(
        tx.get(&t, "tokens"),
        Some(Value::U64(0)),
        "u64 clamps at zero"
    );
    tx.remove(&t);
    assert_eq!(tx.get(&t, "tokens"), None);
    assert_eq!(tx.ops().len(), 4);
}

#[test]
fn derivers_dispatch_by_kind_in_the_order_added() {
    let tree = Stub::default();
    let mut d = Derivers::new();
    d.add(Arc::new(Tokens));
    let r1 = d.rules();
    d.add(Arc::new(Spawn));
    assert_ne!(d.rules(), r1, "rules change with every deriver");
    assert!(d.handles("spawn") && d.handles("usage") && !d.handles("nope"));
    let t = a("h7://you/laptop/thread/1");
    let ops = d
        .derive(&tree, &t, &entry(1, "usage", &7i64.to_le_bytes()))
        .unwrap();
    assert_eq!(
        ops,
        vec![
            Op::Add {
                addr: t.clone(),
                prop: "tokens".into(),
                n: 7
            },
            Op::Set {
                addr: t.clone(),
                prop: "status".into(),
                value: "running".into()
            },
        ]
    );
    let ops = d.derive(&tree, &t, &entry(2, "spawn", b"7")).unwrap();
    assert_eq!(
        ops,
        vec![Op::Set {
            addr: a("h7://you/laptop/thread/1/agent/7"),
            prop: "status".into(),
            value: "running".into()
        }]
    );
    assert_eq!(d.derive(&tree, &t, &entry(3, "nope", b"")).unwrap(), vec![]);
}

#[test]
fn errors_name_the_entry_kind() {
    let tree = Stub::default();
    let mut d = Derivers::new();
    d.add(Arc::new(Tokens));
    d.add(Arc::new(Spawn));
    let t = a("h7://you/laptop/thread/1");
    let err = d
        .derive(&tree, &t, &entry(1, "usage", b"short"))
        .unwrap_err();
    assert_eq!(
        err,
        DeriveError::Payload {
            kind: "usage".into(),
            why: "want 8 bytes".into()
        }
    );
    assert!(matches!(
        d.derive(&tree, &t, &entry(2, "spawn", b"a/b")),
        Err(DeriveError::Address(_))
    ));
}

#[test]
fn same_derivers_in_the_same_order_have_the_same_rules() {
    let mut x = Derivers::new();
    x.add(Arc::new(Tokens));
    x.add(Arc::new(Spawn));
    let mut y = Derivers::new();
    y.add(Arc::new(Tokens));
    y.add(Arc::new(Spawn));
    assert_eq!(x.rules(), y.rules());
}

#[test]
fn add_keeps_the_kind_of_the_current_value() {
    let mut tree = Stub::default();
    let t = a("h7://you/laptop/thread/1");
    tree.0.insert((t.clone(), "at".into()), Value::Time(10));
    tree.0.insert((t.clone(), "cost".into()), Value::F64(1.5));
    tree.0
        .insert((t.clone(), "delta".into()), Value::I64(i64::MAX - 1));
    let mut tx = Tx::new(&tree);
    tx.add(&t, "at", 5);
    tx.add(&t, "cost", 1);
    tx.add(&t, "delta", 5);
    assert_eq!(tx.get(&t, "at"), Some(Value::Time(15)), "time stays time");
    assert_eq!(
        tx.get(&t, "cost"),
        Some(Value::F64(2.5)),
        "f64 adds as float"
    );
    assert_eq!(
        tx.get(&t, "delta"),
        Some(Value::I64(i64::MAX)),
        "i64 saturates"
    );
    tx.add(&t, "at", -100);
    assert_eq!(
        tx.get(&t, "at"),
        Some(Value::Time(0)),
        "time clamps at zero"
    );
    tx.add(&t, "fresh", -3);
    assert_eq!(
        tx.get(&t, "fresh"),
        Some(Value::U64(0)),
        "an absent property starts a u64 counter"
    );
}

struct Twice;
impl Deriver for Twice {
    fn kinds(&self) -> &'static [&'static str] {
        &["usage", "usage"]
    }
    fn rules(&self) -> u32 {
        1
    }
    fn name(&self) -> &'static str {
        "twice"
    }
    fn derive(&self, thread: &Address, _: &LogEntry, tx: &mut Tx<'_>) -> Result<(), DeriveError> {
        tx.add(thread, "tokens", 1);
        Ok(())
    }
}

#[test]
fn a_kind_listed_twice_runs_the_deriver_once() {
    let tree = Stub::default();
    let mut d = Derivers::new();
    d.add(Arc::new(Twice));
    let t = a("h7://you/laptop/thread/1");
    let ops = d.derive(&tree, &t, &entry(1, "usage", b"")).unwrap();
    assert_eq!(ops.len(), 1, "no double count: {ops:?}");
}

/// Same name and rules number, different kinds.
struct Kinds(&'static [&'static str]);
impl Deriver for Kinds {
    fn kinds(&self) -> &'static [&'static str] {
        self.0
    }
    fn rules(&self) -> u32 {
        1
    }
    fn name(&self) -> &'static str {
        "kinds"
    }
    fn derive(&self, _: &Address, _: &LogEntry, _: &mut Tx<'_>) -> Result<(), DeriveError> {
        Ok(())
    }
}

#[test]
fn rules_change_when_a_deriver_handles_another_kind() {
    let rules = |k: &'static [&'static str]| {
        let mut d = Derivers::new();
        d.add(Arc::new(Kinds(k)));
        d.rules()
    };
    assert_eq!(rules(&["usage"]), rules(&["usage"]));
    assert_ne!(rules(&["usage"]), rules(&["usage", "spawn"]));
    assert_ne!(rules(&["ab"]), rules(&["a", "b"]));
}

struct Seen;
impl Deriver for Seen {
    fn kinds(&self) -> &'static [&'static str] {
        &["usage"]
    }
    fn rules(&self) -> u32 {
        2
    }
    fn name(&self) -> &'static str {
        "seen"
    }
    fn derive(&self, thread: &Address, _: &LogEntry, tx: &mut Tx<'_>) -> Result<(), DeriveError> {
        tx.set(thread, "seen", true);
        Ok(())
    }
}

#[test]
fn derivers_run_in_the_order_added() {
    let tree = Stub::default();
    let t = a("h7://you/laptop/thread/1");
    let e = entry(1, "usage", &7i64.to_le_bytes());
    let mut fwd = Derivers::new();
    fwd.add(Arc::new(Tokens));
    fwd.add(Arc::new(Seen));
    let mut rev = Derivers::new();
    rev.add(Arc::new(Seen));
    rev.add(Arc::new(Tokens));
    let seen = Op::Set {
        addr: t.clone(),
        prop: "seen".into(),
        value: Value::Bool(true),
    };
    let f = fwd.derive(&tree, &t, &e).unwrap();
    let r = rev.derive(&tree, &t, &e).unwrap();
    assert_eq!(f.len(), 3);
    assert_eq!(f.last(), Some(&seen), "Seen runs after Tokens: {f:?}");
    assert_eq!(r.first(), Some(&seen), "Seen runs before Tokens: {r:?}");
    assert_ne!(fwd.rules(), rev.rules(), "order is part of the rules");
}

#[test]
fn a_failing_deriver_drops_every_op_for_the_entry() {
    let tree = Stub::default();
    let mut d = Derivers::new();
    d.add(Arc::new(Seen));
    d.add(Arc::new(Tokens));
    let t = a("h7://you/laptop/thread/1");
    assert!(matches!(
        d.derive(&tree, &t, &entry(1, "usage", b"short")),
        Err(DeriveError::Payload { .. })
    ));
}

#[test]
fn tx_get_handles_null_and_ancestor_removal() {
    let mut tree = Stub::default();
    let t = a("h7://you/laptop/thread/1");
    let agent = a("h7://you/laptop/thread/1/agent/7");
    tree.0.insert((t.clone(), "status".into()), Value::Null);
    tree.0
        .insert((agent.clone(), "status".into()), Value::from("running"));
    let mut tx = Tx::new(&tree);
    assert_eq!(
        tx.get(&t, "status"),
        None,
        "a null in the tree reads as absent"
    );
    tx.set(&t, "status", "idle");
    tx.set(&t, "status", Value::Null);
    assert_eq!(tx.get(&t, "status"), None, "setting null reads as absent");
    assert_eq!(tx.get(&agent, "status"), Some(Value::from("running")));
    tx.remove(&t);
    assert_eq!(
        tx.get(&agent, "status"),
        None,
        "removing an ancestor hides a descendant"
    );
    tx.set(&agent, "status", "done");
    assert_eq!(
        tx.get(&agent, "status"),
        Some(Value::from("done")),
        "a set after the remove is seen"
    );
}

#[test]
fn tx_children_add_what_it_wrote_and_drop_what_it_removed() {
    let mut tree = StateTree::new(types());
    let t = a("h7://you/laptop/thread/1");
    let one = a("h7://you/laptop/thread/1/agent/1");
    let deep = a("h7://you/laptop/thread/1/agent/1/agent/9");
    tree.set(&one, "status", "running".into(), None).unwrap();
    tree.set(&deep, "status", "running".into(), None).unwrap();
    tree.set(
        &a("h7://you/laptop/thread/10/agent/5"),
        "status",
        "running".into(),
        None,
    )
    .unwrap();
    assert_eq!(
        tree.children(&t, "agent"),
        vec![one.clone()],
        "only direct children of that thread"
    );
    let two = a("h7://you/laptop/thread/1/agent/2");
    let mut tx = Tx::new(&tree);
    tx.set(&two, "status", "starting");
    tx.set(&t, "status", "running");
    assert_eq!(tx.children(&t, "agent"), vec![one.clone(), two.clone()]);
    assert!(tx.children(&t, "prompt").is_empty());
    tx.remove(&one);
    assert_eq!(tx.children(&t, "agent"), vec![two.clone()]);
    tx.remove(&t);
    assert!(
        tx.children(&t, "agent").is_empty(),
        "removing the parent removes its children"
    );
}
