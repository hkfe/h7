// server/store/tests/syncer_model.rs
//! Shuttle model of the log write protocol in `src/log/mod.rs` and
//! `src/log/sync.rs`. It runs only in the nightly job:
//!
//! ```text
//! RUSTFLAGS="--cfg shuttle" cargo test --release -p h7-store -- shuttle
//! ```
//!
//! Every test name starts with `shuttle_`, so that filter finds them.
//!
//! `H7_SHUTTLE_ITERS` sets the iterations per scheduler (default 10 000
//! random plus 10 000 PCT per model).
//!
//! The model mirrors the real code step for step, with tokio swapped for
//! shuttle threads. Each async task is a shuttle thread (preemptive, so it
//! explores more interleavings than a tokio runtime can produce, never
//! fewer), each `spawn_blocking` is a thread too, and each `.await` is a
//! call to [`Gate::poll`]. Lines of the real code are quoted next to the
//! steps that model them.
//!
//! What it covers: `append` pushing to the tail then marking the thread
//! dirty; the syncer draining `dirty`, putting back the threads that are
//! backing off, and syncing the rest (`sync_many`, one task per thread);
//! `flush` calling `sync_thread` at the same time; the per-thread `io`
//! lock whose guard moves into the blocking write; injected write failures
//! (back off, mark dirty again); and the store dropped while a pass is in
//! flight.
//!
//! Invariants:
//! 1. Every append acknowledged before `flush` returns is durable after it.
//! 2. No thread has two writers at once, and every write starts where the
//!    file ends (no frame written twice, no gap).
//! 3. A dirty mark is never lost: once everything is quiet, a thread with
//!    an unsynced tail is in `dirty`.
//! 4. After the last handle is dropped, nothing holds `Inner` once the
//!    blocking writes in flight end, even if no async task is polled again
//!    (a current-thread runtime blocked in a reopen), so the reopen gets
//!    the `LOCK`. [`Gate`] freezes the async side to check this.
//!
//! `shuttle_old_protocol_holds_the_store_across_await` runs the protocol as it was
//! before the fix (the syncer and its tasks held a strong `Arc<Inner>`
//! across `sync_many(..).await`) and expects shuttle to find the deadlock:
//! the reopen waits for a `LOCK` only a frozen task can release. That is
//! the `background_syncer_makes_durable_without_flush` flake.
#![cfg(shuttle)]
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Weak};

use shuttle::sync::atomic::{AtomicUsize, Ordering};
use shuttle::sync::{Condvar, Mutex};
use shuttle::thread;

/// Threads (logs) in the model.
const LOGS: usize = 2;
/// Entries each writer appends.
const APPENDS: u64 = 2;
/// Syncer passes (each one is a timer tick or a `wake`).
const PASSES: usize = 3;

fn iters() -> usize {
    std::env::var("H7_SHUTTLE_ITERS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(10_000)
}

/// The async side's scheduler. `poll` is an `.await`: a task frozen there
/// cannot go on, like a task on a current-thread runtime whose only thread
/// is blocked in `LogStore::open`.
#[derive(Default)]
struct Gate {
    frozen: Mutex<bool>,
    cv: Condvar,
}

impl Gate {
    fn poll(&self) {
        let mut f = self.frozen.lock().unwrap();
        while *f {
            f = self.cv.wait(f).unwrap();
        }
    }

    fn set(&self, frozen: bool) {
        *self.frozen.lock().unwrap() = frozen;
        self.cv.notify_all();
    }
}

/// `tokio::sync::Mutex<()>` locked with `lock_owned`: the guard owns the
/// lock and can move into a blocking thread.
#[derive(Default)]
struct IoLock {
    held: Mutex<bool>,
    cv: Condvar,
}

struct IoGuard(Arc<IoLock>);

impl IoLock {
    /// `t.io.clone().lock_owned().await`
    fn lock_owned(self: &Arc<Self>, gate: &Gate) -> IoGuard {
        {
            let mut h = self.held.lock().unwrap();
            while *h {
                h = self.cv.wait(h).unwrap();
            }
            *h = true;
        }
        gate.poll();
        IoGuard(self.clone())
    }
}

impl Drop for IoGuard {
    fn drop(&mut self) {
        // Shuttle tears a failed run down by unwinding its threads, outside
        // the execution: no shuttle primitive may be touched then.
        if std::thread::panicking() {
            return;
        }
        *self.0.held.lock().unwrap() = false;
        self.0.cv.notify_all();
    }
}

/// The files and the directory `LOCK`; outlives every store.
struct Disk {
    /// `<dir>/LOCK`: held by a live `Inner`.
    locked: Mutex<bool>,
    cv: Condvar,
    /// Each log's fsynced entries, by seq.
    files: Vec<Mutex<Vec<u64>>>,
    /// Writers inside a blocking write, per log.
    writers: Vec<AtomicUsize>,
    /// Writes still to fail, per log.
    fail: Vec<Mutex<usize>>,
}

impl Disk {
    fn new(fail: [usize; LOGS]) -> Arc<Self> {
        Arc::new(Self {
            locked: Mutex::new(false),
            cv: Condvar::new(),
            files: (0..LOGS).map(|_| Mutex::new(Vec::new())).collect(),
            writers: (0..LOGS).map(|_| AtomicUsize::new(0)).collect(),
            fail: fail.iter().map(|&n| Mutex::new(n)).collect(),
        })
    }

    /// `lock_dir`: the model waits as long as it takes, so a `LOCK` that is
    /// never freed shows up as a deadlock.
    fn lock_dir(&self) {
        let mut l = self.locked.lock().unwrap();
        while *l {
            l = self.cv.wait(l).unwrap();
        }
        *l = true;
    }

    fn take_failure(&self, id: usize) -> bool {
        let mut n = self.fail[id].lock().unwrap();
        let fail = *n > 0;
        *n = n.saturating_sub(1);
        fail
    }
}

struct State {
    head: u64,
    durable: u64,
    tail: VecDeque<u64>,
}

struct ThreadLog {
    id: usize,
    state: Mutex<State>,
    io: Arc<IoLock>,
    /// `retry`: passes to skip after a failed sync (time is not modelled).
    retry: Mutex<usize>,
}

struct Inner {
    disk: Arc<Disk>,
    gate: Arc<Gate>,
    threads: Vec<Arc<ThreadLog>>,
    dirty: Mutex<HashMap<usize, Arc<ThreadLog>>>,
}

impl Drop for Inner {
    /// Dropping `_lock: File` frees `<dir>/LOCK`.
    fn drop(&mut self) {
        if std::thread::panicking() {
            return;
        }
        *self.disk.locked.lock().unwrap() = false;
        self.disk.cv.notify_all();
    }
}

impl Inner {
    /// `LogStore::open` (threads already loaded from the files).
    fn open(disk: &Arc<Disk>, gate: &Arc<Gate>) -> Arc<Self> {
        disk.lock_dir();
        let threads = (0..LOGS)
            .map(|id| {
                let on_disk = disk.files[id].lock().unwrap().len() as u64;
                Arc::new(ThreadLog {
                    id,
                    state: Mutex::new(State {
                        head: on_disk,
                        durable: on_disk,
                        tail: VecDeque::new(),
                    }),
                    io: Arc::default(),
                    retry: Mutex::new(0),
                })
            })
            .collect();
        Arc::new(Self {
            disk: disk.clone(),
            gate: gate.clone(),
            threads,
            dirty: Mutex::new(HashMap::new()),
        })
    }

    fn mark_dirty(&self, t: Arc<ThreadLog>) {
        self.dirty.lock().unwrap().insert(t.id, t);
    }

    /// `append`: push under the state lock, then mark dirty.
    fn append(&self, id: usize) -> u64 {
        let t = self.threads[id].clone();
        let seq = {
            let mut s = t.state.lock().unwrap();
            s.head += 1;
            let seq = s.head;
            s.tail.push_back(seq);
            seq
        };
        self.mark_dirty(t);
        seq
    }
}

/// How the protocol holds the store while it waits.
#[derive(Clone, Copy, PartialEq)]
enum Protocol {
    /// Current code: a `Weak` across every `.await`.
    Weak,
    /// Before the fix: a strong `Arc<Inner>` across `sync_many(..).await`.
    Old,
}

#[derive(Clone)]
enum Store {
    Strong(Arc<Inner>),
    Weak(Weak<Inner>),
}

impl Store {
    fn upgrade(&self) -> Option<Arc<Inner>> {
        match self {
            Store::Strong(i) => Some(i.clone()),
            Store::Weak(w) => w.upgrade(),
        }
    }
}

/// `sync_thread`. `Err(())` is a failed write.
fn sync_thread(store: &Store, t: &Arc<ThreadLog>, gate: &Gate) -> Result<Option<u64>, ()> {
    // let io = t.io.clone().lock_owned().await;
    let io = t.io.lock_owned(gate);
    // let Some(inner) = inner.upgrade() else { return Ok(None) };
    let Some(inner) = store.upgrade() else {
        return Ok(None);
    };
    let (frames, upto, start) = {
        let s = t.state.lock().unwrap();
        let Some(&last) = s.tail.back() else {
            return Ok(None);
        };
        (s.tail.iter().copied().collect::<Vec<_>>(), last, s.durable)
    };
    let t2 = t.clone();
    // tokio::task::spawn_blocking(move || { let _io = io; ... }).await
    let job = thread::spawn(move || {
        let _io = io;
        let disk = &inner.disk;
        assert!(*disk.locked.lock().unwrap(), "a write without the LOCK");
        let n = disk.writers[t2.id].fetch_add(1, Ordering::SeqCst) + 1;
        assert_eq!(n, 1, "log {}: two writers at once", t2.id);
        let res = if disk.take_failure(t2.id) {
            Err(())
        } else {
            {
                let mut f = disk.files[t2.id].lock().unwrap();
                assert_eq!(f.len() as u64, start, "log {}: write not at the end", t2.id);
                assert_eq!(frames.first(), Some(&(start + 1)), "log {}: gap", t2.id);
                f.extend_from_slice(&frames);
            }
            let mut s = t2.state.lock().unwrap();
            while s.tail.front().is_some_and(|&seq| seq <= upto) {
                s.tail.pop_front();
            }
            s.durable = upto;
            Ok(Some(upto))
        };
        disk.writers[t2.id].fetch_sub(1, Ordering::SeqCst);
        res
    });
    let res = job.join().unwrap();
    gate.poll();
    res
}

/// `sync_many`: one task per thread, then join them all.
fn sync_many(store: &Store, threads: Vec<Arc<ThreadLog>>, gate: &Arc<Gate>) -> Option<()> {
    let tasks: Vec<_> = threads
        .into_iter()
        .map(|t| {
            let (store, gate) = (store.clone(), gate.clone());
            thread::spawn(move || {
                gate.poll();
                let res = sync_thread(&store, &t, &gate);
                if res.is_err() {
                    if let Some(inner) = store.upgrade() {
                        *t.retry.lock().unwrap() = 1;
                        inner.mark_dirty(t);
                    }
                } else {
                    *t.retry.lock().unwrap() = 0;
                }
                res
            })
        })
        .collect();
    let mut err = None;
    for task in tasks {
        let res = task.join().unwrap();
        gate.poll();
        if res.is_err() {
            err = Some(());
        }
    }
    err
}

/// The syncer task (`spawn_syncer`), `PASSES` passes.
fn syncer(weak: Weak<Inner>, gate: Arc<Gate>, protocol: Protocol) {
    for _ in 0..PASSES {
        // timeout_at(next, wake.notified()).await
        gate.poll();
        let Some(inner) = weak.upgrade() else {
            return;
        };
        let drained: Vec<_> = inner
            .dirty
            .lock()
            .unwrap()
            .drain()
            .map(|(_, t)| t)
            .collect();
        let (ready, waiting): (Vec<_>, Vec<_>) = drained.into_iter().partition(|t| {
            let mut r = t.retry.lock().unwrap();
            let backing_off = *r > 0;
            *r = r.saturating_sub(1);
            !backing_off
        });
        for t in waiting {
            inner.mark_dirty(t);
        }
        match protocol {
            Protocol::Weak => {
                drop(inner);
                let _err = sync_many(&Store::Weak(weak.clone()), ready, &gate);
                if weak.upgrade().is_none() {
                    return;
                }
            }
            Protocol::Old => {
                // The strong `inner` lives across the pass.
                let _err = sync_many(&Store::Strong(inner.clone()), ready, &gate);
                drop(inner);
            }
        }
    }
}

/// `flush`, retried until it succeeds (a failed write is the caller's to
/// retry). Returns the durable head right after.
fn flush(inner: &Arc<Inner>, id: usize) -> u64 {
    let t = inner.threads[id].clone();
    let store = Store::Weak(Arc::downgrade(inner));
    while sync_thread(&store, &t, &inner.gate).is_err() {}
    *t.retry.lock().unwrap() = 0;
    t.state.lock().unwrap().durable
}

/// Invariants 1 to 3: writers append and flush while the syncer runs and a
/// write fails now and then.
fn durability(protocol: Protocol) {
    let disk = Disk::new([1, 0]);
    let gate = Arc::new(Gate::default());
    let inner = Inner::open(&disk, &gate);
    let sync = {
        let (weak, gate) = (Arc::downgrade(&inner), gate.clone());
        thread::spawn(move || syncer(weak, gate, protocol))
    };
    let writers: Vec<_> = (0..LOGS)
        .map(|id| {
            let inner = inner.clone();
            thread::spawn(move || {
                let mut acked = 0;
                for _ in 0..APPENDS {
                    acked = inner.append(id);
                }
                // Log 1 is left to the syncer.
                if id == 0 {
                    let durable = flush(&inner, id);
                    assert!(
                        durable >= acked,
                        "flush returned at {durable}, acked {acked}"
                    );
                    assert!(disk_len(&inner, id) >= acked);
                }
            })
        })
        .collect();
    for w in writers {
        w.join().unwrap();
    }
    sync.join().unwrap();
    // Quiet now: every unsynced tail is still marked dirty.
    for t in &inner.threads {
        let pending = !t.state.lock().unwrap().tail.is_empty();
        let marked = inner.dirty.lock().unwrap().contains_key(&t.id);
        assert!(
            !pending || marked,
            "log {}: unsynced tail lost its dirty mark",
            t.id
        );
    }
    // flush_all, then everything acked is on disk.
    for (id, file) in disk.files.iter().enumerate() {
        assert_eq!(flush(&inner, id), APPENDS);
        assert_eq!(*file.lock().unwrap(), (1..=APPENDS).collect::<Vec<_>>());
    }
}

fn disk_len(inner: &Inner, id: usize) -> u64 {
    inner.disk.files[id].lock().unwrap().len() as u64
}

/// Invariant 4: drop the store at any point of a pass, freeze the async
/// side, reopen.
fn drop_mid_pass(protocol: Protocol) {
    let disk = Disk::new([0, 1]);
    let gate = Arc::new(Gate::default());
    let inner = Inner::open(&disk, &gate);
    let sync = {
        let (weak, gate) = (Arc::downgrade(&inner), gate.clone());
        thread::spawn(move || syncer(weak, gate, protocol))
    };
    let writers: Vec<_> = (0..LOGS)
        .map(|id| {
            let inner = inner.clone();
            thread::spawn(move || {
                for _ in 0..APPENDS {
                    inner.append(id);
                }
            })
        })
        .collect();
    for w in writers {
        w.join().unwrap();
    }
    let weak = Arc::downgrade(&inner);
    // Drop the last handle, then block the runtime in a reopen.
    gate.set(true);
    drop(inner);
    let reopened = Inner::open(&disk, &gate);
    assert!(
        weak.upgrade().is_none(),
        "the old store outlived the reopen"
    );
    for id in 0..LOGS {
        assert_eq!(
            disk.writers[id].load(Ordering::SeqCst),
            0,
            "an old writer is still on log {id}"
        );
        let on_disk = disk.files[id].lock().unwrap().clone();
        assert_eq!(on_disk, (1..=on_disk.len() as u64).collect::<Vec<_>>());
    }
    gate.set(false);
    sync.join().unwrap();
    // The reopened store writes on from what the old one left.
    for id in 0..LOGS {
        let had = disk_len(&reopened, id);
        reopened.append(id);
        assert_eq!(flush(&reopened, id), had + 1);
    }
}

#[test]
fn shuttle_durability_random() {
    shuttle::check_random(|| durability(Protocol::Weak), iters());
}

#[test]
fn shuttle_durability_pct() {
    shuttle::check_pct(|| durability(Protocol::Weak), iters(), 3);
}

#[test]
fn shuttle_drop_mid_pass_random() {
    shuttle::check_random(|| drop_mid_pass(Protocol::Weak), iters());
}

#[test]
fn shuttle_drop_mid_pass_pct() {
    shuttle::check_pct(|| drop_mid_pass(Protocol::Weak), iters(), 3);
}

/// The old protocol keeps invariants 1 to 3 ...
#[test]
fn shuttle_old_protocol_durability_random() {
    shuttle::check_random(|| durability(Protocol::Old), iters() / 10);
}

/// ... but not 4: shuttle finds the reopen waiting forever on a `LOCK`
/// that a frozen syncer task holds.
#[test]
#[should_panic(expected = "deadlock")]
fn shuttle_old_protocol_holds_the_store_across_await() {
    shuttle::check_pct(|| drop_mid_pass(Protocol::Old), iters(), 3);
}
