#![allow(clippy::unwrap_used, clippy::expect_used)]
//! Model test for `StateTree` (Plan 8 Task 3).
//!
//! Random sequences of `set`, `remove`, `drop_thread`, position changes and
//! client polls run against the tree and against a plain reference model:
//! a map from `(addr, prop)` to `(value, src, ver)`, a set of nodes, a FIFO
//! of tombstones with a small cap, and per-thread floors. After every step
//! the tree must equal the model, and every client replica fed only from
//! `changes_after` must converge to the model filtered to the Client view.
//!
//! The node types are defined here, not in `tests/support`, so the shapes
//! this test relies on cannot drift: a replicated type with one server-only
//! prop (`Job`), a server-only type (`Key`) and an ephemeral type (`Peer`).
//!
//! Value equality is by encoding: `Null` and absent are the same value, and
//! floats compare by their bits (so `NaN` is the same as `NaN`, and `-0.0`
//! is not the same as `0.0`). `canon` is that equality.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use h7_kernel::{AddrPattern, Address, Hash};
use h7_statetree::image::{Mark, Src};
use h7_statetree::schema::{Lifetime, NodeType, NodeTypes, PropDef, Visibility};
use h7_statetree::traits::TreeRead;
use h7_statetree::tree::{Change, StateTree, View};
use h7_statetree::{Value, ValueKind};
use proptest::prelude::*;

// ---------------------------------------------------------------- node types

static JOB_PROPS: [PropDef; 4] = [
    PropDef {
        name: "state",
        n: 1,
        kind: ValueKind::Str,
        visibility: Visibility::Replicated,
        coalesce: false,
    },
    PropDef {
        name: "count",
        n: 2,
        kind: ValueKind::U64,
        visibility: Visibility::Replicated,
        coalesce: true,
    },
    PropDef {
        name: "ratio",
        n: 3,
        kind: ValueKind::F64,
        visibility: Visibility::Replicated,
        coalesce: true,
    },
    PropDef {
        name: "secret",
        n: 4,
        kind: ValueKind::Str,
        visibility: Visibility::ServerOnly,
        coalesce: false,
    },
];
static JOB: NodeType = NodeType {
    name: "Job",
    kind: "job",
    visibility: Visibility::Replicated,
    lifetime: Lifetime::Derived,
    props: &JOB_PROPS,
};

/// A server-only type. Its `label` prop is marked replicated on purpose:
/// the type's visibility must still hide it.
static KEY_PROPS: [PropDef; 2] = [
    PropDef {
        name: "label",
        n: 1,
        kind: ValueKind::Str,
        visibility: Visibility::Replicated,
        coalesce: false,
    },
    PropDef {
        name: "blob",
        n: 2,
        kind: ValueKind::Str,
        visibility: Visibility::ServerOnly,
        coalesce: false,
    },
];
static KEY: NodeType = NodeType {
    name: "Key",
    kind: "key",
    visibility: Visibility::ServerOnly,
    lifetime: Lifetime::Derived,
    props: &KEY_PROPS,
};

static PEER_PROPS: [PropDef; 2] = [
    PropDef {
        name: "typing",
        n: 1,
        kind: ValueKind::Bool,
        visibility: Visibility::Replicated,
        coalesce: true,
    },
    PropDef {
        name: "focus",
        n: 2,
        kind: ValueKind::Str,
        visibility: Visibility::Replicated,
        coalesce: false,
    },
];
static PEER: NodeType = NodeType {
    name: "Peer",
    kind: "peer",
    visibility: Visibility::Replicated,
    lifetime: Lifetime::Ephemeral,
    props: &PEER_PROPS,
};

static TYPES: [&NodeType; 3] = [&JOB, &KEY, &PEER];

fn types() -> NodeTypes {
    NodeTypes::new(&TYPES).unwrap()
}

fn type_named(name: &str) -> &'static NodeType {
    TYPES.iter().copied().find(|t| t.name == name).unwrap()
}

// ------------------------------------------------------------------- inputs

/// The tombstone cap: small, so floors and resets happen often.
const CAP: usize = 8;
const KINDS: [&str; 3] = ["job", "key", "peer"];
/// `1` and `10` and `1-a` share a text prefix, which catches prefix scans
/// that forget to check the pattern.
const IDS: [&str; 3] = ["1", "10", "1-a"];
const NODES: [&str; 2] = ["box", "box2"];
const THREADS: [&str; 3] = [
    "h7://you/box/thread/t0",
    "h7://you/box/thread/t1",
    "h7://you/box/thread/t2",
];
const ALL: &str = "h7://*/*/**";
const PATTERNS: [&str; 11] = [
    "h7://you/box/**",
    "h7://*/*/**",
    "h7://you/*/**",
    "h7://you/box/job/1/**",
    "h7://you/box/job/*",
    "h7://you/box/**/job/*",
    "h7://you/box/job/1",
    "h7://you/box2/**",
    "h7://you/box/*/1/**",
    "h7://you/box/key/**",
    "h7://you/box/peer/*/**",
];

fn addr(s: &str) -> Address {
    s.parse().unwrap()
}

fn pat(s: &str) -> AddrPattern {
    s.parse().unwrap()
}

fn thread(i: usize) -> Address {
    addr(THREADS[i % THREADS.len()])
}

#[derive(Clone, Debug)]
struct AddrSpec {
    node: usize,
    path: Vec<(usize, usize)>,
}

impl AddrSpec {
    fn address(&self) -> Address {
        let mut s = format!("h7://you/{}", NODES[self.node]);
        for (k, i) in &self.path {
            s.push_str(&format!("/{}/{}", KINDS[*k], IDS[*i]));
        }
        addr(&s)
    }
}

#[derive(Clone, Debug)]
enum Op {
    Set {
        at: AddrSpec,
        prop: usize,
        value: usize,
        src: Option<(usize, u64)>,
    },
    Remove {
        at: AddrSpec,
        src: Option<(usize, u64)>,
    },
    DropThread {
        thread: usize,
    },
    Position {
        thread: usize,
        seq: u64,
        hash: u8,
    },
    ClearPosition {
        thread: usize,
    },
    Poll {
        client: usize,
        max_scan: usize,
    },
    Settle {
        client: usize,
        max_scan: usize,
    },
    Image,
    Pages {
        pattern: usize,
        size: usize,
    },
    Tombs {
        pattern: usize,
        thread: usize,
        seq: u64,
    },
}

fn addr_spec() -> impl Strategy<Value = AddrSpec> {
    let depth = prop_oneof![3 => Just(1usize), 2 => Just(2usize), 1 => Just(3usize)];
    (
        prop_oneof![5 => Just(0usize), 1 => Just(1usize)],
        depth.prop_flat_map(|d| proptest::collection::vec((0..KINDS.len(), 0..IDS.len()), d)),
    )
        .prop_map(|(node, path)| AddrSpec { node, path })
}

fn src_spec() -> impl Strategy<Value = Option<(usize, u64)>> {
    proptest::option::weighted(0.8, (0..THREADS.len(), 1..40u64))
}

fn scan_size() -> impl Strategy<Value = usize> {
    prop_oneof![3 => 1..6usize, 1 => Just(usize::MAX)]
}

fn op() -> impl Strategy<Value = Op> {
    prop_oneof![
        12 => (addr_spec(), 0..4usize, 0..8usize, src_spec())
            .prop_map(|(at, prop, value, src)| Op::Set { at, prop, value, src }),
        2 => (addr_spec(), src_spec()).prop_map(|(at, src)| Op::Remove { at, src }),
        1 => (0..THREADS.len()).prop_map(|thread| Op::DropThread { thread }),
        1 => (0..THREADS.len(), 0..40u64, any::<u8>())
            .prop_map(|(thread, seq, hash)| Op::Position { thread, seq, hash }),
        1 => (0..THREADS.len()).prop_map(|thread| Op::ClearPosition { thread }),
        4 => (0..3usize, scan_size()).prop_map(|(client, max_scan)| Op::Poll { client, max_scan }),
        1 => (0..3usize, scan_size()).prop_map(|(client, max_scan)| Op::Settle { client, max_scan }),
        1 => Just(Op::Image),
        1 => (0..PATTERNS.len(), 1..5usize).prop_map(|(pattern, size)| Op::Pages { pattern, size }),
        1 => (0..PATTERNS.len(), 0..THREADS.len(), 0..40u64)
            .prop_map(|(pattern, thread, seq)| Op::Tombs { pattern, thread, seq }),
    ]
}

/// The values a prop of `kind` may take: small pools, so same-value sets
/// happen often. Index 0 is always `Null`.
fn pool(kind: ValueKind) -> Vec<Value> {
    match kind {
        ValueKind::Str => vec![Value::Null, "a".into(), "b".into(), "c".into()],
        ValueKind::U64 => vec![Value::Null, Value::U64(0), Value::U64(1), Value::U64(7)],
        ValueKind::F64 => vec![
            Value::Null,
            Value::F64(0.0),
            Value::F64(-0.0),
            Value::F64(1.5),
            Value::F64(f64::NAN),
        ],
        ValueKind::Bool => vec![Value::Null, Value::Bool(true), Value::Bool(false)],
        _ => vec![Value::Null],
    }
}

/// Equality by encoding (see the module docs).
fn canon(v: &Value) -> String {
    format!("{v:?}")
}

fn mark(seq: u64, hash: u8) -> Mark {
    Mark {
        seq,
        hash: Hash([hash; 32]),
    }
}

// -------------------------------------------------------------------- model

#[derive(Clone, Debug)]
struct MProp {
    value: Value,
    src: Option<Src>,
    ver: u64,
}

#[derive(Clone, Debug)]
struct MNode {
    addr: Address,
    ty: &'static NodeType,
    /// Every stored prop. A cleared prop is stored as `Null` (a scan must
    /// carry the clearing to clients); a prop never set is absent.
    props: BTreeMap<&'static str, MProp>,
}

#[derive(Clone, Debug)]
struct MTomb {
    ver: u64,
    addr: Address,
    ty: &'static NodeType,
    src: Option<Src>,
}

#[derive(Debug, Default)]
struct Model {
    nodes: BTreeMap<String, MNode>,
    version: u64,
    tombs: VecDeque<MTomb>,
    /// The highest version of a forgotten tombstone.
    forgotten: u64,
    floors: BTreeMap<Address, u64>,
    positions: BTreeMap<Address, Mark>,
}

impl Model {
    fn push_tomb(&mut self, t: MTomb) {
        self.tombs.push_back(t);
    }

    fn trim(&mut self) {
        while self.tombs.len() > CAP {
            let t = self.tombs.pop_front().unwrap();
            if let Some(s) = t.src {
                let f = self.floors.entry(s.thread).or_insert(0);
                *f = (*f).max(s.seq);
            }
            self.forgotten = self.forgotten.max(t.ver);
        }
    }

    fn floor(&self, th: &Address) -> u64 {
        self.floors.get(th).copied().unwrap_or(0)
    }

    /// What a client watching `pattern` must hold: replicated, non-null
    /// props of replicated nodes under the pattern.
    fn client_view(&self, pattern: &AddrPattern) -> BTreeMap<(String, &'static str), String> {
        let mut out = BTreeMap::new();
        for (k, n) in &self.nodes {
            if n.ty.visibility != Visibility::Replicated || !pattern.matches(&n.addr) {
                continue;
            }
            for (p, mp) in &n.props {
                if n.ty.prop(p).unwrap().visibility == Visibility::Replicated && !mp.value.is_null()
                {
                    out.insert((k.clone(), *p), canon(&mp.value));
                }
            }
        }
        out
    }
}

// ------------------------------------------------------------------- checks

type Row = (String, &'static str, String, u64, Option<Src>);

fn row(c: &Change) -> Option<Row> {
    match c {
        Change::Set {
            addr,
            prop,
            value,
            ver,
            src,
            ..
        } => Some((addr.to_string(), *prop, canon(value), *ver, src.clone())),
        Change::Removed { .. } => None,
    }
}

/// Non-null `Set` rows, sorted by `(addr, prop)`.
fn rows(changes: &[Change]) -> Vec<Row> {
    let mut out: Vec<Row> = changes
        .iter()
        .filter_map(row)
        .filter(|r| r.2 != canon(&Value::Null))
        .collect();
    out.sort_by(|x, y| (&x.0, x.1).cmp(&(&y.0, y.1)));
    out
}

/// Every `Set` row, nulls included, sorted by `(addr, prop)`.
fn all_rows(changes: &[Change]) -> Vec<Row> {
    let mut out: Vec<Row> = changes.iter().filter_map(row).collect();
    out.sort_by(|x, y| (&x.0, x.1).cmp(&(&y.0, y.1)));
    out
}

/// Property (2): nothing server-only in a Client-view read.
fn no_leak(changes: &[Change], what: &str) {
    for c in changes {
        let ty = type_named(c.ty());
        assert_eq!(
            ty.visibility,
            Visibility::Replicated,
            "{what}: server-only node in a Client read: {c:?}"
        );
        if let Change::Set { prop, .. } = c {
            assert!(
                ty.shows(ty.prop(prop).unwrap()),
                "{what}: server-only prop in a Client read: {c:?}"
            );
        }
    }
}

/// Property (3): within one scan each `(addr, prop)` shows up once, with
/// the tree's current value and version; versions only go up.
fn latest_wins(tree: &StateTree, m: &Model, changes: &[Change], after: u64, cursor: u64) {
    let mut seen = BTreeSet::new();
    let mut last = after;
    for c in changes {
        assert!(
            c.ver() > last,
            "scan out of order or not after {after}: {changes:?}"
        );
        assert!(c.ver() <= cursor, "change past the cursor {cursor}: {c:?}");
        last = c.ver();
        if let Change::Set {
            addr,
            prop,
            value,
            ver,
            ..
        } = c
        {
            assert!(
                seen.insert((addr.to_string(), *prop)),
                "({addr}, {prop}) twice in one scan: {changes:?}"
            );
            let now = tree.get(addr, prop).cloned().unwrap_or(Value::Null);
            assert_eq!(
                canon(value),
                canon(&now),
                "a scan sent a stale value: {c:?}"
            );
            if let Some(mp) = m
                .nodes
                .get(&addr.to_string())
                .and_then(|n| n.props.get(prop))
            {
                assert_eq!(*ver, mp.ver, "a scan sent a stale version: {c:?}");
            }
        }
    }
}

/// The tree equals the model; checked after every step.
fn check_tree(tree: &StateTree, m: &Model) {
    assert_eq!(tree.version(), m.version, "version");
    let all = pat(ALL);
    let mut want: Vec<Row> = Vec::new();
    for (k, n) in &m.nodes {
        for (p, mp) in &n.props {
            want.push((k.clone(), *p, canon(&mp.value), mp.ver, mp.src.clone()));
        }
    }
    want.sort_by(|x, y| (&x.0, x.1).cmp(&(&y.0, y.1)));
    assert_eq!(
        all_rows(&tree.subtree(&all, View::Server)),
        want,
        "server view"
    );

    let mut nodes = BTreeSet::new();
    tree.visit(&all, View::Server, &mut |n| {
        nodes.insert(n.addr.to_string());
    });
    let want_nodes: BTreeSet<String> = m.nodes.keys().cloned().collect();
    assert_eq!(nodes, want_nodes, "node set");
    assert_eq!(tree.len(), m.nodes.len());
    assert_eq!(tree.is_empty(), m.nodes.is_empty());
    for n in m.nodes.values() {
        assert!(tree.exists(&n.addr));
        assert_eq!(tree.node_type(&n.addr).map(|t| t.name), Some(n.ty.name));
    }

    for i in 0..THREADS.len() {
        let th = thread(i);
        assert_eq!(tree.floor(&th), m.floor(&th), "floor of {th}");
        assert_eq!(
            tree.position(&th),
            m.positions.get(&th).copied(),
            "position of {th}"
        );
    }
    assert_eq!(tree.positions().count(), m.positions.len());

    // Property (5): a watermark below a forgotten tombstone resets.
    if m.forgotten > 0 {
        let below = tree.changes_after(m.forgotten - 1, &all, View::Client, usize::MAX);
        assert!(
            below.reset,
            "watermark {} is below a forgotten tombstone",
            m.forgotten - 1
        );
    }
    for view in [View::Client, View::Server] {
        let s = tree.changes_after(m.forgotten, &all, view, usize::MAX);
        assert!(
            !s.reset,
            "watermark {} saw every forgotten tombstone",
            m.forgotten
        );
        assert!(s.done);
        assert_eq!(s.cursor, tree.version().max(m.forgotten));
        latest_wins(tree, m, &s.changes, m.forgotten, s.cursor);
        if view == View::Client {
            no_leak(&s.changes, "changes_after");
        }
    }
    no_leak(&tree.subtree(&all, View::Client), "subtree");
}

// ------------------------------------------------------------------ clients

struct Client {
    pattern: AddrPattern,
    watermark: u64,
    replica: BTreeMap<(String, &'static str), String>,
}

impl Client {
    fn new(pattern: &str) -> Client {
        Client {
            pattern: pat(pattern),
            watermark: 0,
            replica: BTreeMap::new(),
        }
    }

    fn load(&mut self, changes: &[Change]) {
        self.replica.clear();
        for c in changes {
            self.apply(c);
        }
    }

    fn apply(&mut self, c: &Change) {
        match c {
            Change::Set {
                addr, prop, value, ..
            } => {
                let key = (addr.to_string(), *prop);
                if value.is_null() {
                    self.replica.remove(&key);
                } else {
                    self.replica.insert(key, canon(value));
                }
            }
            Change::Removed { addr, .. } => {
                let a = addr.to_string();
                self.replica.retain(|(k, _), _| *k != a);
            }
        }
    }

    /// One poll. Returns whether the client is caught up.
    fn poll(&mut self, tree: &StateTree, m: &Model, max_scan: usize) -> bool {
        let w = self.watermark;
        let scan = tree.changes_after(w, &self.pattern, View::Client, max_scan);
        assert_eq!(
            scan.reset,
            w < m.forgotten,
            "reset at watermark {w} (forgotten up to {})",
            m.forgotten
        );
        if scan.reset {
            let whole = tree.subtree(&self.pattern, View::Client);
            no_leak(&whole, "subtree after reset");
            self.load(&whole);
            self.watermark = tree.version();
            return true;
        }
        no_leak(&scan.changes, "changes_after poll");
        assert!(scan.changes.len() <= max_scan);
        assert!(scan.cursor >= w, "cursor went back");
        latest_wins(tree, m, &scan.changes, w, scan.cursor);
        if scan.done {
            assert_eq!(scan.cursor, tree.version().max(w));
        } else {
            assert!(scan.cursor > w, "a scan that is not done made no progress");
        }
        for c in &scan.changes {
            self.apply(c);
        }
        self.watermark = scan.cursor;
        scan.done
    }

    /// Polls until caught up, then property (1).
    fn settle(&mut self, tree: &StateTree, m: &Model, max_scan: usize) {
        let mut rounds = 0u64;
        while !self.poll(tree, m, max_scan) {
            rounds += 1;
            assert!(rounds <= tree.version() + 2, "polling never finished");
        }
        assert_eq!(
            self.replica,
            m.client_view(&self.pattern),
            "replica of {} differs from the model",
            self.pattern
        );
        let mut fresh = Client::new(&self.pattern.to_string());
        fresh.load(&tree.subtree(&self.pattern, View::Client));
        assert_eq!(
            self.replica, fresh.replica,
            "replica of {} differs from subtree",
            self.pattern
        );
    }
}

// ---------------------------------------------------------------------- run

fn to_src(s: Option<(usize, u64)>) -> Option<Src> {
    s.map(|(t, seq)| Src {
        thread: thread(t),
        seq,
    })
}

fn do_set(
    tree: &mut StateTree,
    m: &mut Model,
    at: &AddrSpec,
    prop: usize,
    value: usize,
    src: Option<(usize, u64)>,
) {
    let a = at.address();
    let key = a.to_string();
    let ty = match m.nodes.get(&key) {
        Some(n) => n.ty,
        None => TYPES
            .iter()
            .copied()
            .find(|t| Some(t.kind) == a.kind())
            .unwrap(),
    };
    let def = &ty.props[prop % ty.props.len()];
    let vals = pool(def.kind);
    let v = vals[value % vals.len()].clone();
    let src = to_src(src);
    let before = tree.version();
    let got = tree.set(&a, def.name, v.clone(), src.clone()).unwrap();

    let old = m
        .nodes
        .get(&key)
        .and_then(|n| n.props.get(def.name))
        .map(|p| canon(&p.value))
        .unwrap_or_else(|| canon(&Value::Null));
    if old == canon(&v) {
        // Property (4): the same value (absent counts as Null) is no change.
        assert!(
            got.is_none(),
            "same-value set of {key} {} = {v:?} changed: {got:?}",
            def.name
        );
        assert_eq!(tree.version(), before, "a same-value set moved the version");
        return;
    }
    m.version += 1;
    let ver = m.version;
    let got = got.unwrap_or_else(|| {
        panic!(
            "set of {key} {} from {old} to {v:?} was no change",
            def.name
        )
    });
    match &got {
        Change::Set {
            addr: ga,
            ty: gt,
            prop: gp,
            value: gv,
            ver: gver,
            src: gs,
        } => {
            assert_eq!(ga, &a);
            assert_eq!(*gt, ty.name);
            assert_eq!(*gp, def.name);
            assert_eq!(canon(gv), canon(&v));
            assert_eq!(*gver, ver);
            assert_eq!(gs, &src);
        }
        Change::Removed { .. } => panic!("set returned a removal: {got:?}"),
    }
    let node = m.nodes.entry(key).or_insert_with(|| MNode {
        addr: a.clone(),
        ty,
        props: BTreeMap::new(),
    });
    // A cleared prop stays as a null prop at its version: that is how a
    // scan tells clients it went.
    node.props.insert(def.name, MProp { value: v, src, ver });
}

fn do_remove(tree: &mut StateTree, m: &mut Model, at: &AddrSpec, src: Option<(usize, u64)>) {
    let a = at.address();
    let src = to_src(src);
    let got = tree.remove(&a, src.clone());
    let want: BTreeSet<String> = m
        .nodes
        .values()
        .filter(|n| n.addr.is_within(&a))
        .map(|n| n.addr.to_string())
        .collect();
    let mut vers = BTreeSet::new();
    let mut tombs = Vec::new();
    for c in &got {
        match c {
            Change::Removed {
                addr,
                ty,
                ver,
                src: s,
            } => {
                let n = m
                    .nodes
                    .remove(&addr.to_string())
                    .unwrap_or_else(|| panic!("removed {addr}, which the model does not have"));
                assert_eq!(*ty, n.ty.name);
                assert_eq!(s, &src);
                assert!(vers.insert(*ver));
                tombs.push(MTomb {
                    ver: *ver,
                    addr: addr.clone(),
                    ty: n.ty,
                    src: s.clone(),
                });
            }
            Change::Set { .. } => panic!("remove returned a set: {c:?}"),
        }
    }
    let got_addrs: BTreeSet<String> = got.iter().map(|c| c.addr().to_string()).collect();
    assert_eq!(got_addrs, want, "remove {a} takes the node and its subtree");
    let expect: BTreeSet<u64> = (m.version + 1..=m.version + got.len() as u64).collect();
    assert_eq!(vers, expect, "each removal gets the next version");
    m.version += got.len() as u64;
    tombs.sort_by_key(|t| t.ver);
    for t in tombs {
        m.push_tomb(t);
    }
    m.trim();
}

fn do_drop_thread(tree: &mut StateTree, m: &mut Model, t: usize) {
    let th = thread(t);
    let got = tree.drop_thread(&th);
    let is_mine = |p: &MProp| p.src.as_ref().is_some_and(|s| s.thread == th);
    // A node the thread set something on is "touched". It goes when every
    // other prop is already null (a rebuild from the other logs has no
    // value there, property 6); otherwise the thread's non-null props are
    // cleared to null at new versions.
    let mut cleared: BTreeSet<(String, &'static str)> = BTreeSet::new();
    let mut emptied: BTreeSet<String> = BTreeSet::new();
    let mut touched: BTreeSet<String> = BTreeSet::new();
    for (k, n) in &m.nodes {
        if !n.props.values().any(is_mine) {
            continue;
        }
        touched.insert(k.clone());
        if n.props.values().all(|p| is_mine(p) || p.value.is_null()) {
            emptied.insert(k.clone());
        } else {
            for (name, p) in &n.props {
                if is_mine(p) && !p.value.is_null() {
                    cleared.insert((k.clone(), *name));
                }
            }
        }
    }
    let mut vers = BTreeSet::new();
    let mut got_cleared = BTreeMap::new();
    let mut got_removed = BTreeSet::new();
    let mut tombs = Vec::new();
    for c in &got {
        assert!(vers.insert(c.ver()));
        match c {
            Change::Set {
                addr,
                prop,
                value,
                ver,
                src,
                ..
            } => {
                assert!(value.is_null(), "drop_thread set a value: {c:?}");
                got_cleared.insert((addr.to_string(), *prop), (*ver, src.clone()));
            }
            Change::Removed { addr, ty, ver, src } => {
                got_removed.insert(addr.to_string());
                tombs.push(MTomb {
                    ver: *ver,
                    addr: addr.clone(),
                    ty: type_named(ty),
                    src: src.clone(),
                });
            }
        }
    }
    assert_eq!(
        got_removed, emptied,
        "drop_thread({th}) removes the nodes left with no other value"
    );
    let got_keys: BTreeSet<(String, &'static str)> = got_cleared.keys().cloned().collect();
    assert_eq!(
        got_keys, cleared,
        "drop_thread({th}) clears the thread's props on the other nodes"
    );
    let expect: BTreeSet<u64> = (m.version + 1..=m.version + got.len() as u64).collect();
    assert_eq!(
        vers, expect,
        "each drop_thread change gets the next version"
    );
    m.version += got.len() as u64;
    for k in &emptied {
        m.nodes.remove(k);
    }
    for ((k, p), (ver, src)) in got_cleared {
        let mp = m.nodes.get_mut(&k).unwrap().props.get_mut(p).unwrap();
        mp.value = Value::Null;
        mp.ver = ver;
        mp.src = src;
    }
    tombs.sort_by_key(|t| t.ver);
    for t in tombs {
        m.push_tomb(t);
    }
    m.trim();
    // Property (6), directly on the tree: no touched node is left with no
    // props or only null props.
    for k in &touched {
        let a = addr(k);
        if !tree.exists(&a) {
            continue;
        }
        let mut live = 0;
        tree.visit(&AddrPattern::exact(&a), View::Server, &mut |n| {
            for def in n.ty.props {
                if n.get(def.name).is_some_and(|v| !v.is_null()) {
                    live += 1;
                }
            }
        });
        assert!(live > 0, "drop_thread({th}) left {k} with only null props");
    }
}

fn check_image(tree: &StateTree) {
    let img = tree.image(3);
    assert_eq!(img.rules, 3);
    assert!(
        img.nodes.iter().all(|n| n.ty != PEER.name),
        "an image holds no ephemeral node"
    );
    let (back, skipped) = StateTree::from_image(types(), &img, CAP);
    assert_eq!(skipped, 0);
    let all = pat(ALL);
    let derived = |changes: Vec<Change>| -> Vec<(String, &'static str, String, Option<Src>)> {
        rows(&changes)
            .into_iter()
            .filter(|r| type_named(&tree_type(&r.0)).lifetime == Lifetime::Derived)
            .map(|(a, p, v, _, s)| (a, p, v, s))
            .collect()
    };
    for view in [View::Client, View::Server] {
        assert_eq!(
            derived(back.subtree(&all, view)),
            derived(tree.subtree(&all, view)),
            "from_image(image()) differs in {view:?} view"
        );
    }
    no_leak(
        &back.subtree(&all, View::Client),
        "subtree after from_image",
    );
    for (th, m) in tree.positions() {
        assert_eq!(back.position(th), Some(*m));
        assert!(
            back.floor(th) >= m.seq,
            "floor of {th} is below its position"
        );
        assert!(
            back.floor(th) >= tree.floor(th),
            "from_image lowered the floor of {th}"
        );
    }
    assert_eq!(back.positions().count(), tree.positions().count());
}

/// The node type name for an address, by its last kind.
fn tree_type(a: &str) -> String {
    let a = addr(a);
    TYPES
        .iter()
        .find(|t| Some(t.kind) == a.kind())
        .unwrap()
        .name
        .to_owned()
}

fn check_pages(tree: &StateTree, m: &Model, pattern: &str, size: usize) {
    let p = pat(pattern);
    for view in [View::Client, View::Server] {
        for filtered in [false, true] {
            let keep_it = |c: &Change| !filtered || c.ver().is_multiple_of(2);
            let mut from: Option<String> = None;
            let mut joined: Vec<Change> = Vec::new();
            let mut last_key: Option<String> = None;
            let mut pages = 0usize;
            loop {
                pages += 1;
                assert!(pages <= m.nodes.len() + 2, "paging never ended");
                let page = tree.subtree_page(&p, view, from.as_deref(), size, &mut |c| keep_it(c));
                let addrs: BTreeSet<String> =
                    page.changes.iter().map(|c| c.addr().to_string()).collect();
                assert!(
                    addrs.len() <= size,
                    "a page of {size} held {} nodes",
                    addrs.len()
                );
                for c in &page.changes {
                    let k = c.addr().to_string();
                    if let Some(l) = &last_key {
                        assert!(k >= *l, "pages out of key order");
                    }
                    last_key = Some(k);
                }
                if view == View::Client {
                    no_leak(&page.changes, "subtree_page");
                }
                joined.extend(page.changes);
                match page.next {
                    Some(n) => {
                        assert!(
                            from.as_ref().is_none_or(|f| n > *f),
                            "page key did not move"
                        );
                        from = Some(n);
                    }
                    None => break,
                }
            }
            let whole: Vec<Change> = tree
                .subtree(&p, view)
                .into_iter()
                .filter(|c| keep_it(c))
                .collect();
            // `subtree` is oldest change first.
            assert!(
                whole.windows(2).all(|w| w[0].ver() < w[1].ver()),
                "subtree is not in version order"
            );
            assert_eq!(
                all_rows(&joined),
                all_rows(&whole),
                "{pattern} pages of {size} ({view:?}, filtered {filtered})"
            );
        }
    }
    // visit: what a Client may read of each node.
    let mut seen = BTreeSet::new();
    tree.visit(&p, View::Client, &mut |n| {
        assert_eq!(
            n.ty.visibility,
            Visibility::Replicated,
            "visit showed a server-only node {}",
            n.addr
        );
        for def in n.ty.props {
            let got = n.get(def.name);
            if def.visibility == Visibility::ServerOnly {
                assert!(
                    got.is_none(),
                    "visit showed server-only {}.{}",
                    n.addr,
                    def.name
                );
            } else {
                let want = m
                    .nodes
                    .get(&n.addr.to_string())
                    .and_then(|mn| mn.props.get(def.name))
                    .map(|mp| canon(&mp.value))
                    .unwrap_or_else(|| canon(&Value::Null));
                let got = got.map(canon).unwrap_or_else(|| canon(&Value::Null));
                assert_eq!(got, want, "visit read {}.{}", n.addr, def.name);
            }
        }
        seen.insert(n.addr.to_string());
    });
    let want: BTreeSet<String> = m
        .nodes
        .iter()
        .filter(|(_, n)| n.ty.visibility == Visibility::Replicated && p.matches(&n.addr))
        .map(|(k, _)| k.clone())
        .collect();
    assert_eq!(seen, want, "visit({pattern}, Client) nodes");
}

fn check_tombs(tree: &StateTree, m: &Model, pattern: &str, t: usize, seq: u64) {
    let p = pat(pattern);
    let th = thread(t);
    for view in [View::Client, View::Server] {
        let shown = |tb: &&MTomb| {
            p.matches(&tb.addr)
                && (view == View::Server || tb.ty.visibility == Visibility::Replicated)
        };
        let since: Vec<u64> = tree
            .tombstones_since(&p, view, &th, seq)
            .iter()
            .map(Change::ver)
            .collect();
        let want: Vec<u64> = m
            .tombs
            .iter()
            .filter(shown)
            .filter(|tb| {
                tb.src
                    .as_ref()
                    .is_some_and(|s| s.thread == th && s.seq > seq)
            })
            .map(|tb| tb.ver)
            .collect();
        assert_eq!(
            since, want,
            "tombstones_since({pattern}, {view:?}, {th}, {seq})"
        );
        let wh = tree.tombstones_where(&p, view, &|a: &Address| *a == th);
        let want: Vec<u64> = m
            .tombs
            .iter()
            .filter(shown)
            .filter(|tb| tb.src.as_ref().is_some_and(|s| s.thread == th))
            .map(|tb| tb.ver)
            .collect();
        assert_eq!(
            wh.iter().map(Change::ver).collect::<Vec<_>>(),
            want,
            "tombstones_where({pattern}, {view:?}, {th})"
        );
        if view == View::Client {
            no_leak(
                &tree.tombstones_since(&p, view, &th, seq),
                "tombstones_since",
            );
            no_leak(&wh, "tombstones_where");
        }
        for c in &wh {
            assert!(
                matches!(c, Change::Removed { .. }),
                "a tombstone read returned a set: {c:?}"
            );
        }
    }
}

fn run(patterns: &[usize], ops: &[Op]) {
    let mut tree = StateTree::with_tombstones(types(), CAP);
    let mut m = Model::default();
    let mut clients: Vec<Client> = patterns.iter().map(|p| Client::new(PATTERNS[*p])).collect();
    for op in ops {
        match op {
            Op::Set {
                at,
                prop,
                value,
                src,
            } => do_set(&mut tree, &mut m, at, *prop, *value, *src),
            Op::Remove { at, src } => do_remove(&mut tree, &mut m, at, *src),
            Op::DropThread { thread: t } => do_drop_thread(&mut tree, &mut m, *t),
            Op::Position {
                thread: t,
                seq,
                hash,
            } => {
                tree.set_position(&thread(*t), mark(*seq, *hash));
                m.positions.insert(thread(*t), mark(*seq, *hash));
            }
            Op::ClearPosition { thread: t } => {
                tree.clear_position(&thread(*t));
                m.positions.remove(&thread(*t));
            }
            Op::Poll { client, max_scan } => {
                let n = clients.len();
                clients[client % n].poll(&tree, &m, *max_scan);
            }
            Op::Settle { client, max_scan } => {
                let n = clients.len();
                clients[client % n].settle(&tree, &m, *max_scan);
            }
            Op::Image => check_image(&tree),
            Op::Pages { pattern, size } => check_pages(&tree, &m, PATTERNS[*pattern], *size),
            Op::Tombs {
                pattern,
                thread: t,
                seq,
            } => check_tombs(&tree, &m, PATTERNS[*pattern], *t, *seq),
        }
        check_tree(&tree, &m);
    }
    // Every client converges at the end, through small and whole scans.
    for (i, c) in clients.iter_mut().enumerate() {
        c.settle(&tree, &m, if i % 2 == 0 { 3 } else { usize::MAX });
    }
    check_image(&tree);
    for p in PATTERNS {
        check_pages(&tree, &m, p, 2);
    }
}

proptest! {
    // `ProptestConfig::default()` reads PROPTEST_CASES (256 when unset).
    #![proptest_config(ProptestConfig { failure_persistence: None, ..ProptestConfig::default() })]

    #[test]
    fn tree_matches_the_model(
        patterns in proptest::collection::vec(0..PATTERNS.len(), 3),
        ops in proptest::collection::vec(op(), 1..160),
    ) {
        run(&patterns, &ops);
    }
}

// ------------------------------------------- shrunk failures, kept as tests

const JOB1: &str = "h7://you/box/job/1";

fn t0(seq: u64) -> Option<Src> {
    Some(Src {
        thread: thread(0),
        seq,
    })
}

fn t1(seq: u64) -> Option<Src> {
    Some(Src {
        thread: thread(1),
        seq,
    })
}

/// Shrunk: `[Set job/1 state = Null]`. Null is absent, so clearing a prop
/// that is not there is a same-value set: no change, no version, and no
/// ghost node with only null props.
#[test]
fn clearing_an_absent_prop_is_no_change() {
    let mut t = StateTree::with_tombstones(types(), CAP);
    assert_eq!(
        t.set(&addr(JOB1), "state", Value::Null, None).unwrap(),
        None
    );
    assert_eq!(t.version(), 0);
    assert!(!t.exists(&addr(JOB1)), "no ghost node");
    t.set(&addr(JOB1), "state", "a".into(), None)
        .unwrap()
        .unwrap();
    assert_eq!(
        t.set(&addr(JOB1), "count", Value::Null, None).unwrap(),
        None
    );
    assert_eq!(t.version(), 1);
}

/// A float that is `NaN` is the same value as itself: setting it again is
/// no change (with `==` every repeat bumped the version and was resent).
/// `-0.0` and `0.0` encode differently, so one after the other is a change.
#[test]
fn floats_compare_by_encoding() {
    let mut t = StateTree::with_tombstones(types(), CAP);
    t.set(&addr(JOB1), "ratio", Value::F64(f64::NAN), None)
        .unwrap()
        .unwrap();
    assert_eq!(
        t.set(&addr(JOB1), "ratio", Value::F64(f64::NAN), None)
            .unwrap(),
        None
    );
    assert_eq!(t.version(), 1);
    t.set(&addr(JOB1), "ratio", Value::F64(0.0), None)
        .unwrap()
        .unwrap();
    let c = t.set(&addr(JOB1), "ratio", Value::F64(-0.0), None).unwrap();
    assert!(c.is_some(), "-0.0 after 0.0 is a change");
    assert_eq!(
        canon(t.get(&addr(JOB1), "ratio").unwrap()),
        canon(&Value::F64(-0.0))
    );
}

/// `drop_thread` must not leave a node whose props are all null. Here
/// `count` was set by t1 and then cleared (it stays as a null prop), so
/// t0's `state` is the node's only value: dropping t0 removes the node.
#[test]
fn drop_thread_removes_a_node_left_with_only_null_props() {
    let mut t = StateTree::with_tombstones(types(), CAP);
    t.set(&addr(JOB1), "state", "a".into(), t0(1))
        .unwrap()
        .unwrap();
    t.set(&addr(JOB1), "count", Value::U64(1), t1(1))
        .unwrap()
        .unwrap();
    t.set(&addr(JOB1), "count", Value::Null, t1(2))
        .unwrap()
        .unwrap();
    let changes = t.drop_thread(&thread(0));
    assert!(
        !t.exists(&addr(JOB1)),
        "a ghost node with only null props is left"
    );
    assert!(
        matches!(changes.as_slice(), [Change::Removed { addr: a, .. }] if *a == addr(JOB1)),
        "one removal: {changes:?}"
    );
    // A node that keeps another thread's value stays, with t0's prop cleared.
    t.set(&addr(JOB1), "state", "a".into(), t0(3))
        .unwrap()
        .unwrap();
    t.set(&addr(JOB1), "count", Value::U64(7), t1(3))
        .unwrap()
        .unwrap();
    t.drop_thread(&thread(0));
    assert!(t.exists(&addr(JOB1)));
    assert_eq!(
        t.get(&addr(JOB1), "state").cloned().unwrap_or(Value::Null),
        Value::Null
    );
    assert_eq!(t.get(&addr(JOB1), "count"), Some(&Value::U64(7)));
}
