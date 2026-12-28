//! Model test for the replicator (spec 2.1 and 6).
//!
//! A proptest generates a schedule of log appends, missed and duplicate
//! `appended` signals, forks (truncate then append), drains, interleaved
//! catch-ups and ephemeral writes over 1 to 6 threads, and checks after a
//! final `queue_all` + `drain`:
//!
//! 1. the image equals a fresh replicator's built over the same logs
//!    (derived state can be rebuilt from the logs, spec 2.1), with Null
//!    props left out: Null is absent by the tree's rule (a fork clears the
//!    forked thread's props to Null, a rebuild never set them), and the
//!    node sets must match, so no all-Null node is left;
//! 2. every thread's position is its log head;
//! 3. `forks` counts exactly the truncations that cut below the position;
//! 4. bad and panicking entries are counted in `errors`, never applied,
//!    and the position still moves past them;
//! 5. no entry is derived twice except a replay after a fork;
//! 6. `set_ephemeral` on a derived node errors and changes nothing;
//! 7. the changed signal never goes backwards and ends at the tree version.
//!
//! Layer 1 runs the schedules on one current-thread runtime with a paused
//! clock: concurrent catch-ups are tasks that interleave at the source's
//! yield points, so a run is deterministic. The same schedules on a
//! 4-worker runtime are a nightly suite. `PROPTEST_CASES` overrides the
//! case count (32 by default).
//!
//! Layer 1 cannot reach the publish race behind (7): every publisher reads
//! the tree version and sends it with no `.await` in between, so on one
//! thread two publishers never interleave there. A signal that sent the
//! last value instead of the highest would pass layer 1. The race is
//! guarded only by the nightly suites on real worker threads
//! (`..._on_parallel_workers` and
//! `the_changed_signal_ends_at_the_tree_version_under_parallel_catch_ups`).
//!
//! The nightly job runs only the ignored tests, so the deterministic
//! current-thread model does not run at the nightly case count. A nightly
//! failure that does not need real parallelism replays on the layer-1 test
//! with the reported `PROPTEST_RNG_SEED` and `PROPTEST_CASES`.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use crate::support;

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Once};

use h7_kernel::{Address, LogEntry};
use h7_statetree::derive::{DeriveError, Deriver, Derivers, Tx};
use h7_statetree::image::{Image, Mark};
use h7_statetree::replicator::{Replicator, ReplicatorConfig};
use h7_statetree::source::{EntrySource, Page};
use h7_statetree::testing::{MemSource, fake_entry_source};
use h7_statetree::traits::{BoxFuture, TreeRead};
use h7_statetree::{TreeError, Value};
use proptest::prelude::*;
use support::{a, types};
use tokio::runtime::Runtime;
use tokio::task::JoinSet;

const OWNER: &str = "h7://you/laptop";
const POISON: &str = "POISON";
const PANIC_MSG: &str = "t.panic deriver: a deriver bug on purpose";

// ---------------------------------------------------------------------------
// The test deriver.
// ---------------------------------------------------------------------------

/// Counts every call so the test can tell an entry derived twice.
#[derive(Default)]
struct Counts {
    calls: AtomicU64,
    bad: AtomicU64,
    panics: AtomicU64,
}

/// Deterministic test deriver. Payloads are text, fields split by `|`:
/// - `t.set`: `addr|prop|value`, value `s:<text>`, `u:<u64>` or `i:<i64>`
/// - `t.add`: `addr|prop|n`
/// - `t.rm`: `addr`
/// - `t.bad`: writes a poison value, then fails
/// - `t.panic`: writes a poison value, then panics
struct TestDeriver {
    counts: Arc<Counts>,
}

fn bad(kind: &str, why: &str) -> DeriveError {
    DeriveError::Payload {
        kind: kind.to_owned(),
        why: why.to_owned(),
    }
}

fn parse_value(kind: &str, s: &str) -> Result<Value, DeriveError> {
    let (tag, rest) = s.split_once(':').ok_or_else(|| bad(kind, "value tag"))?;
    match tag {
        "s" => Ok(Value::from(rest)),
        "u" => rest
            .parse::<u64>()
            .map(Value::from)
            .map_err(|_| bad(kind, "u64")),
        "i" => rest
            .parse::<i64>()
            .map(Value::from)
            .map_err(|_| bad(kind, "i64")),
        _ => Err(bad(kind, "value tag")),
    }
}

fn parse_addr(kind: &str, s: &str) -> Result<Address, DeriveError> {
    s.parse::<Address>()
        .map_err(|_| DeriveError::Address(format!("{kind}: {s}")))
}

impl Deriver for TestDeriver {
    fn kinds(&self) -> &'static [&'static str] {
        &["t.set", "t.add", "t.rm", "t.bad", "t.panic"]
    }

    fn rules(&self) -> u32 {
        1
    }

    fn derive(&self, thread: &Address, e: &LogEntry, tx: &mut Tx<'_>) -> Result<(), DeriveError> {
        self.counts.calls.fetch_add(1, Ordering::SeqCst);
        let text = String::from_utf8_lossy(&e.payload).into_owned();
        let parts: Vec<&str> = text.split('|').collect();
        match (e.kind.as_str(), parts.as_slice()) {
            ("t.set", [addr, prop, value]) => {
                let addr = parse_addr(&e.kind, addr)?;
                tx.set(&addr, prop, parse_value(&e.kind, value)?);
            }
            ("t.add", [addr, prop, n]) => {
                let addr = parse_addr(&e.kind, addr)?;
                let n = n.parse::<i64>().map_err(|_| bad(&e.kind, "n"))?;
                tx.add(&addr, prop, n);
            }
            ("t.rm", [addr]) => tx.remove(&parse_addr(&e.kind, addr)?),
            ("t.bad", _) => {
                self.counts.bad.fetch_add(1, Ordering::SeqCst);
                tx.set(thread, "title", POISON);
                return Err(bad(&e.kind, "bad on purpose"));
            }
            ("t.panic", _) => {
                self.counts.panics.fetch_add(1, Ordering::SeqCst);
                tx.set(thread, "title", POISON);
                panic!("{PANIC_MSG}");
            }
            _ => return Err(bad(&e.kind, "unexpected payload")),
        }
        Ok(())
    }
}

/// The panics `t.panic` raises are expected: keep them out of the output
/// and leave every other panic message alone.
fn quiet_expected_panics() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        let default = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            let msg = info
                .payload()
                .downcast_ref::<String>()
                .map(String::as_str)
                .or_else(|| info.payload().downcast_ref::<&str>().copied())
                .unwrap_or("");
            if !msg.contains(PANIC_MSG) {
                default(info);
            }
        }));
    });
}

/// The fake source, yielding before every page, so catch-ups running as
/// tasks on one thread interleave between pages.
struct Yielding(Arc<MemSource>);

impl EntrySource for Yielding {
    fn catch_up<'a>(
        &'a self,
        thread: &'a Address,
        have: Mark,
        max: usize,
    ) -> BoxFuture<'a, Result<Page, TreeError>> {
        Box::pin(async move {
            tokio::task::yield_now().await;
            self.0.catch_up(thread, have, max).await
        })
    }

    fn head<'a>(&'a self, thread: &'a Address) -> BoxFuture<'a, Result<Mark, TreeError>> {
        self.0.head(thread)
    }
}

// ---------------------------------------------------------------------------
// Addresses. Each thread writes only inside its own subtree, plus one
// property it alone owns on a few shared agent nodes outside every thread,
// so a rebuild from the logs does not depend on the order threads replay.
// ---------------------------------------------------------------------------

const THREAD_PROPS: [&str; 4] = ["status", "tokens", "session_id", "title"];
const AGENT_PROPS: [&str; 3] = ["status", "tokens", "delta"];
const STRS: [&str; 3] = ["idle", "running", "done"];

fn thread_addr(t: usize) -> Address {
    a(&format!("{OWNER}/thread/t{t}"))
}

/// Node 0 is the thread, 1..=3 its agents, 4 an agent below agent 1.
fn own_addr(t: usize, node: u8) -> Address {
    let base = thread_addr(t);
    match node % 5 {
        0 => base,
        1..=3 => base.child("agent", &format!("a{}", node % 5)).unwrap(),
        _ => base
            .child("agent", "a1")
            .unwrap()
            .child("agent", "n0")
            .unwrap(),
    }
}

fn shared_addr(t: usize, j: u8) -> Address {
    a(&format!("{OWNER}/agent/sh{}_{}", t / 3, j % 2))
}

fn client_addr(c: u8) -> Address {
    a(&format!("{OWNER}/client/c{}", c % 3))
}

/// The value text for a property, by its kind in `tests/support`.
fn value_text(prop: &str, seed: u8) -> String {
    match prop {
        "tokens" => format!("u:{}", seed % 6),
        "delta" => format!("i:{}", i64::from(seed % 7) - 3),
        _ => format!("s:{}", STRS[usize::from(seed) % STRS.len()]),
    }
}

// ---------------------------------------------------------------------------
// The schedule.
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
enum Entry {
    /// Set a property of one of the thread's own nodes.
    SetOwn {
        node: u8,
        prop: u8,
        seed: u8,
    },
    /// Set the thread's own property on a shared node.
    SetShared {
        j: u8,
        seed: u8,
    },
    /// Add to `tokens` of an own node.
    AddOwn {
        node: u8,
        n: i8,
    },
    /// Remove an own node and everything below it.
    Rm {
        node: u8,
    },
    Bad,
    Panic,
}

impl Entry {
    fn kind(&self) -> &'static str {
        match self {
            Entry::SetOwn { .. } | Entry::SetShared { .. } => "t.set",
            Entry::AddOwn { .. } => "t.add",
            Entry::Rm { .. } => "t.rm",
            Entry::Bad => "t.bad",
            Entry::Panic => "t.panic",
        }
    }

    fn is_error(&self) -> bool {
        matches!(self, Entry::Bad | Entry::Panic)
    }

    fn payload(&self, t: usize) -> String {
        match self {
            Entry::SetOwn { node, prop, seed } => {
                let addr = own_addr(t, *node);
                let props: &[&str] = if node % 5 == 0 {
                    &THREAD_PROPS
                } else {
                    &AGENT_PROPS
                };
                let prop = props[usize::from(*prop) % props.len()];
                format!("{addr}|{prop}|{}", value_text(prop, *seed))
            }
            Entry::SetShared { j, seed } => {
                let prop = AGENT_PROPS[t % 3];
                format!("{}|{prop}|{}", shared_addr(t, *j), value_text(prop, *seed))
            }
            Entry::AddOwn { node, n } => format!("{}|tokens|{n}", own_addr(t, *node)),
            Entry::Rm { node } => own_addr(t, *node).to_string(),
            Entry::Bad | Entry::Panic => String::new(),
        }
    }
}

#[derive(Clone, Debug)]
enum Op {
    /// Append one entry and call `appended` 0, 1 or 2 times.
    Append {
        t: u8,
        entry: Entry,
        signals: u8,
    },
    /// Drop entries after #keep, then append new ones (a fork).
    Fork {
        t: u8,
        keep: u8,
        then: Vec<Entry>,
        signals: u8,
    },
    Drain,
    CatchUp {
        t: u8,
    },
    /// `catch_up_thread` on the first thread twice and on the others, as
    /// tasks that run at once; while they are between pages the first
    /// thread may get an append and a client an ephemeral write.
    Interleave {
        t: u8,
        others: Vec<u8>,
        append: Option<Entry>,
        eph: Option<(u8, bool)>,
    },
    SetEphemeral {
        c: u8,
        focus: Option<u8>,
        typing: bool,
    },
    RemoveEphemeral {
        c: u8,
    },
    /// `set_ephemeral` on a derived node: must fail and change nothing.
    SetEphemeralOnDerived {
        t: u8,
        node: u8,
    },
}

#[derive(Clone, Debug)]
struct Schedule {
    threads: usize,
    page: usize,
    ops: Vec<Op>,
}

fn entry() -> impl Strategy<Value = Entry> {
    prop_oneof![
        6 => (any::<u8>(), any::<u8>(), any::<u8>())
            .prop_map(|(node, prop, seed)| Entry::SetOwn { node, prop, seed }),
        2 => (any::<u8>(), any::<u8>()).prop_map(|(j, seed)| Entry::SetShared { j, seed }),
        2 => (any::<u8>(), -3i8..4).prop_map(|(node, n)| Entry::AddOwn { node, n }),
        2 => any::<u8>().prop_map(|node| Entry::Rm { node }),
        1 => Just(Entry::Bad),
        1 => Just(Entry::Panic),
    ]
}

fn op() -> impl Strategy<Value = Op> {
    prop_oneof![
        10 => (any::<u8>(), entry(), 0u8..3)
            .prop_map(|(t, entry, signals)| Op::Append { t, entry, signals }),
        2 => (any::<u8>(), 0u8..8, prop::collection::vec(entry(), 1..4), 0u8..3)
            .prop_map(|(t, keep, then, signals)| Op::Fork { t, keep, then, signals }),
        3 => Just(Op::Drain),
        2 => any::<u8>().prop_map(|t| Op::CatchUp { t }),
        3 => (
            any::<u8>(),
            prop::collection::vec(any::<u8>(), 0..3),
            prop::option::of(entry()),
            prop::option::of((any::<u8>(), any::<bool>())),
        )
            .prop_map(|(t, others, append, eph)| Op::Interleave { t, others, append, eph }),
        1 => (any::<u8>(), prop::option::of(any::<u8>()), any::<bool>())
            .prop_map(|(c, focus, typing)| Op::SetEphemeral { c, focus, typing }),
        1 => any::<u8>().prop_map(|c| Op::RemoveEphemeral { c }),
        1 => (any::<u8>(), any::<u8>()).prop_map(|(t, node)| Op::SetEphemeralOnDerived { t, node }),
    ]
}

fn schedule() -> impl Strategy<Value = Schedule> {
    (1usize..=6, 1usize..=4, prop::collection::vec(op(), 1..60))
        .prop_map(|(threads, page, ops)| Schedule { threads, page, ops })
}

// ---------------------------------------------------------------------------
// The run.
// ---------------------------------------------------------------------------

fn derivers(counts: &Arc<Counts>) -> Derivers {
    let mut d = Derivers::new();
    d.add(Arc::new(TestDeriver {
        counts: counts.clone(),
    }));
    d
}

fn config(page: usize) -> ReplicatorConfig {
    ReplicatorConfig {
        page,
        ..ReplicatorConfig::default()
    }
}

/// What the test expects, kept beside the real thing.
#[derive(Default)]
struct Model {
    /// Each thread's log, as entries.
    logs: Vec<Vec<Entry>>,
    forks: u64,
    /// Entries derived before a fork threw them away, and how many of them
    /// were bad or panicked.
    replayed: u64,
    replayed_errors: u64,
    /// Ephemeral client nodes: address text -> (prop -> value).
    eph: BTreeMap<String, BTreeMap<&'static str, Value>>,
    time: u64,
}

impl Model {
    fn append(&mut self, src: &MemSource, t: usize, e: &Entry) -> Mark {
        self.time += 1;
        self.logs[t].push(e.clone());
        src.append(&thread_addr(t), e.kind(), e.payload(t), self.time)
    }
}

fn signal(rep: &Replicator, t: usize, n: u8) {
    for _ in 0..n {
        rep.appended(&thread_addr(t));
    }
}

/// Whether `pos` is still on `thread`'s chain.
async fn on_chain(src: &MemSource, thread: &Address, pos: Mark) -> bool {
    matches!(
        EntrySource::catch_up(src, thread, pos, 0).await,
        Ok(Page::Entries { .. })
    )
}

/// The changed signal equals the tree version and is not below `last`.
fn check_signal(rep: &Replicator, last: &mut u64, after: &str) -> Result<(), TestCaseError> {
    let signalled = *rep.subscribe().borrow();
    let version = rep.read().version();
    prop_assert!(
        signalled >= *last,
        "after {}: the changed signal went back from {} to {}",
        after,
        *last,
        signalled
    );
    prop_assert_eq!(
        signalled,
        version,
        "after {}: the changed signal is {} but the tree is at version {}",
        after,
        signalled,
        version
    );
    *last = signalled;
    Ok(())
}

/// The image with cleared (Null) properties left out. Null is absent by the
/// tree's rule (tests/tree.rs `drop_thread_removes_what_only_the_thread_set`):
/// a fork clears the forked thread's properties to Null, so the tree can
/// send the clear to subscribers, while a rebuild never set them. The image
/// itself keeps Null props so a checkpoint restores exactly. Nodes stay, so
/// a node left with nothing but Nulls still shows and fails the compare.
fn live(image: &Image) -> Image {
    let mut image = image.clone();
    for node in &mut image.nodes {
        node.props.retain(|p| !p.value.is_null());
    }
    image
}

fn has_poison(image: &Image) -> bool {
    image
        .nodes
        .iter()
        .any(|n| n.props.iter().any(|p| p.value == Value::from(POISON)))
}

async fn run(s: Schedule) -> Result<(), TestCaseError> {
    let src = fake_entry_source();
    let counts = Arc::new(Counts::default());
    let rep = Replicator::new(
        types(),
        derivers(&counts),
        Arc::new(Yielding(src.clone())),
        config(s.page),
    );
    let mut m = Model {
        logs: vec![Vec::new(); s.threads],
        ..Model::default()
    };

    // (7) Watch the changed signal for the whole run. On the current-thread
    // runtime the watcher sees only coalesced values and adds nothing to
    // `check_signal`; it can catch the publish race only in the nightly
    // 4-worker variant.
    let backwards = Arc::new(AtomicBool::new(false));
    let stop = Arc::new(tokio::sync::Notify::new());
    let watcher = {
        let mut rx = rep.subscribe();
        let backwards = backwards.clone();
        let stop = stop.clone();
        tokio::spawn(async move {
            let mut last = *rx.borrow_and_update();
            loop {
                tokio::select! {
                    changed = rx.changed() => {
                        if changed.is_err() {
                            return;
                        }
                        let v = *rx.borrow_and_update();
                        if v < last {
                            backwards.store(true, Ordering::SeqCst);
                        }
                        last = v;
                    }
                    () = stop.notified() => return,
                }
            }
        })
    };
    let mut last_signal = 0u64;

    for (i, op) in s.ops.iter().enumerate() {
        let here = format!("op {i} {op:?}");
        match op {
            Op::Append { t, entry, signals } => {
                let t = usize::from(*t) % s.threads;
                m.append(&src, t, entry);
                signal(&rep, t, *signals);
            }
            Op::Fork {
                t,
                keep,
                then,
                signals,
            } => {
                let t = usize::from(*t) % s.threads;
                let thread = thread_addr(t);
                let keep = u64::from(*keep);
                let pos = rep.read().position(&thread);
                // (3) A fork happens when the replicator holds a position on
                // the current chain past what the truncation keeps; a
                // position already off the chain is one fork, not two.
                if let Some(pos) = pos
                    && pos.seq > keep
                    && on_chain(&src, &thread, pos).await
                {
                    let done = usize::try_from(pos.seq).unwrap();
                    m.forks += 1;
                    m.replayed += pos.seq;
                    m.replayed_errors +=
                        m.logs[t][..done].iter().filter(|e| e.is_error()).count() as u64;
                }
                src.truncate(&thread, keep);
                m.logs[t].truncate(usize::try_from(keep).unwrap());
                prop_assert_eq!(src.len(&thread), m.logs[t].len() as u64);
                for e in then {
                    m.append(&src, t, e);
                }
                signal(&rep, t, *signals);
            }
            Op::Drain => {
                let r = rep.drain().await;
                prop_assert!(r.is_ok(), "{}: drain failed: {:?}", here, r);
            }
            Op::CatchUp { t } => {
                let t = usize::from(*t) % s.threads;
                let r = rep.catch_up_thread(&thread_addr(t)).await;
                prop_assert!(r.is_ok(), "{}: catch_up_thread failed: {:?}", here, r);
            }
            Op::Interleave {
                t,
                others,
                append,
                eph,
            } => {
                let t = usize::from(*t) % s.threads;
                let mut targets = vec![t, t];
                targets.extend(others.iter().map(|o| usize::from(*o) % s.threads));
                let mut set = JoinSet::new();
                for target in targets {
                    let rep = rep.clone();
                    set.spawn(async move { rep.catch_up_thread(&thread_addr(target)).await });
                }
                // Let every catch-up reach its first page, then write while
                // they are in flight.
                tokio::task::yield_now().await;
                if let Some(e) = append {
                    m.append(&src, t, e);
                    rep.appended(&thread_addr(t));
                }
                if let Some((c, typing)) = eph {
                    let r = rep.set_ephemeral(&client_addr(*c), "typing", Value::from(*typing));
                    prop_assert!(r.is_ok(), "{}: set_ephemeral failed: {:?}", here, r);
                    m.eph
                        .entry(client_addr(*c).to_string())
                        .or_default()
                        .insert("typing", Value::from(*typing));
                }
                while let Some(done) = set.join_next().await {
                    let r = done.expect("catch-up task");
                    prop_assert!(r.is_ok(), "{}: interleaved catch-up failed: {:?}", here, r);
                }
            }
            Op::SetEphemeral { c, focus, typing } => {
                let addr = client_addr(*c);
                let node = m.eph.entry(addr.to_string()).or_default();
                if let Some(f) = focus {
                    let value = Value::from(thread_addr(usize::from(*f) % s.threads));
                    let r = rep.set_ephemeral(&addr, "focus", value.clone());
                    prop_assert!(r.is_ok(), "{}: {:?}", here, r);
                    node.insert("focus", value);
                }
                let r = rep.set_ephemeral(&addr, "typing", Value::from(*typing));
                prop_assert!(r.is_ok(), "{}: {:?}", here, r);
                node.insert("typing", Value::from(*typing));
            }
            Op::RemoveEphemeral { c } => {
                let addr = client_addr(*c);
                let r = rep.remove_ephemeral(&addr);
                prop_assert!(r.is_ok(), "{}: {:?}", here, r);
                m.eph.remove(&addr.to_string());
            }
            Op::SetEphemeralOnDerived { t, node } => {
                // (6) Derived nodes change only through their log.
                let addr = own_addr(usize::from(*t) % s.threads, *node);
                let before = (rep.image(), rep.read().version());
                let r = rep.set_ephemeral(&addr, "status", Value::from("forged"));
                prop_assert!(
                    matches!(r, Err(TreeError::NotEphemeral(_))),
                    "{}: set_ephemeral on a derived node gave {:?}",
                    here,
                    r
                );
                let r = rep.remove_ephemeral(&addr);
                prop_assert!(
                    matches!(r, Err(TreeError::NotEphemeral(_))),
                    "{}: remove_ephemeral on a derived node gave {:?}",
                    here,
                    r
                );
                let after = (rep.image(), rep.read().version());
                prop_assert_eq!(before, after, "{}: the tree changed", here);
            }
        }
        check_signal(&rep, &mut last_signal, &here)?;
    }

    // Settle: every thread queued, then one drain.
    let threads: Vec<Address> = (0..s.threads).map(thread_addr).collect();
    rep.queue_all(threads.iter().cloned());
    let r = rep.drain().await;
    prop_assert!(r.is_ok(), "final drain failed: {:?}", r);
    check_signal(&rep, &mut last_signal, "the final drain")?;

    // (1) The image equals a rebuild from the logs.
    let fresh_counts = Arc::new(Counts::default());
    let fresh = Replicator::new(
        types(),
        derivers(&fresh_counts),
        src.clone(),
        config(s.page),
    );
    fresh.queue_all(threads.iter().cloned());
    let r = fresh.drain().await;
    prop_assert!(r.is_ok(), "the rebuild's drain failed: {:?}", r);
    let image = rep.image();
    let rebuilt = fresh.image();
    prop_assert_eq!(
        live(&image),
        live(&rebuilt),
        "the replica differs from a rebuild from the logs"
    );

    // (2) Every position is the log head.
    for (t, thread) in threads.iter().enumerate() {
        let head = EntrySource::head(&*src, thread).await.unwrap();
        let pos = rep
            .read()
            .position(thread)
            .unwrap_or_else(|| Mark::genesis(thread));
        prop_assert_eq!(pos, head, "thread {} is not at its head", t);
        prop_assert_eq!(head.seq, m.logs[t].len() as u64);
    }

    // (3) Forks.
    let stats = rep.stats();
    prop_assert_eq!(stats.forks, m.forks, "forks: {:?}", stats);

    // (4) Bad and panicking entries are counted and never applied.
    let final_errors: u64 = m
        .logs
        .iter()
        .map(|l| l.iter().filter(|e| e.is_error()).count() as u64)
        .sum();
    prop_assert_eq!(
        stats.errors,
        m.replayed_errors + final_errors,
        "errors: {:?}",
        stats
    );
    prop_assert_eq!(
        stats.errors,
        counts.bad.load(Ordering::SeqCst) + counts.panics.load(Ordering::SeqCst)
    );
    prop_assert!(
        !has_poison(&image),
        "a failed entry's operations were applied"
    );

    // (5) Nothing derived twice: every derive call is one applied entry, and
    // the only repeats are replays after a fork.
    let total: u64 = m.logs.iter().map(|l| l.len() as u64).sum();
    prop_assert_eq!(stats.applied, counts.calls.load(Ordering::SeqCst));
    prop_assert_eq!(stats.applied, total + m.replayed, "applied: {:?}", stats);
    prop_assert_eq!(fresh.stats().applied, total);
    prop_assert_eq!(fresh_counts.calls.load(Ordering::SeqCst), total);

    // Catching up again changes nothing.
    rep.queue_all(threads.iter().cloned());
    prop_assert!(rep.drain().await.is_ok());
    prop_assert_eq!(rep.stats().applied, stats.applied);
    prop_assert_eq!(&rep.image(), &image);

    // Ephemeral nodes are untouched by derivation and forks.
    {
        let tree = rep.read();
        for c in 0..3u8 {
            let addr = client_addr(c);
            let want = m.eph.get(&addr.to_string());
            for prop in ["focus", "typing"] {
                let got = tree.get(&addr, prop).filter(|v| !v.is_null());
                let exp = want.and_then(|n| n.get(prop));
                prop_assert_eq!(got, exp, "ephemeral {}.{}", addr, prop);
            }
        }
    }

    // (7) The changed signal never went backwards between ops either.
    stop.notify_one();
    watcher.await.expect("watcher");
    prop_assert!(
        !backwards.load(Ordering::SeqCst),
        "the changed signal went backwards"
    );
    Ok(())
}

/// One thread, paused clock: the layer-1 runtime.
fn paused_runtime() -> Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .start_paused(true)
        .build()
        .expect("runtime")
}

/// Four workers: catch-ups really run in parallel (nightly).
fn parallel_runtime() -> Runtime {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(4)
        .enable_all()
        .build()
        .expect("runtime")
}

proptest! {
    #![proptest_config(h7_test_support::prop::config(32))]

    #[test]
    fn replicator_converges_to_a_rebuild_from_the_logs(s in schedule()) {
        quiet_expected_panics();
        paused_runtime().block_on(run(s))?;
    }

    #[test]
    #[ignore = "nightly"]
    fn replicator_converges_to_a_rebuild_from_the_logs_on_parallel_workers(s in schedule()) {
        quiet_expected_panics();
        parallel_runtime().block_on(run(s))?;
    }
}

// ---------------------------------------------------------------------------
// Rules on their own.
// ---------------------------------------------------------------------------

fn small(page: usize) -> (Arc<MemSource>, Arc<Counts>, Replicator) {
    quiet_expected_panics();
    let src = fake_entry_source();
    let counts = Arc::new(Counts::default());
    let rep = Replicator::new(
        types(),
        derivers(&counts),
        Arc::new(Yielding(src.clone())),
        config(page),
    );
    (src, counts, rep)
}

fn push(src: &MemSource, t: usize, e: &Entry, time: u64) -> Mark {
    src.append(&thread_addr(t), e.kind(), e.payload(t), time)
}

fn set_own(node: u8, seed: u8) -> Entry {
    Entry::SetOwn {
        node,
        prop: 0,
        seed,
    }
}

/// `stats().applied` counts each entry once, whatever the page size and
/// however many `appended` signals arrive.
#[tokio::test(start_paused = true)]
async fn applied_counts_each_entry_once() {
    // (page size, entries before the first drain, entries after it)
    let table: [(usize, u8, u8); 5] = [(1, 3, 2), (2, 5, 1), (3, 5, 4), (4, 1, 0), (256, 5, 3)];
    for (page, first, second) in table {
        let (src, counts, rep) = small(page);
        let t = thread_addr(0);
        for k in 0..first {
            push(&src, 0, &set_own(0, k), u64::from(k));
        }
        rep.appended(&t);
        rep.appended(&t);
        rep.drain().await.unwrap();
        for k in 0..second {
            push(&src, 0, &set_own(1, k), 100 + u64::from(k));
        }
        rep.appended(&t);
        rep.drain().await.unwrap();
        let total = u64::from(first) + u64::from(second);
        assert_eq!(counts.calls.load(Ordering::SeqCst), total, "page {page}");
        assert_eq!(rep.stats().applied, total, "page {page}");
    }
}

/// A fork of one thread leaves shared nodes as a rebuild from the logs
/// would: the forked thread's property reads as absent (Null, which the
/// tree treats as absent), the other thread's is kept, and a node only the
/// forked thread wrote is gone, not left holding Nulls.
#[tokio::test(start_paused = true)]
async fn a_fork_leaves_shared_nodes_as_a_rebuild_would() {
    let (src, _counts, rep) = small(256);
    // Thread 0 owns `status` and thread 1 owns `tokens` on agent/sh0_0;
    // agent/sh0_1 holds only thread 0's `status`.
    push(&src, 0, &Entry::SetShared { j: 0, seed: 1 }, 1);
    push(&src, 1, &Entry::SetShared { j: 0, seed: 2 }, 2);
    push(&src, 0, &Entry::SetShared { j: 1, seed: 1 }, 3);
    rep.queue_all([thread_addr(0), thread_addr(1)]);
    rep.drain().await.unwrap();
    // Thread 0 forks to a log that no longer touches the shared node.
    src.truncate(&thread_addr(0), 0);
    push(&src, 0, &set_own(0, 0), 4);
    rep.appended(&thread_addr(0));
    rep.drain().await.unwrap();
    assert_eq!(rep.stats().forks, 1);
    {
        let tree = rep.read();
        let shared = shared_addr(0, 0);
        assert!(
            tree.get(&shared, "status").is_none_or(Value::is_null),
            "the forked thread's property is absent"
        );
        assert_eq!(tree.get(&shared, "tokens"), Some(&Value::from(2u64)));
        assert!(
            !tree.exists(&shared_addr(0, 1)),
            "a node only the forked thread wrote is gone"
        );
    }

    let fresh = Replicator::new(
        types(),
        derivers(&Arc::new(Counts::default())),
        src.clone(),
        config(256),
    );
    fresh.queue_all([thread_addr(0), thread_addr(1)]);
    fresh.drain().await.unwrap();
    assert_eq!(live(&rep.image()), live(&fresh.image()));
}

/// Six threads, three entries each, page 1.
fn six_threads(src: &MemSource) {
    for t in 0..6 {
        for k in 0..3u8 {
            push(src, t, &set_own(k, k), u64::from(k));
        }
    }
}

/// Catch-ups of many threads at once, plus an ephemeral write among them,
/// leave the changed signal at the tree version. On one thread this cannot
/// reach the publish race (see the module doc); the nightly
/// `..._under_parallel_catch_ups` variant does.
#[tokio::test(start_paused = true)]
async fn the_changed_signal_ends_at_the_tree_version() {
    let (src, _counts, rep) = small(1);
    six_threads(&src);
    let mut set = JoinSet::new();
    for t in 0..6 {
        let rep = rep.clone();
        set.spawn(async move { rep.catch_up_thread(&thread_addr(t)).await });
    }
    tokio::task::yield_now().await;
    rep.set_ephemeral(&client_addr(0), "typing", Value::from(true))
        .unwrap();
    while let Some(done) = set.join_next().await {
        done.unwrap().unwrap();
    }
    assert_eq!(*rep.subscribe().borrow(), rep.read().version());
}

/// Interleaved catch-ups, ephemeral writes and a fork (which drops and
/// replays a thread) only move the tree version, and so the changed signal,
/// forward, and the signal equals the version after them. This does not
/// reach the publish race between two writers (see the module doc).
#[tokio::test(start_paused = true)]
async fn forks_and_ephemeral_writes_never_move_the_signal_back() {
    let (src, _counts, rep) = small(1);
    six_threads(&src);
    let rx = rep.subscribe();
    let mut last = *rx.borrow();
    let mut check = |at: &str| {
        let now = *rx.borrow();
        assert!(
            now >= last,
            "{at}: the changed signal went back from {last} to {now}"
        );
        last = now;
    };

    let mut set = JoinSet::new();
    for t in 0..6 {
        let rep = rep.clone();
        set.spawn(async move { rep.catch_up_thread(&thread_addr(t)).await });
    }
    let mut step = 0u8;
    while !set.is_empty() {
        tokio::task::yield_now().await;
        if step.is_multiple_of(3) {
            rep.set_ephemeral(
                &client_addr(step),
                "typing",
                Value::from(step.is_multiple_of(2)),
            )
            .unwrap();
        }
        check(&format!("step {step}"));
        while let Some(done) = set.try_join_next() {
            done.unwrap().unwrap();
        }
        step = step.wrapping_add(1);
    }

    // A fork drops the thread's properties and replays it: the tree version,
    // and so the signal, still only moves forward.
    src.truncate(&thread_addr(0), 1);
    push(&src, 0, &set_own(2, 1), 50);
    rep.appended(&thread_addr(0));
    rep.drain().await.unwrap();
    assert_eq!(rep.stats().forks, 1);
    check("the fork");
    assert_eq!(*rx.borrow(), rep.read().version());
}

/// Catch-ups racing on real worker threads still leave the changed signal
/// at the tree version (nightly: 200 rounds of 6 parallel catch-ups).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "nightly"]
async fn the_changed_signal_ends_at_the_tree_version_under_parallel_catch_ups() {
    for round in 0..200u64 {
        let (src, _counts, rep) = small(1);
        six_threads(&src);
        let mut set = JoinSet::new();
        for t in 0..6 {
            let rep = rep.clone();
            set.spawn(async move { rep.catch_up_thread(&thread_addr(t)).await });
        }
        let eph = {
            let rep = rep.clone();
            tokio::spawn(
                async move { rep.set_ephemeral(&client_addr(0), "typing", Value::from(true)) },
            )
        };
        while let Some(done) = set.join_next().await {
            done.unwrap().unwrap();
        }
        eph.await.unwrap().unwrap();
        let signalled = *rep.subscribe().borrow();
        assert_eq!(signalled, rep.read().version(), "round {round}");
    }
}
