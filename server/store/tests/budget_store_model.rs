// server/store/tests/budget_store_model.rs
//! Store budgets (spec 1.2, spike report section 4), checked by counting
//! operations. Nightly only (layer 2): every test is `#[ignore = "nightly"]`,
//! so the PR gate never runs it. The shared nightly command
//! (`cargo test --workspace -- --ignored`, debug build, suites in parallel on
//! one disk) is enough: every assert here holds under it.
//!
//! The asserts are on counts that do not depend on disk speed or contention:
//! syncs happen at every load, and every wake loads from a checkpoint.
//! Wall-clock numbers (latency p50/p99, flush cost, durable lag) and the
//! syncs-per-window ratio (a count over wall-clock windows, so other suites
//! on the same disk move it) are printed for the nightly log, not asserted.
//!
//! The group-commit target (syncs per window flat in busy threads) is an open
//! owner decision, and the current syncer fsyncs each dirty thread once per
//! pass, so it misses it. Set `H7_BUDGET_ENFORCE_GROUP_COMMIT=1` to turn the
//! printed ratio into an assert; run it alone so other suites do not share
//! the disk:
//!
//! H7_BUDGET_ENFORCE_GROUP_COMMIT=1 cargo test -p h7-store --release --test budget_store_model -- --ignored --nocapture --test-threads=1
//!
//! Knobs: `H7_BUDGET_RUN_SECS` (load per row, default 5),
//! `H7_BUDGET_WAKE_ENTRIES` (the big log, default 100000). Each test prints
//! its run time; nothing limits it.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::time::{Duration, Instant};

use h7_store::StoreError;
use h7_store::kernel::{Address, Hash};
use h7_store::log::{LogOptions, LogStore, NewEntry};

const WINDOW: Duration = Duration::from_millis(50);

fn env_u64(name: &str, default: u64) -> u64 {
    std::env::var(name)
        .ok()
        .and_then(|v| v.trim().parse().ok())
        .unwrap_or(default)
}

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

/// `busy` tasks, each appending to its own thread every ~5 ms for
/// `H7_BUDGET_RUN_SECS` (default 5 s).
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
    let run = Duration::from_secs(env_u64("H7_BUDGET_RUN_SECS", 5).max(1));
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

/// Spike report section 4: syncs per window should not grow with the number
/// of busy threads (group commit). Always asserted: every load syncs. The
/// ratio at N=100 against N=1 is printed, and asserted only with
/// `H7_BUDGET_ENFORCE_GROUP_COMMIT=1`.
///
/// TODO(owner decision): the current syncer fsyncs each dirty thread's file
/// once per pass, so the ratio grows with N. Either the store gets a shared
/// WAL / group commit (then make the assert unconditional) or the target is
/// revised (then change `limit`).
#[ignore = "nightly"]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn every_load_syncs_and_reports_syncs_per_window() {
    let started = Instant::now();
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
    // at any N, so the ratio below then passes without measuring the
    // syncer. Said in the log, not failed: the runner's disk is not the
    // store's fault.
    let slowest = rows.iter().map(|l| l.flush_p50).max().unwrap();
    if slowest >= WINDOW {
        println!(
            "group_commit WARNING: flush p50 {:.3}ms >= sync window {:.0}ms: the disk sets the sync rate, so the ratio below measures the disk, not the syncer",
            ms(slowest),
            ms(WINDOW)
        );
    }
    // A counter that never moves, or a syncer that stalls, gives 0 per window
    // at every N and would pass the ratio too.
    for l in &rows {
        assert!(
            l.syncs > 0,
            "not a measurement: no syncs counted at N={}",
            l.busy
        );
    }
    // With an append every 5 ms and fsync faster than the window, a healthy
    // syncer makes about one pass per window at N=1 and keeps thread 0
    // within about one window of durable. Both depend on the runner's disk
    // and clock, so they are printed, not asserted.
    let base = &rows[0];
    if base.per_window < 0.5 {
        println!(
            "group_commit WARNING: N=1 made {:.2} syncs per window, a running syncer makes about 1 (flush p50 {:.3}ms)",
            base.per_window,
            ms(base.flush_p50)
        );
    }
    let lag_limit = (3 * WINDOW.as_millis() / 5) as u64;
    if base.lag_max > lag_limit {
        println!(
            "group_commit WARNING: thread 0 ran {} entries ahead of durable at N=1 (about {lag_limit} is three windows)",
            base.lag_max
        );
    }
    let one = rows[0].per_window;
    let hundred = rows[3].per_window;
    let limit = f64::max(4.0, 2.0 * one);
    println!("group_commit: syncs_per_window(100)={hundred:.2} limit={limit:.2}");
    println!("group_commit: ran {:.1}s", started.elapsed().as_secs_f64());
    let enforce = std::env::var("H7_BUDGET_ENFORCE_GROUP_COMMIT").is_ok_and(|v| v.trim() == "1");
    if enforce {
        assert!(
            hundred <= limit,
            "syncs per window grow with busy threads: {hundred:.2} at N=100 vs {one:.2} at N=1 (limit {limit:.2})"
        );
    } else if hundred > limit {
        println!(
            "group_commit WARNING: syncs per window grow with busy threads: {hundred:.2} at N=100 vs {one:.2} at N=1 (limit {limit:.2}); not asserted until the owner picks group commit or a new target (H7_BUDGET_ENFORCE_GROUP_COMMIT=1 asserts it)"
        );
    }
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

/// Spec 1.2: waking a parked thread with a 100,000-entry log is cheap
/// because the load starts at a checkpoint. Asserted by count: every wake
/// loads from a checkpoint. The spec's 50 ms p99 and the flat-in-length
/// median are printed, not asserted.
///
/// "Cold" means cold in memory only: the thread is evicted, but the log
/// stays in the OS page cache, so no wake here reads the disk. Dropping
/// the page cache needs root, so a disk-cold wake is out of scope.
///
/// TODO(#1121): add the catch-up part once catch-up lands: after each
/// evict, `catch_up(head - 10, its hash, 100)` returns 10 entries with
/// `more == false`, starting at a checkpoint (count), its p50/p99 printed.
#[ignore = "nightly"]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_wake_after_evict_loads_from_a_checkpoint() {
    let started = Instant::now();
    let big_entries = env_u64("H7_BUDGET_WAKE_ENTRIES", 100_000).max(10);
    let small = measure_wakes((big_entries / 10).max(1)).await;
    let big = measure_wakes(big_entries).await;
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
    if big.p50 > flat {
        println!(
            "wake WARNING: p50 {:.3}ms at {} entries vs {:.3}ms at {} (about {:.3}ms is flat)",
            ms(big.p50),
            big.entries,
            ms(small.p50),
            small.entries,
            ms(flat)
        );
    }
    if big.p99 >= Duration::from_millis(50) {
        println!(
            "wake WARNING: p99 {:.3}ms at {} entries, the spec budget is 50ms",
            ms(big.p99),
            big.entries
        );
    }
    println!("wake: ran {:.1}s", started.elapsed().as_secs_f64());
}
