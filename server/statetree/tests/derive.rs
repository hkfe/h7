#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support;

use std::sync::Arc;

use bytes::Bytes;
use h7_kernel::{Address, Hash, LogEntry};
use std::collections::HashMap;

use h7_statetree::Value;
use h7_statetree::derive::{DeriveError, Deriver, Derivers, Op, Tx, child};
use h7_statetree::traits::TreeRead;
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
