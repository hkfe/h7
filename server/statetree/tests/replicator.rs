#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support;

use std::sync::Arc;
use std::time::Duration;

use h7_kernel::{Address, LogEntry};
use h7_statetree::derive::{DeriveError, Deriver, Derivers, Tx, child};
use h7_statetree::image::Mark;
use h7_statetree::replicator::{Replicator, ReplicatorConfig};
use h7_statetree::source::{EntrySource, MemSource, Page};
use h7_statetree::traits::TreeRead;
use h7_statetree::{TreeError, Value};
use support::*;

/// status: payload is the status text. agent: payload is an agent id.
/// agent_done: removes that agent. usage: 8 bytes LE tokens. bad: always fails.
/// panic: panics (a deriver bug).
struct Test;
impl Deriver for Test {
    fn kinds(&self) -> &'static [&'static str] {
        &["status", "agent", "agent_done", "usage", "bad", "panic"]
    }
    fn rules(&self) -> u32 {
        1
    }
    fn derive(&self, thread: &Address, e: &LogEntry, tx: &mut Tx<'_>) -> Result<(), DeriveError> {
        let text = || String::from_utf8_lossy(&e.payload).into_owned();
        match e.kind.as_str() {
            "status" => tx.set(thread, "status", text()),
            "agent" => tx.set(&child(thread, "agent", &text())?, "status", "running"),
            "agent_done" => tx.remove(&child(thread, "agent", &text())?),
            "usage" => {
                let n: [u8; 8] = e.payload[..].try_into().map_err(|_| DeriveError::Payload {
                    kind: e.kind.clone(),
                    why: "8 bytes".into(),
                })?;
                tx.add(thread, "tokens", i64::from_le_bytes(n));
            }
            "panic" => panic!("a deriver bug"),
            _ => {
                return Err(DeriveError::Payload {
                    kind: e.kind.clone(),
                    why: "bad on purpose".into(),
                });
            }
        }
        Ok(())
    }
}

const T1: &str = "h7://you/laptop/thread/1";

fn setup(page: usize) -> (Arc<MemSource>, Replicator) {
    let src = MemSource::new();
    let mut d = Derivers::new();
    d.add(Arc::new(Test));
    let cfg = ReplicatorConfig {
        page,
        ..ReplicatorConfig::default()
    };
    let rep = Replicator::new(types(), d, src.clone(), cfg);
    (src, rep)
}

#[tokio::test]
async fn appended_threads_are_derived_and_positioned() {
    let (src, rep) = setup(256);
    let t = a(T1);
    src.append(&t, "status", "running", 1);
    let m = src.append(&t, "usage", 7i64.to_le_bytes().to_vec(), 2);
    rep.appended(&t);
    rep.drain().await.unwrap();
    let tree = rep.read();
    assert_eq!(tree.get(&t, "status"), Some(&Value::from("running")));
    assert_eq!(tree.get(&t, "tokens"), Some(&Value::U64(7)));
    assert_eq!(tree.position(&t), Some(m));
    drop(tree);
    assert_eq!(rep.stats().applied, 2);
}

#[tokio::test]
async fn catch_up_goes_page_by_page_and_never_repeats() {
    let (src, rep) = setup(2);
    let t = a(T1);
    for _ in 0..5 {
        src.append(&t, "usage", 1i64.to_le_bytes().to_vec(), 1);
    }
    rep.appended(&t);
    rep.appended(&t);
    rep.drain().await.unwrap();
    rep.appended(&t);
    rep.drain().await.unwrap();
    assert_eq!(rep.read().get(&t, "tokens"), Some(&Value::U64(5)));
    assert_eq!(rep.stats().applied, 5);
}

#[tokio::test]
async fn a_fork_drops_the_thread_and_replays_it() {
    let (src, rep) = setup(256);
    let t = a(T1);
    src.append(&t, "status", "running", 1);
    src.append(&t, "agent", "7", 2);
    rep.appended(&t);
    rep.drain().await.unwrap();
    src.truncate(&t, 1);
    src.append(&t, "agent", "8", 3);
    rep.appended(&t);
    rep.drain().await.unwrap();
    let tree = rep.read();
    assert_eq!(rep.stats().forks, 1);
    assert_eq!(tree.get(&t, "status"), Some(&Value::from("running")));
    assert!(
        !tree.exists(&a(&format!("{T1}/agent/7"))),
        "only the old chain made it: removed, no ghost"
    );
    assert_eq!(
        tree.get(&a(&format!("{T1}/agent/8")), "status"),
        Some(&Value::from("running"))
    );
    assert_eq!(tree.position(&t).unwrap().seq, 2);
}

#[tokio::test]
async fn removals_come_from_the_log() {
    let (src, rep) = setup(256);
    let t = a(T1);
    src.append(&t, "agent", "7", 1);
    src.append(&t, "agent_done", "7", 2);
    rep.appended(&t);
    rep.drain().await.unwrap();
    assert!(!rep.read().exists(&a(&format!("{T1}/agent/7"))));
}

#[tokio::test]
async fn deriver_errors_are_counted_and_skipped() {
    let (src, rep) = setup(256);
    let t = a(T1);
    src.append(&t, "bad", "x", 1);
    let m = src.append(&t, "status", "idle", 2);
    rep.appended(&t);
    rep.drain().await.unwrap();
    let s = rep.stats();
    assert_eq!(s.errors, 1);
    assert!(s.last_error.unwrap().contains("bad on purpose"));
    assert_eq!(rep.read().position(&t), Some(m));
    assert_eq!(rep.read().get(&t, "status"), Some(&Value::from("idle")));
}

#[tokio::test]
async fn only_ephemeral_nodes_take_ephemeral_writes() {
    let (_src, rep) = setup(256);
    let me = a("h7://you/laptop/client/tui-1");
    let mut changed = rep.subscribe();
    rep.set_ephemeral(&me, "typing", Value::Bool(true)).unwrap();
    assert!(changed.has_changed().unwrap());
    changed.borrow_and_update();
    assert_eq!(
        rep.set_ephemeral(&a(T1), "status", "x".into()),
        Err(TreeError::NotEphemeral(T1.into()))
    );
    assert_eq!(rep.remove_ephemeral(&me).unwrap().len(), 1);
    assert!(rep.remove_ephemeral(&a(T1)).is_err());
    assert!(changed.has_changed().unwrap());
}

#[tokio::test(start_paused = true)]
async fn the_pump_follows_appends_in_the_background() {
    let (src, rep) = setup(256);
    let pump = rep.spawn();
    let mut changed = rep.subscribe();
    let t = a(T1);
    let mut appends = rep.log_signal(&t);
    let mut other = rep.log_signal(&a("h7://you/laptop/thread/2"));
    src.append(&t, "status", "running", 1);
    rep.appended(&t);
    assert!(appends.has_changed().unwrap());
    assert!(
        !other.has_changed().unwrap(),
        "only the appended thread's signal moves"
    );
    appends.borrow_and_update();
    other.borrow_and_update();
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            changed.changed().await.unwrap();
            if rep.read().get(&t, "status").is_some() {
                break;
            }
        }
    })
    .await
    .unwrap();
    pump.abort();
}

/// Yields before every answer, so two catch-ups of one thread interleave.
struct Yielding(Arc<MemSource>);
impl EntrySource for Yielding {
    fn catch_up<'a>(
        &'a self,
        thread: &'a Address,
        have: Mark,
        max: usize,
    ) -> h7_statetree::traits::BoxFuture<'a, Result<Page, TreeError>> {
        Box::pin(async move {
            tokio::task::yield_now().await;
            self.0.catch_up(thread, have, max).await
        })
    }
    fn head<'a>(
        &'a self,
        thread: &'a Address,
    ) -> h7_statetree::traits::BoxFuture<'a, Result<Mark, TreeError>> {
        self.0.head(thread)
    }
}

#[tokio::test]
async fn one_thread_is_caught_up_by_one_run_at_a_time() {
    let src = MemSource::new();
    let t = a(T1);
    for _ in 0..20 {
        src.append(&t, "usage", 1i64.to_le_bytes().to_vec(), 1);
    }
    let mut d = Derivers::new();
    d.add(Arc::new(Test));
    let cfg = ReplicatorConfig {
        page: 1,
        ..ReplicatorConfig::default()
    };
    let rep = Replicator::new(types(), d, Arc::new(Yielding(src.clone())), cfg);
    let (x, y) = tokio::join!(rep.catch_up_thread(&t), rep.catch_up_thread(&t));
    assert_eq!(x.unwrap() + y.unwrap(), 20, "the second run stood aside");
    rep.drain().await.unwrap();
    assert_eq!(rep.stats().forks, 0, "never mistaken for a fork");
    assert_eq!(rep.read().get(&t, "tokens"), Some(&Value::U64(20)));
}

#[tokio::test]
async fn a_panicking_deriver_skips_its_entry_only() {
    let (src, rep) = setup(256);
    let t = a(T1);
    src.append(&t, "usage", 2i64.to_le_bytes().to_vec(), 1);
    src.append(&t, "panic", "x", 2);
    let m = src.append(&t, "usage", 3i64.to_le_bytes().to_vec(), 3);
    rep.appended(&t);
    rep.drain().await.unwrap();
    assert_eq!(
        rep.read().get(&t, "tokens"),
        Some(&Value::U64(5)),
        "nothing applied twice"
    );
    assert_eq!(rep.read().position(&t), Some(m));
    assert!(rep.stats().last_error.unwrap().contains("panicked"));
}

/// Fails the first `fails` reads, then answers like the inner source.
struct Flaky(Arc<MemSource>, std::sync::atomic::AtomicU32);
impl EntrySource for Flaky {
    fn catch_up<'a>(
        &'a self,
        thread: &'a Address,
        have: Mark,
        max: usize,
    ) -> h7_statetree::traits::BoxFuture<'a, Result<Page, TreeError>> {
        use std::sync::atomic::Ordering;
        if self.1.load(Ordering::SeqCst) > 0 {
            self.1.fetch_sub(1, Ordering::SeqCst);
            return Box::pin(async { Err(TreeError::Source("disk busy".into())) });
        }
        self.0.catch_up(thread, have, max)
    }
    fn head<'a>(
        &'a self,
        thread: &'a Address,
    ) -> h7_statetree::traits::BoxFuture<'a, Result<Mark, TreeError>> {
        self.0.head(thread)
    }
}

#[tokio::test(start_paused = true)]
async fn a_failing_source_is_retried_without_a_new_append() {
    let src = MemSource::new();
    let t = a(T1);
    src.append(&t, "status", "running", 1);
    let mut d = Derivers::new();
    d.add(Arc::new(Test));
    let cfg = ReplicatorConfig {
        retry_min: Duration::from_millis(10),
        retry_max: Duration::from_millis(40),
        ..ReplicatorConfig::default()
    };
    let rep = Replicator::new(
        types(),
        d,
        Arc::new(Flaky(src.clone(), std::sync::atomic::AtomicU32::new(3))),
        cfg,
    );
    let pump = rep.spawn();
    rep.appended(&t);
    tokio::time::timeout(Duration::from_secs(5), async {
        while rep.read().get(&t, "status").is_none() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    let s = rep.stats();
    assert!(s.retries >= 3 && s.errors >= 3, "{s:?}");
    pump.abort();
}

#[derive(Default)]
struct Seen(std::sync::Mutex<Vec<&'static str>>);
impl h7_statetree::replicator::NoticeSink for Seen {
    fn notice(&self, code: &'static str, _message: String) {
        self.0.lock().unwrap().push(code);
    }
}

#[tokio::test(start_paused = true)]
async fn supervise_restarts_a_panicking_task_with_a_notice() {
    use std::sync::atomic::{AtomicU32, Ordering};
    let seen = Arc::new(Seen::default());
    let runs = Arc::new(AtomicU32::new(0));
    let r = runs.clone();
    let h = h7_statetree::replicator::supervise(
        "test task",
        "h7/tree_stopped",
        seen.clone(),
        move || {
            let r = r.clone();
            async move {
                if r.fetch_add(1, Ordering::SeqCst) == 0 {
                    panic!("first run fails");
                }
            }
        },
    );
    tokio::time::timeout(Duration::from_secs(5), h)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(runs.load(Ordering::SeqCst), 2);
    assert_eq!(*seen.0.lock().unwrap(), vec!["h7/tree_stopped"]);
}

#[tokio::test]
async fn mem_source_catch_up_matches_the_store_contract() {
    let src = MemSource::new();
    let t = a(T1);
    let m1 = src.append(&t, "status", "a", 1);
    let m2 = src.append(&t, "status", "b", 2);
    match src.catch_up(&t, Mark::genesis(&t), 10).await.unwrap() {
        Page::Entries { entries, more } => {
            assert_eq!(entries.len(), 2);
            assert!(!more);
            assert_eq!(entries[1].hash, m2.hash);
            assert_eq!(entries[1].entry.prev_hash, m1.hash);
        }
        other => panic!("{other:?}"),
    }
    assert!(matches!(
        src.catch_up(&t, m1, 1).await.unwrap(),
        Page::Entries { more: false, .. }
    ));
    assert!(matches!(
        src.catch_up(
            &t,
            Mark {
                seq: 1,
                hash: m2.hash
            },
            10
        )
        .await
        .unwrap(),
        Page::Fork { seq: 1 }
    ));
    assert!(matches!(
        src.catch_up(
            &t,
            Mark {
                seq: 9,
                hash: m2.hash
            },
            10
        )
        .await
        .unwrap(),
        Page::Ahead { head: 2 }
    ));
    assert_eq!(src.head(&t).await.unwrap(), m2);
    assert_eq!(
        src.head(&a("h7://you/laptop/thread/9")).await.unwrap(),
        Mark::genesis(&a("h7://you/laptop/thread/9"))
    );
}

#[derive(Clone, Copy)]
enum Mode {
    Panic,
    Fail,
    Hang,
}

/// Misbehaves (by `mode`) on the first `bad` reads, then answers like the
/// inner source. Counts every read.
struct Bad {
    inner: Arc<MemSource>,
    mode: Mode,
    bad: u32,
    calls: std::sync::atomic::AtomicU32,
}
impl Bad {
    fn calls(&self) -> u32 {
        self.calls.load(std::sync::atomic::Ordering::SeqCst)
    }
}
impl EntrySource for Bad {
    fn catch_up<'a>(
        &'a self,
        thread: &'a Address,
        have: Mark,
        max: usize,
    ) -> h7_statetree::traits::BoxFuture<'a, Result<Page, TreeError>> {
        let n = self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        if n < self.bad {
            match self.mode {
                Mode::Panic => panic!("a source bug"),
                Mode::Fail => {
                    return Box::pin(async { Err(TreeError::Source("disk busy".into())) });
                }
                Mode::Hang => return Box::pin(std::future::pending::<Result<Page, TreeError>>()),
            }
        }
        self.inner.catch_up(thread, have, max)
    }
    fn head<'a>(
        &'a self,
        thread: &'a Address,
    ) -> h7_statetree::traits::BoxFuture<'a, Result<Mark, TreeError>> {
        self.inner.head(thread)
    }
}

fn with_bad(mode: Mode, bad: u32, cfg: ReplicatorConfig) -> (Arc<MemSource>, Arc<Bad>, Replicator) {
    let src = MemSource::new();
    let bad = Arc::new(Bad {
        inner: src.clone(),
        mode,
        bad,
        calls: std::sync::atomic::AtomicU32::new(0),
    });
    let mut d = Derivers::new();
    d.add(Arc::new(Test));
    let rep = Replicator::new(types(), d, bad.clone(), cfg);
    (src, bad, rep)
}

fn retries(min_ms: u64, max_ms: u64) -> ReplicatorConfig {
    ReplicatorConfig {
        retry_min: Duration::from_millis(min_ms),
        retry_max: Duration::from_millis(max_ms),
        ..ReplicatorConfig::default()
    }
}

async fn settle() {
    for _ in 0..20 {
        tokio::task::yield_now().await;
    }
}

#[tokio::test(start_paused = true)]
async fn a_run_that_keeps_panicking_backs_off_like_a_failed_read() {
    let (src, bad, rep) = with_bad(Mode::Panic, u32::MAX, retries(10, 10_000));
    let t = a(T1);
    src.append(&t, "status", "running", 1);
    let pump = rep.spawn();
    rep.appended(&t);
    tokio::time::sleep(Duration::from_secs(1)).await;
    // Backoff 10, 20, 40 ... ms: reads at 0, 10, 30, 70, 150, 310, 630 ms.
    // A fixed 10 ms wait would read about 100 times.
    let calls = bad.calls();
    assert!((5..=8).contains(&calls), "{calls} reads in 1 s");
    pump.abort();
}

#[tokio::test(start_paused = true)]
async fn a_panicking_run_leaves_the_thread_to_a_later_drain() {
    let (src, _bad, rep) = with_bad(Mode::Panic, 1, retries(10, 1_000));
    let t = a(T1);
    src.append(&t, "status", "running", 1);
    let r = rep.clone();
    let t2 = t.clone();
    let run = tokio::spawn(async move { r.catch_up_thread(&t2).await }).await;
    assert!(run.unwrap_err().is_panic());
    tokio::time::sleep(Duration::from_millis(10)).await;
    settle().await;
    rep.drain().await.unwrap();
    assert_eq!(rep.read().get(&t, "status"), Some(&Value::from("running")));
    assert_eq!(rep.stats().retries, 1);
}

#[tokio::test(start_paused = true)]
async fn a_failed_catch_up_task_is_not_reported_as_a_deriver_error() {
    let (src, _bad, rep) = with_bad(Mode::Panic, 1, retries(10, 1_000));
    let seen = Arc::new(Seen::default());
    rep.set_notices(seen.clone());
    let t = a(T1);
    src.append(&t, "status", "running", 1);
    let pump = rep.spawn();
    rep.appended(&t);
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(rep.read().get(&t, "status"), Some(&Value::from("running")));
    assert_eq!(*seen.0.lock().unwrap(), vec!["h7/tree_stopped"]);
    pump.abort();
}

#[tokio::test(start_paused = true)]
async fn appends_inside_a_backoff_do_not_read_the_failing_source() {
    let (src, bad, rep) = with_bad(Mode::Fail, u32::MAX, retries(1_000, 10_000));
    let t = a(T1);
    src.append(&t, "status", "running", 1);
    let pump = rep.spawn();
    rep.appended(&t);
    settle().await;
    assert_eq!(bad.calls(), 1);
    for _ in 0..50 {
        rep.appended(&t);
        settle().await;
    }
    assert_eq!(bad.calls(), 1, "appends wait for the backoff");
    tokio::time::sleep(Duration::from_millis(1_001)).await;
    settle().await;
    assert_eq!(bad.calls(), 2, "the retry reads once the backoff ends");
    pump.abort();
}

#[tokio::test(start_paused = true)]
async fn a_cancelled_catch_up_frees_the_thread_without_a_retry() {
    let (src, _bad, rep) = with_bad(Mode::Hang, 1, ReplicatorConfig::default());
    let t = a(T1);
    src.append(&t, "status", "running", 1);
    let cancelled = tokio::time::timeout(Duration::from_millis(1), rep.catch_up_thread(&t)).await;
    assert!(cancelled.is_err());
    assert_eq!(rep.stats().retries, 0);
    assert_eq!(
        rep.catch_up_thread(&t).await.unwrap(),
        1,
        "the thread is free"
    );
}

#[tokio::test(start_paused = true)]
async fn a_zero_retry_config_does_not_spin() {
    let (src, bad, rep) = with_bad(Mode::Fail, 100_000, retries(0, 0));
    let t = a(T1);
    src.append(&t, "status", "running", 1);
    let pump = rep.spawn();
    rep.appended(&t);
    tokio::time::sleep(Duration::from_millis(100)).await;
    let calls = bad.calls();
    assert!(calls <= 200, "{calls} reads in 100 ms");
    pump.abort();
}

#[tokio::test]
async fn a_page_size_of_zero_still_converges() {
    let (src, rep) = setup(0);
    let t = a(T1);
    for _ in 0..3 {
        src.append(&t, "usage", 1i64.to_le_bytes().to_vec(), 1);
    }
    rep.appended(&t);
    rep.drain().await.unwrap();
    assert_eq!(rep.read().get(&t, "tokens"), Some(&Value::U64(3)));
}

/// Reads the tree from inside `notice`, as a server sink may.
#[derive(Default)]
struct Reading {
    rep: std::sync::OnceLock<Replicator>,
    seen: std::sync::atomic::AtomicU32,
}
impl h7_statetree::replicator::NoticeSink for Reading {
    fn notice(&self, _code: &'static str, _message: String) {
        if let Some(rep) = self.rep.get() {
            let _ = rep.read().version();
        }
        self.seen.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    }
}

#[tokio::test]
async fn a_notice_sink_may_read_the_tree() {
    let (src, rep) = setup(256);
    let sink = Arc::new(Reading::default());
    assert!(sink.rep.set(rep.clone()).is_ok());
    rep.set_notices(sink.clone());
    let t = a(T1);
    src.append(&t, "bad", "x", 1);
    rep.appended(&t);
    rep.drain().await.unwrap();
    assert_eq!(sink.seen.load(std::sync::atomic::Ordering::SeqCst), 1);
}

#[tokio::test(start_paused = true)]
async fn aborting_a_supervisor_stops_its_task() {
    let alive = Arc::new(());
    let held = alive.clone();
    let h = h7_statetree::replicator::supervise(
        "test task",
        "h7/tree_stopped",
        Arc::new(Seen::default()),
        move || {
            let held = held.clone();
            async move {
                let _held = held;
                std::future::pending::<()>().await;
            }
        },
    );
    settle().await;
    assert_eq!(Arc::strong_count(&alive), 3, "test, closure and task");
    h.abort();
    assert!(h.await.unwrap_err().is_cancelled());
    settle().await;
    assert_eq!(Arc::strong_count(&alive), 1, "the supervised task is gone");
}

#[tokio::test(start_paused = true)]
async fn supervise_resets_its_wait_after_a_healthy_run() {
    use std::sync::atomic::{AtomicU32, Ordering};
    let starts = Arc::new(std::sync::Mutex::new(Vec::new()));
    let runs = Arc::new(AtomicU32::new(0));
    let (s, r) = (starts.clone(), runs.clone());
    let h = h7_statetree::replicator::supervise(
        "test task",
        "h7/tree_stopped",
        Arc::new(Seen::default()),
        move || {
            let (s, r) = (s.clone(), r.clone());
            async move {
                s.lock().unwrap().push(tokio::time::Instant::now());
                match r.fetch_add(1, Ordering::SeqCst) {
                    0 | 1 => panic!("fails at once"),
                    2 => {
                        tokio::time::sleep(Duration::from_secs(10)).await;
                        panic!("fails after a healthy run");
                    }
                    _ => {}
                }
            }
        },
    );
    h.await.unwrap();
    let starts = starts.lock().unwrap();
    assert_eq!(starts.len(), 4);
    let gap = starts[3] - starts[2] - Duration::from_secs(10);
    assert!(
        gap >= Duration::from_millis(100) && gap < Duration::from_millis(200),
        "restart wait after a healthy run: {gap:?}"
    );
}
