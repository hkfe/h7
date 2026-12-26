//! Shared helpers for the kernel's integration tests (Plan 1B Tasks 5 to
//! 9). Each test file has `mod common;`; not every file uses every helper.

#![allow(dead_code, clippy::unwrap_used, clippy::expect_used)]

use std::collections::HashMap;
use std::sync::atomic::{AtomicI64, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use bytes::Bytes;
use h7_kernel::budget::RestartPolicy;
use h7_kernel::gate::Gate;
use h7_kernel::notice::{Notice, NoticeSink};
use h7_kernel::store::{ActorStore, BoxFuture, NewEntry, Since, StoreFault};
use h7_kernel::{
    ActorFault, Address, Behaviour, Body, ChainHead, Ctx, Envelope, Factory, Grant, Kernel,
    KernelConfig, Kind, Letter, LogEntry, SendError, entry_hash,
};
use tokio::sync::{Semaphore, oneshot};

pub fn a(s: &str) -> Address {
    s.parse().unwrap()
}

pub fn thread(i: u64) -> Address {
    a(&format!("h7://t/n/thread/{i}"))
}

pub fn client() -> Address {
    a("h7://t/n/client/test")
}

/// Polls `cond` every 5 ms for up to 2 s.
pub async fn until(what: &str, cond: impl Fn() -> bool) {
    for _ in 0..400 {
        if cond() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    panic!("timed out waiting for {what}");
}

// ---- stores

#[derive(Default)]
struct Log {
    entries: Vec<Bytes>,
    head: Option<ChainHead>,
    loaded: bool,
}

/// An in-memory store with a real hash chain (Plan 1A `entry_hash` over the
/// stored bytes). `loaded` mimics Plan 2's resident threads: head and append
/// load a log, `evict` unloads it.
#[derive(Default)]
pub struct MemStore {
    logs: Mutex<HashMap<Address, Log>>,
    evicted: Mutex<Vec<Address>>,
    heads: AtomicU64,
    delay: Option<Duration>,
}

impl MemStore {
    pub fn new() -> MemStore {
        MemStore::default()
    }

    /// Every append sleeps `delay` first (keeps queues full in tests).
    pub fn with_delay(delay: Duration) -> MemStore {
        MemStore {
            delay: Some(delay),
            ..MemStore::default()
        }
    }

    pub fn entries(&self, addr: &Address) -> Vec<LogEntry> {
        let logs = self.logs.lock().unwrap();
        logs.get(addr)
            .map(|l| {
                l.entries
                    .iter()
                    .map(|b| LogEntry::decode(b).unwrap())
                    .collect()
            })
            .unwrap_or_default()
    }

    pub fn kinds(&self, addr: &Address) -> Vec<String> {
        self.entries(addr).into_iter().map(|e| e.kind).collect()
    }

    /// The stored bytes, oldest first (for `verify_chain`).
    pub fn raw(&self, addr: &Address) -> Vec<Bytes> {
        self.logs
            .lock()
            .unwrap()
            .get(addr)
            .map(|l| l.entries.clone())
            .unwrap_or_default()
    }

    /// Logs currently loaded.
    pub fn loaded(&self) -> usize {
        self.logs
            .lock()
            .unwrap()
            .values()
            .filter(|l| l.loaded)
            .count()
    }

    /// Every address `evict` was called for, in order.
    pub fn evicted(&self) -> Vec<Address> {
        self.evicted.lock().unwrap().clone()
    }

    pub fn head_calls(&self) -> u64 {
        self.heads.load(Ordering::SeqCst)
    }

    fn do_append(&self, addr: &Address, e: &NewEntry) -> ChainHead {
        let mut logs = self.logs.lock().unwrap();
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
        let mut logs = self.logs.lock().unwrap();
        let log = logs.entry(addr.clone()).or_default();
        log.loaded = true;
        log.head.unwrap_or_else(|| ChainHead::genesis(addr))
    }

    fn do_since(&self, addr: &Address, have: ChainHead, max: usize) -> Since {
        let logs = self.logs.lock().unwrap();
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
            let ours = entry_hash(&log.entries[usize::try_from(have.seq - 1).unwrap()]);
            if ours != have.hash {
                return Since::Fork {
                    seq: have.seq,
                    ours,
                };
            }
        }
        let from = usize::try_from(have.seq).unwrap();
        let to = (from + max).min(log.entries.len());
        Since::Entries {
            entries: log.entries[from..to].to_vec(),
            more: to < log.entries.len(),
        }
    }

    fn do_evict(&self, addr: &Address) -> bool {
        self.evicted.lock().unwrap().push(addr.clone());
        let mut logs = self.logs.lock().unwrap();
        match logs.get_mut(addr) {
            Some(log) if log.loaded => {
                log.loaded = false;
                true
            }
            _ => false,
        }
    }
}

impl ActorStore for MemStore {
    fn append<'a>(
        &'a self,
        addr: &'a Address,
        entry: &'a NewEntry,
    ) -> BoxFuture<'a, Result<ChainHead, StoreFault>> {
        Box::pin(async move {
            if let Some(delay) = self.delay {
                tokio::time::sleep(delay).await;
            }
            Ok(self.do_append(addr, entry))
        })
    }

    fn head<'a>(&'a self, addr: &'a Address) -> BoxFuture<'a, Result<ChainHead, StoreFault>> {
        Box::pin(async move { Ok(self.do_head(addr)) })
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
        Box::pin(async { Ok(()) })
    }

    fn evict(&self, addr: &Address) -> bool {
        self.do_evict(addr)
    }
}

#[derive(Debug, thiserror::Error)]
#[error("injected store fault")]
pub struct Injected;

/// A `MemStore` that fails, panics or answers busy on demand: each counter
/// is the number of next calls that misbehave.
#[derive(Default)]
pub struct FaultStore {
    pub inner: MemStore,
    fail_heads: AtomicU32,
    panic_heads: AtomicU32,
    busy_appends: AtomicU32,
    fail_flushes: AtomicU32,
    busy_flushes: AtomicU32,
    panic_flushes: AtomicU32,
}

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

impl FaultStore {
    pub fn new() -> FaultStore {
        FaultStore::default()
    }

    pub fn fail_heads(&self, n: u32) {
        self.fail_heads.store(n, Ordering::SeqCst);
    }

    pub fn panic_heads(&self, n: u32) {
        self.panic_heads.store(n, Ordering::SeqCst);
    }

    pub fn busy_appends(&self, n: u32) {
        self.busy_appends.store(n, Ordering::SeqCst);
    }

    pub fn fail_flushes(&self, n: u32) {
        self.fail_flushes.store(n, Ordering::SeqCst);
    }

    pub fn busy_flushes(&self, n: u32) {
        self.busy_flushes.store(n, Ordering::SeqCst);
    }

    pub fn panic_flushes(&self, n: u32) {
        self.panic_flushes.store(n, Ordering::SeqCst);
    }
}

impl ActorStore for FaultStore {
    fn append<'a>(
        &'a self,
        addr: &'a Address,
        entry: &'a NewEntry,
    ) -> BoxFuture<'a, Result<ChainHead, StoreFault>> {
        Box::pin(async move {
            if take(&self.busy_appends) {
                return Err(StoreFault::Busy {
                    retry_after: Duration::from_millis(2),
                });
            }
            self.inner.append(addr, entry).await
        })
    }

    fn head<'a>(&'a self, addr: &'a Address) -> BoxFuture<'a, Result<ChainHead, StoreFault>> {
        Box::pin(async move {
            if take(&self.panic_heads) {
                panic!("injected panic in head");
            }
            if take(&self.fail_heads) {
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
            if take(&self.panic_flushes) {
                panic!("injected panic in flush");
            }
            if take(&self.busy_flushes) {
                return Err(StoreFault::Busy {
                    retry_after: Duration::from_millis(2),
                });
            }
            if take(&self.fail_flushes) {
                return Err(StoreFault::failed("h7/internal", Injected));
            }
            self.inner.flush(addr).await
        })
    }

    fn evict(&self, addr: &Address) -> bool {
        self.inner.evict(addr)
    }
}

// ---- gate and notices

pub struct AllowAll;

impl Gate<Body> for AllowAll {
    fn admit(
        &self,
        env: Letter,
        _remote: Option<(u64, [u8; 32])>,
    ) -> Result<Letter, (&'static str, String)> {
        Ok(env)
    }
}

/// Lets everything through and counts what it saw.
#[derive(Default)]
pub struct CountGate {
    pub seen: AtomicU64,
}

impl Gate<Body> for CountGate {
    fn admit(
        &self,
        env: Letter,
        _remote: Option<(u64, [u8; 32])>,
    ) -> Result<Letter, (&'static str, String)> {
        self.seen.fetch_add(1, Ordering::SeqCst);
        Ok(env)
    }
}

#[derive(Default)]
pub struct NoticeLog(Mutex<Vec<Notice>>);

impl NoticeSink for NoticeLog {
    fn notice(&self, n: Notice) {
        self.0.lock().unwrap().push(n);
    }
}

impl NoticeLog {
    pub fn all(&self) -> Vec<Notice> {
        self.0.lock().unwrap().clone()
    }

    pub fn of(&self, code: &str) -> Vec<Notice> {
        self.all().into_iter().filter(|n| n.code == code).collect()
    }

    pub fn count(&self, code: &str) -> usize {
        self.of(code).len()
    }

    /// Waits up to 2 s for at least `n` notices with `code`.
    pub async fn wait_for(&self, code: &str, n: usize) -> bool {
        for _ in 0..400 {
            if self.count(code) >= n {
                return true;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        false
    }
}

// ---- the test behaviour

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
                TestMsg::Fail => return Err(ActorFault::failed("h7/internal", Injected)),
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
                    .map_err(|e| ActorFault::failed("h7/internal", e))?;
                }
            }
            Ok(())
        })
    }
}

pub fn recorder(starts: Arc<AtomicU64>, census: Arc<Census>) -> Arc<dyn Factory> {
    Arc::new(move |_: &Address| {
        Box::new(Recorder::new(starts.clone(), census.clone())) as Box<dyn Behaviour>
    })
}

/// Registers `Recorder` for `h7://t/n/thread/*`; returns its census.
pub fn register_threads(k: &Kernel, starts: Arc<AtomicU64>) -> Arc<Census> {
    let census = Arc::new(Census::default());
    k.register(
        "h7://t/n/thread/*".parse().unwrap(),
        recorder(starts, census.clone()),
    );
    census
}

pub struct Fx {
    pub kernel: Kernel,
    pub notices: Arc<NoticeLog>,
    pub starts: Arc<AtomicU64>,
    pub census: Arc<Census>,
}

pub fn start_with(mailbox: usize, policy: RestartPolicy, store: Arc<dyn ActorStore>) -> Fx {
    start_gated(mailbox, policy, store, Arc::new(AllowAll))
}

pub fn start_gated(
    mailbox: usize,
    policy: RestartPolicy,
    store: Arc<dyn ActorStore>,
    gate: Arc<dyn Gate<Body>>,
) -> Fx {
    let notices = Arc::new(NoticeLog::default());
    let cfg = KernelConfig::new(store, gate)
        .with_mailbox(mailbox)
        .with_policy(policy)
        .with_notices(notices.clone());
    let kernel = Kernel::start(cfg).unwrap();
    let starts = Arc::new(AtomicU64::new(0));
    let census = register_threads(&kernel, starts.clone());
    Fx {
        kernel,
        notices,
        starts,
        census,
    }
}

pub fn start(mailbox: usize) -> (Fx, Arc<MemStore>) {
    let store = Arc::new(MemStore::new());
    (
        start_with(mailbox, RestartPolicy::default(), store.clone()),
        store,
    )
}

// ---- letters

pub fn call(to: &Address, msg: TestMsg) -> Letter {
    Envelope::new(Kind::Call, client(), to.clone(), Body::local(msg))
}

pub fn send(k: &Kernel, to: &Address, msg: TestMsg) -> Result<(), SendError> {
    k.router().send(call(to, msg))
}

/// Sends, waiting out busy answers (up to 2 s).
pub async fn send_retry(k: &Kernel, letter: Letter) {
    let mut letter = letter;
    for _ in 0..2_000 {
        match k.router().send(letter) {
            Ok(()) => return,
            Err(SendError::Busy {
                retry_after,
                letter: back,
            }) => {
                letter = *back;
                tokio::time::sleep(retry_after.min(Duration::from_millis(5))).await;
            }
            Err(e) => panic!("send failed: {e}"),
        }
    }
    panic!("still busy after 2 s");
}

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

pub async fn append_ok(k: &Kernel, to: &Address, text: &str) -> u64 {
    let (tx, rx) = oneshot::channel();
    send_retry(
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
    send(k, to, TestMsg::Hold(sem.clone())).unwrap();
    sem
}
