//! Fakes and contract suites for tests (the `testing` feature).
//!
//! The kernel owns the `ActorStore`, `Gate` and `NoticeSink` boundaries, so
//! their fakes live here: `fake_store()`, `fake_gate()`, `fake_notices()`,
//! plus test behaviours (`Recorder`, `echo`, `mute`) and a kernel fixture.
//! Other crates turn the feature on in their dev-dependency and use these
//! instead of writing their own.
//!
//! Each fake passes the same contract suite as the real implementation:
//! - `actor_store_contract!`: runs here against `fake_store()`
//!   (`tests/contracts.rs`) and in h7-store against the real `LogStore`
//!   (`server/store/tests/kernel_contract.rs`).
//! - `gate_contract`: runs here against `fake_gate()`; h7-warden runs it
//!   against `WardenGate` when that lands (Plan 4 Task 12).
//! - `notice_sink_contract`: runs here against `fake_notices()` and the
//!   default `TracingNotices` (`tests/types.rs`).
//!
//! Nothing here polls or sleeps on a real clock. Waits are signals
//! (`FakeStore::wait_until`, `FakeGate::wait_seen`, `NoticeLog::wait_for`)
//! or tokio's paused clock (`settle`, `send_when_free`): run kernel tests
//! as `#[tokio::test(start_paused = true)]`. Signal waits have no budget
//! of their own: if the kernel never sends the signal, the test hangs
//! until the CI job's timeout stops it (the rules allow no per-test
//! timeouts).
#![allow(clippy::unwrap_used, clippy::expect_used)] // test support: a broken fixture should panic

use std::collections::HashMap;
use std::sync::atomic::{AtomicI64, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use bytes::Bytes;
use h7_errors::{Code, codes};
use tokio::sync::{Notify, Semaphore, oneshot};

use crate::actor::{Behaviour, Ctx, Factory};
use crate::budget::RestartPolicy;
use crate::error::{ActorFault, SendError};
use crate::gate::Gate;
use crate::letter::{Body, Letter};
use crate::notice::{Notice, NoticeSink};
use crate::runtime::{Kernel, KernelConfig};
use crate::store::{ActorStore, BoxFuture, NewEntry, Since, StoreFault};
use crate::{Address, ChainHead, Envelope, Grant, Kind, LogEntry, MsgId, entry_hash};

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    // A panicking test thread must not cascade into every other waiter.
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Wakes waiters when something they watch changed. `until` checks its
/// condition after registering for the next wake, so no change is missed.
#[derive(Default)]
struct Changed(Notify);

impl Changed {
    fn bump(&self) {
        self.0.notify_waiters();
    }

    async fn until(&self, cond: impl Fn() -> bool) {
        loop {
            let mut next = std::pin::pin!(self.0.notified());
            next.as_mut().enable();
            if cond() {
                return;
            }
            next.await;
        }
    }
}

// ---- addresses

/// Parses an address; panics on a bad one.
pub fn a(s: &str) -> Address {
    s.parse().expect("a test address parses")
}

/// `h7://t/n/thread/{i}`: where `register_threads` puts `Recorder`s.
pub fn thread(i: u64) -> Address {
    a(&format!("h7://t/n/thread/{i}"))
}

/// The sender of test letters.
pub fn client() -> Address {
    a("h7://t/n/client/test")
}

// ---- clock

/// Returns once every task on this runtime has gone idle. Use it under a
/// paused clock (`start_paused = true`): the runtime moves a paused clock
/// only when it has nothing left to run, so this 1 ms sleep ends after the
/// kernel's actors have finished what they were doing.
pub async fn settle() {
    // test-rules: allow(sleep): a paused-clock tick; callers run start_paused
    tokio::time::sleep(Duration::from_millis(1)).await;
}

// ---- the store

#[derive(Default)]
struct Log {
    entries: Vec<Bytes>,
    head: Option<ChainHead>,
    loaded: bool,
}

#[derive(Default)]
struct Faults {
    fail_heads: AtomicU32,
    panic_heads: AtomicU32,
    busy_appends: AtomicU32,
    fail_flushes: AtomicU32,
    busy_flushes: AtomicU32,
    panic_flushes: AtomicU32,
    /// Every append waits this long first (nanoseconds; 0 = none).
    append_delay_ns: AtomicU64,
}

/// Takes one from `n` if it is above zero.
fn take(n: &AtomicU32) -> bool {
    let mut v = n.load(Ordering::SeqCst);
    while v > 0 {
        match n.compare_exchange(v, v - 1, Ordering::SeqCst, Ordering::SeqCst) {
            Ok(_) => return true,
            Err(now) => v = now,
        }
    }
    false
}

/// The error a fake fault carries.
#[derive(Debug, thiserror::Error)]
#[error("injected store fault")]
pub struct Injected;

/// How long a fake busy answer asks the caller to wait.
pub const FAKE_BUSY: Duration = Duration::from_millis(2);

/// An in-memory `ActorStore` with a real hash chain over the stored bytes.
/// A log is "loaded" from its first head or append until `evict`, like
/// Plan 2's resident threads. Fault switches make the next N calls fail,
/// answer busy or panic; `delay_appends` keeps queues full (it waits on
/// tokio's clock, so a paused test does not really wait).
#[derive(Default)]
pub struct FakeStore {
    logs: Mutex<HashMap<Address, Log>>,
    evicted: Mutex<Vec<Address>>,
    heads: AtomicU64,
    faults: Faults,
    changed: Changed,
}

/// A fresh empty `FakeStore`.
pub fn fake_store() -> Arc<FakeStore> {
    Arc::new(FakeStore::default())
}

impl FakeStore {
    /// The next `n` heads fail with `h7/internal`.
    pub fn fail_heads(&self, n: u32) {
        self.faults.fail_heads.store(n, Ordering::SeqCst);
    }

    /// The next `n` heads panic.
    pub fn panic_heads(&self, n: u32) {
        self.faults.panic_heads.store(n, Ordering::SeqCst);
    }

    /// The next `n` appends answer busy (`FAKE_BUSY`).
    pub fn busy_appends(&self, n: u32) {
        self.faults.busy_appends.store(n, Ordering::SeqCst);
    }

    /// The next `n` flushes fail with `h7/internal`.
    pub fn fail_flushes(&self, n: u32) {
        self.faults.fail_flushes.store(n, Ordering::SeqCst);
    }

    /// The next `n` flushes answer busy (`FAKE_BUSY`).
    pub fn busy_flushes(&self, n: u32) {
        self.faults.busy_flushes.store(n, Ordering::SeqCst);
    }

    /// The next `n` flushes panic.
    pub fn panic_flushes(&self, n: u32) {
        self.faults.panic_flushes.store(n, Ordering::SeqCst);
    }

    /// Every append from now on waits `delay` (on tokio's clock) first.
    pub fn delay_appends(&self, delay: Duration) {
        let ns = u64::try_from(delay.as_nanos()).unwrap_or(u64::MAX);
        self.faults.append_delay_ns.store(ns, Ordering::SeqCst);
    }

    /// The decoded entries of `addr`'s log, oldest first.
    pub fn entries(&self, addr: &Address) -> Vec<LogEntry> {
        self.raw(addr)
            .iter()
            .map(|b| LogEntry::decode(b).expect("the fake stores valid entries"))
            .collect()
    }

    /// The kinds of `addr`'s entries, oldest first.
    pub fn kinds(&self, addr: &Address) -> Vec<String> {
        self.entries(addr).into_iter().map(|e| e.kind).collect()
    }

    /// The stored bytes of `addr`'s log, oldest first (for `verify_chain`).
    pub fn raw(&self, addr: &Address) -> Vec<Bytes> {
        lock(&self.logs)
            .get(addr)
            .map(|l| l.entries.clone())
            .unwrap_or_default()
    }

    /// How many logs are loaded now.
    pub fn loaded(&self) -> usize {
        lock(&self.logs).values().filter(|l| l.loaded).count()
    }

    /// Every address `evict` was called for, in order.
    pub fn evicted(&self) -> Vec<Address> {
        lock(&self.evicted).clone()
    }

    /// How many times `head` was called.
    pub fn head_calls(&self) -> u64 {
        self.heads.load(Ordering::SeqCst)
    }

    /// Waits until `cond` holds; it is checked after every store call.
    pub async fn wait_until(&self, cond: impl Fn(&FakeStore) -> bool) {
        self.changed.until(|| cond(self)).await;
    }

    fn do_append(&self, addr: &Address, e: &NewEntry) -> ChainHead {
        let mut logs = lock(&self.logs);
        let log = logs.entry(addr.clone()).or_default();
        log.loaded = true;
        let head = log.head.unwrap_or_else(|| ChainHead::genesis(addr));
        let entry = LogEntry {
            seq: head.seq + 1,
            prev_hash: head.hash,
            time_ms: 0,
            cause: e.cause,
            actor: e.actor.clone(),
            kind: e.kind.clone(),
            taint: e.taint,
            payload: e.payload.clone(),
        };
        let stored = entry.encode_to_vec();
        let next = ChainHead {
            seq: entry.seq,
            hash: entry_hash(&stored),
        };
        log.entries.push(Bytes::from(stored));
        log.head = Some(next);
        next
    }

    fn do_head(&self, addr: &Address) -> ChainHead {
        self.heads.fetch_add(1, Ordering::SeqCst);
        let mut logs = lock(&self.logs);
        let log = logs.entry(addr.clone()).or_default();
        log.loaded = true;
        log.head.unwrap_or_else(|| ChainHead::genesis(addr))
    }

    fn do_since(&self, addr: &Address, have: ChainHead, max: usize) -> Since {
        let logs = lock(&self.logs);
        let Some(log) = logs.get(addr) else {
            return if have.seq == 0 {
                Since::Entries {
                    entries: vec![],
                    more: false,
                }
            } else {
                Since::Ahead { head: 0 }
            };
        };
        let head = log.head.unwrap_or_else(|| ChainHead::genesis(addr));
        if have.seq > head.seq {
            return Since::Ahead { head: head.seq };
        }
        if have.seq > 0 {
            let at = usize::try_from(have.seq - 1).expect("seq fits in memory");
            let ours = entry_hash(&log.entries[at]);
            if ours != have.hash {
                return Since::Fork {
                    seq: have.seq,
                    ours,
                };
            }
        }
        let from = usize::try_from(have.seq).expect("seq fits in memory");
        let to = from.saturating_add(max).min(log.entries.len());
        Since::Entries {
            entries: log.entries[from..to].to_vec(),
            more: to < log.entries.len(),
        }
    }

    fn do_evict(&self, addr: &Address) -> bool {
        lock(&self.evicted).push(addr.clone());
        let mut logs = lock(&self.logs);
        match logs.get_mut(addr) {
            Some(log) if log.loaded => {
                log.loaded = false;
                true
            }
            _ => false,
        }
    }
}

impl ActorStore for FakeStore {
    fn append<'a>(
        &'a self,
        addr: &'a Address,
        entry: &'a NewEntry,
    ) -> BoxFuture<'a, Result<ChainHead, StoreFault>> {
        Box::pin(async move {
            let delay = self.faults.append_delay_ns.load(Ordering::SeqCst);
            if delay > 0 {
                // test-rules: allow(sleep): tokio's clock; paused tests do not wait
                tokio::time::sleep(Duration::from_nanos(delay)).await;
            }
            if take(&self.faults.busy_appends) {
                self.changed.bump();
                return Err(StoreFault::Busy {
                    retry_after: FAKE_BUSY,
                });
            }
            let head = self.do_append(addr, entry);
            self.changed.bump();
            Ok(head)
        })
    }

    fn head<'a>(&'a self, addr: &'a Address) -> BoxFuture<'a, Result<ChainHead, StoreFault>> {
        Box::pin(async move {
            if take(&self.faults.panic_heads) {
                panic!("injected panic in head");
            }
            if take(&self.faults.fail_heads) {
                self.changed.bump();
                return Err(StoreFault::failed(codes::INTERNAL.as_str(), Injected));
            }
            let head = self.do_head(addr);
            self.changed.bump();
            Ok(head)
        })
    }

    fn since<'a>(
        &'a self,
        addr: &'a Address,
        have: ChainHead,
        max: usize,
    ) -> BoxFuture<'a, Result<Since, StoreFault>> {
        Box::pin(async move { Ok(self.do_since(addr, have, max)) })
    }

    fn flush<'a>(&'a self, _addr: &'a Address) -> BoxFuture<'a, Result<(), StoreFault>> {
        Box::pin(async move {
            if take(&self.faults.panic_flushes) {
                panic!("injected panic in flush");
            }
            let answer = if take(&self.faults.busy_flushes) {
                Err(StoreFault::Busy {
                    retry_after: FAKE_BUSY,
                })
            } else if take(&self.faults.fail_flushes) {
                Err(StoreFault::failed(codes::INTERNAL.as_str(), Injected))
            } else {
                Ok(())
            };
            self.changed.bump();
            answer
        })
    }

    fn evict(&self, addr: &Address) -> bool {
        let evicted = self.do_evict(addr);
        self.changed.bump();
        evicted
    }
}

// ---- the store contract

/// The `ActorStore` contract, one behaviour per function. Run it with
/// `actor_store_contract!`; call these directly only to add a case.
pub mod store_contract {
    use super::*;
    use crate::verify_chain;

    fn log() -> Address {
        a("h7://t/n/thread/contract")
    }

    fn entry(n: u32) -> NewEntry {
        NewEntry::new(log(), "send", Bytes::from(format!("m{n}")))
    }

    async fn append_n<S: ActorStore + ?Sized>(store: &S, addr: &Address, n: u32) -> Vec<ChainHead> {
        let mut heads = Vec::new();
        for i in 1..=n {
            let e = NewEntry::new(addr.clone(), "send", Bytes::from(format!("m{i}")));
            heads.push(store.append(addr, &e).await.expect("append"));
        }
        heads
    }

    fn page(since: Since) -> (Vec<Bytes>, bool) {
        match since {
            Since::Entries { entries, more } => (entries, more),
            other => panic!("expected entries, got {other:?}"),
        }
    }

    pub async fn an_empty_log_starts_at_genesis<S: ActorStore + ?Sized>(store: &S) {
        let t = log();
        assert_eq!(store.head(&t).await.unwrap(), ChainHead::genesis(&t));
        let (entries, more) = page(store.since(&t, ChainHead::genesis(&t), 10).await.unwrap());
        assert!(entries.is_empty() && !more);
    }

    pub async fn appends_chain_from_genesis<S: ActorStore + ?Sized>(store: &S) {
        let t = log();
        let cause = MsgId::generate();
        let first = entry(1).caused_by(cause).with_taint(4);
        let h1 = store.append(&t, &first).await.unwrap();
        let h2 = store.append(&t, &entry(2)).await.unwrap();
        assert_eq!((h1.seq, h2.seq), (1, 2), "seqs count up from 1");
        assert_eq!(store.head(&t).await.unwrap(), h2, "head is the last append");
        let (stored, more) = page(store.since(&t, ChainHead::genesis(&t), 10).await.unwrap());
        assert!(!more);
        assert_eq!(
            verify_chain(ChainHead::genesis(&t), &stored).unwrap(),
            h2,
            "the stored bytes chain from genesis to the head"
        );
        let e = LogEntry::decode(&stored[0]).unwrap();
        assert_eq!(
            (&e.actor, e.kind.as_str(), e.cause, e.taint, &e.payload),
            (&t, "send", Some(cause), 4, &first.payload),
            "the header is stored as given"
        );
    }

    pub async fn since_pages_after_the_callers_head<S: ActorStore + ?Sized>(store: &S) {
        let t = log();
        let heads = append_n(store, &t, 5).await;
        let (got, more) = page(store.since(&t, heads[1], 2).await.unwrap());
        assert!(more, "cut at max");
        assert_eq!(verify_chain(heads[1], &got).unwrap(), heads[3]);
        let (got, more) = page(store.since(&t, heads[3], 10).await.unwrap());
        assert!(!more);
        assert_eq!(verify_chain(heads[3], &got).unwrap(), heads[4]);
        let (got, more) = page(store.since(&t, heads[4], 10).await.unwrap());
        assert!(got.is_empty() && !more, "nothing after the head");
    }

    pub async fn since_reports_a_fork<S: ActorStore + ?Sized>(store: &S) {
        let t = log();
        let heads = append_n(store, &t, 3).await;
        let theirs = ChainHead {
            seq: 2,
            hash: heads[0].hash,
        };
        assert_eq!(
            store.since(&t, theirs, 10).await.unwrap(),
            Since::Fork {
                seq: 2,
                ours: heads[1].hash
            }
        );
    }

    pub async fn since_reports_a_caller_ahead<S: ActorStore + ?Sized>(store: &S) {
        let t = log();
        let heads = append_n(store, &t, 3).await;
        let ahead = ChainHead {
            seq: 9,
            hash: heads[2].hash,
        };
        assert_eq!(
            store.since(&t, ahead, 10).await.unwrap(),
            Since::Ahead { head: 3 }
        );
    }

    pub async fn logs_are_kept_per_address<S: ActorStore + ?Sized>(store: &S) {
        let (x, y) = (a("h7://t/n/thread/x"), a("h7://t/n/thread/y"));
        append_n(store, &x, 2).await;
        let hy = append_n(store, &y, 1).await;
        assert_eq!(hy[0].seq, 1, "another log starts its own chain");
        assert_eq!(store.head(&x).await.unwrap().seq, 2);
        let (got, _) = page(store.since(&y, ChainHead::genesis(&y), 10).await.unwrap());
        assert_eq!(verify_chain(ChainHead::genesis(&y), &got).unwrap(), hy[0]);
    }

    pub async fn a_flushed_log_evicts_and_keeps_its_head<S: ActorStore + ?Sized>(store: &S) {
        let t = log();
        let heads = append_n(store, &t, 2).await;
        store.flush(&t).await.unwrap();
        assert!(store.evict(&t), "a flushed, loaded log evicts");
        assert_eq!(
            store.head(&t).await.unwrap(),
            heads[1],
            "and reloads as it was"
        );
        let next = store.append(&t, &entry(3)).await.unwrap();
        assert_eq!(next.seq, 3, "the chain continues after a reload");
    }

    pub async fn evicting_an_unloaded_log_is_false<S: ActorStore + ?Sized>(store: &S) {
        assert!(!store.evict(&a("h7://t/n/thread/never")));
    }
}

/// Runs the `ActorStore` contract (`testing::store_contract`) as tokio
/// tests in a module `actor_store_contract`. `$make` builds one store per
/// test, may `.await`, and gives anything that derefs to an `ActorStore`
/// (`Arc<S>`, `Box<S>`, or a guard that also holds a temp dir).
///
/// ```ignore
/// h7_kernel::actor_store_contract!(h7_kernel::testing::fake_store());
/// ```
#[macro_export]
macro_rules! actor_store_contract {
    // First: an `expr` fragment cannot backtrack, so `@cases` must match before it.
    (@cases $make:expr; $($case:ident),+ $(,)?) => {
        $(
            #[::tokio::test]
            async fn $case() {
                let store = $make;
                $crate::testing::store_contract::$case(&*store).await;
            }
        )+
    };
    ($make:expr) => {
        mod actor_store_contract {
            #[allow(unused_imports)]
            use super::*;

            $crate::actor_store_contract!(@cases $make;
                an_empty_log_starts_at_genesis,
                appends_chain_from_genesis,
                since_pages_after_the_callers_head,
                since_reports_a_fork,
                since_reports_a_caller_ahead,
                logs_are_kept_per_address,
                a_flushed_log_evicts_and_keeps_its_head,
                evicting_an_unloaded_log_is_false,
            );
        }
    };
}

// ---- the gate

/// What `FakeGate` saw of one letter.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Seen {
    pub kind: Kind,
    pub from: Address,
    pub to: Address,
    pub cause: Option<MsgId>,
    /// The letter carried a grant.
    pub granted: bool,
    /// `None` locally, else (link, peer key).
    pub remote: Option<(u64, [u8; 32])>,
}

/// A `Gate` that admits everything except letters to the addresses it was
/// told to refuse (`h7/denied`), and keeps what it saw.
#[derive(Default)]
pub struct FakeGate {
    refuse: Vec<Address>,
    seen: Mutex<Vec<Seen>>,
    changed: Changed,
}

/// The code `FakeGate` refuses with.
pub const FAKE_REFUSED: &str = codes::DENIED.as_str();

/// A gate that admits everything and keeps what it saw.
pub fn fake_gate() -> Arc<FakeGate> {
    Arc::new(FakeGate::default())
}

/// A gate that refuses letters to `refuse` and admits the rest.
pub fn fake_gate_refusing(refuse: impl IntoIterator<Item = Address>) -> Arc<FakeGate> {
    Arc::new(FakeGate {
        refuse: refuse.into_iter().collect(),
        ..FakeGate::default()
    })
}

impl FakeGate {
    /// Every letter seen, refused ones included, in order.
    pub fn seen(&self) -> Vec<Seen> {
        lock(&self.seen).clone()
    }

    /// How many letters it saw.
    pub fn count(&self) -> usize {
        lock(&self.seen).len()
    }

    /// Waits until it has seen at least `n` letters.
    pub async fn wait_seen(&self, n: usize) {
        self.changed.until(|| self.count() >= n).await;
    }

    /// Waits until `cond` holds for what it has seen.
    pub async fn wait_until(&self, cond: impl Fn(&[Seen]) -> bool) {
        self.changed.until(|| cond(&lock(&self.seen))).await;
    }
}

impl Gate<Body> for FakeGate {
    fn admit(
        &self,
        env: Letter,
        remote: Option<(u64, [u8; 32])>,
    ) -> Result<Letter, (&'static str, String)> {
        lock(&self.seen).push(Seen {
            kind: env.kind,
            from: env.from.clone(),
            to: env.to.clone(),
            cause: env.cause,
            granted: !matches!(env.grant, Grant::None),
            remote,
        });
        self.changed.bump();
        if self.refuse.contains(&env.to) {
            return Err((FAKE_REFUSED, format!("{} is refused", env.to)));
        }
        Ok(env)
    }
}

/// The `Gate` contract, one behaviour per function. The suite cannot know
/// which letters a gate admits, so the caller passes a letter its gate
/// admits or refuses. Use a wire body: it is compared byte for byte.
pub mod gate_contract {
    use super::*;

    type Header = (u32, Kind, MsgId, Address, Address, Grant, Option<MsgId>);

    /// The header fields of a letter (everything but the body).
    fn header(l: &Letter) -> Header {
        (
            l.ver,
            l.kind,
            l.id,
            l.from.clone(),
            l.to.clone(),
            l.grant.clone(),
            l.cause,
        )
    }

    /// A letter the gate admits comes back exactly as it was sent.
    pub fn an_admitted_letter_comes_back_unchanged<G: Gate<Body> + ?Sized>(
        gate: &G,
        letter: Letter,
        remote: Option<(u64, [u8; 32])>,
    ) {
        let want = header(&letter);
        let body = letter.payload.as_wire().cloned();
        let Ok(got) = gate.admit(letter, remote) else {
            panic!("the gate refused a letter it should admit");
        };
        assert_eq!(header(&got), want, "the header comes back unchanged");
        assert_eq!(
            got.payload.as_wire().cloned(),
            body,
            "the body comes back unchanged"
        );
    }

    /// A refusal names an `h7/` code and says why. The codes_registered
    /// lint checks that the code is in the h7-errors registry.
    pub fn a_refusal_names_a_code_and_a_reason<G: Gate<Body> + ?Sized>(
        gate: &G,
        letter: Letter,
        remote: Option<(u64, [u8; 32])>,
    ) {
        let Err((code, reason)) = gate.admit(letter, remote) else {
            panic!("the gate admitted a letter it should refuse");
        };
        assert!(
            code.len() > "h7/".len() && code.starts_with("h7/"),
            "refusal code {code:?} is not an h7/ code"
        );
        assert!(!reason.is_empty(), "the refusal ({code}) says why");
    }
}

// ---- notices

/// A `NoticeSink` that keeps every notice. Never panics (it runs in `Drop`).
#[derive(Default)]
pub struct NoticeLog {
    all: Mutex<Vec<Notice>>,
    changed: Changed,
}

/// A fresh empty `NoticeLog`.
pub fn fake_notices() -> Arc<NoticeLog> {
    Arc::new(NoticeLog::default())
}

impl NoticeSink for NoticeLog {
    fn notice(&self, n: Notice) {
        lock(&self.all).push(n);
        self.changed.bump();
    }
}

impl NoticeLog {
    pub fn all(&self) -> Vec<Notice> {
        lock(&self.all).clone()
    }

    pub fn of(&self, code: Code) -> Vec<Notice> {
        self.all().into_iter().filter(|n| code == n.code).collect()
    }

    pub fn count(&self, code: Code) -> usize {
        lock(&self.all).iter().filter(|n| code == n.code).count()
    }

    /// Waits until at least `n` notices with `code` arrived.
    pub async fn wait_for(&self, code: Code, n: usize) {
        self.changed.until(|| self.count(code) >= n).await;
    }
}

/// The `NoticeSink` contract. A sink runs inside `Drop`, so it must take
/// any notice and never panic: these cases have no assert and fail by
/// panicking.
pub mod notice_sink_contract {
    use super::*;

    /// Every kernel code, with its next step, goes in.
    pub fn takes_every_kernel_code<S: NoticeSink + ?Sized>(sink: &S) {
        let kernel = h7_errors::global().iter().filter(|s| s.area == "kernel");
        for spec in kernel {
            sink.notice(Notice::kernel(
                spec.code,
                a("h7://t/n/thread/contract"),
                "contract",
            ));
        }
    }

    /// Any detail goes in: empty, many lines, not ASCII, long.
    pub fn takes_any_detail<S: NoticeSink + ?Sized>(sink: &S) {
        let long = "x".repeat(64 * 1024);
        for detail in [
            "",
            "line one\nline two",
            "na\u{ef}ve \u{2713}",
            long.as_str(),
        ] {
            sink.notice(Notice::new(
                codes::INTERNAL.as_str(),
                a("h7://t/n/thread/contract"),
                detail,
                "h7 log shows the cause",
            ));
        }
    }
}

// ---- behaviours

/// What tests send to a `Recorder` (as `Body::local`).
pub enum TestMsg {
    /// Append a `send` entry; reply with its seq.
    Append {
        text: String,
        reply: Option<oneshot::Sender<u64>>,
    },
    Panic,
    /// Return an `ActorFault`.
    Fail,
    /// Reply with the seq the behaviour holds (rebuilt by `start`).
    Ping(oneshot::Sender<u64>),
    /// Block until the semaphore gives a permit (keeps letters queued).
    Hold(Arc<Semaphore>),
    /// Send `Append { text }` to `to` through the router.
    Forward {
        to: Address,
        text: String,
    },
}

/// How many `Recorder`s are alive at once, and the most there ever were.
/// A behaviour lives exactly as long as its incarnation runs it, so with
/// one address `peak() == 1` means never two incarnations at once.
#[derive(Default)]
pub struct Census {
    live: AtomicI64,
    peak: AtomicI64,
}

impl Census {
    pub fn live(&self) -> i64 {
        self.live.load(Ordering::SeqCst)
    }

    pub fn peak(&self) -> i64 {
        self.peak.load(Ordering::SeqCst)
    }
}

/// Holds its log's head seq, rebuilt from the store in `start`.
pub struct Recorder {
    pub seq: u64,
    pub starts: Arc<AtomicU64>,
    census: Arc<Census>,
}

impl Recorder {
    pub fn new(starts: Arc<AtomicU64>, census: Arc<Census>) -> Recorder {
        let n = census.live.fetch_add(1, Ordering::SeqCst) + 1;
        census.peak.fetch_max(n, Ordering::SeqCst);
        Recorder {
            seq: 0,
            starts,
            census,
        }
    }
}

impl Drop for Recorder {
    fn drop(&mut self) {
        self.census.live.fetch_sub(1, Ordering::SeqCst);
    }
}

/// The grant every `Recorder` sets in `start` (the router's tests check it rides along).
pub const TEST_GRANT: Grant = Grant::Ref(7);

impl Behaviour for Recorder {
    fn start<'a>(&'a mut self, ctx: &'a Ctx) -> BoxFuture<'a, Result<(), ActorFault>> {
        Box::pin(async move {
            self.starts.fetch_add(1, Ordering::SeqCst);
            ctx.set_grant(TEST_GRANT);
            self.seq = ctx.store().head(ctx.addr()).await?.seq;
            Ok(())
        })
    }

    fn handle<'a>(
        &'a mut self,
        ctx: &'a Ctx,
        letter: Letter,
    ) -> BoxFuture<'a, Result<(), ActorFault>> {
        Box::pin(async move {
            let Ok(msg) = letter.payload.take::<TestMsg>() else {
                return Ok(());
            };
            match msg {
                TestMsg::Append { text, reply } => {
                    let entry = NewEntry::new(ctx.addr().clone(), "send", Bytes::from(text));
                    let head = ctx.append(&entry).await?;
                    self.seq = head.seq;
                    if let Some(reply) = reply {
                        let _ = reply.send(head.seq);
                    }
                }
                TestMsg::Panic => panic!("test panic in {}", ctx.addr()),
                TestMsg::Fail => {
                    return Err(ActorFault::failed(codes::INTERNAL.as_str(), Injected));
                }
                TestMsg::Ping(reply) => {
                    let _ = reply.send(self.seq);
                }
                TestMsg::Hold(sem) => {
                    if let Ok(permit) = sem.acquire().await {
                        permit.forget();
                    }
                }
                TestMsg::Forward { to, text } => {
                    ctx.send(
                        to,
                        Kind::Call,
                        Body::local(TestMsg::Append { text, reply: None }),
                    )
                    .map_err(|e| ActorFault::failed(codes::INTERNAL.as_str(), e))?;
                }
            }
            Ok(())
        })
    }
}

/// A factory of `Recorder`s sharing `starts` and `census`.
pub fn recorder(starts: Arc<AtomicU64>, census: Arc<Census>) -> Arc<dyn Factory> {
    Arc::new(move |_: &Address| {
        Box::new(Recorder::new(starts.clone(), census.clone())) as Box<dyn Behaviour>
    })
}

/// Replies to every letter with its own body.
struct Echo;

impl Behaviour for Echo {
    fn start<'a>(&'a mut self, _ctx: &'a Ctx) -> BoxFuture<'a, Result<(), ActorFault>> {
        Box::pin(async { Ok(()) })
    }

    fn handle<'a>(
        &'a mut self,
        ctx: &'a Ctx,
        mut letter: Letter,
    ) -> BoxFuture<'a, Result<(), ActorFault>> {
        Box::pin(async move {
            let body = std::mem::replace(&mut letter.payload, Body::local(()));
            ctx.reply(&letter, body)
                .map_err(|e| ActorFault::failed(codes::INTERNAL.as_str(), e))?;
            Ok(())
        })
    }
}

/// Handles every letter by doing nothing.
struct Mute;

impl Behaviour for Mute {
    fn start<'a>(&'a mut self, _ctx: &'a Ctx) -> BoxFuture<'a, Result<(), ActorFault>> {
        Box::pin(async { Ok(()) })
    }

    fn handle<'a>(
        &'a mut self,
        _ctx: &'a Ctx,
        _letter: Letter,
    ) -> BoxFuture<'a, Result<(), ActorFault>> {
        Box::pin(async { Ok(()) })
    }
}

/// A factory of actors that reply to every letter with its body.
pub fn echo() -> Arc<dyn Factory> {
    Arc::new(|_: &Address| Box::new(Echo) as Box<dyn Behaviour>)
}

/// A factory of actors that take every letter and never answer.
pub fn mute() -> Arc<dyn Factory> {
    Arc::new(|_: &Address| Box::new(Mute) as Box<dyn Behaviour>)
}

// ---- the kernel fixture

/// Registers `Recorder` for `h7://t/n/thread/*`; returns its census.
pub fn register_threads(k: &Kernel, starts: Arc<AtomicU64>) -> Arc<Census> {
    let census = Arc::new(Census::default());
    k.register(
        "h7://t/n/thread/*"
            .parse()
            .expect("the thread pattern parses"),
        recorder(starts, census.clone()),
    );
    census
}

/// A started kernel with `Recorder`s on `h7://t/n/thread/*`.
pub struct Fx {
    pub kernel: Kernel,
    pub notices: Arc<NoticeLog>,
    pub starts: Arc<AtomicU64>,
    pub census: Arc<Census>,
}

/// Starts a kernel with `gate` and threads registered.
pub fn start_gated(
    mailbox: usize,
    policy: RestartPolicy,
    store: Arc<dyn ActorStore>,
    gate: Arc<dyn Gate<Body>>,
) -> Fx {
    let notices = fake_notices();
    let cfg = KernelConfig::new(store, gate)
        .with_mailbox(mailbox)
        .with_policy(policy)
        .with_notices(notices.clone());
    let kernel = Kernel::start(cfg).expect("the kernel starts");
    let starts = Arc::new(AtomicU64::new(0));
    let census = register_threads(&kernel, starts.clone());
    Fx {
        kernel,
        notices,
        starts,
        census,
    }
}

/// Starts a kernel that admits everything, with threads registered.
pub fn start_with(mailbox: usize, policy: RestartPolicy, store: Arc<dyn ActorStore>) -> Fx {
    start_gated(mailbox, policy, store, fake_gate())
}

/// Starts a kernel on a fresh `fake_store()` with the default policy.
pub fn start(mailbox: usize) -> (Fx, Arc<FakeStore>) {
    let store = fake_store();
    (
        start_with(mailbox, RestartPolicy::default(), store.clone()),
        store,
    )
}

// ---- letters

/// A call from `client()` to `to` carrying `msg`.
pub fn call(to: &Address, msg: TestMsg) -> Letter {
    Envelope::new(Kind::Call, client(), to.clone(), Body::local(msg))
}

/// Sends `msg` to `to` once.
pub fn send(k: &Kernel, to: &Address, msg: TestMsg) -> Result<(), SendError> {
    k.router().send(call(to, msg))
}

/// Sends `letter`, waiting out busy answers for the `retry_after` they
/// carry, on tokio's clock (a paused test does not really wait). Layer-1
/// callers run `start_paused`; a multi-thread test (nightly only) waits in
/// real time. Any other refusal panics.
pub async fn send_when_free(k: &Kernel, letter: Letter) {
    let mut letter = letter;
    loop {
        match k.router().send(letter) {
            Ok(()) => return,
            Err(SendError::Busy {
                retry_after,
                letter: back,
            }) => {
                letter = *back;
                // test-rules: allow(sleep): tokio's clock; layer-1 callers run start_paused, only nightly thread tests really wait
                tokio::time::sleep(retry_after).await;
            }
            Err(e) => panic!("send failed: {e}"),
        }
    }
}

/// Sends an `Append` once; the receiver gets its seq.
pub fn append(k: &Kernel, to: &Address, text: &str) -> Result<oneshot::Receiver<u64>, SendError> {
    let (tx, rx) = oneshot::channel();
    send(
        k,
        to,
        TestMsg::Append {
            text: text.into(),
            reply: Some(tx),
        },
    )?;
    Ok(rx)
}

/// Appends `text` to `to`'s log (waiting out busy) and returns its seq.
pub async fn append_ok(k: &Kernel, to: &Address, text: &str) -> u64 {
    let (tx, rx) = oneshot::channel();
    send_when_free(
        k,
        call(
            to,
            TestMsg::Append {
                text: text.into(),
                reply: Some(tx),
            },
        ),
    )
    .await;
    rx.await.expect("an accepted append was dropped")
}

/// Sends a `Hold` and returns its semaphore (add a permit to release it).
pub fn hold(k: &Kernel, to: &Address) -> Arc<Semaphore> {
    let sem = Arc::new(Semaphore::new(0));
    send(k, to, TestMsg::Hold(sem.clone())).expect("the hold is accepted");
    sem
}
