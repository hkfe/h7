//! Model test: tree subscriptions converge a client replica (spec 9.3,
//! Plan 8 decisions 1 and 2).
//!
//! A random schedule drives `StateTree` directly (set, remove, drop_thread,
//! set_position with marks from a per-thread hash chain model) and one
//! client with several overlapping `TreeSub`s: random page sizes, slow
//! polls, disconnects with resume by marks, forks that make marks
//! invalid, rules changes and restarts from a checkpoint image. Properties:
//!
//! 1. after any `live` batch, each subscription's replica equals
//!    `tree.subtree(pattern, View::Client)` (and a live subscription that
//!    answers "nothing new" is converged);
//! 2. no server-only node or property is ever delivered;
//! 3. coalescing: a live catch-up delivers each changed (addr, prop) at
//!    most once, so never more changes than distinct ones changed;
//! 4. a resume whose marks are all valid and not below the thread's floor
//!    never sends `full`;
//! 5. an invalid mark puts exactly its thread in `resets`;
//! 6. a resume with a mark below the raised floor (after a restart) is
//!    fresh, and the replica still converges;
//! 7. marks only travel on `live` batches.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod replica_model;

use std::collections::{BTreeMap, HashMap, HashSet};

use h7_gateway::treesub::{TreeBatch, TreeOpen, TreeSub};
use h7_kernel::{AddrPattern, Address};
use h7_statetree::Value;
use h7_statetree::image::{Mark, Src};
use h7_statetree::tree::{Change, StateTree};
use proptest::prelude::*;
use proptest::strategy::ValueTree;
use proptest::test_runner::{Config, TestRunner};
use replica_model::*;

// ------------------------------------------------------------- the world

const THREADS: usize = 3;
const NODES_PER_THREAD: usize = 5;
const SLOTS: usize = 4;
const PATTERNS: [&str; 5] = [
    "h7://you/laptop/thread/**",
    "h7://you/laptop/**/agent/*",
    "h7://you/laptop/thread/1",
    "h7://you/laptop/**",
    "h7://you/laptop/thread/2/**",
];

/// Node `i` of the 15: five per thread (the thread, two agents, a nested
/// agent and a server-only job).
fn node(i: usize) -> Address {
    let t = i / NODES_PER_THREAD % THREADS + 1;
    let base = format!("{BASE}/thread/{t}");
    match i % NODES_PER_THREAD {
        0 => a(&base),
        1 => a(&format!("{base}/agent/1")),
        2 => a(&format!("{base}/agent/2")),
        3 => a(&format!("{base}/agent/1/agent/1")),
        _ => a(&format!("{base}/job/1")),
    }
}

fn props_of(addr: &Address) -> &'static [&'static str] {
    match addr.kind() {
        Some("thread") => &["status", "tokens", "secret"],
        Some("agent") => &["status", "note"],
        Some("job") => &["state"],
        _ => &["typing"],
    }
}

fn value_for(prop: &str, v: u8) -> Value {
    if v % 11 == 10 {
        return Value::Null;
    }
    match prop {
        "tokens" => Value::U64(u64::from(v % 5)),
        "typing" => Value::Bool(v.is_multiple_of(2)),
        _ => Value::from(["a", "b", "c", "d"][usize::from(v) % 4]),
    }
}

#[derive(Clone, Debug)]
enum Op {
    Set {
        addr: Address,
        prop: &'static str,
        value: Value,
    },
    Remove {
        addr: Address,
    },
}

/// A generated op: indices resolved against the source thread.
#[derive(Clone, Debug)]
struct OpGen {
    node: u8,
    prop: u8,
    val: u8,
    remove: bool,
    cross: bool,
}

impl OpGen {
    fn resolve(&self, t: usize) -> Op {
        let i = if self.cross {
            usize::from(self.node) % (THREADS * NODES_PER_THREAD)
        } else {
            t * NODES_PER_THREAD + usize::from(self.node) % NODES_PER_THREAD
        };
        let addr = node(i);
        if self.remove {
            return Op::Remove { addr };
        }
        let props = props_of(&addr);
        let prop = props[usize::from(self.prop) % props.len()];
        Op::Set {
            value: value_for(prop, self.val),
            addr,
            prop,
        }
    }
}

#[derive(Clone, Debug)]
enum Step {
    Append {
        thread: u8,
        ops: Vec<OpGen>,
    },
    /// Many entries in a row on one thread's tokens: a slow client should
    /// see one change.
    Burst {
        thread: u8,
        n: u8,
    },
    Presence {
        client: u8,
        typing: Option<bool>,
    },
    Fork {
        thread: u8,
        at: u8,
        entries: Vec<Vec<OpGen>>,
    },
    Poll {
        slot: u8,
        page: u8,
    },
    Drain {
        slot: u8,
        page: u8,
    },
    Open {
        slot: u8,
        pattern: u8,
    },
    Close {
        slot: u8,
    },
    Disconnect {
        slot: u8,
    },
    Reopen {
        slot: u8,
        page: u8,
    },
    RulesChange,
    Restart,
}

struct Slot {
    pattern: AddrPattern,
    sub: Option<TreeSub>,
    replica: Replica,
    client_rules: u32,
    /// The subscription has sent a live batch and not started over since.
    live: bool,
    /// (addr, prop) changed since the last live batch, not yet delivered.
    outstanding: HashSet<Key>,
    /// Tombstones made since the last live batch, not yet delivered.
    out_tombs: HashMap<String, usize>,
}

#[derive(Clone, Copy, Debug, Default)]
struct Stats {
    batches: usize,
    live_batches: usize,
    resumes_kept: usize,
    resumes_reset: usize,
    resumes_fresh: usize,
    live_restarts: usize,
    forks: usize,
    restarts: usize,
    coalesced: usize,
}

impl Stats {
    fn add(&mut self, o: &Stats) {
        self.batches += o.batches;
        self.live_batches += o.live_batches;
        self.resumes_kept += o.resumes_kept;
        self.resumes_reset += o.resumes_reset;
        self.resumes_fresh += o.resumes_fresh;
        self.live_restarts += o.live_restarts;
        self.forks += o.forks;
        self.restarts += o.restarts;
        self.coalesced += o.coalesced;
    }
}

struct World {
    tree: StateTree,
    cap: usize,
    chains: Vec<Chain<Vec<Op>>>,
    rules: u32,
    slots: Vec<Option<Slot>>,
    stats: Stats,
    /// Changes the tree made since the last poll of each slot, for stats.
    raw_since: Vec<usize>,
    /// Per thread, the highest head a fork replaced (since the last restart).
    fork_heads: HashMap<Address, u64>,
}

fn page_of(p: u8) -> usize {
    usize::from(p) % 64 + 1
}

impl World {
    fn new(cap: usize) -> World {
        World {
            tree: StateTree::with_tombstones(types(), cap),
            cap,
            chains: (1..=THREADS).map(|i| Chain::new(thread(i))).collect(),
            rules: 1,
            slots: (0..SLOTS).map(|_| None).collect(),
            stats: Stats::default(),
            raw_since: vec![0; SLOTS],
            fork_heads: HashMap::new(),
        }
    }

    fn apply_op(&mut self, op: &Op, src: Option<Src>) -> Vec<Change> {
        match op {
            Op::Set { addr, prop, value } => self
                .tree
                .set(addr, prop, value.clone(), src)
                .expect("set")
                .into_iter()
                .collect(),
            Op::Remove { addr } => self.tree.remove(addr, src),
        }
    }

    /// Feeds tree changes to every live subscription's coalescing books.
    fn record(&mut self, changes: &[Change]) {
        for (i, slot) in self.slots.iter_mut().enumerate() {
            let Some(s) = slot else { continue };
            if s.sub.is_none() {
                continue;
            }
            for c in changes {
                if !s.pattern.matches(c.addr()) || !client_visible(c) {
                    continue;
                }
                self.raw_since[i] += 1;
                if !s.live {
                    continue;
                }
                match c {
                    Change::Set { addr, prop, .. } => {
                        s.outstanding.insert((addr.to_string(), *prop));
                    }
                    Change::Removed { addr, .. } => {
                        *s.out_tombs.entry(addr.to_string()).or_default() += 1;
                    }
                }
            }
        }
    }

    fn append(&mut self, t: usize, ops: Vec<Op>) {
        let seq = self.chains[t].push(ops.clone());
        let th = thread(t + 1);
        let mut changes = Vec::new();
        for op in &ops {
            changes.extend(self.apply_op(
                op,
                Some(Src {
                    thread: th.clone(),
                    seq,
                }),
            ));
        }
        self.tree.set_position(&th, self.chains[t].mark());
        self.record(&changes);
    }

    /// The replicator's answer to a fork: drop the thread, replay its new
    /// chain from genesis, record the new position. Atomic, like the
    /// replicator under its write guard.
    fn fork(&mut self, t: usize, at: u8, entries: &[Vec<OpGen>]) {
        let head = self.chains[t].head();
        if head == 0 {
            return;
        }
        self.stats.forks += 1;
        let fh = self.fork_heads.entry(thread(t + 1)).or_default();
        *fh = (*fh).max(head);
        let at = 1 + u64::from(at) % head;
        self.chains[t].fork(at);
        for e in entries {
            let ops = e.iter().map(|g| g.resolve(t)).collect();
            self.chains[t].push(ops);
        }
        if self.chains[t].head() < at {
            // The new branch must differ from the old one at `at`.
            self.chains[t].push(Vec::new());
        }
        let th = thread(t + 1);
        let mut changes = self.tree.drop_thread(&th);
        let entries: Vec<Vec<Op>> = self.chains[t].entries.clone();
        for (i, ops) in entries.iter().enumerate() {
            let seq = i as u64 + 1;
            for op in ops {
                changes.extend(self.apply_op(
                    op,
                    Some(Src {
                        thread: th.clone(),
                        seq,
                    }),
                ));
            }
        }
        self.tree.set_position(&th, self.chains[t].mark());
        self.record(&changes);
    }

    fn presence(&mut self, client: u8, typing: Option<bool>) {
        let addr = a(&format!("{BASE}/client/c{}", client % 2 + 1));
        let changes = match typing {
            Some(b) => self
                .tree
                .set(&addr, "typing", Value::Bool(b), None)
                .expect("presence")
                .into_iter()
                .collect(),
            None => self.tree.remove(&addr, None),
        };
        self.record(&changes);
    }

    fn valid(&self, t: &Address, m: &Mark) -> bool {
        self.chains
            .iter()
            .find(|c| &c.thread == t)
            .is_some_and(|c| c.valid(m))
    }

    fn open_fresh(&mut self, i: usize, pattern: usize) {
        let pattern = pat(PATTERNS[pattern % PATTERNS.len()]);
        let open = TreeOpen {
            pattern: pattern.clone(),
            rules: self.rules,
            marks: vec![],
            resume: false,
        };
        let sub = TreeSub::open(&self.tree, self.rules, open, &|_, _| true);
        self.slots[i] = Some(Slot {
            pattern,
            sub: Some(sub),
            replica: Replica::default(),
            client_rules: self.rules,
            live: false,
            outstanding: HashSet::new(),
            out_tombs: HashMap::new(),
        });
        self.raw_since[i] = 0;
    }

    fn reopen(&mut self, i: usize, page: usize) {
        let Some(s) = self.slots[i].as_ref() else {
            return;
        };
        if s.sub.is_some() {
            return;
        }
        let marks = s.replica.resume_marks();
        let client_rules = s.client_rules;
        let pattern = s.pattern.clone();
        let mut invalid: Vec<Address> = Vec::new();
        let mut forked: Vec<Address> = Vec::new();
        let mut below_floor = false;
        let mut invalid_past_floor = false;
        for (t, m) in &marks {
            let floor = self.tree.floor(t);
            if !self.valid(t, m) {
                invalid.push(t.clone());
                invalid_past_floor |= floor > 0;
            } else {
                below_floor |= floor > m.seq;
                if self.fork_heads.get(t).is_some_and(|h| *h > m.seq) {
                    forked.push(t.clone());
                }
            }
        }
        invalid.sort();
        let open = TreeOpen {
            pattern,
            rules: client_rules,
            marks: marks.clone(),
            resume: true,
        };
        let chains = &self.chains;
        let valid = |t: &Address, m: &Mark| {
            chains
                .iter()
                .find(|c| &c.thread == t)
                .is_some_and(|c| c.valid(m))
        };
        let mut sub = TreeSub::open(&self.tree, self.rules, open, &valid);
        let first = sub
            .next_batch(&self.tree, page)
            .expect("a resumed subscription always sends a first batch");
        let rules_same = client_rules == self.rules;
        if !rules_same {
            assert!(
                first.full,
                "a rules change makes the resume fresh: {first:?}"
            );
            self.stats.resumes_fresh += 1;
        } else if below_floor {
            // Property 6.
            assert!(
                first.full,
                "a mark below the thread's floor must turn the resume fresh; marks {marks:?}, floors {:?}, first batch {first:?}",
                marks
                    .iter()
                    .map(|(t, _)| (t.to_string(), self.tree.floor(t)))
                    .collect::<Vec<_>>()
            );
            self.stats.resumes_fresh += 1;
        } else if first.full {
            // Property 4: only an invalid mark of a thread whose removals
            // were forgotten may turn a resume fresh.
            assert!(
                invalid_past_floor,
                "every mark valid and at or above its floor: no full resend; marks {marks:?}, batch {first:?}"
            );
            self.stats.resumes_fresh += 1;
        } else {
            // Property 5: the invalid marks' threads reset, and nothing else
            // except a thread forked past its (still valid) mark.
            for t in &invalid {
                assert!(
                    first.resets.contains(t),
                    "invalid mark of {t} must reset it; batch {first:?}"
                );
            }
            for t in &first.resets {
                assert!(
                    invalid.contains(t) || forked.contains(t),
                    "{t} reset though its mark is valid and not forked; batch {first:?}"
                );
            }
            if first.resets.is_empty() {
                self.stats.resumes_kept += 1;
            } else {
                self.stats.resumes_reset += 1;
            }
        }
        let s = self.slots[i].as_mut().unwrap();
        s.sub = Some(sub);
        s.live = false;
        s.client_rules = self.rules;
        s.outstanding.clear();
        s.out_tombs.clear();
        self.raw_since[i] = 0;
        self.on_batch(i, first);
    }

    /// Checks one batch against properties 1, 2, 3 and 7, then applies it.
    fn on_batch(&mut self, i: usize, b: TreeBatch) {
        self.stats.batches += 1;
        let tree = &self.tree;
        let chains = &self.chains;
        let s = self.slots[i].as_mut().unwrap();
        // 7: marks only on live batches; each is the tree's position and on the chain.
        if !b.marks.is_empty() {
            assert!(b.live, "marks on a batch that is not live: {b:?}");
        }
        for (t, m) in &b.marks {
            assert_eq!(
                tree.position(t),
                Some(*m),
                "a mark is the tree's position for {t}"
            );
            assert!(
                chains.iter().any(|c| &c.thread == t && c.valid(m)),
                "a mark is on its thread's chain"
            );
        }
        // 2: nothing server-only, nothing outside the pattern.
        for c in &b.changes {
            assert!(client_visible(c), "server-only change delivered: {c:?}");
            assert!(
                s.pattern.matches(c.addr()),
                "change outside {}: {c:?}",
                s.pattern
            );
        }
        // 3: a live catch-up delivers each changed (addr, prop) at most once.
        if s.live && b.full {
            self.stats.live_restarts += 1;
        }
        if s.live && !b.full {
            for c in &b.changes {
                match c {
                    Change::Set { addr, prop, .. } => {
                        let key = (addr.to_string(), *prop);
                        assert!(
                            s.outstanding.remove(&key),
                            "live catch-up sent {key:?} that was not changed since the last batch, or sent it twice"
                        );
                    }
                    Change::Removed { addr, .. } => {
                        let n = s.out_tombs.entry(addr.to_string()).or_default();
                        assert!(
                            *n > 0,
                            "live catch-up sent a removal of {addr} that did not happen since the last batch"
                        );
                        *n -= 1;
                    }
                }
            }
            if b.live && b.changes.len() < self.raw_since[i] {
                self.stats.coalesced += 1;
            }
        }
        s.replica.apply(&b);
        if b.full {
            s.live = false;
        }
        if b.live {
            self.stats.live_batches += 1;
            s.live = true;
            s.outstanding.clear();
            s.out_tombs.clear();
            self.raw_since[i] = 0;
            // 1: converged.
            assert_replica(tree, s, "after a live batch");
        }
    }

    fn poll(&mut self, i: usize, page: usize) -> bool {
        let Some(s) = self.slots[i].as_mut() else {
            return false;
        };
        let Some(sub) = s.sub.as_mut() else {
            return false;
        };
        match sub.next_batch(&self.tree, page) {
            Some(b) => {
                self.on_batch(i, b);
                true
            }
            None => {
                // "Nothing new" from a live subscription means it is converged.
                let s = self.slots[i].as_ref().unwrap();
                assert!(
                    s.live,
                    "next_batch answered None before the subscription went live"
                );
                assert_replica(&self.tree, s, "after next_batch answered None");
                false
            }
        }
    }

    fn drain(&mut self, i: usize, page: usize) {
        for _ in 0..10_000 {
            if !self.poll(i, page) {
                return;
            }
            let s = self.slots[i].as_ref().unwrap();
            if s.live {
                return;
            }
        }
        panic!("a subscription did not go live in 10000 batches");
    }

    fn restart(&mut self) {
        self.stats.restarts += 1;
        let img = self.tree.image(self.rules);
        let (tree, skipped) = StateTree::from_image(types(), &img, self.cap);
        assert_eq!(skipped, 0, "every derived prop survives the image");
        self.tree = tree;
        self.fork_heads.clear();
        for s in self.slots.iter_mut().flatten() {
            s.sub = None;
        }
    }

    fn step(&mut self, st: &Step) {
        match st {
            Step::Append { thread, ops } => {
                let t = usize::from(*thread) % THREADS;
                let ops = ops.iter().map(|g| g.resolve(t)).collect();
                self.append(t, ops);
            }
            Step::Burst { thread, n } => {
                let t = usize::from(*thread) % THREADS;
                let th = node(t * NODES_PER_THREAD);
                for k in 0..*n {
                    self.append(
                        t,
                        vec![Op::Set {
                            addr: th.clone(),
                            prop: "tokens",
                            value: Value::U64(u64::from(k)),
                        }],
                    );
                }
            }
            Step::Presence { client, typing } => self.presence(*client, *typing),
            Step::Fork {
                thread,
                at,
                entries,
            } => self.fork(usize::from(*thread) % THREADS, *at, entries),
            Step::Poll { slot, page } => {
                self.poll(usize::from(*slot) % SLOTS, page_of(*page));
            }
            Step::Drain { slot, page } => {
                let i = usize::from(*slot) % SLOTS;
                if self.slots[i].as_ref().is_some_and(|s| s.sub.is_some()) {
                    self.drain(i, page_of(*page));
                }
            }
            Step::Open { slot, pattern } => {
                self.open_fresh(usize::from(*slot) % SLOTS, usize::from(*pattern))
            }
            Step::Close { slot } => self.slots[usize::from(*slot) % SLOTS] = None,
            Step::Disconnect { slot } => {
                if let Some(s) = self.slots[usize::from(*slot) % SLOTS].as_mut() {
                    s.sub = None;
                }
            }
            Step::Reopen { slot, page } => self.reopen(usize::from(*slot) % SLOTS, page_of(*page)),
            Step::RulesChange => self.rules += 1,
            Step::Restart => self.restart(),
        }
    }

    /// Ends a schedule: every subscription reconnects and catches up.
    fn finish(&mut self) {
        for i in 0..SLOTS {
            if self.slots[i].is_none() {
                continue;
            }
            self.reopen(i, 64);
            self.drain(i, 64);
            let s = self.slots[i].as_ref().unwrap();
            assert!(s.live, "slot {i} went live");
            assert_replica(&self.tree, s, "at the end");
        }
    }
}

fn assert_replica(tree: &StateTree, s: &Slot, when: &str) {
    let want = expected(tree, &s.pattern);
    if s.replica.props != want {
        let got = &s.replica.props;
        let extra: BTreeMap<_, _> = got
            .iter()
            .filter(|(k, v)| want.get(*k) != Some(*v))
            .collect();
        let missing: BTreeMap<_, _> = want
            .iter()
            .filter(|(k, v)| got.get(*k) != Some(*v))
            .collect();
        panic!(
            "replica of {} diverged {when}:\n  replica has (wrong or stale): {extra:?}\n  tree has (missing or different): {missing:?}",
            s.pattern
        );
    }
}

fn run(cap: usize, steps: &[Step]) -> Stats {
    let mut w = World::new(cap);
    for st in steps {
        w.step(st);
    }
    w.finish();
    w.stats
}

// --------------------------------------------------------- strategies

fn op_gen() -> impl Strategy<Value = OpGen> {
    (
        any::<u8>(),
        any::<u8>(),
        any::<u8>(),
        prop::bool::weighted(0.12),
        prop::bool::weighted(0.25),
    )
        .prop_map(|(node, prop, val, remove, cross)| OpGen {
            node,
            prop,
            val,
            remove,
            cross,
        })
}

fn step() -> impl Strategy<Value = Step> {
    prop_oneof![
        30 => (any::<u8>(), prop::collection::vec(op_gen(), 1..4)).prop_map(|(thread, ops)| Step::Append { thread, ops }),
        2 => (any::<u8>(), 2..40u8).prop_map(|(thread, n)| Step::Burst { thread, n }),
        5 => (any::<u8>(), prop::option::weighted(0.75, any::<bool>())).prop_map(|(client, typing)| Step::Presence { client, typing }),
        3 => (any::<u8>(), any::<u8>(), prop::collection::vec(prop::collection::vec(op_gen(), 0..3), 0..4))
            .prop_map(|(thread, at, entries)| Step::Fork { thread, at, entries }),
        22 => (any::<u8>(), any::<u8>()).prop_map(|(slot, page)| Step::Poll { slot, page }),
        8 => (any::<u8>(), any::<u8>()).prop_map(|(slot, page)| Step::Drain { slot, page }),
        5 => (any::<u8>(), any::<u8>()).prop_map(|(slot, pattern)| Step::Open { slot, pattern }),
        1 => any::<u8>().prop_map(|slot| Step::Close { slot }),
        5 => any::<u8>().prop_map(|slot| Step::Disconnect { slot }),
        5 => (any::<u8>(), any::<u8>()).prop_map(|(slot, page)| Step::Reopen { slot, page }),
        1 => Just(Step::RulesChange),
        2 => Just(Step::Restart),
    ]
}

fn schedule() -> impl Strategy<Value = (usize, Vec<Step>)> {
    (
        prop::sample::select(vec![1usize, 2, 4, 16, 4096]),
        prop::collection::vec(step(), 1..160),
    )
}

/// Layer-1 case count: `PROPTEST_CASES` when set (nightly uses 20000), else `n`.
// TODO(test-support): use `h7_test_support::cases` once that crate lands.
fn cases(n: u32) -> u32 {
    std::env::var("PROPTEST_CASES")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(n)
}

proptest! {
    #![proptest_config(Config { failure_persistence: None, ..Config::with_cases(cases(32)) })]

    #[test]
    fn replicas_converge_under_random_schedules((cap, steps) in schedule()) {
        run(cap, &steps);
    }
}

/// The schedule is not vacuous: over a fixed set of cases every path the
/// properties talk about is reached. Heavy (200 schedules of up to 160
/// steps), so it runs nightly.
#[test]
#[ignore = "nightly"]
fn the_schedules_reach_every_path() {
    let mut runner = TestRunner::deterministic();
    let strat = schedule();
    let mut total = Stats::default();
    for _ in 0..200 {
        let (cap, steps) = strat.new_tree(&mut runner).unwrap().current();
        total.add(&run(cap, &steps));
    }
    assert!(total.live_batches > 0, "{total:?}");
    assert!(total.resumes_kept > 0, "{total:?}");
    assert!(total.resumes_reset > 0, "{total:?}");
    assert!(total.resumes_fresh > 0, "{total:?}");
    assert!(total.live_restarts > 0, "{total:?}");
    assert!(total.forks > 0 && total.restarts > 0, "{total:?}");
    assert!(total.coalesced > 0, "{total:?}");
}

// ------------------------------------------------------------ rules

fn set_at(tree: &mut StateTree, chain: &mut Chain<Vec<Op>>, ops: Vec<Op>) {
    let seq = chain.push(ops.clone());
    for op in &ops {
        let src = Some(Src {
            thread: chain.thread.clone(),
            seq,
        });
        match op {
            Op::Set { addr, prop, value } => {
                tree.set(addr, prop, value.clone(), src).unwrap();
            }
            Op::Remove { addr } => {
                tree.remove(addr, src);
            }
        }
    }
    tree.set_position(&chain.thread, chain.mark());
}

fn st(addr: &str, v: &str) -> Op {
    Op::Set {
        addr: a(addr),
        prop: "status",
        value: Value::from(v),
    }
}

fn rm(addr: &str) -> Op {
    Op::Remove { addr: a(addr) }
}

/// Applies batches until one is live; returns how many were applied.
fn catch_up(sub: &mut TreeSub, tree: &StateTree, replica: &mut Replica, page: usize) -> usize {
    let mut n = 0;
    while let Some(b) = sub.next_batch(tree, page) {
        replica.apply(&b);
        n += 1;
        if b.live {
            return n;
        }
        assert!(n < 10_000);
    }
    n
}

fn fresh_sub(tree: &StateTree, p: &str) -> TreeSub {
    TreeSub::open(
        tree,
        1,
        TreeOpen {
            pattern: pat(p),
            rules: 1,
            marks: vec![],
            resume: false,
        },
        &|_, _| true,
    )
}

fn resume_sub(tree: &StateTree, p: &str, replica: &Replica, chains: &[&Chain<Vec<Op>>]) -> TreeSub {
    let open = TreeOpen {
        pattern: pat(p),
        rules: 1,
        marks: replica.resume_marks(),
        resume: true,
    };
    TreeSub::open(tree, 1, open, &|t, m| {
        chains.iter().any(|c| &c.thread == t && c.valid(m))
    })
}

const T1: &str = "h7://you/laptop/thread/1";
const T2: &str = "h7://you/laptop/thread/2";

/// A live subscription answers None only when it has reached the tree's
/// version, however many non-matching changes lie in between.
#[test]
fn a_live_subscription_never_answers_none_while_behind() {
    let mut tree = StateTree::new(types());
    let mut t1 = Chain::new(thread(1));
    let mut t2 = Chain::new(thread(2));
    set_at(&mut tree, &mut t1, vec![st(T1, "a")]);
    let mut sub = fresh_sub(&tree, T1);
    let mut replica = Replica::default();
    catch_up(&mut sub, &tree, &mut replica, 1);
    for n in 0..100 {
        set_at(
            &mut tree,
            &mut t2,
            vec![st(&format!("{T2}/agent/{n}"), "x")],
        );
    }
    set_at(&mut tree, &mut t1, vec![st(T1, "b")]);
    let b = sub
        .next_batch(&tree, 1)
        .expect("the change to thread/1 is pending");
    replica.apply(&b);
    assert!(b.live);
    assert_eq!(replica.props, expected(&tree, &pat(T1)));
}

/// A resume with a mark still on the chain, below a later fork point,
/// leaves no value of the dropped branch in the replica.
#[test]
fn a_fork_past_a_valid_mark_does_not_leave_the_old_branch_in_the_replica() {
    let mut tree = StateTree::new(types());
    let mut t1 = Chain::new(thread(1));
    set_at(&mut tree, &mut t1, vec![st(T1, "a")]);
    let p = "h7://you/laptop/thread/1/**";
    let mut sub = fresh_sub(&tree, p);
    let mut replica = Replica::default();
    catch_up(&mut sub, &tree, &mut replica, 64);
    for k in 1..=6 {
        set_at(
            &mut tree,
            &mut t1,
            vec![
                st(&format!("{T1}/agent/{k}"), "x"),
                st(T1, &format!("s{k}")),
            ],
        );
    }
    let b = sub.next_batch(&tree, 1).unwrap();
    assert!(!b.live, "a partial catch-up");
    replica.apply(&b);
    drop(sub);
    // The store's log forks at #2; the replicator drops thread/1 and
    // replays it from genesis.
    t1.fork(2);
    t1.push(vec![]);
    tree.drop_thread(&thread(1));
    tree.set(
        &a(T1),
        "status",
        Value::from("a"),
        Some(Src {
            thread: thread(1),
            seq: 1,
        }),
    )
    .unwrap();
    tree.set_position(&thread(1), t1.mark());
    assert!(
        t1.valid(&replica.marks[&thread(1)]),
        "the client's mark #1 is still on the chain"
    );
    let mut sub = resume_sub(&tree, p, &replica, &[&t1]);
    catch_up(&mut sub, &tree, &mut replica, 64);
    assert_eq!(replica.props, expected(&tree, &pat(p)));
}

/// A valid mark below its thread's floor (a removal the tree no longer
/// remembers) turns the whole resume fresh, since the forgotten removal
/// can have dropped other threads' props.
#[test]
fn a_forgotten_removal_of_another_threads_node_turns_the_resume_fresh() {
    let mut tree = StateTree::with_tombstones(types(), 1);
    let mut t1 = Chain::new(thread(1));
    let mut t2 = Chain::new(thread(2));
    let x = format!("{T1}/agent/1");
    let y = format!("{T1}/agent/2");
    set_at(&mut tree, &mut t2, vec![st(&x, "from-t2")]);
    set_at(&mut tree, &mut t1, vec![st(&y, "from-t1")]);
    let p = "h7://you/laptop/**";
    let mut sub = fresh_sub(&tree, p);
    let mut replica = Replica::default();
    catch_up(&mut sub, &tree, &mut replica, 64);
    drop(sub);
    set_at(&mut tree, &mut t1, vec![rm(&x)]);
    set_at(&mut tree, &mut t1, vec![rm(&y)]);
    assert!(tree.floor(&thread(1)) > 1, "the removal of x was forgotten");
    let mut sub = resume_sub(&tree, p, &replica, &[&t1, &t2]);
    let first = sub.next_batch(&tree, 64).unwrap();
    assert!(first.full, "{first:?}");
    replica.apply(&first);
    if !first.live {
        catch_up(&mut sub, &tree, &mut replica, 64);
    }
    assert_eq!(replica.props, expected(&tree, &pat(p)));
}

/// An invalid mark resets its thread and still delivers that thread's
/// removals, including nodes that held other threads' props.
#[test]
fn an_invalid_mark_still_gets_its_threads_removals() {
    let mut tree = StateTree::new(types());
    let mut t1 = Chain::new(thread(1));
    let mut t2 = Chain::new(thread(2));
    let x = format!("{T1}/agent/1");
    set_at(&mut tree, &mut t2, vec![st(&x, "from-t2")]);
    set_at(&mut tree, &mut t1, vec![st(T1, "a")]);
    let p = "h7://you/laptop/**";
    let mut sub = fresh_sub(&tree, p);
    let mut replica = Replica::default();
    catch_up(&mut sub, &tree, &mut replica, 64);
    drop(sub);
    // thread/1 forks at #1: its new first entry removes x.
    t1.fork(1);
    t1.push(vec![rm(&x)]);
    tree.drop_thread(&thread(1));
    tree.remove(
        &a(&x),
        Some(Src {
            thread: thread(1),
            seq: 1,
        }),
    );
    tree.set_position(&thread(1), t1.mark());
    let mut sub = resume_sub(&tree, p, &replica, &[&t1, &t2]);
    let first = sub.next_batch(&tree, 64).unwrap();
    assert_eq!(first.resets, vec![thread(1)]);
    replica.apply(&first);
    if !first.live {
        catch_up(&mut sub, &tree, &mut replica, 64);
    }
    assert_eq!(replica.props, expected(&tree, &pat(p)));
}

/// A removal in the resume header never wipes a node that a thread with a
/// kept mark created again since: its new props are resent.
#[test]
fn a_header_removal_does_not_wipe_a_node_created_again() {
    let mut tree = StateTree::new(types());
    let mut t1 = Chain::new(thread(1));
    let mut t2 = Chain::new(thread(2));
    let mut t3 = Chain::new(thread(3));
    let x = format!("{T1}/agent/1");
    set_at(&mut tree, &mut t1, vec![st(&x, "old")]);
    let p = "h7://you/laptop/**";
    let mut sub = fresh_sub(&tree, p);
    let mut replica = Replica::default();
    catch_up(&mut sub, &tree, &mut replica, 64);
    set_at(&mut tree, &mut t3, vec![rm(&x)]);
    set_at(&mut tree, &mut t2, vec![st(&x, "new")]);
    catch_up(&mut sub, &tree, &mut replica, 64);
    assert_eq!(replica.props, expected(&tree, &pat(p)));
    drop(sub);
    // thread/3's log forks at #1, so its mark is invalid and it resets.
    t3.fork(1);
    t3.push(vec![]);
    tree.drop_thread(&thread(3));
    tree.set_position(&thread(3), t3.mark());
    let mut sub = resume_sub(&tree, p, &replica, &[&t1, &t2, &t3]);
    let first = sub.next_batch(&tree, 64).unwrap();
    assert!(
        !first.full && first.resets.contains(&thread(3)),
        "{first:?}"
    );
    replica.apply(&first);
    if !first.live {
        catch_up(&mut sub, &tree, &mut replica, 64);
    }
    assert_eq!(replica.props, expected(&tree, &pat(p)));
}

/// A thread whose props came only in batches that were not live resumes
/// from its genesis mark (seq 0), so a removal the server no longer
/// remembers (here: a restart) turns the resume fresh instead of leaving
/// the props stale.
#[test]
fn a_thread_without_a_mark_resumes_from_its_genesis_mark() {
    let mut tree = StateTree::new(types());
    let mut t1 = Chain::new(thread(1));
    for k in 1..=3 {
        set_at(
            &mut tree,
            &mut t1,
            vec![st(&format!("{T1}/agent/{k}"), "x")],
        );
    }
    let p = "h7://you/laptop/**";
    let mut sub = fresh_sub(&tree, p);
    let mut replica = Replica::default();
    let b = sub.next_batch(&tree, 1).unwrap();
    assert!(b.full && !b.live && b.marks.is_empty());
    replica.apply(&b);
    drop(sub);
    set_at(&mut tree, &mut t1, vec![rm(&format!("{T1}/agent/1"))]);
    let (tree, _) = StateTree::from_image(types(), &tree.image(1), 4096);
    assert!(replica.marks().is_empty());
    assert_eq!(
        replica.resume_marks(),
        vec![(thread(1), Mark::genesis(&thread(1)))]
    );
    let mut sub = resume_sub(&tree, p, &replica, &[&t1]);
    catch_up(&mut sub, &tree, &mut replica, 64);
    assert_eq!(replica.props, expected(&tree, &pat(p)));
}
