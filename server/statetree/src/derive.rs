//! Derivers turn log entries into tree operations. Pure: same entries,
//! same tree, same operations (decision 2 relies on it).

use std::collections::{BTreeMap, HashMap};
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

/// `cur + n` as the tree stores it. The current value keeps its kind: i64
/// saturates, f64 adds as a float, time and u64 saturate and clamp at zero.
/// An absent (or non-numeric) value starts a u64 counter at zero, so `add`
/// only initialises u64 properties; set an i64, f64 or time property before
/// adding to it.
pub(crate) fn add_value(cur: Option<&Value>, n: i64) -> Value {
    match cur {
        Some(Value::I64(v)) => Value::I64(v.saturating_add(n)),
        // An f64 property counts in floats; i64 to f64 is the intended widening.
        Some(Value::F64(v)) => Value::F64(v + n as f64),
        Some(Value::Time(v)) => Value::Time(add_u64(*v, n)),
        Some(Value::U64(v)) => Value::U64(add_u64(*v, n)),
        _ => Value::U64(add_u64(0, n)),
    }
}

fn add_u64(base: u64, n: i64) -> u64 {
    if n >= 0 {
        base.saturating_add(n.unsigned_abs())
    } else {
        base.saturating_sub(n.unsigned_abs())
    }
}

impl<'a> Tx<'a> {
    pub fn new(read: &'a dyn TreeRead) -> Tx<'a> {
        Tx {
            read,
            ops: Vec::new(),
        }
    }

    /// The value with this transaction's pending ops applied. Scans every
    /// pending op, so a deriver that reads after each of many writes is
    /// quadratic in its op count; fine for a handful of ops per entry.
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

    /// The children of `parent` of one kind with this transaction's
    /// pending ops applied: a node it wrote is there, one it removed is
    /// not. In address order.
    pub fn children(&self, parent: &Address, kind: &str) -> Vec<Address> {
        let mut out: BTreeMap<String, Address> = self
            .read
            .children(parent, kind)
            .into_iter()
            .map(|a| (a.to_string(), a))
            .collect();
        let mine = |a: &Address| a.kind() == Some(kind) && a.parent().as_ref() == Some(parent);
        for op in &self.ops {
            match op {
                Op::Set { addr, .. } | Op::Add { addr, .. } if mine(addr) => {
                    out.insert(addr.to_string(), addr.clone());
                }
                Op::Remove { addr } => out.retain(|_, a| !a.is_within(addr)),
                _ => {}
            }
        }
        out.into_values().collect()
    }

    pub fn set(&mut self, addr: &Address, prop: &str, value: impl Into<Value>) {
        self.ops.push(Op::Set {
            addr: addr.clone(),
            prop: prop.to_owned(),
            value: value.into(),
        });
    }

    /// Adds `n` to a numeric property, keeping its kind (see `add_value`). An
    /// absent property starts as a u64 counter at zero.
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
    ///
    /// Override this with a fixed string. The default is
    /// `std::any::type_name`, which may change with the compiler version or
    /// when the type moves module; a change discards the checkpoint and every
    /// client mark, forcing a full rebuild at startup.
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

    /// Registers a deriver for each of its kinds. Its name, rules number and
    /// kinds all feed `rules()`, so handling a new kind invalidates old marks
    /// too. A kind listed twice in `kinds()` still runs the deriver once.
    pub fn add(&mut self, d: Arc<dyn Deriver>) {
        let mut h = fnv(0x811c_9dc5, d.name().as_bytes());
        for kind in d.kinds() {
            // A separator, so ["ab"] and ["a", "b"] hash differently.
            h = fnv(fnv(h, &[0xff]), kind.as_bytes());
        }
        self.rules = self
            .rules
            .wrapping_mul(31)
            .wrapping_add(d.rules())
            .wrapping_add(h)
            .wrapping_add(1);
        let kinds = d.kinds();
        for (i, kind) in kinds.iter().enumerate() {
            if !kinds.get(..i).is_some_and(|seen| seen.contains(kind)) {
                self.by_kind.entry(*kind).or_default().push(d.clone());
            }
        }
    }

    pub fn rules(&self) -> u32 {
        self.rules
    }

    pub fn handles(&self, kind: &str) -> bool {
        self.by_kind.contains_key(kind)
    }

    /// Runs every deriver for the entry's kind, in the order added. All or
    /// nothing per entry: if any deriver fails, the ops of the others for this
    /// entry are dropped too and the error is returned.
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

fn fnv(h: u32, bytes: &[u8]) -> u32 {
    bytes
        .iter()
        .fold(h, |h, b| (h ^ u32::from(*b)).wrapping_mul(0x0100_0193))
}

pub fn child(parent: &Address, kind: &str, id: &str) -> Result<Address, DeriveError> {
    parent
        .child(kind, id)
        .map_err(|e| DeriveError::Address(format!("{parent} {kind}/{id}: {e}")))
}
