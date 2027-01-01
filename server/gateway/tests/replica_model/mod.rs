//! A client replica and a log-chain model for tree subscription tests
//! (`treesub.rs`, and the tree subscription model). Own node types, so a
//! model does not depend on `tree_support`.
//!
//! The `Replica` applies a `TreeBatch` exactly as Plan 8 documents it for
//! the client: on `full` drop this subscription's data, on
//! `reset_ephemeral` drop every property without a source, for each thread
//! in `resets` drop every property sourced from it, then apply `changes` in
//! order (a `set` of `Null` clears the property, a `removed` drops the
//! node), and on a `live` batch store the marks.
#![allow(dead_code, clippy::unwrap_used, clippy::expect_used)]

use std::collections::BTreeMap;

use h7_gateway::treesub::TreeBatch;
use h7_kernel::{AddrPattern, Address, Hash, genesis_hash};
use h7_statetree::image::{Mark, Src};
use h7_statetree::schema::{Lifetime, NodeType, NodeTypes, PropDef, Visibility};
use h7_statetree::tree::{Change, StateTree, View};
use h7_statetree::{Value, ValueKind};

// ---------------------------------------------------------------- node types

pub static THREAD_PROPS: [PropDef; 3] = [
    PropDef {
        name: "status",
        n: 1,
        kind: ValueKind::Str,
        visibility: Visibility::Replicated,
        coalesce: false,
    },
    PropDef {
        name: "tokens",
        n: 2,
        kind: ValueKind::U64,
        visibility: Visibility::Replicated,
        coalesce: true,
    },
    PropDef {
        name: "secret",
        n: 3,
        kind: ValueKind::Str,
        visibility: Visibility::ServerOnly,
        coalesce: false,
    },
];
pub static THREAD: NodeType = NodeType {
    name: "Thread",
    kind: "thread",
    visibility: Visibility::Replicated,
    lifetime: Lifetime::Derived,
    props: &THREAD_PROPS,
};

pub static AGENT_PROPS: [PropDef; 2] = [
    PropDef {
        name: "status",
        n: 1,
        kind: ValueKind::Str,
        visibility: Visibility::Replicated,
        coalesce: false,
    },
    PropDef {
        name: "note",
        n: 2,
        kind: ValueKind::Str,
        visibility: Visibility::ServerOnly,
        coalesce: false,
    },
];
pub static AGENT: NodeType = NodeType {
    name: "Agent",
    kind: "agent",
    visibility: Visibility::Replicated,
    lifetime: Lifetime::Derived,
    props: &AGENT_PROPS,
};

/// A server-only node type: neither it nor its props may reach a client.
pub static JOB_PROPS: [PropDef; 1] = [PropDef {
    name: "state",
    n: 1,
    kind: ValueKind::Str,
    visibility: Visibility::Replicated,
    coalesce: false,
}];
pub static JOB: NodeType = NodeType {
    name: "Job",
    kind: "job",
    visibility: Visibility::ServerOnly,
    lifetime: Lifetime::Derived,
    props: &JOB_PROPS,
};

pub static PRESENCE_PROPS: [PropDef; 1] = [PropDef {
    name: "typing",
    n: 1,
    kind: ValueKind::Bool,
    visibility: Visibility::Replicated,
    coalesce: true,
}];
pub static PRESENCE: NodeType = NodeType {
    name: "Presence",
    kind: "client",
    visibility: Visibility::Replicated,
    lifetime: Lifetime::Ephemeral,
    props: &PRESENCE_PROPS,
};

pub fn types() -> NodeTypes {
    NodeTypes::new(&[&THREAD, &AGENT, &JOB, &PRESENCE]).unwrap()
}

pub fn type_named(name: &str) -> &'static NodeType {
    [&THREAD, &AGENT, &JOB, &PRESENCE]
        .into_iter()
        .find(|t| t.name == name)
        .unwrap()
}

/// Whether a client may see this change, judged from this file's own
/// node types (not the tree's).
pub fn client_visible(c: &Change) -> bool {
    match c {
        Change::Set { ty, prop, .. } => {
            let t = type_named(ty);
            t.prop(prop).is_some_and(|d| t.shows(d))
        }
        Change::Removed { ty, .. } => type_named(ty).visibility == Visibility::Replicated,
    }
}

pub fn a(s: &str) -> Address {
    s.parse().unwrap()
}

pub fn pat(s: &str) -> AddrPattern {
    s.parse().unwrap()
}

pub const BASE: &str = "h7://you/laptop";

pub fn thread(i: usize) -> Address {
    a(&format!("{BASE}/thread/{i}"))
}

// ------------------------------------------------------------ chain model

/// One thread's log as the store would hold it: a hash chain plus what
/// each entry derives. `hashes[s]` is the hash at seq `s` (`hashes[0]` is
/// the genesis hash). A fork keeps a prefix and writes a new branch.
#[derive(Clone, Debug)]
pub struct Chain<E> {
    pub thread: Address,
    pub hashes: Vec<Hash>,
    pub entries: Vec<E>,
    branch: u64,
}

impl<E: Clone> Chain<E> {
    pub fn new(thread: Address) -> Chain<E> {
        let g = genesis_hash(&thread);
        Chain {
            thread,
            hashes: vec![g],
            entries: Vec::new(),
            branch: 0,
        }
    }

    pub fn head(&self) -> u64 {
        self.entries.len() as u64
    }

    pub fn mark(&self) -> Mark {
        let s = self.head();
        Mark {
            seq: s,
            hash: self.hashes[s as usize],
        }
    }

    fn link(&self, seq: u64) -> Hash {
        let prev = self.hashes[(seq - 1) as usize];
        let mut buf = Vec::with_capacity(48);
        buf.extend_from_slice(&prev.0);
        buf.extend_from_slice(&seq.to_le_bytes());
        buf.extend_from_slice(&self.branch.to_le_bytes());
        Hash::of(&buf)
    }

    /// Appends one entry; returns its seq.
    pub fn push(&mut self, e: E) -> u64 {
        self.entries.push(e);
        let seq = self.head();
        let h = self.link(seq);
        self.hashes.push(h);
        seq
    }

    /// Keeps entries `1..at` and starts a new branch: every entry from `at`
    /// on gets a different hash, so a mark at or past `at` is invalid.
    pub fn fork(&mut self, at: u64) {
        let keep = at.saturating_sub(1).min(self.head()) as usize;
        self.entries.truncate(keep);
        self.hashes.truncate(keep + 1);
        self.branch += 1;
    }

    /// What `check_marks` decides: the mark is on this chain.
    pub fn valid(&self, m: &Mark) -> bool {
        m.seq <= self.head() && self.hashes[m.seq as usize] == m.hash
    }
}

// --------------------------------------------------------------- replica

pub type Key = (String, &'static str);

/// One subscription's read-only replica on the client.
#[derive(Clone, Debug, Default)]
pub struct Replica {
    pub props: BTreeMap<Key, (Value, Option<Src>)>,
    pub marks: BTreeMap<Address, Mark>,
}

impl Replica {
    pub fn apply(&mut self, b: &TreeBatch) {
        if b.full {
            self.props.clear();
            self.marks.clear();
        }
        if b.reset_ephemeral {
            self.props.retain(|_, (_, src)| src.is_some());
        }
        for t in &b.resets {
            self.props
                .retain(|_, (_, src)| src.as_ref().is_none_or(|s| &s.thread != t));
        }
        for c in &b.changes {
            match c {
                Change::Set {
                    addr,
                    prop,
                    value,
                    src,
                    ..
                } => {
                    let key = (addr.to_string(), *prop);
                    if value.is_null() {
                        self.props.remove(&key);
                    } else {
                        self.props.insert(key, (value.clone(), src.clone()));
                    }
                }
                Change::Removed { addr, .. } => {
                    let k = addr.to_string();
                    self.props.retain(|(node, _), _| node != &k);
                }
            }
        }
        if b.live {
            for (t, m) in &b.marks {
                self.marks.insert(t.clone(), *m);
            }
        }
    }

    pub fn marks(&self) -> Vec<(Address, Mark)> {
        self.marks.iter().map(|(t, m)| (t.clone(), *m)).collect()
    }

    /// The marks to resume with: every stored mark, plus the genesis mark
    /// (seq 0) of each thread this replica holds props from but got no
    /// mark for yet (they came in batches that were not live). Without it
    /// the server cannot know the replica holds that thread's props, and
    /// a removal it no longer remembers would leave them stale.
    pub fn resume_marks(&self) -> Vec<(Address, Mark)> {
        let mut out = self.marks.clone();
        for (_, src) in self.props.values() {
            if let Some(s) = src {
                out.entry(s.thread.clone())
                    .or_insert_with(|| Mark::genesis(&s.thread));
            }
        }
        out.into_iter().collect()
    }
}

/// What a converged replica of `pattern` holds: the tree's client view,
/// with `Null` (absent) properties left out.
pub fn expected(tree: &StateTree, pattern: &AddrPattern) -> BTreeMap<Key, (Value, Option<Src>)> {
    let mut out = BTreeMap::new();
    for c in tree.subtree(pattern, View::Client) {
        if let Change::Set {
            addr,
            prop,
            value,
            src,
            ..
        } = c
            && !value.is_null()
        {
            out.insert((addr.to_string(), prop), (value, src));
        }
    }
    out
}
