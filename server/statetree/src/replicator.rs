//! The replicator (spec 7.1, 9.2): owns the state tree, pulls entries
//! from the log store, derives tree operations, records positions, and
//! signals changes. It never trusts a push: `appended` only marks a
//! thread dirty and the pump catches it up from its recorded position.
//!
//! Locking: the tree lock is held only for synchronous work (deriving and
//! applying one page, or one ephemeral write); no lock is held across an
//! `.await`, and the notice sink is never called under the tree lock.

use std::collections::{HashMap, HashSet, VecDeque};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, RwLock, RwLockReadGuard, RwLockWriteGuard};
use std::time::Duration;

use h7_errors::codes;
use h7_kernel::Address;
use tokio::sync::{Notify, watch};
use tokio::task::{JoinHandle, JoinSet};
use tokio::time::Instant;

use crate::TreeError;
use crate::derive::{Derivers, Op, add_value};
use crate::image::{Image, Mark, Src};
use crate::schema::{Lifetime, NodeTypes};
use crate::source::{EntrySource, Page};
use crate::traits::TreeRead;
use crate::tree::{Change, StateTree};
use crate::value::Value;

#[derive(Clone, Copy, Debug)]
pub struct ReplicatorConfig {
    /// Entries read per catch-up call (at least 1 is used).
    pub page: usize,
    /// Threads caught up at once by the pump.
    pub workers: usize,
    pub tombstones: usize,
    pub retry_min: Duration,
    pub retry_max: Duration,
}

impl Default for ReplicatorConfig {
    fn default() -> Self {
        ReplicatorConfig {
            page: 256,
            workers: 8,
            tombstones: crate::tree::DEFAULT_TOMBSTONES,
            retry_min: Duration::from_millis(100),
            retry_max: Duration::from_secs(30),
        }
    }
}

/// The shortest retry wait used, whatever the config says: a zero
/// `retry_min` would make a failing thread spin.
const MIN_RETRY: Duration = Duration::from_millis(1);

/// `log_signal` sweeps senders with no receivers once the map reaches
/// this size, then not again until it doubles.
const LOG_SIGNAL_SWEEP: usize = 1024;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ReplicatorStats {
    pub applied: u64,
    pub forks: u64,
    pub errors: u64,
    pub retries: u64,
    pub last_error: Option<String>,
}

/// Where coded failures go (spec 7.4, 10.2: no silent failures). The server
/// binary turns them into notices; `TracingNotices` (the default) logs them
/// with `tracing::warn!`.
pub trait NoticeSink: Send + Sync + 'static {
    fn notice(&self, code: &'static str, message: String);
}

pub struct TracingNotices;

impl NoticeSink for TracingNotices {
    fn notice(&self, code: &'static str, message: String) {
        tracing::warn!(code, "{message}");
    }
}

#[derive(Default)]
struct Dirty {
    set: HashSet<Address>,
    order: VecDeque<Address>,
    /// Threads being caught up right now, and those appended meanwhile.
    running: HashSet<Address>,
    again: HashSet<Address>,
    /// Consecutive source failures per thread, for the backoff.
    failures: HashMap<Address, u32>,
    /// A failed thread is not queued again before this time; the retry
    /// task queues it when its backoff ends.
    not_before: HashMap<Address, Instant>,
}

struct LogSignals {
    map: HashMap<Address, watch::Sender<u64>>,
    sweep_at: usize,
}

impl Default for LogSignals {
    fn default() -> Self {
        LogSignals {
            map: HashMap::new(),
            sweep_at: LOG_SIGNAL_SWEEP,
        }
    }
}

struct Inner {
    tree: RwLock<StateTree>,
    derivers: Derivers,
    source: Arc<dyn EntrySource>,
    config: ReplicatorConfig,
    dirty: Mutex<Dirty>,
    wake: Notify,
    changed: watch::Sender<u64>,
    log_signals: Mutex<LogSignals>,
    notices: RwLock<Arc<dyn NoticeSink>>,
    stats: Mutex<ReplicatorStats>,
}

#[derive(Clone)]
pub struct Replicator {
    inner: Arc<Inner>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Applies derived operations to the tree, each tagged with `src`. Returns
/// the changes made and the operations the tree refused.
pub fn apply_ops(tree: &mut StateTree, ops: Vec<Op>, src: &Src) -> (Vec<Change>, Vec<TreeError>) {
    let mut changes = Vec::new();
    let mut errors = Vec::new();
    for op in ops {
        match op {
            Op::Set { addr, prop, value } => {
                match tree.set(&addr, &prop, value, Some(src.clone())) {
                    Ok(Some(c)) => changes.push(c),
                    Ok(None) => {}
                    Err(e) => errors.push(e),
                }
            }
            Op::Add { addr, prop, n } => {
                let value = add_value(tree.get(&addr, &prop), n);
                match tree.set(&addr, &prop, value, Some(src.clone())) {
                    Ok(Some(c)) => changes.push(c),
                    Ok(None) => {}
                    Err(e) => errors.push(e),
                }
            }
            Op::Remove { addr } => changes.extend(tree.remove_logged(&addr, src.clone())),
        }
    }
    (changes, errors)
}

/// One catch-up run's hold on a thread. `finish` releases it normally.
/// If the run panics first, `Drop` frees the thread and counts a failure,
/// so it is queued again after the same growing backoff as a failed read.
/// If the run is cancelled (its future dropped), `Drop` frees the thread
/// and queues it again at once, without counting a failure or a retry.
/// Either way the thread never stays claimed.
struct Claim<'a> {
    rep: &'a Replicator,
    thread: &'a Address,
    done: bool,
}

impl Claim<'_> {
    fn finish(mut self, ok: bool) -> Option<Duration> {
        self.done = true;
        self.rep.release(self.thread, ok)
    }
}

impl Drop for Claim<'_> {
    fn drop(&mut self) {
        if self.done {
            return;
        }
        let panicked = std::thread::panicking();
        let wait = {
            let mut d = lock(&self.rep.inner.dirty);
            d.running.remove(self.thread);
            d.again.remove(self.thread);
            panicked.then(|| self.rep.failed(&mut d, self.thread))
        };
        match wait {
            Some(wait) => self.rep.retry_later(self.thread.clone(), wait),
            None => self.rep.queue(std::iter::once(self.thread.clone()), false),
        }
    }
}

impl Replicator {
    pub fn new(
        types: NodeTypes,
        derivers: Derivers,
        source: Arc<dyn EntrySource>,
        config: ReplicatorConfig,
    ) -> Replicator {
        let tree = StateTree::with_tombstones(types, config.tombstones);
        Replicator::from_tree(tree, derivers, source, config)
    }

    pub fn from_tree(
        tree: StateTree,
        derivers: Derivers,
        source: Arc<dyn EntrySource>,
        config: ReplicatorConfig,
    ) -> Replicator {
        let version = tree.version();
        Replicator {
            inner: Arc::new(Inner {
                tree: RwLock::new(tree),
                derivers,
                source,
                config,
                dirty: Mutex::default(),
                wake: Notify::new(),
                changed: watch::Sender::new(version),
                log_signals: Mutex::default(),
                notices: RwLock::new(Arc::new(TracingNotices)),
                stats: Mutex::default(),
            }),
        }
    }

    pub fn rules(&self) -> u32 {
        self.inner.derivers.rules()
    }

    /// A read view of the tree. Never hold it across an `.await`.
    pub fn read(&self) -> RwLockReadGuard<'_, StateTree> {
        self.inner
            .tree
            .read()
            .unwrap_or_else(PoisonError::into_inner)
    }

    fn write(&self) -> RwLockWriteGuard<'_, StateTree> {
        self.inner
            .tree
            .write()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// The tree version: the changed signal. It never goes backwards.
    pub fn subscribe(&self) -> watch::Receiver<u64> {
        self.inner.changed.subscribe()
    }

    /// Sets where coded failures go. Call it before `spawn`.
    pub fn set_notices(&self, sink: Arc<dyn NoticeSink>) {
        *self
            .inner
            .notices
            .write()
            .unwrap_or_else(PoisonError::into_inner) = sink;
    }

    pub fn notices(&self) -> Arc<dyn NoticeSink> {
        self.inner
            .notices
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// A signal per thread, so a log subscription wakes only for its own
    /// thread (review I12). Senders with no receivers left are dropped on
    /// that thread's next `appended`, and swept here when the map grows.
    pub fn log_signal(&self, thread: &Address) -> watch::Receiver<u64> {
        let mut signals = lock(&self.inner.log_signals);
        if signals.map.len() >= signals.sweep_at {
            signals.map.retain(|_, tx| tx.receiver_count() > 0);
            signals.sweep_at = signals.map.len().saturating_mul(2).max(LOG_SIGNAL_SWEEP);
        }
        signals
            .map
            .entry(thread.clone())
            .or_insert_with(|| watch::Sender::new(0))
            .subscribe()
    }

    #[cfg(test)]
    fn log_signal_count(&self) -> usize {
        lock(&self.inner.log_signals).map.len()
    }

    /// Marks the thread dirty, wakes the pump and bumps the thread's log
    /// signal. It never reads the log.
    pub fn appended(&self, thread: &Address) {
        self.queue_all(std::iter::once(thread.clone()));
        let mut signals = lock(&self.inner.log_signals);
        if let Some(tx) = signals.map.get(thread) {
            if tx.receiver_count() == 0 {
                signals.map.remove(thread);
            } else {
                tx.send_modify(|n| *n = n.wrapping_add(1));
            }
        }
    }

    /// Marks threads dirty. A thread waiting out a failure backoff is left
    /// to its retry, so steady appends do not hit a failing source.
    pub fn queue_all(&self, threads: impl IntoIterator<Item = Address>) {
        self.queue(threads, false);
    }

    /// `force` queues threads even inside their backoff (the retry task).
    fn queue(&self, threads: impl IntoIterator<Item = Address>, force: bool) {
        let now = Instant::now();
        let mut d = lock(&self.inner.dirty);
        for t in threads {
            if !force && d.not_before.get(&t).is_some_and(|at| *at > now) {
                continue;
            }
            if d.running.contains(&t) {
                d.again.insert(t);
            } else if d.set.insert(t.clone()) {
                d.order.push_back(t);
            }
        }
        drop(d);
        self.inner.wake.notify_one();
    }

    fn take_dirty(&self, max: usize) -> Vec<Address> {
        let mut d = lock(&self.inner.dirty);
        let mut out = Vec::new();
        while out.len() < max {
            let Some(t) = d.order.pop_front() else { break };
            d.set.remove(&t);
            out.push(t);
        }
        out
    }

    /// Claims a thread for one catch-up run; `None` when another run has it
    /// (that run is told to go again when it ends).
    fn claim<'a>(&'a self, thread: &'a Address) -> Option<Claim<'a>> {
        let mut d = lock(&self.inner.dirty);
        if d.running.insert(thread.clone()) {
            Some(Claim {
                rep: self,
                thread,
                done: false,
            })
        } else {
            d.again.insert(thread.clone());
            None
        }
    }

    /// Ends a run. Returns the backoff before a retry when the run failed.
    fn release(&self, thread: &Address, ok: bool) -> Option<Duration> {
        let mut d = lock(&self.inner.dirty);
        d.running.remove(thread);
        let again = d.again.remove(thread);
        let backoff = if ok {
            d.failures.remove(thread);
            d.not_before.remove(thread);
            None
        } else {
            Some(self.failed(&mut d, thread))
        };
        drop(d);
        if again && backoff.is_none() {
            self.queue_all(std::iter::once(thread.clone()));
        }
        backoff
    }

    /// Counts one more failure of `thread` and returns its backoff:
    /// `retry_min` doubling per consecutive failure, at most `retry_max`.
    /// The thread is not queued again before the backoff ends.
    fn failed(&self, d: &mut Dirty, thread: &Address) -> Duration {
        let n = d.failures.entry(thread.clone()).or_insert(0);
        *n = n.saturating_add(1);
        let shift = n.saturating_sub(1).min(16);
        let cfg = &self.inner.config;
        let min = cfg.retry_min.max(MIN_RETRY);
        let backoff = min
            .saturating_mul(1u32 << shift)
            .min(cfg.retry_max.max(min));
        d.not_before
            .insert(thread.clone(), Instant::now() + backoff);
        backoff
    }

    /// Re-queues a thread after a wait (review I6): a failed source read is
    /// retried without waiting for the thread's next append.
    fn retry_later(&self, thread: Address, wait: Duration) {
        lock(&self.inner.stats).retries += 1;
        match tokio::runtime::Handle::try_current() {
            Ok(rt) => {
                let me = self.clone();
                rt.spawn(async move {
                    tokio::time::sleep(wait).await;
                    me.queue(std::iter::once(thread), true);
                });
            }
            // Outside a runtime (a run dropped off it): queue it now.
            Err(_) => self.queue(std::iter::once(thread), true),
        }
    }

    /// Raises the changed signal to `version`. Runs on different threads
    /// can finish out of order, so a lower version never overwrites a
    /// higher one.
    fn signal(&self, version: u64) {
        self.inner.changed.send_if_modified(|v| {
            if version > *v {
                *v = version;
                true
            } else {
                false
            }
        });
    }

    fn note_error(&self, e: &TreeError) {
        self.note(e.code(), e.to_string());
    }

    fn note(&self, code: &'static str, message: String) {
        {
            let mut s = lock(&self.inner.stats);
            s.errors += 1;
            s.last_error = Some(message.clone());
        }
        self.notices().notice(code, message);
    }

    fn fork(&self, thread: &Address) {
        let version = {
            let mut tree = self.write();
            tree.drop_thread(thread);
            tree.clear_position(thread);
            tree.version()
        };
        lock(&self.inner.stats).forks += 1;
        self.signal(version);
    }

    /// Catches one thread up from its recorded position. Returns the
    /// entries applied: 0 (and the thread re-queued for after the other
    /// run) when the thread is already being caught up.
    pub async fn catch_up_thread(&self, thread: &Address) -> Result<u64, TreeError> {
        let Some(claim) = self.claim(thread) else {
            return Ok(0);
        };
        let result = self.catch_up_claimed(thread).await;
        if let Some(wait) = claim.finish(result.is_ok()) {
            self.retry_later(thread.clone(), wait);
        }
        result
    }

    async fn catch_up_claimed(&self, thread: &Address) -> Result<u64, TreeError> {
        let page_size = self.inner.config.page.max(1);
        let mut applied = 0u64;
        let mut forks_here = 0u32;
        loop {
            let have = self
                .read()
                .position(thread)
                .unwrap_or_else(|| Mark::genesis(thread));
            let page = self.inner.source.catch_up(thread, have, page_size).await?;
            let (entries, more) = match page {
                Page::Entries { entries, more } => (entries, more),
                Page::Fork { .. } | Page::Ahead { .. } => {
                    forks_here += 1;
                    if forks_here > 2 {
                        return Err(TreeError::Source(format!("{thread} keeps forking")));
                    }
                    self.fork(thread);
                    continue;
                }
            };
            let mut broken = false;
            let mut this_page = 0u64;
            let mut errors = Vec::new();
            let version = {
                let mut tree = self.write();
                let mut pos = tree
                    .position(thread)
                    .unwrap_or_else(|| Mark::genesis(thread));
                for se in &entries {
                    if se.entry.seq != pos.seq.wrapping_add(1) || se.entry.prev_hash != pos.hash {
                        broken = true;
                        break;
                    }
                    let src = Src {
                        thread: thread.clone(),
                        seq: se.entry.seq,
                    };
                    // Deriving only reads the tree, so a panicking deriver
                    // leaves it untouched: catch it and skip the entry.
                    let derived = catch_unwind(AssertUnwindSafe(|| {
                        self.inner.derivers.derive(&*tree, thread, &se.entry)
                    }));
                    match derived {
                        Ok(Ok(ops)) => {
                            let (_changes, refused) = apply_ops(&mut tree, ops, &src);
                            errors.extend(refused);
                        }
                        Ok(Err(e)) => errors.push(TreeError::Deriver(format!(
                            "{} #{}: {e}",
                            se.entry.kind, se.entry.seq
                        ))),
                        Err(_) => errors.push(TreeError::Deriver(format!(
                            "{} #{} panicked",
                            se.entry.kind, se.entry.seq
                        ))),
                    }
                    pos = Mark {
                        seq: se.entry.seq,
                        hash: se.hash,
                    };
                    tree.set_position(thread, pos);
                    this_page += 1;
                }
                tree.version()
            };
            // Reported after the tree lock is gone: a sink may read the tree.
            for e in &errors {
                self.note_error(e);
            }
            applied += this_page;
            lock(&self.inner.stats).applied += this_page;
            self.signal(version);
            if broken {
                forks_here += 1;
                if forks_here > 2 {
                    return Err(TreeError::Source(format!("{thread} keeps forking")));
                }
                self.fork(thread);
                continue;
            }
            if !more || entries.is_empty() {
                return Ok(applied);
            }
        }
    }

    /// Catches up every dirty thread now. A thread whose source failed is
    /// re-queued after its backoff, so this reports the first error
    /// instead of spinning on it.
    pub async fn drain(&self) -> Result<(), TreeError> {
        let mut first_err = None;
        loop {
            let batch = self.take_dirty(usize::MAX);
            if batch.is_empty() {
                break;
            }
            for t in batch {
                if let Err(e) = self.catch_up_thread(&t).await {
                    self.note_error(&e);
                    first_err.get_or_insert(e);
                }
            }
        }
        first_err.map_or(Ok(()), Err)
    }

    /// The pump, under `supervise`: a panic restarts it with a notice.
    pub fn spawn(&self) -> JoinHandle<()> {
        let me = self.clone();
        supervise(
            "state tree replicator",
            codes::TREE_STOPPED.as_str(),
            self.notices(),
            move || me.clone().pump(),
        )
    }

    async fn pump(self) {
        loop {
            let batch = self.take_dirty(self.inner.config.workers.max(1));
            if batch.is_empty() {
                // `notify_one` stores a permit, so a queue between the take
                // and this wait is not lost.
                self.inner.wake.notified().await;
                continue;
            }
            let mut set = JoinSet::new();
            for t in batch {
                let r = self.clone();
                set.spawn(async move { r.catch_up_thread(&t).await });
            }
            while let Some(done) = set.join_next().await {
                match done {
                    Ok(Ok(_)) => {}
                    Ok(Err(e)) => self.note_error(&e),
                    // A panic outside a deriver, or a cancel: no deriver
                    // was involved, so not `h7/tree_deriver`.
                    Err(e) => self.note(
                        codes::TREE_STOPPED.as_str(),
                        format!("a catch-up task failed: {e}"),
                    ),
                }
            }
        }
    }

    fn check_ephemeral(tree: &StateTree, addr: &Address) -> Result<(), TreeError> {
        match tree.types().for_addr(addr) {
            Some(t) if t.lifetime == Lifetime::Ephemeral => Ok(()),
            Some(_) => Err(TreeError::NotEphemeral(addr.to_string())),
            None => Err(TreeError::UnknownType(addr.to_string())),
        }
    }

    /// Writes a property of an ephemeral node (presence). Derived nodes
    /// change only through their log.
    pub fn set_ephemeral(
        &self,
        addr: &Address,
        prop: &str,
        value: Value,
    ) -> Result<Option<Change>, TreeError> {
        let (change, version) = {
            let mut tree = self.write();
            Self::check_ephemeral(&tree, addr)?;
            let c = tree.set(addr, prop, value, None)?;
            (c, tree.version())
        };
        self.signal(version);
        Ok(change)
    }

    pub fn remove_ephemeral(&self, addr: &Address) -> Result<Vec<Change>, TreeError> {
        let (changes, version) = {
            let mut tree = self.write();
            Self::check_ephemeral(&tree, addr)?;
            let c = tree.remove(addr, None);
            (c, tree.version())
        };
        self.signal(version);
        Ok(changes)
    }

    pub fn image(&self) -> Image {
        self.read().image(self.rules())
    }

    pub fn stats(&self) -> ReplicatorStats {
        lock(&self.inner.stats).clone()
    }
}

/// Aborts the task when dropped, so aborting a supervisor stops what it
/// supervises.
struct AbortOnDrop(JoinHandle<()>);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// Runs `make()` as a task and restarts it (after 100 ms, doubling to 30 s)
/// when it panics, raising `code` through `notices` each time (spec 7.4,
/// review I7). A run that lasted longer than the current wait resets the
/// wait to 100 ms, so a rare panic does not inherit an old long backoff.
/// A clean return ends supervision. Aborting the returned handle
/// aborts the running task too. The pump (`Replicator::spawn`), the
/// checkpointer (Task 13) and the prompt desk (Task 17) all run under it.
pub fn supervise<F, Fut>(
    name: &'static str,
    code: &'static str,
    notices: Arc<dyn NoticeSink>,
    make: F,
) -> JoinHandle<()>
where
    F: Fn() -> Fut + Send + 'static,
    Fut: std::future::Future<Output = ()> + Send + 'static,
{
    tokio::spawn(async move {
        const FIRST_WAIT: Duration = Duration::from_millis(100);
        let mut wait = FIRST_WAIT;
        loop {
            let started = Instant::now();
            let mut task = AbortOnDrop(tokio::spawn(make()));
            match (&mut task.0).await {
                Ok(()) => return,
                Err(e) if e.is_cancelled() => return,
                Err(e) => {
                    if started.elapsed() > wait {
                        wait = FIRST_WAIT;
                    }
                    notices.notice(code, format!("{name} failed and restarts in {wait:?}: {e}"));
                    tokio::time::sleep(wait).await;
                    wait = (wait * 2).min(Duration::from_secs(30));
                }
            }
        }
    })
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;
    use crate::source::MemSource;

    #[test]
    fn log_signals_without_receivers_are_swept_as_the_map_grows() {
        let rep = Replicator::new(
            NodeTypes::default(),
            Derivers::new(),
            MemSource::new(),
            ReplicatorConfig::default(),
        );
        let kept = "h7://you/laptop/thread/kept".parse::<Address>().unwrap();
        let _rx = rep.log_signal(&kept);
        for i in 0..(LOG_SIGNAL_SWEEP * 4) {
            let t = format!("h7://you/laptop/thread/{i}")
                .parse::<Address>()
                .unwrap();
            drop(rep.log_signal(&t));
        }
        assert!(
            rep.log_signal_count() <= LOG_SIGNAL_SWEEP + 1,
            "{} senders kept for threads nobody listens to",
            rep.log_signal_count()
        );
        let rx = rep.log_signal(&kept);
        rep.appended(&kept);
        assert!(
            rx.has_changed().unwrap(),
            "a live signal survives the sweep"
        );
    }
}
