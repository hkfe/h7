//! The state tree: properties derived from thread log entries, each
//! stamped with the gateway-wide version that last changed it.

use std::collections::{BTreeMap, HashMap};

use serde_json::Value;
use spike_core::{Address, matches, pb};

/// One property change. `seq` is the gateway-wide version of the change,
/// not a thread log seq, so one watermark covers every thread a client
/// watches: "everything after `seq`" is exactly the props changed since.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize, PartialEq)]
pub struct Delta {
    pub addr: String,
    pub prop: String,
    pub value: Value,
    pub seq: u64,
}

struct Prop {
    value: Value,
    ver: u64,
}

struct Node {
    addr: Address,
    props: BTreeMap<String, Prop>,
}

/// Nodes keyed by address, each a map of named JSON properties.
///
/// Derivation rules (payloads are UTF-8 JSON):
/// - `send`: `status = "running"`, `messages += 1`
/// - `turn_end`: `status = "idle"`
/// - `tokens`: `tokens += n`, payload `{"n": u64}` or a bare number
/// - `subagent_start`: child `agent/<id>` gets `status = "running"`, payload `{"id": ..}`
/// - `subagent_end`: child `agent/<id>` gets `status = "done"`
/// - any other kind: no change
///
/// A property only emits a delta when its value changes. Entries are
/// deduped per thread by log seq (seqs start at 1; an entry at or below
/// the last applied seq is ignored), so at-least-once delivery is safe.
#[derive(Default)]
pub struct StateTree {
    nodes: BTreeMap<String, Node>,
    applied: HashMap<Address, u64>,
    version: u64,
    gaps: u64,
    skipped: u64,
}

impl StateTree {
    /// Folds one log entry of `thread` into the tree; returns the changes.
    pub fn apply(&mut self, thread: &Address, e: &pb::LogEntry) -> Vec<Delta> {
        self.apply_addressed(thread, e)
            .into_iter()
            .map(|(_, d)| d)
            .collect()
    }

    /// Like `apply`, keeping each delta's parsed address for pattern
    /// matching during fan-out.
    pub(crate) fn apply_addressed(
        &mut self,
        thread: &Address,
        e: &pb::LogEntry,
    ) -> Vec<(Address, Delta)> {
        let last = self.applied.get(thread).copied().unwrap_or(0);
        if e.seq <= last {
            return Vec::new();
        }
        if e.seq > last + 1 {
            // The real replicator would fetch the gap with `LogStore::since`.
            self.gaps += 1;
        }
        self.applied.insert(thread.clone(), e.seq);

        let mut out = Vec::new();
        match e.kind.as_str() {
            "send" => {
                self.set(thread, "status", Value::from("running"), &mut out);
                self.add(thread, "messages", 1, &mut out);
            }
            "turn_end" => self.set(thread, "status", Value::from("idle"), &mut out),
            "tokens" => match parse(&e.payload).and_then(|v| v.as_u64().or(v["n"].as_u64())) {
                Some(n) => self.add(thread, "tokens", n, &mut out),
                None => self.skipped += 1,
            },
            "subagent_start" | "subagent_end" => match parse(&e.payload).and_then(|v| agent_id(&v))
            {
                Some(id) => {
                    let status = if e.kind == "subagent_start" {
                        "running"
                    } else {
                        "done"
                    };
                    let child = thread.child("agent", &id);
                    self.set(&child, "status", Value::from(status), &mut out);
                }
                None => self.skipped += 1,
            },
            _ => {}
        }
        out
    }

    /// Every property under `pattern`, oldest change first.
    pub fn snapshot(&self, pattern: &str) -> Vec<Delta> {
        self.snapshot_since(pattern, 0)
    }

    /// Properties under `pattern` changed after version `last_seq`, oldest
    /// change first. A `last_seq` from the future (a client of an earlier
    /// gateway lifetime) gets the full snapshot.
    pub fn snapshot_since(&self, pattern: &str, last_seq: u64) -> Vec<Delta> {
        let last_seq = if last_seq > self.version { 0 } else { last_seq };
        let mut out: Vec<Delta> = self
            .nodes
            .iter()
            .filter(|(_, node)| matches(pattern, &node.addr))
            .flat_map(|(key, node)| {
                node.props
                    .iter()
                    .filter(move |(_, p)| p.ver > last_seq)
                    .map(move |(name, p)| Delta {
                        addr: key.clone(),
                        prop: name.clone(),
                        value: p.value.clone(),
                        seq: p.ver,
                    })
            })
            .collect();
        out.sort_by_key(|d| d.seq);
        out
    }

    /// The version of the latest change (0 before any).
    pub fn version(&self) -> u64 {
        self.version
    }

    /// Entries that arrived with a seq gap, and entries whose payload
    /// could not be read.
    pub fn anomalies(&self) -> (u64, u64) {
        (self.gaps, self.skipped)
    }

    fn set(&mut self, addr: &Address, prop: &str, value: Value, out: &mut Vec<(Address, Delta)>) {
        let key = addr.to_string();
        let node = self.nodes.entry(key.clone()).or_insert_with(|| Node {
            addr: addr.clone(),
            props: BTreeMap::new(),
        });
        if node.props.get(prop).is_some_and(|p| p.value == value) {
            return;
        }
        self.version += 1;
        let ver = self.version;
        node.props.insert(
            prop.to_owned(),
            Prop {
                value: value.clone(),
                ver,
            },
        );
        out.push((
            addr.clone(),
            Delta {
                addr: key,
                prop: prop.to_owned(),
                value,
                seq: ver,
            },
        ));
    }

    fn add(&mut self, addr: &Address, prop: &str, n: u64, out: &mut Vec<(Address, Delta)>) {
        let current = self
            .nodes
            .get(&addr.to_string())
            .and_then(|node| node.props.get(prop))
            .and_then(|p| p.value.as_u64())
            .unwrap_or(0);
        self.set(addr, prop, Value::from(current + n), out);
    }
}

fn parse(payload: &[u8]) -> Option<Value> {
    serde_json::from_slice(payload).ok()
}

fn agent_id(v: &Value) -> Option<String> {
    match &v["id"] {
        Value::String(s) if !s.is_empty() && !s.contains('/') => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}
