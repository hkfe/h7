#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use h7_backend_runtime::{BoxFuture, Engine, EngineError, Input, RunEnd, SessionEvent};
use h7_threads::pool::{PoolConfig, PoolKey, Prestart, Prestarted, ProcessPool};
use h7_threads::{ThreadError, codes};
use tokio::sync::{Notify, mpsc};

struct FakeEngine(Arc<AtomicUsize>);

impl Engine for FakeEngine {
    fn send(&self, _input: Input) -> BoxFuture<'_, Result<(), EngineError>> {
        Box::pin(async { Ok(()) })
    }
    fn stop(self: Box<Self>, _grace: Duration) -> BoxFuture<'static, RunEnd> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Box::pin(async { RunEnd::default() })
    }
}

#[derive(Default)]
struct Starter {
    starts: AtomicUsize,
    stops: Arc<AtomicUsize>,
    fail: AtomicBool,
}

impl Prestart for Starter {
    fn prestart(&self, key: &PoolKey) -> BoxFuture<'static, Result<Prestarted, ThreadError>> {
        self.starts.fetch_add(1, Ordering::SeqCst);
        let stops = self.stops.clone();
        let fail = self.fail.load(Ordering::SeqCst);
        let backend = key.backend.clone();
        Box::pin(async move {
            if fail {
                return Err(ThreadError::Session {
                    addr: "h7://o/n".parse().unwrap(),
                    code: codes::THREAD_SESSION_FAILED,
                    source: ThreadError::source_of(std::io::Error::other(backend)),
                });
            }
            let (_tx, events) = mpsc::channel::<SessionEvent>(4);
            Ok(Prestarted {
                engine: Box::new(FakeEngine(stops)),
                events,
                pid: Some(42),
                paid_by: Vec::new(),
            })
        })
    }
}

fn key(cwd: &str) -> PoolKey {
    PoolKey {
        backend: "claude".into(),
        cwd: cwd.into(),
        login: Default::default(),
    }
}

#[tokio::test]
async fn a_wanted_key_keeps_one_ready() {
    let starter = Arc::new(Starter::default());
    let pool = ProcessPool::new(PoolConfig::default(), starter.clone());
    assert!(
        pool.take(&key("/a")).is_none(),
        "nothing ready before it is wanted"
    );
    pool.want(&key("/a"));
    assert!(pool.refill().await.is_empty());
    assert_eq!(pool.stats().ready, 1);
    let got = pool.take(&key("/a")).unwrap();
    assert_eq!(got.pid, Some(42));
    assert_eq!(pool.stats().ready, 0);
    pool.refill().await;
    assert_eq!(
        starter.starts.load(Ordering::SeqCst),
        2,
        "refilled after a take"
    );
    assert!(pool.take(&key("/b")).is_none(), "another folder has none");
}

#[tokio::test]
async fn the_pool_never_holds_more_than_max_total() {
    let starter = Arc::new(Starter::default());
    let pool = ProcessPool::new(
        PoolConfig {
            max_total: 2,
            ..PoolConfig::default()
        },
        starter.clone(),
    );
    for k in ["/a", "/b", "/c"] {
        pool.want(&key(k));
    }
    pool.refill().await;
    assert_eq!(pool.stats().ready, 2);
}

#[tokio::test]
async fn idle_processes_are_stopped_and_failures_reported() {
    let starter = Arc::new(Starter::default());
    let pool = ProcessPool::new(
        PoolConfig {
            idle: Duration::from_secs(1),
            ..PoolConfig::default()
        },
        starter.clone(),
    );
    pool.want(&key("/a"));
    pool.refill().await;
    pool.sweep(Instant::now() + Duration::from_secs(5)).await;
    assert_eq!(pool.stats().ready, 0);
    assert_eq!(starter.stops.load(Ordering::SeqCst), 1);
    starter.fail.store(true, Ordering::SeqCst);
    let errs = pool.refill().await;
    assert_eq!(errs.len(), 1);
    assert_eq!(errs[0].code(), codes::THREAD_SESSION_FAILED);
    assert_eq!(pool.stats().failed, 1);
}

#[tokio::test]
async fn shutdown_stops_everything() {
    let starter = Arc::new(Starter::default());
    let pool = ProcessPool::new(PoolConfig::default(), starter.clone());
    pool.want(&key("/a"));
    pool.want(&key("/b"));
    pool.refill().await;
    pool.shutdown().await;
    assert_eq!(starter.stops.load(Ordering::SeqCst), 2);
    assert_eq!(pool.stats().ready, 0);
}

#[tokio::test]
async fn a_shut_down_pool_starts_nothing() {
    let starter = Arc::new(Starter::default());
    let pool = ProcessPool::new(PoolConfig::default(), starter.clone());
    pool.want(&key("/a"));
    pool.shutdown().await;
    pool.want(&key("/a"));
    assert_eq!(pool.stats().wanted, 0, "a closed pool takes no wants");
    assert!(pool.refill().await.is_empty());
    assert_eq!(starter.starts.load(Ordering::SeqCst), 0);
    assert_eq!(pool.stats().ready, 0);
}

/// A starter whose starts can be held open, made to fail per folder, and
/// counted; `entered` gets a permit each time `prestart` is called.
struct Held {
    starts: AtomicUsize,
    stops: Arc<AtomicUsize>,
    /// Starts numbered from this one on wait for `release` (or forever).
    hold_from: AtomicUsize,
    release: Arc<Notify>,
    entered: Arc<Notify>,
    fail_for: Mutex<Vec<PathBuf>>,
    /// The login of now.
    login: AtomicU32,
}

impl Default for Held {
    fn default() -> Held {
        Held {
            starts: AtomicUsize::new(0),
            stops: Arc::default(),
            hold_from: AtomicUsize::new(usize::MAX),
            release: Arc::default(),
            entered: Arc::default(),
            fail_for: Mutex::default(),
            login: AtomicU32::new(0),
        }
    }
}

impl Prestart for Held {
    fn prestart(&self, key: &PoolKey) -> BoxFuture<'static, Result<Prestarted, ThreadError>> {
        let n = self.starts.fetch_add(1, Ordering::SeqCst);
        self.entered.notify_one();
        let hold = n >= self.hold_from.load(Ordering::SeqCst);
        let fail = self.fail_for.lock().unwrap().contains(&key.cwd);
        let release = self.release.clone();
        let stops = self.stops.clone();
        Box::pin(async move {
            if hold {
                release.notified().await;
            }
            if fail {
                return Err(ThreadError::Session {
                    addr: "h7://o/n".parse().unwrap(),
                    code: codes::THREAD_SESSION_FAILED,
                    source: ThreadError::source_of(std::io::Error::other("no such CLI")),
                });
            }
            let (_tx, events) = mpsc::channel::<SessionEvent>(4);
            Ok(Prestarted {
                engine: Box::new(FakeEngine(stops)),
                events,
                pid: Some(7),
                paid_by: Vec::new(),
            })
        })
    }

    fn current(&self, key: &PoolKey) -> bool {
        key.login.count == self.login.load(Ordering::SeqCst)
    }
}

#[tokio::test]
async fn a_cancelled_refill_gives_its_room_back() {
    let starter = Arc::new(Held::default());
    starter.hold_from.store(1, Ordering::SeqCst);
    let pool = ProcessPool::new(PoolConfig::default(), starter.clone());
    for k in ["/a", "/b", "/c", "/d"] {
        pool.want(&key(k));
    }
    let cut = tokio::time::timeout(Duration::from_millis(50), pool.refill()).await;
    assert!(cut.is_err(), "the second start hangs, so the tick is cut");
    assert_eq!(pool.stats().ready, 1);
    starter.hold_from.store(usize::MAX, Ordering::SeqCst);
    assert!(pool.refill().await.is_empty());
    assert_eq!(pool.stats().ready, 4, "every wanted folder is filled again");
}

#[tokio::test]
async fn the_latest_folder_gets_a_process_past_max_total() {
    let starter = Arc::new(Starter::default());
    let pool = ProcessPool::new(PoolConfig::default(), starter.clone());
    for k in ["/a", "/b", "/c", "/d"] {
        pool.want(&key(k));
    }
    pool.refill().await;
    pool.want(&key("/z"));
    pool.refill().await;
    assert_eq!(pool.stats().ready, 4);
    assert_eq!(
        starter.stops.load(Ordering::SeqCst),
        1,
        "the least recently wanted folder gave up its process"
    );
    assert!(pool.take(&key("/a")).is_none());
    assert!(pool.take(&key("/z")).is_some());
}

#[tokio::test]
async fn a_folder_not_wanted_for_long_is_forgotten() {
    let starter = Arc::new(Starter::default());
    let pool = ProcessPool::new(
        PoolConfig {
            idle: Duration::from_secs(1),
            ..PoolConfig::default()
        },
        starter.clone(),
    );
    pool.want(&key("/a"));
    pool.refill().await;
    pool.sweep(Instant::now() + Duration::from_secs(60)).await;
    assert_eq!(pool.stats().wanted, 0);
    assert_eq!(starter.stops.load(Ordering::SeqCst), 1);
    pool.refill().await;
    assert_eq!(starter.starts.load(Ordering::SeqCst), 1, "no restart");
}

#[tokio::test]
async fn remembered_folders_are_capped() {
    let starter = Arc::new(Starter::default());
    let pool = ProcessPool::new(
        PoolConfig {
            max_total: 1,
            ..PoolConfig::default()
        },
        starter.clone(),
    );
    for i in 0..10 {
        pool.want(&key(&format!("/f{i}")));
    }
    assert_eq!(pool.stats().wanted, 4);
    pool.refill().await;
    assert!(pool.take(&key("/f9")).is_some(), "the newest one is kept");
}

#[tokio::test]
async fn a_failing_folder_backs_off_and_frees_its_room() {
    let starter = Arc::new(Held::default());
    starter.fail_for.lock().unwrap().push("/bad".into());
    let pool = ProcessPool::new(
        PoolConfig {
            max_total: 1,
            ..PoolConfig::default()
        },
        starter.clone(),
    );
    pool.want(&key("/ok"));
    pool.want(&key("/bad"));
    assert_eq!(pool.refill().await.len(), 1);
    assert_eq!(pool.stats().failed, 1);
    assert!(
        pool.refill().await.is_empty(),
        "not retried while backing off"
    );
    assert_eq!(starter.starts.load(Ordering::SeqCst), 2);
    assert!(
        pool.take(&key("/ok")).is_some(),
        "the room went to a folder that starts"
    );
    assert_eq!(pool.stats().failed, 1);
}

#[tokio::test]
async fn a_start_that_hangs_times_out() {
    let starter = Arc::new(Held::default());
    starter.hold_from.store(0, Ordering::SeqCst);
    let pool = ProcessPool::new(PoolConfig::default(), starter.clone())
        .with_start_timeout(Duration::from_millis(20));
    pool.want(&key("/a"));
    let errs = tokio::time::timeout(Duration::from_secs(10), pool.refill())
        .await
        .unwrap();
    assert_eq!(errs.len(), 1);
    assert_eq!(errs[0].code(), codes::THREAD_SESSION_FAILED);
    assert_eq!(pool.stats().failed, 1);
    assert_eq!(pool.stats().ready, 0);
}

#[tokio::test]
async fn overlapping_refills_keep_per_key() {
    let starter = Arc::new(Held::default());
    starter.hold_from.store(0, Ordering::SeqCst);
    let pool = Arc::new(ProcessPool::new(PoolConfig::default(), starter.clone()));
    pool.want(&key("/a"));
    let first = tokio::spawn({
        let pool = pool.clone();
        async move { pool.refill().await }
    });
    starter.entered.notified().await;
    assert!(pool.refill().await.is_empty());
    assert_eq!(
        starter.starts.load(Ordering::SeqCst),
        1,
        "the second refill sees the start in flight"
    );
    starter.release.notify_one();
    assert!(first.await.unwrap().is_empty());
    assert_eq!(pool.stats().ready, 1);
}

#[tokio::test]
async fn a_start_that_lands_after_shutdown_is_stopped() {
    let starter = Arc::new(Held::default());
    starter.hold_from.store(0, Ordering::SeqCst);
    let pool = Arc::new(ProcessPool::new(PoolConfig::default(), starter.clone()));
    pool.want(&key("/a"));
    let refill = tokio::spawn({
        let pool = pool.clone();
        async move { pool.refill().await }
    });
    starter.entered.notified().await;
    pool.shutdown().await;
    starter.release.notify_one();
    assert!(refill.await.unwrap().is_empty());
    assert_eq!(starter.stops.load(Ordering::SeqCst), 1);
    let stats = pool.stats();
    assert_eq!(stats.ready, 0);
    assert_eq!(stats.started, 0, "a start stopped at once is not counted");
}

#[tokio::test]
async fn a_start_that_lands_after_another_login_is_stopped() {
    let starter = Arc::new(Held::default());
    starter.hold_from.store(0, Ordering::SeqCst);
    let pool = Arc::new(ProcessPool::new(PoolConfig::default(), starter.clone()));
    pool.want(&key("/a"));
    let refill = tokio::spawn({
        let pool = pool.clone();
        async move { pool.refill().await }
    });
    starter.entered.notified().await;
    starter.login.store(1, Ordering::SeqCst);
    starter.release.notify_one();
    assert!(refill.await.unwrap().is_empty());
    assert_eq!(starter.stops.load(Ordering::SeqCst), 1);
    assert!(pool.take(&key("/a")).is_none());
    pool.refill().await;
    assert_eq!(starter.starts.load(Ordering::SeqCst), 1, "not wanted again");
}
