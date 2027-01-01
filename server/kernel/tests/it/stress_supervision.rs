#![allow(clippy::unwrap_used, clippy::expect_used)]

//! Kernel stress (track kernel-stress, item stress-supervision): the restart
//! budget across incarnations, the ActorFailed path under a seeded
//! random-fault store, and the plugin policy's hold ladder.
//!
//! Every test here runs many threads on a real clock, so all of them are
//! nightly (`#[ignore = "nightly"]`):
//! `cargo test -p h7-kernel --release --test it stress_supervision -- --ignored --nocapture`;
//! `H7_STRESS_SEED=<n>` replays a run of the fault-store test (the seed is
//! printed at the start and in every failure message).
//!
//! The budget reads tokio's clock, but a paused clock needs a current-thread
//! runtime and these tests race many threads, so what needs a hold to end
//! runs in real time (1 s holds in the budget tests, the full 30 s / 2 min /
//! 10 min ladder in the plugin ladder test). `tests/it/supervision.rs`
//! covers escapes and holds one address at a time on a paused clock.

use crate::common;

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Once, PoisonError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use bytes::Bytes;
use common::{FakeStore, Injected, TestMsg, a, call, fake_gate, fake_store, thread};
use h7_errors::codes;
use h7_kernel::budget::RestartPolicy;
use h7_kernel::mailbox::MAX_RETRY;
use h7_kernel::notice::{Notice, NoticeSink};
use h7_kernel::park::Parked;
use h7_kernel::store::{ActorStore, BoxFuture, NewEntry, Since, StoreFault};
use h7_kernel::{
    ActorFault, AddrPattern, Address, Behaviour, ChainHead, Ctx, Factory, Kernel, KernelConfig,
    KernelError, Letter, Presence, SendError,
};
use tokio::sync::oneshot;
use tokio::task::JoinSet;

const SEQ: Ordering = Ordering::SeqCst;
const S: fn(u64) -> Duration = Duration::from_secs;
const MS: fn(u64) -> Duration = Duration::from_millis;

// ---- real-clock helpers (every caller is a nightly test)

/// Sleeps on the real clock.
async fn nap(d: Duration) {
    // test-rules: allow(sleep): nightly-only stress helper on a real multi-thread clock
    tokio::time::sleep(d).await;
}

/// `f`, or `Err` once `limit` passes: a wedge fails with a message.
async fn limited<F: Future>(
    limit: Duration,
    f: F,
) -> Result<F::Output, tokio::time::error::Elapsed> {
    // test-rules: allow(timeout): nightly-only stress helper; a wedge fails with a message
    tokio::time::timeout(limit, f).await
}

// ---- seeded randomness (no rand dependency in this crate)

fn mix(mut z: u64) -> u64 {
    z = z.wrapping_add(0x9E37_79B9_7F4A_7C15);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

/// FNV-1a: a stable hash (std's `RandomState` is seeded per process).
fn fnv(s: &str) -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325_u64;
    for b in s.bytes() {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h
}

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        mix(self.0)
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
}

fn seed() -> u64 {
    std::env::var("H7_STRESS_SEED")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or_else(|| {
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0x5eed, |d| d.as_nanos() as u64)
        })
}

/// Thousands of injected panics would bury the output: keep the hook quiet
/// for this file's own panics and pass everything else on.
fn quiet_panics() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        let default = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            let payload = info.payload();
            let msg = payload
                .downcast_ref::<&str>()
                .map(|s| (*s).to_owned())
                .or_else(|| payload.downcast_ref::<String>().cloned())
                .unwrap_or_default();
            if msg.starts_with("test panic in") || msg.starts_with("injected panic in") {
                return;
            }
            default(info);
        }));
    });
}

// ---- per-address bookkeeping and the behaviour

/// What one address saw. Letters to one address run one at a time (never
/// two incarnations at once, which `peak` checks), so these are exact.
#[derive(Default)]
struct Track {
    /// Behaviours alive now, and the most there ever were.
    live: AtomicI64,
    peak: AtomicI64,
    starts: AtomicU64,
    /// Letters `handle` ran (successfully or not).
    handled: AtomicU64,
    /// `Panic` and `Fail` letters handled: each is one charge.
    failed: AtomicU64,
    append_errors: AtomicU64,
    /// Letters the router accepted (`send` returned `Ok`).
    accepted: AtomicU64,
    /// Set by a failing handler: the next `start` is its rebuild in place.
    rebuild_next: AtomicBool,
    /// Injected head faults on a wake (charged by the supervisor) and on a
    /// rebuild (already charged by the cell).
    wake_escapes: AtomicU64,
    rebuild_escapes: AtomicU64,
}

#[derive(Default)]
struct Book(Mutex<HashMap<Address, Arc<Track>>>);

impl Book {
    fn track(&self, addr: &Address) -> Arc<Track> {
        let mut map = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        Arc::clone(map.entry(addr.clone()).or_default())
    }

    fn sum(&self, f: impl Fn(&Track) -> u64) -> u64 {
        let map = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        map.values().map(|t| f(t.as_ref())).sum()
    }

    fn max_peak(&self) -> i64 {
        let map = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        map.values().map(|t| t.peak.load(SEQ)).max().unwrap_or(0)
    }
}

/// `common::Recorder` with per-address counts.
struct Probe {
    seq: u64,
    track: Arc<Track>,
}

impl Probe {
    fn new(track: Arc<Track>) -> Probe {
        let n = track.live.fetch_add(1, SEQ) + 1;
        track.peak.fetch_max(n, SEQ);
        Probe { seq: 0, track }
    }
}

impl Drop for Probe {
    fn drop(&mut self) {
        self.track.live.fetch_sub(1, SEQ);
    }
}

impl Behaviour for Probe {
    fn start<'a>(&'a mut self, ctx: &'a Ctx) -> BoxFuture<'a, Result<(), ActorFault>> {
        Box::pin(async move {
            self.track.starts.fetch_add(1, SEQ);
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
            self.track.handled.fetch_add(1, SEQ);
            let Ok(msg) = letter.payload.take::<TestMsg>() else {
                return Ok(());
            };
            match msg {
                TestMsg::Append { text, reply } => {
                    let entry = NewEntry::new(ctx.addr().clone(), "send", Bytes::from(text));
                    match ctx.append(&entry).await {
                        Ok(head) => {
                            self.seq = head.seq;
                            if let Some(reply) = reply {
                                let _ = reply.send(head.seq);
                            }
                        }
                        Err(fault) => {
                            self.track.append_errors.fetch_add(1, SEQ);
                            return Err(fault.into());
                        }
                    }
                }
                TestMsg::Panic => {
                    self.track.failed.fetch_add(1, SEQ);
                    self.track.rebuild_next.store(true, SEQ);
                    panic!("test panic in {}", ctx.addr());
                }
                TestMsg::Fail => {
                    self.track.failed.fetch_add(1, SEQ);
                    self.track.rebuild_next.store(true, SEQ);
                    return Err(ActorFault::failed("h7/internal", Injected));
                }
                TestMsg::Ping(reply) => {
                    let _ = reply.send(self.seq);
                }
                TestMsg::Hold(_) | TestMsg::Forward { .. } => {}
            }
            Ok(())
        })
    }
}

fn probes(book: Arc<Book>) -> Arc<dyn Factory> {
    Arc::new(move |addr: &Address| Box::new(Probe::new(book.track(addr))) as Box<dyn Behaviour>)
}

// ---- notices

#[derive(Default)]
struct TallyInner {
    by_code: HashMap<&'static str, u64>,
    by_addr: HashMap<(&'static str, Address), u64>,
    /// The sum of the counts `h7/actor_undelivered` notices carry.
    undelivered: u64,
    unparsed: Vec<String>,
}

/// Counts notices by code and address. Never panics (it runs in `Drop`).
#[derive(Default)]
struct Tally(Mutex<TallyInner>);

impl NoticeSink for Tally {
    fn notice(&self, n: Notice) {
        let mut t = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        *t.by_code.entry(n.code).or_default() += 1;
        *t.by_addr.entry((n.code, n.addr.clone())).or_default() += 1;
        if n.code == codes::ACTOR_UNDELIVERED.as_str() {
            let count = n
                .detail
                .split_whitespace()
                .next()
                .and_then(|w| w.parse::<u64>().ok());
            match count {
                Some(k) => t.undelivered += k,
                None => t.unparsed.push(n.detail),
            }
        }
    }
}

impl Tally {
    fn count(&self, code: &str) -> u64 {
        let t = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        t.by_code.get(code).copied().unwrap_or(0)
    }

    fn count_at(&self, code: &'static str, addr: &Address) -> u64 {
        let t = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        t.by_addr.get(&(code, addr.clone())).copied().unwrap_or(0)
    }

    fn undelivered(&self) -> u64 {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .undelivered
    }

    fn codes(&self) -> HashMap<&'static str, u64> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .by_code
            .clone()
    }

    fn unparsed(&self) -> Vec<String> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .unparsed
            .clone()
    }
}

// ---- the seeded random-fault store

/// Per mille.
#[derive(Clone, Copy, Debug)]
struct Odds {
    /// `head` fails or panics (half each): a wake or rebuild escapes.
    head: u64,
    /// `append` answers busy: waited out by `Ctx::append`, never reported.
    busy: u64,
    /// `flush` fails: park keeps the log and says so.
    flush: u64,
}

/// `FakeStore` with seeded random faults. Each decision depends only on the
/// seed, the address, the operation and how many times it was called for
/// that address, so one address's fault sequence replays from the seed.
struct Chaos {
    inner: FakeStore,
    seed: u64,
    odds: Odds,
    on: AtomicBool,
    book: Arc<Book>,
    calls: Mutex<HashMap<(Address, u8), u64>>,
    head_fails: AtomicU64,
    head_panics: AtomicU64,
    busy: AtomicU64,
    flush_fails: AtomicU64,
}

impl Chaos {
    fn new(seed: u64, odds: Odds, book: Arc<Book>) -> Chaos {
        Chaos {
            inner: FakeStore::default(),
            seed,
            odds,
            on: AtomicBool::new(true),
            book,
            calls: Mutex::new(HashMap::new()),
            head_fails: AtomicU64::new(0),
            head_panics: AtomicU64::new(0),
            busy: AtomicU64::new(0),
            flush_fails: AtomicU64::new(0),
        }
    }

    /// A random value for this call, or `None` while faults are off.
    fn draw(&self, addr: &Address, op: u8) -> Option<u64> {
        if !self.on.load(SEQ) {
            return None;
        }
        let n = {
            let mut calls = self.calls.lock().unwrap_or_else(PoisonError::into_inner);
            let n = calls.entry((addr.clone(), op)).or_insert(0);
            *n += 1;
            *n
        };
        Some(mix(self.seed
            ^ fnv(&addr.to_string())
            ^ (u64::from(op) << 56)
            ^ n.wrapping_mul(0x2545_F491)))
    }

    fn escapes(&self) -> u64 {
        self.head_fails.load(SEQ) + self.head_panics.load(SEQ)
    }
}

impl ActorStore for Chaos {
    fn append<'a>(
        &'a self,
        addr: &'a Address,
        entry: &'a NewEntry,
    ) -> BoxFuture<'a, Result<ChainHead, StoreFault>> {
        Box::pin(async move {
            if let Some(r) = self.draw(addr, 1)
                && r % 1000 < self.odds.busy
            {
                self.busy.fetch_add(1, SEQ);
                return Err(StoreFault::Busy { retry_after: MS(1) });
            }
            self.inner.append(addr, entry).await
        })
    }

    /// Only `Probe::start` reads the head, so every fault here is a wake
    /// or rebuild that escapes its cell.
    fn head<'a>(&'a self, addr: &'a Address) -> BoxFuture<'a, Result<ChainHead, StoreFault>> {
        Box::pin(async move {
            let track = self.book.track(addr);
            let rebuild = track.rebuild_next.swap(false, SEQ);
            if let Some(r) = self.draw(addr, 0)
                && r % 1000 < self.odds.head
            {
                if rebuild {
                    track.rebuild_escapes.fetch_add(1, SEQ);
                } else {
                    track.wake_escapes.fetch_add(1, SEQ);
                }
                if (r >> 32) & 1 == 0 {
                    self.head_panics.fetch_add(1, SEQ);
                    panic!("injected panic in head");
                }
                self.head_fails.fetch_add(1, SEQ);
                return Err(StoreFault::failed("h7/internal", Injected));
            }
            self.inner.head(addr).await
        })
    }

    fn since<'a>(
        &'a self,
        addr: &'a Address,
        have: ChainHead,
        max: usize,
    ) -> BoxFuture<'a, Result<Since, StoreFault>> {
        self.inner.since(addr, have, max)
    }

    fn flush<'a>(&'a self, addr: &'a Address) -> BoxFuture<'a, Result<(), StoreFault>> {
        Box::pin(async move {
            if let Some(r) = self.draw(addr, 2)
                && r % 1000 < self.odds.flush
            {
                self.flush_fails.fetch_add(1, SEQ);
                return Err(StoreFault::failed("h7/internal", Injected));
            }
            self.inner.flush(addr).await
        })
    }

    fn evict(&self, addr: &Address) -> bool {
        self.inner.evict(addr)
    }
}

// ---- kernel helpers

/// The kernel default is lenient on purpose: a route that fell back to it
/// instead of its own policy would never hold, and the tests would see it.
fn kernel(store: Arc<dyn ActorStore>, tally: Arc<Tally>, mailbox: usize) -> Arc<Kernel> {
    let cfg = KernelConfig::new(store, fake_gate())
        .with_mailbox(mailbox)
        .with_notices(tally)
        .with_policy(RestartPolicy::new(1_000_000, S(60), S(60)));
    Arc::new(Kernel::start(cfg).unwrap())
}

fn pattern(s: &str) -> AddrPattern {
    s.parse().unwrap()
}

/// Sends, waiting out busy answers until `within` has passed.
async fn send_wait(k: &Kernel, letter: Letter, within: Duration) -> Result<(), SendError> {
    let deadline = Instant::now() + within;
    let router = k.router();
    let mut letter = letter;
    loop {
        match router.send(letter) {
            Err(SendError::Busy {
                retry_after,
                letter: back,
            }) if Instant::now() < deadline => {
                letter = *back;
                nap(retry_after.min(MS(5))).await;
            }
            other => return other,
        }
    }
}

/// A ping answered within `within`. `retry`: a ping dropped with a failed
/// incarnation is sent again (faults may still be in flight).
async fn ping(
    k: &Kernel,
    to: &Address,
    within: Duration,
    retry: bool,
    track: Option<&Track>,
) -> Result<u64, String> {
    let deadline = Instant::now() + within;
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(format!("{to} answered no ping within {within:?} (wedged?)"));
        }
        let (tx, rx) = oneshot::channel();
        send_wait(k, call(to, TestMsg::Ping(tx)), left)
            .await
            .map_err(|e| format!("ping {to}: {e}"))?;
        if let Some(track) = track {
            track.accepted.fetch_add(1, SEQ);
        }
        match limited(left, rx).await {
            Ok(Ok(seq)) => return Ok(seq),
            Ok(Err(_)) if retry => {}
            Ok(Err(_)) => return Err(format!("{to} dropped an accepted ping")),
            Err(_) => return Err(format!("{to} answered no ping within {within:?} (wedged?)")),
        }
    }
}

/// Polls `cond` every 2 ms until it holds or `within` has passed.
async fn eventually(within: Duration, cond: impl Fn() -> bool) -> bool {
    let deadline = Instant::now() + within;
    loop {
        if cond() {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        nap(MS(2)).await;
    }
}

fn is_cold(k: &Kernel, addr: &Address) -> bool {
    matches!(k.presence(addr), Presence::Cold { .. })
}

/// The address is held for at most `max` (`None`: until revived): presence,
/// a send and `ensure` all say so, and the send hands its letter back.
async fn check_held(k: &Kernel, addr: &Address, max: Option<Duration>) -> Result<(), String> {
    let left = match k.presence(addr) {
        Presence::Cold { retry_after } => retry_after,
        other => return Err(format!("{addr}: presence {other:?}, want Cold")),
    };
    match (left, max) {
        (Some(left), Some(max)) if !left.is_zero() && left <= max => {}
        (None, None) => {}
        _ => return Err(format!("{addr}: held for {left:?}, want at most {max:?}")),
    }
    let (tx, _rx) = oneshot::channel();
    match k.router().send(call(addr, TestMsg::Ping(tx))) {
        Err(SendError::Busy {
            retry_after,
            letter,
        }) => {
            let want = match left {
                Some(left) => !retry_after.is_zero() && retry_after <= left,
                None => retry_after == MAX_RETRY,
            };
            if !want {
                return Err(format!(
                    "{addr}: busy retry_after {retry_after:?}, held for {left:?}"
                ));
            }
            if letter.to != *addr || !letter.payload.is::<TestMsg>() {
                return Err(format!("{addr}: the busy answer changed the letter"));
            }
        }
        other => return Err(format!("{addr}: a send while held answered {other:?}")),
    }
    match k.ensure(addr).await {
        Err(KernelError::Cold {
            addr: at,
            retry_after,
        }) if at == *addr && retry_after.is_some() == left.is_some() => {
            if let (Some(r), Some(l)) = (retry_after, left)
                && r > l
            {
                return Err(format!(
                    "{addr}: ensure says {r:?} left, presence said {l:?}"
                ));
            }
        }
        other => return Err(format!("{addr}: ensure while held answered {other:?}")),
    }
    Ok(())
}

// ---- (1) the budget across incarnations

const WINDOW: Duration = Duration::from_secs(2);
const HOLD: Duration = Duration::from_secs(1);

/// One failure on a fresh incarnation that restarts in place: panic (the
/// next letter is handled by the rebuilt behaviour), then park, so the next
/// failure wakes a new incarnation.
async fn fail_in_place(k: &Kernel, addr: &Address, n: u32) -> Result<(), String> {
    send_wait(k, call(addr, TestMsg::Panic), S(5))
        .await
        .map_err(|e| format!("{addr}: failure {n}: {e}"))?;
    ping(k, addr, S(5), false, None)
        .await
        .map_err(|e| format!("failure {n} did not restart in place: {e}"))?;
    match limited(S(5), k.park(addr)).await {
        Ok(Ok(Parked::Parked { .. })) => Ok(()),
        other => Err(format!("{addr}: failure {n}: park answered {other:?}")),
    }
}

/// The failure past the budget, on a fresh incarnation: the address is held.
async fn fail_to_hold(k: &Kernel, addr: &Address, n: u32, since: Instant) -> Result<(), String> {
    send_wait(k, call(addr, TestMsg::Panic), S(5))
        .await
        .map_err(|e| format!("{addr}: failure {n}: {e}"))?;
    if !eventually(S(3), || is_cold(k, addr)).await {
        return Err(format!(
            "{addr}: not held after failure {n} ({:?} after the first of the streak, presence {:?})",
            since.elapsed(),
            k.presence(addr)
        ));
    }
    let took = since.elapsed();
    if took >= WINDOW {
        return Err(format!(
            "{addr}: inconclusive: four failures took {took:?}, longer than the {WINDOW:?} window"
        ));
    }
    check_held(k, addr, Some(HOLD)).await
}

/// Per address: 3 restarts then a hold; revive (even) or wait it out (odd);
/// 3 restarts; a quiet window; 3 restarts (the window forgot the last
/// three) then a hold. Closed form: 9 restarts, 2 holds, 20 starts.
async fn budget_schedule(k: Arc<Kernel>, addr: Address, revive: bool) -> Result<bool, String> {
    let t0 = Instant::now();
    for n in 1..=3 {
        fail_in_place(&k, &addr, n).await?;
    }
    fail_to_hold(&k, &addr, 4, t0).await?;
    let revived = if revive {
        let revived = k.revive(&addr);
        if !revived {
            return Err(format!("{addr}: revive found no hold"));
        }
        if k.presence(&addr) != Presence::Parked {
            return Err(format!(
                "{addr}: presence {:?} after revive",
                k.presence(&addr)
            ));
        }
        true
    } else {
        if !eventually(HOLD + S(2), || !is_cold(&k, &addr)).await {
            return Err(format!("{addr}: the {HOLD:?} hold never ended"));
        }
        if k.presence(&addr) != Presence::Parked {
            return Err(format!(
                "{addr}: presence {:?} after the hold",
                k.presence(&addr)
            ));
        }
        false
    };
    for n in 5..=7 {
        fail_in_place(&k, &addr, n).await?;
    }
    // No failure for a whole window: the three above stop counting.
    nap(WINDOW + MS(250)).await;
    let t1 = Instant::now();
    for n in 8..=10 {
        fail_in_place(&k, &addr, n).await?;
    }
    fail_to_hold(&k, &addr, 11, t1).await?;
    Ok(revived)
}

async fn budget_across_incarnations(n: usize) -> String {
    quiet_panics();
    let started = Instant::now();
    let book = Arc::new(Book::default());
    let tally = Arc::new(Tally::default());
    let k = kernel(fake_store(), tally.clone(), 64);
    k.register_with(
        pattern("h7://t/n/thread/*"),
        probes(book.clone()),
        RestartPolicy::new(3, WINDOW, HOLD),
    );
    let addrs: Vec<Address> = (0..n as u64).map(thread).collect();
    let mut tasks = JoinSet::new();
    for (i, addr) in addrs.iter().enumerate() {
        tasks.spawn(budget_schedule(
            k.clone(),
            addr.clone(),
            i.is_multiple_of(2),
        ));
    }
    let mut errors = Vec::new();
    let mut revived = 0;
    let all = limited(S(600), async {
        while let Some(done) = tasks.join_next().await {
            match done {
                Ok(Ok(r)) => revived += usize::from(r),
                Ok(Err(e)) => errors.push(e),
                Err(e) => errors.push(format!("task: {e}")),
            }
        }
    })
    .await;
    assert!(all.is_ok(), "the schedules did not finish in 600 s");
    assert!(
        errors.is_empty(),
        "{} of {n} addresses failed; first: {:?}",
        errors.len(),
        &errors[..errors.len().min(5)]
    );
    let s = k.stats();
    let n64 = n as u64;
    assert_eq!(revived, n.div_ceil(2), "revive found every even hold");
    assert_eq!(s.restarts, 9 * n64, "restarts: 9 per address");
    assert_eq!(tally.count(codes::ACTOR_RESTARTED.as_str()), 9 * n64);
    assert_eq!(
        tally.count(codes::ACTOR_COLD.as_str()),
        2 * n64,
        "holds: 2 per address"
    );
    assert_eq!(s.failures, 0, "a give-up is a hold, not an escape");
    assert_eq!(tally.count(codes::ACTOR_FAILED.as_str()), 0);
    assert_eq!(s.undelivered, 0, "nothing was queued behind a give-up");
    assert_eq!(tally.count(codes::ACTOR_UNDELIVERED.as_str()), 0);
    for addr in &addrs {
        let t = book.track(addr);
        assert_eq!(
            tally.count_at(codes::ACTOR_COLD.as_str(), addr),
            2,
            "{addr}"
        );
        assert_eq!(
            t.starts.load(SEQ),
            20,
            "{addr}: a wake and a rebuild per restart, a wake per hold"
        );
    }
    assert!(
        book.max_peak() <= 1,
        "two incarnations of one address ran at once"
    );
    // The last holds end by themselves.
    let all_free = eventually(HOLD + S(2), || addrs.iter().all(|addr| !is_cold(&k, addr))).await;
    assert!(all_free, "a {HOLD:?} hold outlived {:?}", HOLD + S(2));
    assert_eq!(k.stats().held, 0);
    format!(
        r#"{{"test":"budget_across_incarnations","addresses":{n},"injected":{},"failures":{},"restarts":{},"held":{},"undelivered":{},"elapsed_ms":{}}}"#,
        11 * n64,
        s.failures,
        s.restarts,
        tally.count(codes::ACTOR_COLD.as_str()),
        s.undelivered,
        started.elapsed().as_millis()
    )
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "nightly"]
async fn the_budget_holds_across_incarnations() {
    budget_across_incarnations(32).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
#[ignore = "nightly"]
async fn the_budget_holds_across_incarnations_at_1000_addresses() {
    println!("{}", budget_across_incarnations(1_000).await);
}

// ---- (2) the ActorFailed path under a random-fault store

struct Load {
    addrs: usize,
    senders: usize,
    letters: usize,
    odds: Odds,
}

/// One sender's letters to one address: appends, pings, panics and faults.
async fn sender(
    k: Arc<Kernel>,
    addr: Address,
    track: Arc<Track>,
    letters: usize,
    mut rng: Rng,
) -> Vec<String> {
    let mut errors = Vec::new();
    for n in 0..letters {
        let msg = match rng.next() % 100 {
            0..55 => TestMsg::Append {
                text: format!("{n}"),
                reply: None,
            },
            55..70 => TestMsg::Ping(oneshot::channel().0),
            70..85 => TestMsg::Panic,
            _ => TestMsg::Fail,
        };
        match send_wait(&k, call(&addr, msg), S(60)).await {
            Ok(()) => {
                track.accepted.fetch_add(1, SEQ);
            }
            Err(e) => errors.push(format!("send to {addr}: {e:?}")),
        }
        if n.is_multiple_of(4) {
            tokio::task::yield_now().await;
        }
    }
    errors
}

/// Parks random addresses while the load runs; a park that takes 5 s is a wedge.
async fn parker(
    k: Arc<Kernel>,
    addrs: Arc<Vec<Address>>,
    stop: Arc<AtomicBool>,
    mut rng: Rng,
) -> (u64, Vec<String>) {
    let mut parks = 0;
    let mut errors = Vec::new();
    while !stop.load(SEQ) {
        let addr = &addrs[rng.below(addrs.len())];
        match limited(S(5), k.park(addr)).await {
            Ok(Ok(_)) => parks += 1,
            Ok(Err(e)) => errors.push(format!("park {addr}: {e}")),
            Err(_) => errors.push(format!("park {addr} wedged for 5 s")),
        }
        nap(MS(1)).await;
    }
    (parks, errors)
}

/// Exactly `charges` failures were charged to `addr` (under a budget of
/// `limit` in a window longer than the test): `limit - charges` more
/// failures still restart in place, and the next one holds it. A double
/// charge holds it early; a missed one never.
async fn probe_budget(
    k: Arc<Kernel>,
    addr: Address,
    charges: u64,
    limit: u64,
) -> Result<(), String> {
    let Some(left) = limit.checked_sub(charges) else {
        return Err(format!("{addr}: {charges} charges, past the limit {limit}"));
    };
    for i in 0..left {
        send_wait(&k, call(&addr, TestMsg::Fail), S(30))
            .await
            .map_err(|e| format!("{addr}: probe failure {i} of {left}: {e:?}"))?;
    }
    ping(&k, &addr, S(10), false, None).await.map_err(|e| {
        format!("{addr}: held early, so charged more than once ({charges} expected): {e}")
    })?;
    if is_cold(&k, &addr) {
        return Err(format!("{addr}: held early ({charges} charges expected)"));
    }
    send_wait(&k, call(&addr, TestMsg::Fail), S(30))
        .await
        .map_err(|e| format!("{addr}: the last probe: {e:?}"))?;
    if !eventually(S(5), || is_cold(&k, &addr)).await {
        return Err(format!(
            "{addr}: not held after {} failures: a charge was missed ({charges} expected)",
            left + 1
        ));
    }
    check_held(&k, &addr, Some(S(600))).await
}

async fn escapes_under_a_faulty_store(load: Load) -> String {
    quiet_panics();
    let seed = seed();
    println!("stress_supervision seed={seed} (H7_STRESS_SEED={seed} replays it)");
    let started = Instant::now();
    let book = Arc::new(Book::default());
    let tally = Arc::new(Tally::default());
    let chaos = Arc::new(Chaos::new(seed, load.odds, book.clone()));
    let k = kernel(chaos.clone(), tally.clone(), 64);
    // Every charge fits (each one is a handled failure or a wake escape,
    // which drops at least one accepted letter), and none expires.
    let limit = (load.senders * load.letters + 64) as u64;
    k.register_with(
        pattern("h7://t/n/thread/*"),
        probes(book.clone()),
        RestartPolicy::new(limit as usize, S(3_600), S(600)),
    );
    let addrs: Arc<Vec<Address>> = Arc::new((0..load.addrs as u64).map(thread).collect());

    // Load: senders x addresses, with two parkers racing them.
    let stop = Arc::new(AtomicBool::new(false));
    let mut parkers = JoinSet::new();
    for p in 0..2_u64 {
        parkers.spawn(parker(
            k.clone(),
            addrs.clone(),
            stop.clone(),
            Rng(mix(seed ^ 0xBA5E ^ p)),
        ));
    }
    let mut senders = JoinSet::new();
    for (i, addr) in addrs.iter().enumerate() {
        for j in 0..load.senders {
            senders.spawn(sender(
                k.clone(),
                addr.clone(),
                book.track(addr),
                load.letters,
                Rng(mix(seed ^ ((i as u64) << 20) ^ j as u64)),
            ));
        }
    }
    let mut errors = Vec::new();
    let joined = limited(S(1_800), async {
        while let Some(done) = senders.join_next().await {
            match done {
                Ok(e) => errors.extend(e),
                Err(e) => errors.push(format!("sender task: {e}")),
            }
        }
    })
    .await;
    assert!(joined.is_ok(), "seed={seed}: the senders wedged");
    stop.store(true, SEQ);
    let mut parks = 0;
    while let Some(done) = parkers.join_next().await {
        match done {
            Ok((n, e)) => {
                parks += n;
                errors.extend(e);
            }
            Err(e) => errors.push(format!("parker task: {e}")),
        }
    }
    let load_ms = started.elapsed().as_millis();

    // Faults stop. No wedge: every address answers a ping within 5 s.
    chaos.on.store(false, SEQ);
    let mut pings = JoinSet::new();
    for addr in addrs.iter() {
        let (k, addr, track) = (k.clone(), addr.clone(), book.track(addr));
        pings.spawn(async move { ping(&k, &addr, S(5), true, Some(track.as_ref())).await });
    }
    while let Some(done) = pings.join_next().await {
        match done {
            Ok(Ok(_)) => {}
            Ok(Err(e)) => errors.push(e),
            Err(e) => errors.push(format!("ping task: {e}")),
        }
    }
    assert!(
        errors.is_empty(),
        "seed={seed}: {} errors; first: {:?}",
        errors.len(),
        &errors[..errors.len().min(5)]
    );

    // Let the last stopped incarnations report what they dropped.
    let accepted = || book.sum(|t| t.accepted.load(SEQ));
    let handled = || book.sum(|t| t.handled.load(SEQ));
    let settled = eventually(S(5), || {
        let s = k.stats();
        accepted() == handled() + tally.undelivered() && s.tracked == s.live && s.parking == 0
    })
    .await;
    let s = k.stats();
    let escapes = chaos.escapes();
    let wake = book.sum(|t| t.wake_escapes.load(SEQ));
    let rebuild = book.sum(|t| t.rebuild_escapes.load(SEQ));
    let failed = book.sum(|t| t.failed.load(SEQ));
    let summary = format!(
        "seed={seed} stats={s:?} escapes={escapes} (wake {wake}, rebuild {rebuild}) failed={failed} \
         accepted={} handled={} undelivered_notices={} busy={} flush_fails={} parks={parks} codes={:?}",
        accepted(),
        handled(),
        tally.undelivered(),
        chaos.busy.load(SEQ),
        chaos.flush_fails.load(SEQ),
        tally.codes()
    );
    assert!(settled, "did not settle: {summary}");

    // Each injected escape counted, noticed and (on a wake) charged once.
    assert!(
        escapes > 0 && chaos.busy.load(SEQ) > 0,
        "nothing injected: {summary}"
    );
    assert_eq!(wake + rebuild, escapes, "{summary}");
    assert_eq!(
        s.failures, escapes,
        "failures = injected escapes: {summary}"
    );
    assert_eq!(
        tally.count(codes::ACTOR_FAILED.as_str()),
        escapes,
        "{summary}"
    );
    // Every handled failure restarted in place; no hold during the load.
    assert_eq!(s.restarts, failed, "{summary}");
    assert_eq!(
        tally.count(codes::ACTOR_RESTARTED.as_str()),
        failed,
        "{summary}"
    );
    assert_eq!(tally.count(codes::ACTOR_COLD.as_str()), 0, "{summary}");
    // Busy appends were waited out: no failure, no notice, no error.
    assert_eq!(book.sum(|t| t.append_errors.load(SEQ)), 0, "{summary}");
    // Failed flushes: counted and noticed (with the store's code) once each.
    let flush_fails = chaos.flush_fails.load(SEQ);
    assert_eq!(s.park_flush_failures, flush_fails, "{summary}");
    assert_eq!(tally.count("h7/internal"), flush_fails, "{summary}");
    let known = [
        codes::ACTOR_RESTARTED.as_str(),
        codes::ACTOR_FAILED.as_str(),
        codes::ACTOR_UNDELIVERED.as_str(),
        "h7/internal",
    ];
    assert!(
        tally.codes().keys().all(|c| known.contains(c)),
        "unexpected notice codes: {summary}"
    );
    // Dead letters: the notices add up to accepted minus handled, and the
    // kernel's counter agrees (no send that answered Err was counted).
    assert!(tally.unparsed().is_empty(), "{:?}", tally.unparsed());
    assert_eq!(
        accepted(),
        handled() + tally.undelivered(),
        "accepted = handled + undelivered: {summary}"
    );
    assert_eq!(s.undelivered, tally.undelivered(), "{summary}");
    assert!(
        book.max_peak() <= 1,
        "two incarnations of one address ran at once: {summary}"
    );

    // Charged once, exactly: probe each address's remaining budget.
    let mut probes = JoinSet::new();
    for addr in addrs.iter() {
        let t = book.track(addr);
        let charges = t.failed.load(SEQ) + t.wake_escapes.load(SEQ);
        probes.spawn(probe_budget(k.clone(), addr.clone(), charges, limit));
    }
    while let Some(done) = probes.join_next().await {
        match done {
            Ok(Ok(())) => {}
            Ok(Err(e)) => errors.push(e),
            Err(e) => errors.push(format!("probe task: {e}")),
        }
    }
    assert!(
        errors.is_empty(),
        "seed={seed}: {} budget probes failed; first: {:?}",
        errors.len(),
        &errors[..errors.len().min(5)]
    );
    let after = k.stats();
    assert_eq!(
        tally.count(codes::ACTOR_COLD.as_str()),
        load.addrs as u64,
        "{summary}"
    );
    assert_eq!(after.held, load.addrs, "{summary}");
    assert_eq!(
        after.failures, escapes,
        "the probe added no escape: {summary}"
    );
    format!(
        r#"{{"test":"escapes_under_a_faulty_store","seed":{seed},"addresses":{},"senders":{},"letters":{},"injected":{escapes},"wake":{wake},"rebuild":{rebuild},"busy":{},"flush_fails":{flush_fails},"parks":{parks},"failures":{},"restarts":{},"held":{},"undelivered":{},"accepted":{},"load_ms":{load_ms},"elapsed_ms":{}}}"#,
        load.addrs,
        load.senders,
        load.letters,
        chaos.busy.load(SEQ),
        s.failures,
        s.restarts,
        after.held,
        s.undelivered,
        accepted(),
        started.elapsed().as_millis()
    )
}

const ODDS: Odds = Odds {
    head: 80,
    busy: 150,
    flush: 300,
};

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "nightly"]
async fn escapes_are_charged_once_under_a_faulty_store() {
    let report = escapes_under_a_faulty_store(Load {
        addrs: 64,
        senders: 8,
        letters: 12,
        odds: ODDS,
    })
    .await;
    println!("{report}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
#[ignore = "nightly"]
async fn escapes_are_charged_once_under_a_faulty_store_at_load() {
    let report = escapes_under_a_faulty_store(Load {
        addrs: 64,
        senders: 8,
        letters: 200,
        odds: ODDS,
    })
    .await;
    println!("{report}");
}

// ---- (3) the plugin policy

const PLUGIN_HOLDS: [Duration; 3] = [
    Duration::from_secs(30),
    Duration::from_secs(120),
    Duration::from_secs(600),
];

fn plugin_kernel() -> (Arc<Kernel>, Arc<Book>, Arc<Tally>) {
    let book = Arc::new(Book::default());
    let tally = Arc::new(Tally::default());
    let k = kernel(fake_store(), tally.clone(), 64);
    k.register_with(
        pattern("h7://t/n/plugin/*"),
        probes(book.clone()),
        RestartPolicy::plugin(),
    );
    k.register(pattern("h7://t/n/thread/*"), probes(book.clone()));
    (k, book, tally)
}

/// One failure (a panic or a fault) under the plugin policy holds at once;
/// checks the hold is `hold` (less the time the checks took).
async fn fail_plugin(
    k: &Kernel,
    addr: &Address,
    msg: TestMsg,
    hold: Option<Duration>,
) -> Result<(), String> {
    send_wait(k, call(addr, msg), S(5))
        .await
        .map_err(|e| format!("{addr}: {e}"))?;
    if !eventually(S(5), || is_cold(k, addr)).await {
        return Err(format!(
            "{addr}: a failure under the plugin policy did not hold it ({:?})",
            k.presence(addr)
        ));
    }
    check_held(k, addr, hold).await?;
    if let (
        Some(hold),
        Presence::Cold {
            retry_after: Some(left),
        },
    ) = (hold, k.presence(addr))
        && left + S(3) < hold
    {
        return Err(format!("{addr}: held for {left:?}, want about {hold:?}"));
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "nightly"]
async fn the_plugin_policy_holds_at_once_and_a_revive_starts_over() {
    quiet_panics();
    let (k, book, tally) = plugin_kernel();
    let (p, q, t) = (a("h7://t/n/plugin/1"), a("h7://t/n/plugin/2"), thread(1));
    // The kernel's default policy restarts in place; the plugin route never does.
    send_wait(&k, call(&t, TestMsg::Panic), S(5)).await.unwrap();
    ping(&k, &t, S(5), false, None).await.unwrap();
    let first = Some(PLUGIN_HOLDS[0]);
    fail_plugin(&k, &p, TestMsg::Panic, first).await.unwrap();
    fail_plugin(&k, &q, TestMsg::Fail, first).await.unwrap();
    let s = k.stats();
    assert_eq!(s.restarts, 1, "only the thread restarted in place");
    assert_eq!(tally.count(codes::ACTOR_RESTARTED.as_str()), 1);
    assert_eq!(tally.count(codes::ACTOR_COLD.as_str()), 2);
    assert_eq!((s.failures, s.held), (0, 2));
    assert_eq!(
        book.track(&p).starts.load(SEQ),
        1,
        "no rebuild after the panic"
    );
    assert_eq!(
        book.track(&q).starts.load(SEQ),
        1,
        "no rebuild after the fault"
    );
    // A revive clears the hold and the ladder: the next hold is 30 s again.
    assert!(k.revive(&p));
    assert_eq!(k.presence(&p), Presence::Parked);
    ping(&k, &p, S(5), false, None).await.unwrap();
    fail_plugin(&k, &p, TestMsg::Panic, first).await.unwrap();
    assert_eq!(tally.count(codes::ACTOR_COLD.as_str()), 3);
    assert_eq!(tally.count_at(codes::ACTOR_COLD.as_str(), &p), 2);
    assert!(k.revive(&q));
    assert!(!k.revive(&q), "nothing left to revive");
    assert_eq!(k.stats().held, 1);
}

/// The whole ladder in real time (the budget's clock is not tokio's).
async fn plugin_ladder(k: Arc<Kernel>, addr: Address) -> Result<(), String> {
    for (rung, hold) in PLUGIN_HOLDS.into_iter().enumerate() {
        let msg = if rung.is_multiple_of(2) {
            TestMsg::Panic
        } else {
            TestMsg::Fail
        };
        fail_plugin(&k, &addr, msg, Some(hold)).await?;
        let Presence::Cold {
            retry_after: Some(left),
        } = k.presence(&addr)
        else {
            return Err(format!("{addr}: rung {rung}: {:?}", k.presence(&addr)));
        };
        nap(left + MS(100)).await;
        if !eventually(S(3), || k.presence(&addr) == Presence::Parked).await {
            return Err(format!(
                "{addr}: rung {rung}: the {hold:?} hold did not end ({:?})",
                k.presence(&addr)
            ));
        }
    }
    // Past the last rung: held until revived, however long we wait.
    fail_plugin(&k, &addr, TestMsg::Panic, None).await?;
    nap(S(10)).await;
    check_held(&k, &addr, None).await?;
    if !k.revive(&addr) {
        return Err(format!("{addr}: revive found no hold"));
    }
    ping(&k, &addr, S(5), false, None).await?;
    fail_plugin(&k, &addr, TestMsg::Fail, Some(PLUGIN_HOLDS[0])).await?;
    if !k.revive(&addr) {
        return Err(format!("{addr}: the second revive found no hold"));
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "nightly"]
async fn the_plugin_policy_ladder_in_real_time() {
    quiet_panics();
    let started = Instant::now();
    let (k, book, tally) = plugin_kernel();
    let addrs: Vec<Address> = (0..16)
        .map(|i| a(&format!("h7://t/n/plugin/{i}")))
        .collect();
    let mut tasks = JoinSet::new();
    for addr in &addrs {
        tasks.spawn(plugin_ladder(k.clone(), addr.clone()));
    }
    while let Some(done) = tasks.join_next().await {
        done.unwrap().unwrap();
    }
    let s = k.stats();
    let n = addrs.len() as u64;
    assert_eq!(s.restarts, 0, "the plugin policy never restarts in place");
    assert_eq!(tally.count(codes::ACTOR_RESTARTED.as_str()), 0);
    assert_eq!(
        tally.count(codes::ACTOR_COLD.as_str()),
        5 * n,
        "3 rungs, the revive-only hold, 1 after"
    );
    assert_eq!((s.failures, s.held, s.undelivered), (0, 0, 0));
    for addr in &addrs {
        assert_eq!(
            book.track(addr).starts.load(SEQ),
            5,
            "{addr}: four failing wakes and the ping's"
        );
    }
    assert!(book.max_peak() <= 1);
    println!(
        r#"{{"test":"plugin_policy_ladder","addresses":{n},"injected":{},"failures":{},"restarts":{},"held":{},"undelivered":{},"elapsed_ms":{}}}"#,
        5 * n,
        s.failures,
        s.restarts,
        tally.count(codes::ACTOR_COLD.as_str()),
        s.undelivered,
        started.elapsed().as_millis()
    );
}
