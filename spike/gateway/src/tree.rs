//! The state tree: properties derived from thread log entries, each
//! stamped with the gateway-wide version that last changed it.

use std::collections::{BTreeMap, HashMap};

use serde_json::Value;
use spike_core::{Address, pb};

/// One property change. `seq` is the gateway-wide version of the change,
/// not a thread log seq, so one watermark covers every thread a client
/// watches: "everything after `seq`" is exactly the props changed since.
/// Versions are only comparable within one gateway lifetime (one epoch).
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize, PartialEq)]
pub struct Delta {
    pub addr: String,
    pub prop: String,
    pub value: Value,
    pub seq: u64,
}

/// `(path below the node, full address)`. Ordering by path first lets a
/// pattern's literal prefix (`thread/42`) become a range scan.
type Key = (String, String);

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
/// - `tokens`: `tokens += n` (saturating), payload `{"n": u64}` or a bare number
/// - `subagent_start`: child `agent/<id>` gets `status = "running"`, payload `{"id": ..}`
/// - `subagent_end`: child `agent/<id>` gets `status = "done"`
/// - any other kind: no change
///
/// A property only emits a delta when its value changes. Entries are
/// deduped per thread by log seq (seqs start at 1; an entry at or below
/// the last applied seq is ignored), so at-least-once delivery is safe.
/// An entry past a gap is still applied and counted in `anomalies`; the
/// real replicator would fetch the gap with `LogStore::since` first.
#[derive(Default)]
pub struct StateTree {
    nodes: BTreeMap<Key, Node>,
    /// Each prop's latest version, so "changed after v" costs O(changed).
    by_ver: BTreeMap<u64, (Key, String)>,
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
    /// change first. `last_seq == 0` range-scans the pattern's literal
    /// prefix; a later `last_seq` walks only the changes since it. A
    /// `last_seq` above the current version gets the full snapshot. The
    /// gateway checks the epoch, so a version from another lifetime never
    /// gets here.
    pub fn snapshot_since(&self, pattern: &str, last_seq: u64) -> Vec<Delta> {
        let pat = Pattern::new(pattern);
        if last_seq == 0 || last_seq > self.version {
            return self.subtree(&pat);
        }
        self.changes_after(&pat, last_seq, usize::MAX).0
    }

    /// All props of the nodes `pat` matches, oldest change first. Scans
    /// only the nodes under the pattern's literal prefix.
    fn subtree(&self, pat: &Pattern) -> Vec<Delta> {
        let prefix = pat.prefix();
        let mut out: Vec<Delta> = self
            .nodes
            .range((prefix.clone(), String::new())..)
            .take_while(|((path, _), _)| path.starts_with(&prefix))
            .filter(|(_, node)| pat.matches(&node.addr))
            .flat_map(|((_, addr), node)| {
                node.props.iter().map(move |(name, p)| Delta {
                    addr: addr.clone(),
                    prop: name.clone(),
                    value: p.value.clone(),
                    seq: p.ver,
                })
            })
            .collect();
        out.sort_by_key(|d| d.seq);
        out
    }

    /// Props under `pat` whose latest change is after `after`, oldest
    /// first, looking at no more than `max_scan` changes. Returns the
    /// deltas, the version scanned up to (the next `after`), and whether
    /// that reached the current version.
    pub(crate) fn changes_after(
        &self,
        pat: &Pattern,
        after: u64,
        max_scan: usize,
    ) -> (Vec<Delta>, u64, bool) {
        let mut out = Vec::new();
        let mut cursor = after;
        let changes = self.by_ver.range(after.saturating_add(1)..);
        for (scanned, (ver, (key, prop))) in changes.enumerate() {
            if scanned == max_scan {
                return (out, cursor, false);
            }
            cursor = *ver;
            let Some(node) = self.nodes.get(key) else {
                continue;
            };
            if !pat.matches(&node.addr) {
                continue;
            }
            if let Some(p) = node.props.get(prop) {
                out.push(Delta {
                    addr: key.1.clone(),
                    prop: prop.clone(),
                    value: p.value.clone(),
                    seq: *ver,
                });
            }
        }
        (out, self.version.max(after), true)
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
        let key = key(addr);
        let node = self.nodes.entry(key.clone()).or_insert_with(|| Node {
            addr: addr.clone(),
            props: BTreeMap::new(),
        });
        if let Some(old) = node.props.get(prop) {
            if old.value == value {
                return;
            }
            self.by_ver.remove(&old.ver);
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
        let full = key.1.clone();
        self.by_ver.insert(ver, (key, prop.to_owned()));
        out.push((
            addr.clone(),
            Delta {
                addr: full,
                prop: prop.to_owned(),
                value,
                seq: ver,
            },
        ));
    }

    fn add(&mut self, addr: &Address, prop: &str, n: u64, out: &mut Vec<(Address, Delta)>) {
        let current = self
            .nodes
            .get(&key(addr))
            .and_then(|node| node.props.get(prop))
            .and_then(|p| p.value.as_u64())
            .unwrap_or(0);
        self.set(addr, prop, Value::from(current.saturating_add(n)), out);
    }
}

fn key(addr: &Address) -> Key {
    let mut path = String::new();
    for (i, (kind, id)) in addr.path.iter().enumerate() {
        if i > 0 {
            path.push('/');
        }
        path.push_str(kind);
        path.push('/');
        path.push_str(id);
    }
    (path, addr.to_string())
}

/// A subscribe pattern split once, matched without allocating. Same
/// rules as `spike_core::matches`: a literal matches the same segment,
/// `*` any one segment, `**` zero or more.
pub(crate) struct Pattern {
    segs: Vec<String>,
}

impl Pattern {
    pub(crate) fn new(pattern: &str) -> Self {
        let segs = if pattern.is_empty() {
            Vec::new()
        } else {
            pattern.split('/').map(str::to_owned).collect()
        };
        Pattern { segs }
    }

    pub(crate) fn matches(&self, addr: &Address) -> bool {
        glob(&self.segs, addr, 0)
    }

    /// The literal segments before the first wildcard, joined by `/`.
    /// Every matching node's path starts with it.
    fn prefix(&self) -> String {
        let lits: Vec<&str> = self
            .segs
            .iter()
            .take_while(|s| *s != "*" && *s != "**")
            .map(String::as_str)
            .collect();
        lits.join("/")
    }
}

/// Segment `i` of `addr`'s flat path: kind, id, kind, id...
fn seg(addr: &Address, i: usize) -> &str {
    let (kind, id) = &addr.path[i / 2];
    if i.is_multiple_of(2) { kind } else { id }
}

fn glob(pat: &[String], addr: &Address, i: usize) -> bool {
    let n = addr.path.len() * 2;
    match pat.split_first() {
        None => i == n,
        Some((t, rest)) if t == "**" => (i..=n).any(|j| glob(rest, addr, j)),
        Some((t, rest)) => i < n && (t == "*" || t == seg(addr, i)) && glob(rest, addr, i + 1),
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pattern_agrees_with_core_matches() {
        let addrs = [
            "h7://me/box",
            "h7://me/box/thread/42",
            "h7://me/box/thread/420",
            "h7://me/box/thread/42/agent/7",
            "h7://me/box/thread/43/agent/7",
            "h7://other/n/thread/42",
        ];
        let pats = [
            "",
            "**",
            "thread/42",
            "thread/42/**",
            "thread/*",
            "thread/*/agent/7",
            "**/agent/7",
            "thread/**/7",
            "*/*/*/*",
            "thread/4",
        ];
        for a in addrs {
            let addr: Address = a.parse().unwrap();
            for p in pats {
                assert_eq!(
                    Pattern::new(p).matches(&addr),
                    spike_core::matches(p, &addr),
                    "{p} vs {a}"
                );
            }
        }
        assert_eq!(Pattern::new("thread/42/**").prefix(), "thread/42");
        assert_eq!(Pattern::new("thread/*/agent/7").prefix(), "thread");
        assert_eq!(Pattern::new("**").prefix(), "");
    }

    fn entry(seq: u64, kind: &str) -> pb::LogEntry {
        pb::LogEntry {
            seq,
            prev_hash: vec![0; 32],
            time_ms: 0,
            cause: vec![],
            actor: String::new(),
            kind: kind.to_owned(),
            taint: 0,
            payload: vec![],
        }
    }

    #[test]
    fn resync_chunks_add_up_to_snapshot_since() {
        let mut tree = StateTree::default();
        let th = |i: u32| -> Address { format!("h7://me/box/thread/{i}").parse().unwrap() };
        for i in 0..50 {
            tree.apply(&th(i), &entry(1, "send"));
        }
        for i in (0..50).step_by(3) {
            tree.apply(&th(i), &entry(2, "turn_end"));
            tree.apply(&th(i), &entry(3, "send"));
        }
        let pat = Pattern::new("thread/*");
        let mut after = 5;
        let mut all = Vec::new();
        loop {
            let (chunk, cursor, done) = tree.changes_after(&pat, after, 7);
            assert!(chunk.len() <= 7);
            assert!(cursor >= after);
            all.extend(chunk);
            after = cursor;
            if done {
                break;
            }
        }
        assert_eq!(after, tree.version());
        assert_eq!(all, tree.snapshot_since("thread/*", 5));
        // The index walk and the prefix scan agree on the full set.
        let mut by_index = tree.changes_after(&pat, 0, usize::MAX).0;
        let mut by_scan = tree.snapshot("thread/*");
        by_index.sort_by_key(|d| d.seq);
        by_scan.sort_by_key(|d| d.seq);
        assert_eq!(by_index, by_scan);
        assert_eq!(by_scan.len(), 100);
        // One entry per prop in the index, none stale.
        assert_eq!(tree.by_ver.len(), 100);
    }
}
