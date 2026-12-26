// server/store/tests/budget_store_model.rs
//! Measured store budgets (spec 1.2, spike report section 4). Release build
//! on the devbox only; every test is ignored so the normal gate stays fast:
//!
//! cargo test -p h7-store --release --test budget_store_model -- --ignored --nocapture --test-threads=1
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::time::{Duration, Instant};

use h7_store::StoreError;
use h7_store::kernel::{Address, Hash};
use h7_store::log::{LogOptions, LogStore, NewEntry};

const WINDOW: Duration = Duration::from_millis(50);

fn opts() -> LogOptions {
    LogOptions {
        sync_window: WINDOW,
        max_tail_bytes: 4 << 20,
        checkpoint_every: 256,
    }
}

fn thread(i: usize) -> Address {
    format!("h7://you/laptop/thread/{i}").parse().unwrap()
}

fn actor() -> Address {
    "h7://you/laptop/user/1".parse().unwrap()
}

fn entry(i: u64) -> NewEntry {
    NewEntry::new(
        actor(),
        "user",
        format!("budget entry {i:08} {}", "x".repeat(64)).into_bytes(),
    )
}

/// Appends, waiting out `Busy` (the disk is behind) the way a caller must.
async fn append(s: &LogStore, t: &Address, i: u64) -> (u64, Hash) {
    loop {
        match s.append(t, entry(i)).await {
            Ok(a) => return (a.seq, a.hash),
            Err(StoreError::Busy { retry_after }) => tokio::time::sleep(retry_after).await,
            Err(e) => panic!("append: {e}"),
        }
    }
}

/// The `p` quantile (0..=1) of `v`, nearest rank.
fn quantile(v: &mut [Duration], p: f64) -> Duration {
    assert!(!v.is_empty());
    v.sort_unstable();
    let rank = ((p * v.len() as f64).ceil() as usize).clamp(1, v.len());
    v[rank - 1]
}

fn ms(d: Duration) -> f64 {
    d.as_secs_f64() * 1000.0
}

struct Load {
    busy: usize,
    windows: f64,
    syncs: u64,
    per_window: f64,
    appends: usize,
    append_p99: Duration,
    flush_p50: Duration,
    flush_p99: Duration,
    /// The most entries thread 0 was ahead of its durable head (one every ~5 ms).
    /// `head` and `durable_head` are read one after the other, so a sample can
    /// over-read by an entry or two.
    lag_max: u64,
}

/// `busy` tasks, each appending to its own thread every ~5 ms for ~5 s.
async fn measure_load(busy: usize) -> Load {
    let dir = tempfile::tempdir().unwrap();
    let s = LogStore::open(dir.path(), opts()).unwrap();
    let threads: Vec<Address> = (0..busy).map(thread).collect();
    // Create every log first, so file and directory creation is not counted.
    for t in &threads {
        append(&s, t, 0).await;
    }
    s.flush_all().await.unwrap();
    // What one fsync costs on this disk: a window cannot be shorter.
    let mut flushes = Vec::new();
    for i in 1..=20 {
        append(&s, &threads[0], i).await;
        let at = Instant::now();
        s.flush(&threads[0]).await.unwrap();
        flushes.push(at.elapsed());
    }
    let run = Duration::from_secs(5);
    let pace = Duration::from_millis(5);
    let before = s.syncs();
    let start = Instant::now();
    let watch = {
        let (s, t) = (s.clone(), threads[0].clone());
        tokio::spawn(async move {
            let mut lag_max = 0;
            while start.elapsed() < run {
                tokio::time::sleep(WINDOW / 5).await;
                let head = s.head(&t).await.unwrap().0;
                let durable = s.durable_head(&t).await.unwrap().0;
                lag_max = lag_max.max(head.saturating_sub(durable));
            }
            lag_max
        })
    };
    let mut tasks = Vec::new();
    for t in threads {
        let s = s.clone();
        tasks.push(tokio::spawn(async move {
            let mut lat = Vec::new();
            let mut tick = tokio::time::interval(pace);
            tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            let mut i = 100;
            while start.elapsed() < run {
                tick.tick().await;
                let at = Instant::now();
                append(&s, &t, i).await;
                lat.push(at.elapsed());
                i += 1;
            }
            lat
        }));
    }
    let mut lat = Vec::new();
    for t in tasks {
        lat.extend(t.await.unwrap());
    }
    let elapsed = start.elapsed();
    let lag_max = watch.await.unwrap();
    let syncs = s.syncs() - before;
    let windows = elapsed.as_secs_f64() / WINDOW.as_secs_f64();
    let appends = lat.len();
    Load {
        busy,
        windows,
        syncs,
        per_window: syncs as f64 / windows,
        appends,
        append_p99: quantile(&mut lat, 0.99),
        flush_p50: quantile(&mut flushes, 0.50),
        flush_p99: quantile(&mut flushes, 0.99),
        lag_max,
    }
}

/// Spike report section 4: syncs per window must not grow with the number
/// of busy threads (group commit). The current syncer fsyncs each dirty
/// thread's file once per window, so this is expected to fail until the
/// owner picks a shared WAL / group commit or revises the target.
#[ignore = "measured; devbox release"]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn group_commit_syncs_per_window_is_o1() {
    let mut rows = Vec::new();
    for busy in [1, 10, 50, 100] {
        let l = measure_load(busy).await;
        println!(
            "group_commit: N={} windows={:.1} syncs={} syncs_per_window={:.2} appends={} append_p99={:.3}ms flush_p50={:.3}ms flush_p99={:.3}ms durable_lag_max={}",
            l.busy,
            l.windows,
            l.syncs,
            l.per_window,
            l.appends,
            ms(l.append_p99),
            ms(l.flush_p50),
            ms(l.flush_p99),
            l.lag_max
        );
        rows.push(l);
    }
    // A disk whose fsync takes longer than a window caps syncs per window
    // at any N, so the ratio below would pass without measuring anything.
    let slowest = rows.iter().map(|l| l.flush_p50).max().unwrap();
    assert!(
        slowest < WINDOW,
        "not a measurement: flush p50 {:.3}ms >= sync window {:.0}ms (the disk is the bottleneck)",
        ms(slowest),
        ms(WINDOW)
    );
    // A counter that never moves, or a syncer that stalls, gives 0 per window
    // at every N and would pass the ratio too. With an append every 5 ms and
    // fsync faster than the window, a healthy syncer makes about one pass per
    // window at N=1 and keeps thread 0 within about one window of durable.
    for l in &rows {
        assert!(
            l.syncs > 0,
            "not a measurement: no syncs counted at N={}",
            l.busy
        );
    }
    let base = &rows[0];
    assert!(
        base.per_window >= 0.5,
        "not a measurement: N=1 made {:.2} syncs per window, a running syncer makes about 1 (flush p50 {:.3}ms)",
        base.per_window,
        ms(base.flush_p50)
    );
    // Spec: a thread is synced at most one window after an append. Allow
    // three windows of entries (one every ~5 ms) for scheduling slack.
    let lag_limit = (3 * WINDOW.as_millis() / 5) as u64;
    assert!(
        base.lag_max <= lag_limit,
        "syncer fell behind at N=1: thread 0 ran {} entries ahead of durable (limit {lag_limit})",
        base.lag_max
    );
    let one = rows[0].per_window;
    let hundred = rows[3].per_window;
    let limit = f64::max(4.0, 2.0 * one);
    println!("group_commit: syncs_per_window(100)={hundred:.2} limit={limit:.2}");
    assert!(
        hundred <= limit,
        "syncs per window grow with busy threads: {hundred:.2} at N=100 vs {one:.2} at N=1 (limit {limit:.2})"
    );
}

struct Wakes {
    entries: u64,
    file_len: u64,
    fill: Duration,
    open: Duration,
    first: Duration,
    p50: Duration,
    p99: Duration,
    max: Duration,
    /// Wakes that loaded from a checkpoint, out of `WAKES`.
    cold_loads: u64,
}

const WAKES: usize = 200;

/// Fills one thread with `entries` (flush every 1000), reopens the store,
/// then times `head()` right after `evict` `WAKES` times.
async fn measure_wakes(entries: u64) -> Wakes {
    let dir = tempfile::tempdir().unwrap();
    let t = thread(1);
    let fill = Instant::now();
    let head = {
        let s = LogStore::open(dir.path(), opts()).unwrap();
        let mut head = (0, Hash::default());
        for i in 1..=entries {
            head = append(&s, &t, i).await;
            assert_eq!(head.0, i);
            if i % 1000 == 0 {
                s.flush(&t).await.unwrap();
            }
        }
        s.flush_all().await.unwrap();
        assert_eq!(s.durable_head(&t).await.unwrap(), head);
        head
    };
    let fill = fill.elapsed();
    let file_len = std::fs::read_dir(dir.path())
        .unwrap()
        .map(|e| e.unwrap())
        .filter(|e| e.path().extension().is_some_and(|x| x == "log"))
        .map(|e| e.metadata().unwrap().len())
        .sum::<u64>();

    let opened = Instant::now();
    let s = LogStore::open(dir.path(), opts()).unwrap();
    let open = opened.elapsed();
    let first = Instant::now();
    assert_eq!(s.head(&t).await.unwrap(), head);
    let first = first.elapsed();

    let loads = s.checkpoint_loads();
    let mut wake = Vec::with_capacity(WAKES);
    for _ in 0..WAKES {
        assert!(s.evict(&t), "idle thread must evict");
        let at = Instant::now();
        let got = s.head(&t).await.unwrap();
        wake.push(at.elapsed());
        assert_eq!(got, head);
    }
    Wakes {
        entries,
        file_len,
        fill,
        open,
        first,
        p50: quantile(&mut wake, 0.50),
        p99: quantile(&mut wake, 0.99),
        max: quantile(&mut wake, 1.0),
        cold_loads: s.checkpoint_loads() - loads,
    }
}

/// Spec 1.2: waking a parked thread with a 100,000-entry log costs under
/// 50 ms at p99, because the load starts at the last checkpoint.
///
/// "Cold" means cold in memory only: the thread is evicted, but the log
/// stays in the OS page cache, so no wake here reads the disk. Dropping
/// the page cache needs root, so a disk-cold wake is out of scope.
#[ignore = "measured; devbox release"]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn wake_p99_with_100k_entry_log() {
    let small = measure_wakes(10_000).await;
    let big = measure_wakes(100_000).await;
    for w in [&small, &big] {
        println!(
            "wake: {} entries ({} bytes) filled in {:.1}ms, open {:.3}ms, first head {:.3}ms",
            w.entries,
            w.file_len,
            ms(w.fill),
            ms(w.open),
            ms(w.first)
        );
        println!(
            "wake: {} entries, head() after evict x{WAKES}: p50={:.3}ms p99={:.3}ms max={:.3}ms checkpoint_loads={}",
            w.entries,
            ms(w.p50),
            ms(w.p99),
            ms(w.max),
            w.cold_loads
        );
        // A wake that ignores the checkpoint sidecar (a full scan) is
        // caught here whatever the timing.
        assert!(
            w.cold_loads >= WAKES as u64,
            "{} entries: {} of {WAKES} wakes started at a checkpoint",
            w.entries,
            w.cold_loads
        );
    }
    // A wake that starts at an old checkpoint still counts as a checkpoint
    // load, but its scan grows with the log: 10x the entries gives about 10x
    // the median. A load from the last checkpoint is flat in log length.
    let flat = 3 * small.p50 + Duration::from_millis(1);
    assert!(
        big.p50 <= flat,
        "wake grows with log length: p50 {:.3}ms at 100k vs {:.3}ms at 10k (limit {:.3}ms)",
        ms(big.p50),
        ms(small.p50),
        ms(flat)
    );
    assert!(
        big.p99 < Duration::from_millis(50),
        "wake p99 {:.3}ms",
        ms(big.p99)
    );
}
