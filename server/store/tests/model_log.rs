//! Model-based property test of `LogStore`: random op sequences over three
//! threads run against the real store and an in-memory model, checked after
//! every op. A hand-rolled state machine (no extra crates): proptest makes a
//! `Vec<Op>`, the runner applies each op to both sides.
//!
//! The sync window is an hour, so only explicit flushes make entries
//! durable. The one other writer is the syncer pass an append that hits
//! `Busy` wakes; on `Busy` the runner waits for that pass (the sync hook
//! signals it), marks every tail durable, flushes the thread as Plan 9
//! does, and retries. That keeps the model exact: every durable head, hook
//! call and counter is predicted, not bounded.
//!
//! Cases: `PROPTEST_CASES` when set (nightly), else 32.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use h7_store::StoreError;
use h7_store::frame::{ChainStart, encode_frame, read_header, scan_file};
use h7_store::kernel::{Address, Bytes, Hash, LogEntry, MsgId, genesis_hash};
use h7_store::log::{LogOptions, LogStore, NewEntry, SyncedHead};
use proptest::prelude::*;
use proptest::test_runner::{Config, TestCaseError, TestError, TestRunner};
use tokio::sync::Notify;

const THREADS: usize = 3;
const WINDOW: Duration = Duration::from_secs(3600);

#[derive(Clone, Debug)]
enum Op {
    Append {
        t: usize,
        payload: Vec<u8>,
        taint: u32,
        with_cause: bool,
    },
    Flush {
        t: usize,
    },
    FlushAll,
    Evict {
        t: usize,
    },
    Head {
        t: usize,
    },
    DurableHead {
        t: usize,
    },
    Verify {
        t: usize,
    },
    /// `flush_all`, drop, open the same directory.
    ReopenClean,
    /// Drop without flushing, open the same directory.
    ReopenDirty,
}

#[derive(Clone, Debug)]
struct Case {
    max_tail_bytes: usize,
    checkpoint_every: u64,
    ops: Vec<Op>,
}

fn op() -> impl Strategy<Value = Op> {
    let t = 0..THREADS;
    prop_oneof![
        8 => (
            t.clone(),
            proptest::collection::vec(any::<u8>(), 0..64),
            prop_oneof![3 => 0u32..4, 1 => any::<u32>()],
            any::<bool>(),
        )
            .prop_map(|(t, payload, taint, with_cause)| Op::Append {
                t,
                payload,
                taint,
                with_cause,
            }),
        2 => t.clone().prop_map(|t| Op::Flush { t }),
        1 => Just(Op::FlushAll),
        2 => t.clone().prop_map(|t| Op::Evict { t }),
        1 => t.clone().prop_map(|t| Op::Head { t }),
        1 => t.clone().prop_map(|t| Op::DurableHead { t }),
        1 => t.prop_map(|t| Op::Verify { t }),
        1 => Just(Op::ReopenClean),
        1 => Just(Op::ReopenDirty),
    ]
}

fn case() -> impl Strategy<Value = Case> {
    (
        256usize..=4096,
        1u64..=8,
        proptest::collection::vec(op(), 1..60),
    )
        .prop_map(|(max_tail_bytes, checkpoint_every, ops)| Case {
            max_tail_bytes,
            checkpoint_every,
            ops,
        })
}

fn addr(t: usize) -> Address {
    format!("h7://you/laptop/thread/{t}").parse().unwrap()
}

fn actor() -> Address {
    "h7://you/laptop/user/1".parse().unwrap()
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// One appended entry as the model knows it.
#[derive(Clone, Debug)]
struct MEntry {
    seq: u64,
    hash: Hash,
    /// The frame length the store counts against `max_tail_bytes`.
    frame_len: usize,
    new: NewEntry,
}

#[derive(Default)]
struct MThread {
    entries: Vec<MEntry>,
    /// Entries `..durable` are on disk.
    durable: usize,
    /// In the store's thread map (touched since open or the last evict).
    loaded: bool,
}

impl MThread {
    fn point(&self, a: &Address, n: usize) -> (u64, Hash) {
        match n {
            0 => (0, genesis_hash(a)),
            n => (self.entries[n - 1].seq, self.entries[n - 1].hash),
        }
    }

    fn head(&self, a: &Address) -> (u64, Hash) {
        self.point(a, self.entries.len())
    }

    fn durable_head(&self, a: &Address) -> (u64, Hash) {
        self.point(a, self.durable)
    }

    fn tail_bytes(&self) -> usize {
        self.entries[self.durable..]
            .iter()
            .map(|e| e.frame_len)
            .sum()
    }

    fn has_tail(&self) -> bool {
        self.durable < self.entries.len()
    }
}

type R = Result<(), String>;

macro_rules! ensure {
    ($c:expr, $($m:tt)+) => {
        if !$c {
            return Err(format!($($m)+));
        }
    };
}

struct Run {
    dir: tempfile::TempDir,
    opts: LogOptions,
    store: Option<LogStore>,
    /// Heads the sync hook got since the runner last looked.
    hooked: Arc<Mutex<Vec<SyncedHead>>>,
    hook_calls: Arc<AtomicU64>,
    /// Signalled on every sync hook call.
    hook_ran: Arc<Notify>,
    addrs: Vec<Address>,
    model: Vec<MThread>,
    /// Expected `checkpoint_loads()` of the current store.
    cp_loads: u64,
    /// Busy errors seen (for the summary line).
    busy: u64,
}

impl Run {
    fn new(case: &Case) -> Result<Self, String> {
        let mut run = Run {
            dir: tempfile::tempdir().map_err(|e| e.to_string())?,
            opts: LogOptions {
                sync_window: WINDOW,
                max_tail_bytes: case.max_tail_bytes,
                checkpoint_every: case.checkpoint_every,
            },
            store: None,
            hooked: Arc::default(),
            hook_calls: Arc::default(),
            hook_ran: Arc::default(),
            addrs: (0..THREADS).map(addr).collect(),
            model: (0..THREADS).map(|_| MThread::default()).collect(),
            cp_loads: 0,
            busy: 0,
        };
        run.open()?;
        Ok(run)
    }

    fn open(&mut self) -> R {
        let s = LogStore::open(self.dir.path(), self.opts).map_err(|e| format!("open: {e}"))?;
        let (sink, calls, ran) = (
            self.hooked.clone(),
            self.hook_calls.clone(),
            self.hook_ran.clone(),
        );
        s.set_sync_hook(Arc::new(move |heads: &[SyncedHead]| {
            sink.lock().unwrap().extend_from_slice(heads);
            calls.fetch_add(1, Ordering::SeqCst);
            ran.notify_one();
        }));
        self.store = Some(s);
        self.cp_loads = 0;
        for m in &mut self.model {
            m.loaded = false;
        }
        Ok(())
    }

    fn s(&self) -> &LogStore {
        self.store.as_ref().expect("store is open")
    }

    /// The store loads thread `t` now (first touch since open or evict):
    /// it starts at a checkpoint iff one exists below the durable head.
    fn touch(&mut self, t: usize) {
        let every = self.opts.checkpoint_every;
        let m = &mut self.model[t];
        if !m.loaded {
            m.loaded = true;
            if m.durable as u64 > every {
                self.cp_loads += 1;
            }
        }
    }

    /// Whether a read of `t` (head, durable_head, verify) loads it: it is
    /// loaded already, or its log file exists.
    fn read_touch(&mut self, t: usize) {
        if self.model[t].loaded || self.model[t].durable > 0 {
            self.touch(t);
        }
    }

    /// Every thread's tail is now on disk; returns the heads a sync of
    /// those tails reports, sorted.
    fn all_durable(&mut self) -> Vec<(String, u64, Hash)> {
        let mut heads = Vec::new();
        for (i, m) in self.model.iter_mut().enumerate() {
            if m.has_tail() {
                let (seq, hash) = m.head(&self.addrs[i]);
                heads.push((self.addrs[i].to_string(), seq, hash));
                m.durable = m.entries.len();
            }
        }
        heads.sort();
        heads
    }

    fn take_hooked(&self) -> Vec<(String, u64, Hash)> {
        let mut got: Vec<_> = std::mem::take(&mut *self.hooked.lock().unwrap())
            .into_iter()
            .map(|h| (h.address.to_string(), h.seq, h.hash))
            .collect();
        got.sort();
        got
    }

    fn expect_hooked(&self, want: &[(String, u64, Hash)], what: &str) -> R {
        let got = self.take_hooked();
        ensure!(
            got == want,
            "{what}: sync hook got {got:?}, model expects {want:?}"
        );
        Ok(())
    }

    /// The frame length of the entry the store builds for `new` (only
    /// `time_ms` differs, and its encoded width is the same within years).
    fn frame_len(&self, t: usize, new: &NewEntry) -> Result<usize, String> {
        let (seq, prev_hash) = self.model[t].head(&self.addrs[t]);
        let e = LogEntry {
            seq: seq + 1,
            prev_hash,
            time_ms: now_ms(),
            cause: new.cause,
            actor: new.actor.clone(),
            kind: new.kind.clone(),
            taint: new.taint,
            payload: new.payload.clone(),
        };
        encode_frame(&e)
            .map(|(f, _)| f.len())
            .map_err(|e| format!("encode_frame: {e}"))
    }

    async fn append(&mut self, t: usize, new: NewEntry) -> R {
        let a = self.addrs[t].clone();
        self.touch(t);
        let len = self.frame_len(t, &new)?;
        let m = &self.model[t];
        let busy_due = m.has_tail() && m.tail_bytes() + len > self.opts.max_tail_bytes;
        let want_seq = m.entries.len() as u64 + 1;
        let calls_before = self.hook_calls.load(Ordering::SeqCst);
        let got = match self.s().append(&a, new.clone()).await {
            Ok(got) => {
                ensure!(
                    !busy_due,
                    "append to {a} took {len} bytes onto a {}-byte tail past max {} without Busy",
                    m.tail_bytes(),
                    self.opts.max_tail_bytes
                );
                got
            }
            Err(StoreError::Busy { retry_after }) => {
                ensure!(
                    busy_due,
                    "Busy on {a} with tail {} bytes + {len} <= max {} (or empty tail)",
                    m.tail_bytes(),
                    self.opts.max_tail_bytes
                );
                ensure!(
                    retry_after == WINDOW,
                    "Busy retry_after {retry_after:?}, want the sync window {WINDOW:?}"
                );
                self.busy += 1;
                // Busy wakes the syncer: it syncs every dirty thread, then
                // reports through the hook, which signals `hook_ran`. A
                // permit left by an earlier hook call only costs one more
                // look at the count.
                while self.hook_calls.load(Ordering::SeqCst) == calls_before {
                    self.hook_ran.notified().await;
                }
                let want = self.all_durable();
                self.expect_hooked(&want, "syncer pass after Busy")?;
                // Plan 9: flush, then retry (the tail is already empty).
                self.s()
                    .flush(&a)
                    .await
                    .map_err(|e| format!("flush after Busy: {e}"))?;
                self.expect_hooked(&[], "flush of an empty tail")?;
                self.s()
                    .append(&a, new.clone())
                    .await
                    .map_err(|e| format!("retry after Busy on {a}: {e}"))?
            }
            Err(e) => return Err(format!("append to {a}: {e}")),
        };
        ensure!(
            got.seq == want_seq,
            "append to {a} returned #{}, model expects #{want_seq}",
            got.seq
        );
        self.model[t].entries.push(MEntry {
            seq: got.seq,
            hash: got.hash,
            frame_len: len,
            new,
        });
        Ok(())
    }

    /// The thread's log file holds exactly the model's durable entries.
    fn check_file(&self, t: usize) -> R {
        let (a, m) = (&self.addrs[t], &self.model[t]);
        let path = self.s().path_for(a);
        if m.durable == 0 {
            ensure!(!path.exists(), "{a} has a log file but no durable entry");
            return Ok(());
        }
        let header = read_header(&path)
            .map_err(|e| format!("header of {a}: {e}"))?
            .ok_or_else(|| format!("{a}: log has no header"))?;
        ensure!(
            header.address == a.to_string(),
            "{a}: header names {}",
            header.address
        );
        let scan = scan_file(
            &path,
            header.len,
            None,
            ChainStart::genesis(a),
            Some(0),
            usize::MAX,
        )
        .map_err(|e| format!("scan of {a}: {e}"))?;
        ensure!(!scan.torn, "{a}: torn tail on a clean file");
        ensure!(
            scan.entries.len() == m.durable,
            "{a}: file holds {} entries, model has {} durable",
            scan.entries.len(),
            m.durable
        );
        let mut prev = genesis_hash(a);
        for (s, e) in scan.entries.iter().zip(&m.entries) {
            let got = &s.entry;
            ensure!(
                got.seq == e.seq
                    && s.hash == e.hash
                    && got.prev_hash == prev
                    && got.actor == e.new.actor
                    && got.kind == e.new.kind
                    && got.cause == e.new.cause
                    && got.taint == e.new.taint
                    && got.payload == e.new.payload,
                "{a}: stored #{} differs from the model: {got:?} vs {e:?}",
                got.seq
            );
            prev = s.hash;
        }
        Ok(())
    }

    /// Counters and thread map after every op.
    fn check_invariants(&self, op: &Op) -> R {
        let s = self.s();
        ensure!(
            s.sync_errors() == 0,
            "after {op:?}: sync_errors {} ({:?})",
            s.sync_errors(),
            s.last_sync_error()
        );
        ensure!(
            s.bad_logs() == 0,
            "after {op:?}: bad_logs {} ({:?})",
            s.bad_logs(),
            s.last_bad_log()
        );
        ensure!(
            s.idx_errors() == 0,
            "after {op:?}: idx_errors {}",
            s.idx_errors()
        );
        ensure!(
            s.torn_tails() == 0,
            "after {op:?}: torn_tails {}",
            s.torn_tails()
        );
        ensure!(
            s.checkpoint_loads() == self.cp_loads,
            "after {op:?}: checkpoint_loads {}, model expects {}",
            s.checkpoint_loads(),
            self.cp_loads
        );
        let loaded = self.model.iter().filter(|m| m.loaded).count();
        ensure!(
            s.loaded_threads() == loaded,
            "after {op:?}: {} loaded threads, model expects {loaded}",
            s.loaded_threads()
        );
        self.expect_hooked(&[], &format!("after {op:?} (no sync expected)"))
    }

    async fn heads_match(&mut self, what: &str) -> R {
        for t in 0..THREADS {
            self.read_touch(t);
            let a = &self.addrs[t];
            let got = self.s().head(a).await.map_err(|e| format!("head: {e}"))?;
            let want = self.model[t].head(a);
            ensure!(
                got == want,
                "{what}: head of {a} is {got:?}, model {want:?}"
            );
            let got = self
                .s()
                .durable_head(a)
                .await
                .map_err(|e| format!("durable_head: {e}"))?;
            ensure!(
                got == want,
                "{what}: durable head of {a} is {got:?}, model {want:?}"
            );
        }
        Ok(())
    }

    async fn step(&mut self, op: &Op) -> R {
        match op {
            Op::Append {
                t,
                payload,
                taint,
                with_cause,
            } => {
                let mut new =
                    NewEntry::new(actor(), "user", Bytes::from(payload.clone())).with_taint(*taint);
                if *with_cause {
                    let n = self.model[*t].entries.len() as u8;
                    new = new.caused_by(MsgId::from_bytes([n.wrapping_add(1); 16]));
                }
                self.append(*t, new).await?;
            }
            Op::Flush { t } => {
                let a = self.addrs[*t].clone();
                self.s()
                    .flush(&a)
                    .await
                    .map_err(|e| format!("flush {a}: {e}"))?;
                let m = &mut self.model[*t];
                let mut want = Vec::new();
                if m.has_tail() {
                    let (seq, hash) = m.head(&a);
                    want.push((a.to_string(), seq, hash));
                    m.durable = m.entries.len();
                }
                self.expect_hooked(&want, &format!("flush {a}"))?;
                self.read_touch(*t);
                let got = self.s().durable_head(&a).await.map_err(|e| e.to_string())?;
                let want = self.model[*t].durable_head(&a);
                ensure!(
                    got == want,
                    "after flush, durable head of {a} {got:?} != {want:?}"
                );
            }
            Op::FlushAll => {
                self.s()
                    .flush_all()
                    .await
                    .map_err(|e| format!("flush_all: {e}"))?;
                let want = self.all_durable();
                self.expect_hooked(&want, "flush_all")?;
            }
            Op::Evict { t } => {
                let a = &self.addrs[*t];
                let m = &self.model[*t];
                let want = m.loaded && !m.has_tail();
                let got = self.s().evict(a);
                ensure!(
                    got == want,
                    "evict {a} returned {got}, model expects {want} (loaded {}, tail {})",
                    m.loaded,
                    m.has_tail()
                );
                if got {
                    self.model[*t].loaded = false;
                }
            }
            Op::Head { t } => {
                self.read_touch(*t);
                let a = &self.addrs[*t];
                let got = self.s().head(a).await.map_err(|e| format!("head: {e}"))?;
                let want = self.model[*t].head(a);
                ensure!(got == want, "head of {a} is {got:?}, model {want:?}");
            }
            Op::DurableHead { t } => {
                self.read_touch(*t);
                let a = &self.addrs[*t];
                let got = self
                    .s()
                    .durable_head(a)
                    .await
                    .map_err(|e| format!("durable_head: {e}"))?;
                let want = self.model[*t].durable_head(a);
                ensure!(
                    got == want,
                    "durable head of {a} is {got:?}, model {want:?}"
                );
            }
            Op::Verify { t } => {
                self.read_touch(*t);
                let a = &self.addrs[*t];
                let got = self
                    .s()
                    .verify(a)
                    .await
                    .map_err(|e| format!("verify {a}: {e}"))?;
                // verify checks the file and the tail; it returns the head.
                let want = self.model[*t].head(a);
                ensure!(got == want, "verify of {a} is {got:?}, model head {want:?}");
                self.check_file(*t)?;
            }
            Op::ReopenClean => {
                self.s()
                    .flush_all()
                    .await
                    .map_err(|e| format!("flush_all: {e}"))?;
                let want = self.all_durable();
                self.expect_hooked(&want, "flush_all before reopen")?;
                self.store = None;
                self.open()?;
                let mut got: Vec<_> = self
                    .s()
                    .disk_heads()
                    .map_err(|e| format!("disk_heads: {e}"))?
                    .into_iter()
                    .map(|h| (h.address.to_string(), h.seq, h.hash))
                    .collect();
                got.sort();
                let mut want: Vec<_> = (0..THREADS)
                    .filter(|&t| !self.model[t].entries.is_empty())
                    .map(|t| {
                        let (seq, hash) = self.model[t].head(&self.addrs[t]);
                        (self.addrs[t].to_string(), seq, hash)
                    })
                    .collect();
                want.sort();
                ensure!(got == want, "disk_heads {got:?}, model {want:?}");
                for t in 0..THREADS {
                    self.check_file(t)?;
                }
                self.heads_match("after clean reopen").await?;
            }
            Op::ReopenDirty => {
                self.store = None;
                self.open()?;
                for t in 0..THREADS {
                    let a = self.addrs[t].clone();
                    self.read_touch(t);
                    let (seq, hash) = self.s().head(&a).await.map_err(|e| format!("head: {e}"))?;
                    let m = &self.model[t];
                    let n = seq as usize;
                    ensure!(
                        n >= m.durable && n <= m.entries.len(),
                        "after dirty reopen {a} is at #{seq}, outside [{}, {}]",
                        m.durable,
                        m.entries.len()
                    );
                    ensure!(
                        (seq, hash) == m.point(&a, n),
                        "after dirty reopen {a} #{seq} has hash {hash:?}, model {:?}",
                        m.point(&a, n).1
                    );
                    // Nothing but explicit flushes and Busy-woken passes
                    // writes, so exactly the durable prefix survives.
                    ensure!(
                        n == m.durable,
                        "after dirty reopen {a} kept #{seq}, but only #{} was durable",
                        m.durable
                    );
                    let m = &mut self.model[t];
                    m.entries.truncate(n);
                    m.durable = n;
                }
                for t in 0..THREADS {
                    self.check_file(t)?;
                }
            }
        }
        self.check_invariants(op)
    }
}

/// Runs one case on its own runtime; returns the Busy count.
fn run_case(case: &Case) -> Result<u64, String> {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .map_err(|e| e.to_string())?;
    rt.block_on(async {
        let mut run = Run::new(case)?;
        for (i, op) in case.ops.iter().enumerate() {
            run.step(op)
                .await
                .map_err(|e| format!("op {i} {op:?}: {e}"))?;
        }
        Ok::<u64, String>(run.busy)
    })
}

/// Layer-1 case count: `PROPTEST_CASES` when set (nightly sets 20000), else `n`.
fn cases(n: u32) -> u32 {
    std::env::var("PROPTEST_CASES")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(n)
}

#[test]
fn log_store_matches_its_model() {
    let mut runner = TestRunner::new(Config {
        failure_persistence: None,
        ..Config::with_cases(cases(32))
    });
    let n = runner.config().cases;
    let busy = Arc::new(AtomicU64::new(0));
    let ran = Arc::new(AtomicU64::new(0));
    let (b, r) = (busy.clone(), ran.clone());
    let result = runner.run(&case(), move |case| {
        let got = run_case(&case).map_err(TestCaseError::fail)?;
        b.fetch_add(got, Ordering::Relaxed);
        r.fetch_add(1, Ordering::Relaxed);
        Ok(())
    });
    match result {
        Ok(()) => println!(
            "log model: {n} cases passed ({} runs, {} Busy retries)",
            ran.load(Ordering::Relaxed),
            busy.load(Ordering::Relaxed)
        ),
        Err(TestError::Fail(why, case)) => {
            panic!("log model failed: {why}\nshrunk case: {case:#?}")
        }
        Err(e) => panic!("log model: {e}"),
    }
}
