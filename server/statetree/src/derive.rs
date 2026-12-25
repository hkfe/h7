//! Derivers turn log entries into tree operations. Pure: same entries,
//! same tree, same operations (decision 2 relies on it).

use std::collections::HashMap;
use std::sync::Arc;

use h7_kernel::{Address, LogEntry};

use crate::traits::TreeRead;
use crate::value::Value;

#[derive(Clone, Debug, PartialEq)]
pub enum Op {
    Set {
        addr: Address,
        prop: String,
        value: Value,
    },
    Add {
        addr: Address,
        prop: String,
        n: i64,
    },
    Remove {
        addr: Address,
    },
}

pub struct Tx<'a> {
    read: &'a dyn TreeRead,
    ops: Vec<Op>,
}

/// `cur + n` as the tree stores it: i64 stays i64 (saturating); anything
/// else becomes u64, clamped at zero.
pub(crate) fn add_value(cur: Option<&Value>, n: i64) -> Value {
    match cur {
        Some(Value::I64(v)) => Value::I64(v.saturating_add(n)),
        other => {
            let base = other.and_then(Value::as_u64).unwrap_or(0);
            if n >= 0 {
                Value::U64(base.saturating_add(n.unsigned_abs()))
            } else {
                Value::U64(base.saturating_sub(n.unsigned_abs()))
            }
        }
    }
}

impl<'a> Tx<'a> {
    pub fn new(read: &'a dyn TreeRead) -> Tx<'a> {
        Tx {
            read,
            ops: Vec::new(),
        }
    }

    pub fn get(&self, addr: &Address, prop: &str) -> Option<Value> {
        let mut cur = self.read.get(addr, prop).filter(|v| !v.is_null()).cloned();
        for op in &self.ops {
            match op {
                Op::Set {
                    addr: a,
                    prop: p,
                    value,
                } if a == addr && p == prop => {
                    cur = (!value.is_null()).then(|| value.clone());
                }
                Op::Add {
                    addr: a,
                    prop: p,
                    n,
                } if a == addr && p == prop => cur = Some(add_value(cur.as_ref(), *n)),
                Op::Remove { addr: a } if addr.is_within(a) => cur = None,
                _ => {}
            }
        }
        cur
    }

    pub fn set(&mut self, addr: &Address, prop: &str, value: impl Into<Value>) {
        self.ops.push(Op::Set {
            addr: addr.clone(),
            prop: prop.to_owned(),
            value: value.into(),
        });
    }

    pub fn add(&mut self, addr: &Address, prop: &str, n: i64) {
        self.ops.push(Op::Add {
            addr: addr.clone(),
            prop: prop.to_owned(),
            n,
        });
    }

    pub fn remove(&mut self, addr: &Address) {
        self.ops.push(Op::Remove { addr: addr.clone() });
    }

    pub fn ops(&self) -> &[Op] {
        &self.ops
    }

    pub fn into_ops(self) -> Vec<Op> {
        self.ops
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum DeriveError {
    #[error("cannot read the {kind} payload: {why}")]
    Payload { kind: String, why: String },
    #[error("bad node address: {0}")]
    Address(String),
}

pub trait Deriver: Send + Sync + 'static {
    fn kinds(&self) -> &'static [&'static str];
    fn rules(&self) -> u32;
    /// Mixed into `Derivers::rules`, so swapping one deriver for another with
    /// the same `rules()` number still invalidates old marks (review M2).
    fn name(&self) -> &'static str {
        std::any::type_name::<Self>()
    }
    fn derive(
        &self,
        thread: &Address,
        entry: &LogEntry,
        tx: &mut Tx<'_>,
    ) -> Result<(), DeriveError>;
}

#[derive(Clone, Default)]
pub struct Derivers {
    by_kind: HashMap<&'static str, Vec<Arc<dyn Deriver>>>,
    rules: u32,
}

impl Derivers {
    pub fn new() -> Derivers {
        Derivers::default()
    }

    pub fn add(&mut self, d: Arc<dyn Deriver>) {
        let name = d.name().bytes().fold(0x811c_9dc5u32, |h, b| {
            (h ^ u32::from(b)).wrapping_mul(0x0100_0193)
        });
        self.rules = self
            .rules
            .wrapping_mul(31)
            .wrapping_add(d.rules())
            .wrapping_add(name)
            .wrapping_add(1);
        for kind in d.kinds() {
            self.by_kind.entry(*kind).or_default().push(d.clone());
        }
    }

    pub fn rules(&self) -> u32 {
        self.rules
    }

    pub fn handles(&self, kind: &str) -> bool {
        self.by_kind.contains_key(kind)
    }

    pub fn derive(
        &self,
        read: &dyn TreeRead,
        thread: &Address,
        entry: &LogEntry,
    ) -> Result<Vec<Op>, DeriveError> {
        let Some(list) = self.by_kind.get(entry.kind.as_str()) else {
            return Ok(Vec::new());
        };
        let mut tx = Tx::new(read);
        for d in list {
            d.derive(thread, entry, &mut tx)?;
        }
        Ok(tx.into_ops())
    }
}

pub fn child(parent: &Address, kind: &str, id: &str) -> Result<Address, DeriveError> {
    parent
        .child(kind, id)
        .map_err(|e| DeriveError::Address(format!("{parent} {kind}/{id}: {e}")))
}
