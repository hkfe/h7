//! Shuttle models of pull by watermark (Plan 8 decision 1; Tasks 3, 9, 11, 14, 17).
//!
//! Run on the devbox only:
//! `RUSTFLAGS="--cfg shuttle" cargo test -p h7-statetree --test model_changed --release`
//! (`SHUTTLE_ITERS` sets the iterations per scheduler, default 10 000).
//!
//! The replicator is the only writer of the tree: it applies a page of
//! entries under the write guard, then bumps the `changed` watch signal. A
//! session wakes on the signal and pulls "what changed after my watermark"
//! in chunks (`changes_after`, `max_scan` slots per scan, `LIVE_SCANS`
//! scans per batch). Log subscriptions page entries from the store from the
//! client's `(seq, hash)` and wake on their own thread's `log_signal`,
//! forwarded into one bounded wake channel per session.
//!
//! The statetree replicator (Task 9), the tree subscription (Task 11), the
//! log subscription (Task 14) and the session (Task 17) are not on
//! `core-0.6` yet, so the system under test below is a line-for-line port of
//! the plan's code for those parts, written against shuttle's primitives.
//! `Fixes::PLAN` is the plan as written; `Fixes::ALL` adds the fixes this
//! model proposes. Once the crates land, swap the port for the real types.
//!
//! Invariants:
//! - convergence: once writers stop and every signal is consumed, the
//!   session's replica holds the latest value of every matching property;
//! - the session's watermark and the signal's value never go backwards;
//! - every log subscription receives exactly entries 1..=N of its thread,
//!   in order, each chained to the one before (none skipped or duplicated).

#![cfg(shuttle)]
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::{BTreeMap, HashSet, VecDeque};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;

use shuttle::sync::{Condvar, Mutex, RwLock};
use shuttle::thread;

// ---------------------------------------------------------------- harness

fn iters() -> usize {
    std::env::var("SHUTTLE_ITERS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(10_000)
}

/// Random and PCT exploration; panics on the first violation.
fn explore<F>(f: F)
where
    F: Fn() + Send + Sync + 'static,
{
    let f = Arc::new(f);
    let g = f.clone();
    shuttle::check_random(move || g(), iters());
    shuttle::check_pct(move || f(), iters(), 3);
}

/// The violation message shuttle finds within `n` random schedules, if any.
fn violation<F>(f: F, n: usize) -> Option<String>
where
    F: Fn() + Send + Sync + 'static,
{
    let r = catch_unwind(AssertUnwindSafe(|| shuttle::check_random(f, n)));
    r.err().map(|e| {
        e.downcast_ref::<String>()
            .cloned()
            .or_else(|| e.downcast_ref::<&str>().map(|s| (*s).to_owned()))
            .unwrap_or_default()
    })
}

fn expect_violation<F>(f: F, needle: &str)
where
    F: Fn() + Send + Sync + 'static,
{
    match violation(f, 200_000) {
        Some(msg) => assert!(msg.contains(needle), "found a different violation: {msg}"),
        None => panic!("the plan as written should violate: {needle}"),
    }
}

#[derive(Clone, Copy, Debug)]
struct Fixes {
    /// `TreeSub::next_batch` (Live) answers "not caught up yet" instead of
    /// `None` when `LIVE_SCANS` scans found no match before the version.
    live_stall: bool,
    /// At most one queued log wake per subscription, so a busy thread cannot
    /// fill the shared wake channel and drop another thread's wake.
    wake_dedupe: bool,
    /// `Replicator::signal` only moves the watch value forward.
    monotone_signal: bool,
}

impl Fixes {
    const PLAN: Fixes = Fixes {
        live_stall: false,
        wake_dedupe: false,
        monotone_signal: false,
    };
    const ALL: Fixes = Fixes {
        live_stall: true,
        wake_dedupe: true,
        monotone_signal: true,
    };
}

// ------------------------------------------- port: StateTree (Task 3)

#[derive(Clone, Debug, PartialEq)]
struct Change {
    addr: String,
    prop: &'static str,
    value: u64,
}

struct Scan {
    changes: Vec<Change>,
    cursor: u64,
    done: bool,
}

#[derive(Default)]
struct Tree {
    nodes: BTreeMap<String, BTreeMap<&'static str, (u64, u64)>>,
    by_ver: BTreeMap<u64, (String, &'static str)>,
    version: u64,
}

impl Tree {
    /// `StateTree::set`: the same value again is no change.
    fn set(&mut self, addr: &str, prop: &'static str, value: u64) {
        let node = self.nodes.entry(addr.to_owned()).or_default();
        if let Some((old, ver)) = node.get(prop) {
            if *old == value {
                return;
            }
            self.by_ver.remove(ver);
        }
        self.version += 1;
        node.insert(prop, (value, self.version));
        self.by_ver.insert(self.version, (addr.to_owned(), prop));
    }

    /// `StateTree::changes_after` (no tombstones in this model).
    fn changes_after(&self, after: u64, prefix: &str, max_scan: usize) -> Scan {
        let mut changes = Vec::new();
        let mut cursor = after;
        for (scanned, (ver, (addr, prop))) in
            self.by_ver.range(after.saturating_add(1)..).enumerate()
        {
            if scanned == max_scan {
                return Scan {
                    changes,
                    cursor,
                    done: false,
                };
            }
            cursor = *ver;
            if addr.starts_with(prefix) {
                let (value, _) = self.nodes[addr][prop];
                changes.push(Change {
                    addr: addr.clone(),
                    prop: *prop,
                    value,
                });
            }
        }
        Scan {
            changes,
            cursor: self.version.max(after),
            done: true,
        }
    }

    fn matching(&self, prefix: &str) -> BTreeMap<(String, &'static str), u64> {
        let mut out = BTreeMap::new();
        for (addr, props) in &self.nodes {
            if addr.starts_with(prefix) {
                for (prop, (value, _)) in props {
                    out.insert((addr.clone(), *prop), *value);
                }
            }
        }
        out
    }
}

// ------------------------------------- port: TreeSub, live phase (Task 11)

/// How many scans of `4 * page` version slots one live batch may take.
const LIVE_SCANS: usize = 16;

enum Next {
    None,
    Batch { changes: Vec<Change>, live: bool },
}

struct TreeSub {
    prefix: String,
    watermark: u64,
}

impl TreeSub {
    fn scan_live(&mut self, tree: &Tree, page: usize) -> (Vec<Change>, bool) {
        let mut changes = Vec::new();
        for _ in 0..LIVE_SCANS {
            let before = self.watermark;
            let scan =
                tree.changes_after(self.watermark, &self.prefix, page.max(1).saturating_mul(4));
            self.watermark = scan.cursor;
            assert!(
                self.watermark >= before,
                "the watermark went backwards: {before} -> {}",
                self.watermark
            );
            changes.extend(scan.changes);
            if scan.done {
                return (changes, true);
            }
            if changes.len() >= page {
                break;
            }
        }
        (changes, false)
    }

    fn next_batch(&mut self, tree: &Tree, page: usize, fix: Fixes) -> Next {
        let (changes, live) = self.scan_live(tree, page);
        if changes.is_empty() && (live || !fix.live_stall) {
            return Next::None;
        }
        Next::Batch { changes, live }
    }
}

// ------------------- port: the watch signals and the session's wake inputs

#[derive(Default)]
struct Watch {
    value: u64,
    /// tokio's internal version: `changed()` fires when it differs from the
    /// receiver's last seen one.
    seq: u64,
}

impl Watch {
    /// `Replicator::signal` (`send_if_modified`).
    fn signal(&mut self, version: u64, fix: Fixes) -> bool {
        let moved = if fix.monotone_signal {
            version > self.value
        } else {
            self.value != version
        };
        if moved {
            self.value = version;
            self.seq += 1;
        }
        moved
    }
}

#[derive(Default)]
struct Hub {
    tree: Watch,
    logs: Vec<Watch>,
    /// The session's `log_wake` channel (capacity `max_subs`).
    wake: VecDeque<usize>,
    queued: Vec<bool>,
    /// Quiescence bookkeeping for the final check.
    session_idle: bool,
    session_tree_seen: u64,
    watcher_seen: Vec<u64>,
    watcher_idle: Vec<bool>,
    stop: bool,
}

struct World {
    fix: Fixes,
    tree: RwLock<Tree>,
    hub: Mutex<Hub>,
    cv: Condvar,
    store: Mutex<Vec<Vec<Entry>>>,
}

impl World {
    fn new(fix: Fixes, log_threads: usize) -> Arc<World> {
        let hub = Hub {
            logs: (0..log_threads).map(|_| Watch::default()).collect(),
            queued: vec![false; log_threads],
            watcher_seen: vec![0; log_threads],
            watcher_idle: vec![false; log_threads],
            ..Hub::default()
        };
        Arc::new(World {
            fix,
            tree: RwLock::new(Tree::default()),
            hub: Mutex::new(hub),
            cv: Condvar::new(),
            store: Mutex::new(vec![Vec::new(); log_threads]),
        })
    }

    /// One replicator write: a page of sets under the write guard, then the
    /// signal with the version read under that guard (Task 9).
    fn write_page(&self, sets: &[(&str, &'static str, u64)]) {
        let version = {
            let mut t = self.tree.write().unwrap();
            for (addr, prop, value) in sets {
                t.set(addr, prop, *value);
            }
            t.version
        };
        let mut hub = self.hub.lock().unwrap();
        let before = hub.tree.value;
        if hub.tree.signal(version, self.fix) {
            assert!(
                hub.tree.value >= before,
                "the changed signal went backwards: {before} -> {}",
                hub.tree.value
            );
            self.cv.notify_all();
        }
    }

    /// Waits until every input of the session is consumed and the session
    /// sits idle, then stops everyone. A correct system has converged here.
    fn quiesce_and_stop(&self) {
        let mut hub = self.hub.lock().unwrap();
        loop {
            let watchers = (0..hub.logs.len())
                .all(|i| hub.watcher_idle[i] && hub.watcher_seen[i] == hub.logs[i].seq);
            if hub.session_idle
                && hub.session_tree_seen == hub.tree.seq
                && hub.wake.is_empty()
                && watchers
            {
                break;
            }
            hub = self.cv.wait(hub).unwrap();
        }
        hub.stop = true;
        self.cv.notify_all();
    }
}

// --------------------------------- port: store catch-up and LogSub (Task 14)

#[derive(Clone, Copy, Debug, PartialEq)]
struct Mark {
    seq: u64,
    hash: u64,
}

#[derive(Clone, Copy, Debug)]
struct Entry {
    seq: u64,
    prev: u64,
    hash: u64,
}

fn hash_of(thread: usize, seq: u64, prev: u64) -> u64 {
    prev.wrapping_mul(0x9E37_79B9_7F4A_7C15)
        .wrapping_add(seq * 131 + thread as u64 + 1)
}

enum Page {
    Entries { entries: Vec<Entry>, more: bool },
    Fork,
}

fn catch_up(store: &[Entry], have: Mark, page: usize) -> Page {
    let at = usize::try_from(have.seq).unwrap();
    if at > store.len() || (at > 0 && store[at - 1].hash != have.hash) {
        return Page::Fork;
    }
    let end = (at + page).min(store.len());
    Page::Entries {
        entries: store[at..end].to_vec(),
        more: end < store.len(),
    }
}

struct LogPage {
    entries: Vec<Entry>,
    reset: bool,
    live: bool,
}

struct LogSub {
    thread: usize,
    have: Mark,
    page: usize,
}

impl LogSub {
    fn next(&mut self, w: &World) -> Option<LogPage> {
        let page = {
            let store = w.store.lock().unwrap();
            catch_up(&store[self.thread], self.have, self.page)
        };
        match page {
            Page::Entries { entries, more } => {
                let last = entries.last()?;
                self.have = Mark {
                    seq: last.seq,
                    hash: last.hash,
                };
                Some(LogPage {
                    entries,
                    reset: false,
                    live: !more,
                })
            }
            Page::Fork => {
                self.have = Mark { seq: 0, hash: 0 };
                Some(LogPage {
                    entries: Vec::new(),
                    reset: true,
                    live: false,
                })
            }
        }
    }
}

/// `Replicator::appended`: store the entry, then bump the thread's signal.
fn append(w: &World, thread: usize) {
    {
        let mut store = w.store.lock().unwrap();
        let log = &mut store[thread];
        let (seq, prev) = log.last().map_or((1, 0), |e| (e.seq + 1, e.hash));
        log.push(Entry {
            seq,
            prev,
            hash: hash_of(thread, seq, prev),
        });
    }
    let mut hub = w.hub.lock().unwrap();
    let s = &mut hub.logs[thread];
    s.value = s.value.wrapping_add(1);
    s.seq += 1;
    w.cv.notify_all();
}

/// The task `Session::open` spawns per log subscription: forwards the
/// thread's `log_signal` into the session's `log_wake` channel with
/// `try_send` ("Full means a wake is already queued: dropping this one is
/// fine").
fn watcher(w: Arc<World>, id: usize, cap: usize) {
    loop {
        {
            let mut hub = w.hub.lock().unwrap();
            while hub.logs[id].seq == hub.watcher_seen[id] && !hub.stop {
                // Notify only on the way into idle: waiters that notify on
                // every wake would wake each other forever.
                if !hub.watcher_idle[id] {
                    hub.watcher_idle[id] = true;
                    w.cv.notify_all();
                }
                hub = w.cv.wait(hub).unwrap();
            }
            hub.watcher_idle[id] = false;
            if hub.stop {
                return;
            }
            hub.watcher_seen[id] = hub.logs[id].seq;
        }
        let mut hub = w.hub.lock().unwrap();
        if w.fix.wake_dedupe {
            if !hub.queued[id] {
                hub.queued[id] = true;
                assert!(
                    hub.wake.len() < cap,
                    "a deduplicated wake channel never fills"
                );
                hub.wake.push_back(id);
            }
        } else if hub.wake.len() < cap {
            hub.wake.push_back(id);
        }
        w.cv.notify_all();
    }
}

// ------------------------------------------------- port: Session (Task 17)

struct Session {
    w: Arc<World>,
    tree_seen: u64,
    trees: Vec<TreeSub>,
    tree_dirty: bool,
    replica: BTreeMap<(String, &'static str), u64>,
    page: usize,
    budget: usize,
    logs: Vec<LogSub>,
    logs_dirty: HashSet<usize>,
    received: Vec<Vec<Entry>>,
}

impl Session {
    /// `Session::pump`, the tree and log parts.
    fn pump(&mut self) {
        if self.tree_dirty {
            self.tree_dirty = false;
            let mut out = Vec::new();
            let mut pending = false;
            {
                let tree = self.w.tree.read().unwrap();
                for sub in &mut self.trees {
                    while out.len() < self.budget {
                        match sub.next_batch(&tree, self.page, self.w.fix) {
                            Next::Batch { changes, live } => {
                                if changes.is_empty() {
                                    pending = true;
                                    break;
                                }
                                out.push((changes, live));
                                if live {
                                    break;
                                }
                            }
                            Next::None => break,
                        }
                    }
                }
            }
            if pending || out.len() >= self.budget || out.iter().any(|(_, live)| !live) {
                self.tree_dirty = true;
            }
            for (changes, _) in out {
                for c in changes {
                    self.replica.insert((c.addr, c.prop), c.value);
                }
            }
        }
        if !self.logs_dirty.is_empty() {
            let ids: Vec<usize> = self.logs_dirty.drain().collect();
            for id in ids {
                let Some(p) = self.logs[id].next(&self.w) else {
                    continue;
                };
                if !p.live {
                    self.logs_dirty.insert(id);
                }
                let got = &mut self.received[id];
                if p.reset {
                    got.clear();
                }
                for e in p.entries {
                    let (want_seq, want_prev) = got.last().map_or((1, 0), |l| (l.seq + 1, l.hash));
                    assert!(
                        e.seq == want_seq && e.prev == want_prev,
                        "log {id}: got #{} after #{} (skipped or duplicated)",
                        e.seq,
                        want_seq - 1
                    );
                    got.push(e);
                }
            }
        }
    }

    /// `Session::run` without the mailbox: pump, then one `select!` arm
    /// (biased: the tree signal before the log wakes).
    fn run(mut self) -> Session {
        loop {
            self.pump();
            if self.tree_dirty || !self.logs_dirty.is_empty() {
                // `next_wake` is now: go round again.
                continue;
            }
            let mut hub = self.w.hub.lock().unwrap();
            loop {
                if hub.tree.seq != self.tree_seen {
                    // `tree_rx.changed()` then `borrow_and_update`.
                    self.tree_seen = hub.tree.seq;
                    hub.session_tree_seen = self.tree_seen;
                    self.tree_dirty = true;
                    break;
                }
                if let Some(id) = hub.wake.pop_front() {
                    hub.queued[id] = false;
                    self.logs_dirty.insert(id);
                    break;
                }
                if hub.stop {
                    drop(hub);
                    return self;
                }
                if !hub.session_idle {
                    hub.session_idle = true;
                    self.w.cv.notify_all();
                }
                hub = self.w.cv.wait(hub).unwrap();
            }
            hub.session_idle = false;
            self.w.cv.notify_all();
        }
    }
}

fn session(w: &Arc<World>, prefix: Option<&str>, logs: usize, page: usize) -> Session {
    Session {
        w: w.clone(),
        tree_seen: 0,
        trees: prefix
            .map(|p| TreeSub {
                prefix: p.to_owned(),
                watermark: 0,
            })
            .into_iter()
            .collect(),
        tree_dirty: prefix.is_some(),
        replica: BTreeMap::new(),
        page,
        budget: 4,
        logs: (0..logs)
            .map(|t| LogSub {
                thread: t,
                have: Mark { seq: 0, hash: 0 },
                page,
            })
            .collect(),
        logs_dirty: (0..logs).collect(),
        received: vec![Vec::new(); logs],
    }
}

// ------------------------------------------------------------- scenarios

const MINE: &str = "h7://you/laptop/thread/1";

/// Two catch-up workers (the pump's `JoinSet`) write the tree while one
/// session follows `thread/1/**`. Worker 2 writes a large page of other
/// threads' properties, so a live scan can run out of `LIVE_SCANS` before
/// it reaches worker 1's change.
fn tree_pull(fix: Fixes) {
    let w = World::new(fix, 0);
    let s = session(&w, Some(MINE), 0, 1);
    let sess = thread::spawn(move || s.run());

    let w1 = w.clone();
    let mine = thread::spawn(move || {
        w1.write_page(&[("h7://you/laptop/thread/1/agent/1", "tokens", 1)]);
        w1.write_page(&[
            ("h7://you/laptop/thread/1/agent/1", "tokens", 2),
            ("h7://you/laptop/thread/1", "state", 1),
        ]);
    });
    let w2 = w.clone();
    let others = thread::spawn(move || {
        let addrs: Vec<String> = (0..LIVE_SCANS * 4 + 1)
            .map(|i| format!("h7://you/laptop/thread/9/agent/{i}"))
            .collect();
        let page: Vec<(&str, &'static str, u64)> =
            addrs.iter().map(|a| (a.as_str(), "tokens", 7)).collect();
        w2.write_page(&page);
    });
    mine.join().unwrap();
    others.join().unwrap();
    w.quiesce_and_stop();
    let s = sess.join().unwrap();
    let want = w.tree.read().unwrap().matching(MINE);
    assert_eq!(
        s.replica, want,
        "the session did not converge to the latest values (missed update)"
    );
}

/// Three writers race their signals: the pump's workers and a session's
/// `set_ephemeral` each release the write guard before they signal.
fn signal_order(fix: Fixes) {
    let w = World::new(fix, 0);
    let s = session(&w, Some(MINE), 0, 1);
    let sess = thread::spawn(move || s.run());
    let mut writers = Vec::new();
    for i in 0..3u64 {
        let w = w.clone();
        writers.push(thread::spawn(move || {
            let addr = format!("{MINE}/agent/{i}");
            w.write_page(&[(addr.as_str(), "tokens", i + 1)]);
        }));
    }
    for h in writers {
        h.join().unwrap();
    }
    w.quiesce_and_stop();
    let s = sess.join().unwrap();
    let want = w.tree.read().unwrap().matching(MINE);
    assert_eq!(
        s.replica, want,
        "the session did not converge to the latest values (missed update)"
    );
}

/// Two log subscriptions in one session (`max_subs` = 2, the wake
/// channel's capacity). Thread 0 is busy, thread 1 appends once.
fn log_pull(fix: Fixes) {
    const SUBS: usize = 2;
    let w = World::new(fix, SUBS);
    let s = session(&w, None, SUBS, 1);
    let sess = thread::spawn(move || s.run());
    let watchers: Vec<_> = (0..SUBS)
        .map(|id| {
            let w = w.clone();
            thread::spawn(move || watcher(w, id, SUBS))
        })
        .collect();
    let w0 = w.clone();
    let busy = thread::spawn(move || {
        for _ in 0..3 {
            append(&w0, 0);
        }
    });
    let w1 = w.clone();
    let quiet = thread::spawn(move || append(&w1, 1));
    busy.join().unwrap();
    quiet.join().unwrap();
    w.quiesce_and_stop();
    let s = sess.join().unwrap();
    for h in watchers {
        h.join().unwrap();
    }
    let store = w.store.lock().unwrap();
    for t in 0..SUBS {
        let got: Vec<u64> = s.received[t].iter().map(|e| e.seq).collect();
        let want: Vec<u64> = store[t].iter().map(|e| e.seq).collect();
        assert_eq!(
            got, want,
            "log {t} skipped entries: the session never paged them"
        );
    }
}

// ------------------------------------------------------------------ tests

#[test]
fn tree_pull_converges() {
    explore(|| tree_pull(Fixes::ALL));
}

#[test]
fn signals_from_racing_writers_converge_and_never_go_backwards() {
    explore(|| signal_order(Fixes::ALL));
}

#[test]
fn log_pages_are_never_skipped_or_duplicated() {
    explore(|| log_pull(Fixes::ALL));
}

/// Regression for finding B1: as written, a live batch that spends its
/// `LIVE_SCANS` on other threads' changes answers `None`, the session
/// clears `tree_dirty`, and the matching change waits for the next signal.
#[test]
fn plan_as_written_stalls_a_live_scan() {
    expect_violation(
        || {
            tree_pull(Fixes {
                live_stall: false,
                ..Fixes::ALL
            })
        },
        "missed update",
    );
}

/// Regression for finding B2: as written, a busy thread's watcher fills
/// the shared wake channel and another thread's wake is dropped.
#[test]
fn plan_as_written_drops_a_log_wake() {
    expect_violation(
        || {
            log_pull(Fixes {
                wake_dedupe: false,
                ..Fixes::ALL
            })
        },
        "skipped entries",
    );
}

/// Regression for finding B3: as written, `signal` stores whatever
/// version a writer read, so racing writers move the watch value back.
#[test]
fn plan_as_written_moves_the_signal_back() {
    expect_violation(
        || {
            signal_order(Fixes {
                monotone_signal: false,
                ..Fixes::ALL
            })
        },
        "went backwards",
    );
}

/// The plan as written fails at least one of the invariants above.
#[test]
fn plan_as_written_is_not_clean() {
    assert!(violation(|| tree_pull(Fixes::PLAN), 200_000).is_some());
}
