// server/store/tests/crash_store.rs
//! Crash safety of the store facade (spec 6, Plan 2 Task 10).
//!
//! A child process (this test binary run again) writes through `Store`:
//! several writers append, call `before_tool` / `end_turn` at random, store
//! a snapshot whenever `snapshot_due` says so, and now and then rebuild the
//! index. It prints `ACK` after a flush point returns and `SNAP` after
//! `put_snapshot` returns. The parent kills it (SIGKILL on unix,
//! TerminateProcess on Windows) at a random time or just after a snapshot
//! or a rebuild started, and between some runs damages `index.redb` on
//! purpose (deletes it, truncates it, or overwrites a range with garbage).
//!
//! After every kill the parent reopens the store and checks:
//! - open succeeds and is never `Locked`; a damaged index is rebuilt, or
//!   reported with `h7/store_index`, and deleting `index.redb` recovers;
//! - every acknowledged entry is durable with the hash it was given;
//! - no index thread row is ahead of its log, and every row equals the
//!   durable head after a flush point and after `rebuild_index`;
//! - no snapshot is ahead of the durable log, its hash is the log's hash at
//!   its seq, waking from it (`catch_up`) returns entries, never `Fork` or
//!   `Ahead`, and every acknowledged snapshot is kept unless two newer ones
//!   replaced it.
//!
//! `H7_CRASH_ITERS` (default 15) sets the number of kills; `H7_CRASH_SEED`
//! replays a run (the seed is printed first).
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::BTreeMap;
use std::fs::OpenOptions;
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};
use std::sync::Arc;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use h7_store::catchup::CatchUp;
use h7_store::frame::{ChainStart, read_header, scan_file, verify_stored};
use h7_store::index::{Index, Snapshot, ThreadRow};
use h7_store::kernel::{Address, Hash};
use h7_store::log::NewEntry;
use h7_store::store::Store;
use h7_store::{StoreConfig, StoreError};

const CHILD_ENV: &str = "H7_CRASH_STORE_CHILD";
const HOME_ENV: &str = "H7_CRASH_STORE_HOME";
const SEED_ENV: &str = "H7_CRASH_STORE_SEED";
const CHILD_TEST: &str = "child_store_writer";
/// Threads the writers pick from; the parent checks all of them.
const POOL: usize = 6;
/// Snapshots the store keeps per thread.
const KEEP: usize = 2;
/// Kills on one home before starting a fresh one (keeps logs short).
const HOME_ITERS: usize = 40;
/// Chance, per mille, of damaging the index before / after a run.
const DAMAGE_PER_MILLE: u64 = 120;
const INDEX_CODE: &str = "h7/store_index";

/// xorshift64*, so a seed replays a run exactly (on the parent side).
struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Self {
        Self((seed ^ 0x9E37_79B9_7F4A_7C15) | 1)
    }

    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    fn below(&mut self, n: u64) -> u64 {
        if n == 0 { 0 } else { self.next() % n }
    }

    /// `lo..=hi`.
    fn range(&mut self, lo: u64, hi: u64) -> u64 {
        lo + self.below(hi - lo + 1)
    }

    fn chance(&mut self, per_mille: u64) -> bool {
        self.below(1000) < per_mille
    }
}

fn thread(slot: usize) -> Address {
    format!("h7://you/laptop/thread/crash-{slot}")
        .parse()
        .unwrap()
}

fn actor() -> Address {
    "h7://you/laptop/user/1".parse().unwrap()
}

/// The config of one run, from the child's seed (the parent opens with the same).
fn store_cfg(home: &Path, seed: u64) -> StoreConfig {
    let mut rng = Rng::new(seed);
    let mut c = StoreConfig::new(home).with_sync_window_ms(rng.range(1, 200));
    c.snapshot_every = rng.range(2, 10);
    c.checkpoint_every = rng.range(2, 64);
    c.search_heap_bytes = 15_000_000;
    c
}

/// The state a writer stores in its snapshot at `seq`.
fn snap_state(slot: usize, seq: u64) -> Vec<u8> {
    format!("state of {slot} at {seq}").into_bytes()
}

// ---------------------------------------------------------------- child

fn say(line: &str) {
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "{line}");
    let _ = out.flush();
}

/// The writer process. A no-op unless the parent started it.
#[test]
#[ignore = "child process of store_survives_kills_and_index_damage"]
fn child_store_writer() {
    if std::env::var_os(CHILD_ENV).is_none() {
        return;
    }
    let (Ok(home), Ok(seed)) = (std::env::var(HOME_ENV), std::env::var(SEED_ENV)) else {
        return;
    };
    let seed: u64 = seed.parse().unwrap();
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(4)
        .enable_all()
        .build()
        .unwrap();
    let code = rt.block_on(child_main(PathBuf::from(home), seed));
    std::process::exit(code);
}

async fn child_main(home: PathBuf, seed: u64) -> i32 {
    let store = match Store::open(store_cfg(&home, seed)) {
        Ok(s) => Arc::new(s),
        Err(e) => {
            say(&format!("OPENERR {} {e}", e.code()));
            return 3;
        }
    };
    say("OPEN");
    let mut rng = Rng::new(seed.rotate_left(17));
    let writers = rng.range(2, 5) as usize;
    let first = rng.below(POOL as u64) as usize;
    let mut tasks = tokio::task::JoinSet::new();
    for w in 0..writers {
        let (store, slot, seed) = (store.clone(), (first + w) % POOL, rng.next());
        tasks.spawn(async move { writer(store, slot, seed).await });
    }
    // The parent kills this process; stop on our own only if it never does.
    tokio::select! {
        Some(res) = tasks.join_next() => match res {
            Ok(Err(e)) => {
                say(&format!("ERR {} {e}", e.code()));
                2
            }
            Ok(Ok(())) => 0,
            Err(e) => {
                say(&format!("ERR h7/test_panic {e}"));
                2
            }
        },
        () = tokio::time::sleep(Duration::from_secs(30)) => 0,
    }
}

async fn writer(store: Arc<Store>, slot: usize, seed: u64) -> Result<(), StoreError> {
    let mut rng = Rng::new(seed);
    let a = thread(slot);
    loop {
        let mut last = None;
        for _ in 0..rng.range(1, 6) {
            let body = vec![b'a' + slot as u8; rng.below(1500) as usize];
            loop {
                let e = NewEntry::new(actor(), "crash", body.clone());
                match store.logs().append(&a, e).await {
                    Ok(at) => {
                        last = Some(at);
                        break;
                    }
                    Err(StoreError::Busy { retry_after }) => tokio::time::sleep(retry_after).await,
                    Err(e) => return Err(e),
                }
            }
        }
        let Some(at) = last else { continue };
        let ack = format!("ACK {slot} {} {}", at.seq, at.hash);
        match rng.below(4) {
            0 => {
                store.before_tool(&a).await?;
                say(&ack);
            }
            1 => {
                store.end_turn(&a).await?;
                say(&ack);
            }
            _ => {}
        }
        if store.snapshot_due(&a, at.seq)? {
            say(&format!("SNAPGO {slot} {}", at.seq));
            store.put_snapshot(&a, at, snap_state(slot, at.seq)).await?;
            say(&format!("SNAP {slot} {} {}", at.seq, at.hash));
        }
        if rng.chance(30) {
            say(&format!("REBUILDGO {slot}"));
            store.rebuild_index().await?;
            say(&format!("REBUILT {slot}"));
        }
        if rng.chance(300) {
            tokio::time::sleep(Duration::from_millis(rng.below(4))).await;
        } else {
            tokio::task::yield_now().await;
        }
    }
}

// --------------------------------------------------------------- parent

#[derive(Clone, Copy, Debug)]
enum KillPlan {
    /// Kill this long after the spawn (short ones land during open).
    After(Duration),
    /// Kill `delay_us` after the `nth` `SNAPGO` line (a `put_snapshot` in flight).
    OnSnapshot { nth: u64, delay_us: u64 },
    /// Kill `delay_us` after the `nth` `REBUILDGO` line (a `rebuild_index` in flight).
    OnRebuild { nth: u64, delay_us: u64 },
}

impl KillPlan {
    fn pick(rng: &mut Rng) -> Self {
        match rng.below(8) {
            0 => Self::After(Duration::from_millis(rng.below(80))),
            1 | 2 => Self::OnSnapshot {
                nth: rng.range(1, 6),
                delay_us: rng.below(3000),
            },
            3 => Self::OnRebuild {
                nth: rng.range(1, 2),
                delay_us: rng.below(3000),
            },
            _ => Self::After(Duration::from_millis(rng.range(50, 700))),
        }
    }
}

struct Run {
    lines: Vec<String>,
    killed: bool,
    /// The snapshot or rebuild trigger fired.
    hit: bool,
    status: ExitStatus,
    stderr: String,
}

impl Run {
    fn tail(&self) -> String {
        let from = self.lines.len().saturating_sub(20);
        format!(
            "status {:?}\nstdout tail:\n{}\nstderr:\n{}",
            self.status,
            self.lines[from..].join("\n"),
            self.stderr
        )
    }

    /// The first `ERR` / `OPENERR` line: (tag, code).
    fn error(&self) -> Option<(&str, &str)> {
        self.lines.iter().find_map(|l| {
            let mut p = l.split_whitespace();
            match (p.next(), p.next()) {
                (Some(tag @ ("ERR" | "OPENERR")), Some(code)) => Some((tag, code)),
                _ => None,
            }
        })
    }
}

fn run_child(home: &Path, seed: u64, plan: KillPlan) -> Run {
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args([
            CHILD_TEST,
            "--exact",
            "--ignored",
            "--nocapture",
            "--test-threads=1",
        ])
        .env(CHILD_ENV, "1")
        .env(HOME_ENV, home)
        .env(SEED_ENV, seed.to_string())
        .env("RUST_BACKTRACE", "1")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let out = child.stdout.take().unwrap();
    let mut err = child.stderr.take().unwrap();
    let (tx, rx) = mpsc::channel();
    let reader = std::thread::spawn(move || {
        for line in BufReader::new(out).lines() {
            let Ok(line) = line else { break };
            // libtest prints `test child_store_writer ... ` with no newline
            // before the test runs, so the first line of ours follows it.
            let line = match line.split_once(" ... ") {
                Some((test, ours)) if test.ends_with(CHILD_TEST) => ours.to_string(),
                _ => line,
            };
            if tx.send(line).is_err() {
                break;
            }
        }
    });
    let err_reader = std::thread::spawn(move || {
        let mut s = String::new();
        let _ = err.read_to_string(&mut s);
        s
    });

    let start = Instant::now();
    let fallback = start + Duration::from_secs(5);
    let (deadline, trigger, nth, delay_us) = match plan {
        KillPlan::After(d) => (start + d, None, 0, 0),
        KillPlan::OnSnapshot { nth, delay_us } => (fallback, Some("SNAPGO "), nth, delay_us),
        KillPlan::OnRebuild { nth, delay_us } => (fallback, Some("REBUILDGO "), nth, delay_us),
    };
    let (mut lines, mut seen, mut kill, mut hit) = (Vec::new(), 0, true, false);
    loop {
        let now = Instant::now();
        if now >= deadline {
            break;
        }
        match rx.recv_timeout(deadline - now) {
            Ok(line) => {
                let stop = line.starts_with("ERR ") || line.starts_with("OPENERR ");
                let fire = trigger.is_some_and(|t| line.starts_with(t)) && {
                    seen += 1;
                    seen >= nth
                };
                lines.push(line);
                if stop {
                    kill = false;
                    break;
                }
                if fire {
                    hit = true;
                    std::thread::sleep(Duration::from_micros(delay_us));
                    break;
                }
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => {
                kill = false;
                break;
            }
        }
    }
    if kill {
        let _ = child.kill();
    }
    let status = child.wait().unwrap();
    // Everything the child printed before it died is still in the pipe.
    lines.extend(rx.iter());
    reader.join().unwrap();
    let stderr = err_reader.join().unwrap();
    Run {
        lines,
        killed: kill,
        hit,
        status,
        stderr,
    }
}

/// Damages `index.redb` on purpose; returns what it did.
fn damage_index(path: &Path, rng: &mut Rng) -> Option<&'static str> {
    let len = std::fs::metadata(path).ok()?.len();
    match rng.below(3) {
        0 => {
            std::fs::remove_file(path).unwrap();
            Some("deleted")
        }
        1 => {
            let f = OpenOptions::new().write(true).open(path).unwrap();
            f.set_len(rng.below(len + 1)).unwrap();
            f.sync_all().unwrap();
            Some("truncated")
        }
        _ => {
            if len == 0 {
                return None;
            }
            let off = rng.below(len);
            let n = rng.range(1, (len - off).min(4096));
            let garbage: Vec<u8> = (0..n).map(|_| rng.next() as u8).collect();
            let mut f = OpenOptions::new().write(true).open(path).unwrap();
            f.seek(SeekFrom::Start(off)).unwrap();
            f.write_all(&garbage).unwrap();
            f.sync_all().unwrap();
            Some("overwritten")
        }
    }
}

/// What the children acknowledged on the current home.
#[derive(Default)]
struct Model {
    /// slot -> seq -> hash, from `ACK` and `SNAP` lines.
    acked: BTreeMap<usize, BTreeMap<u64, Hash>>,
    /// slot -> acknowledged snapshot seqs since the index was last damaged.
    snaps: BTreeMap<usize, Vec<u64>>,
    /// The index was damaged and not deleted since: index errors are allowed.
    dirty: bool,
}

impl Model {
    fn damaged(&mut self) {
        self.dirty = true;
        self.snaps.clear();
    }

    fn apply(&mut self, lines: &[String], ctx: &str) {
        for l in lines {
            let p: Vec<&str> = l.split_whitespace().collect();
            let [tag @ ("ACK" | "SNAP"), slot, seq, hash] = p.as_slice() else {
                continue;
            };
            let slot: usize = slot.parse().unwrap();
            let seq: u64 = seq.parse().unwrap();
            let hash: Hash = hash.parse().unwrap();
            if let Some(old) = self.acked.entry(slot).or_default().insert(seq, hash) {
                assert_eq!(
                    old, hash,
                    "{ctx}: thread {slot} #{seq} acked with two hashes"
                );
            }
            if *tag == "SNAP" {
                self.snaps.entry(slot).or_default().push(seq);
            }
        }
    }
}

#[derive(Debug, Default)]
struct Stats {
    kills: u64,
    kills_in_snapshot: u64,
    kills_in_rebuild: u64,
    acks: u64,
    snaps: u64,
    damaged_before: u64,
    damaged_after: u64,
    child_open_refused: u64,
    child_index_errors: u64,
    index_reported_then_deleted: u64,
    wakes_checked: u64,
}

/// The hash of every entry in the log file, oldest first (verified chain).
fn log_hashes(path: &Path, a: &Address, ctx: &str) -> Vec<Hash> {
    if !path.exists() {
        return Vec::new();
    }
    let Some(header) = read_header(path).unwrap_or_else(|e| panic!("{ctx}: header: {e}")) else {
        return Vec::new();
    };
    assert_eq!(header.address, a.to_string(), "{ctx}: header address");
    let scan = scan_file(
        path,
        header.len,
        None,
        ChainStart::genesis(a),
        Some(0),
        usize::MAX,
    )
    .unwrap_or_else(|e| panic!("{ctx}: {} does not verify: {e}", path.display()));
    scan.entries.iter().map(|e| e.hash).collect()
}

fn assert_row_current(
    store: &Store,
    slot: usize,
    hashes: &[Hash],
    when: &str,
    ctx: &str,
) -> Result<(), StoreError> {
    let row = store.index().thread(&thread(slot).to_string())?;
    match (row, hashes.last()) {
        (None, None) => {}
        (Some(r), None) => assert_eq!(r.head_seq, 0, "{ctx}: thread {slot}: row for an empty log"),
        (Some(r), Some(h)) => {
            assert_eq!(
                (r.head_seq, r.head_hash),
                (hashes.len() as u64, *h),
                "{ctx}: thread {slot}: index row after {when}"
            );
        }
        (None, Some(_)) => panic!("{ctx}: thread {slot}: no index row after {when}"),
    }
    Ok(())
}

async fn check_snapshots(
    store: &Store,
    slot: usize,
    hashes: &[Hash],
    model: &Model,
    rng: &mut Rng,
    ctx: &str,
    stats: &mut Stats,
) -> Result<(), StoreError> {
    let a = thread(slot);
    let durable = hashes.len() as u64;
    let kept = store.index().snapshot_seqs(&a.to_string())?;
    assert!(kept.len() <= KEEP, "{ctx}: thread {slot}: kept {kept:?}");
    for s in &kept {
        assert!(
            (1..=durable).contains(s),
            "{ctx}: thread {slot}: snapshot #{s} is ahead of the durable log #{durable}"
        );
    }
    for s in model.snaps.get(&slot).into_iter().flatten() {
        let newer = kept.iter().filter(|k| *k > s).count();
        assert!(
            kept.contains(s) || newer >= KEEP,
            "{ctx}: thread {slot}: acked snapshot #{s} lost (kept {kept:?})"
        );
    }
    let latest = store.latest_snapshot(&a)?;
    assert_eq!(
        latest.as_ref().map(|s| s.seq),
        kept.last().copied(),
        "{ctx}: thread {slot}: latest snapshot"
    );
    let Some(snap) = latest else {
        return Ok(());
    };
    assert_eq!(
        snap.hash,
        hashes[snap.seq as usize - 1],
        "{ctx}: thread {slot}: snapshot #{} hash is not the log's",
        snap.seq
    );
    assert_eq!(
        snap.state,
        snap_state(slot, snap.seq),
        "{ctx}: thread {slot}: snapshot state"
    );
    // The wake protocol: catch up from the snapshot.
    let max = rng.range(1, 64) as usize;
    match store.logs().catch_up(&a, snap.seq, snap.hash, max).await? {
        CatchUp::Entries { entries, more } => {
            let left = durable - snap.seq;
            assert_eq!(
                entries.len() as u64,
                left.min(max as u64),
                "{ctx}: thread {slot}: wake"
            );
            assert_eq!(more, left > max as u64, "{ctx}: thread {slot}: wake more");
            let start = ChainStart {
                seq: snap.seq,
                hash: snap.hash,
            };
            verify_stored(start, &entries)?;
            for (i, e) in entries.iter().enumerate() {
                assert_eq!(
                    e.hash,
                    hashes[snap.seq as usize + i],
                    "{ctx}: thread {slot}: wake entry"
                );
            }
            stats.wakes_checked += 1;
        }
        other => panic!(
            "{ctx}: thread {slot}: wake from snapshot #{} got {other:?}",
            snap.seq
        ),
    }
    Ok(())
}

/// Opens the store and checks every invariant; store errors are returned
/// (an index error is allowed while the index is damaged), broken
/// invariants panic.
async fn check(
    cfg: &StoreConfig,
    model: &Model,
    rng: &mut Rng,
    ctx: &str,
    stats: &mut Stats,
) -> Result<(), StoreError> {
    let store = Store::open(cfg.clone())?;
    let mut all = Vec::with_capacity(POOL);
    for slot in 0..POOL {
        let a = thread(slot);
        let hashes = log_hashes(&store.logs().path_for(&a), &a, ctx);
        let durable = store.logs().durable_head(&a).await?;
        let want = (hashes.len() as u64, hashes.last().copied());
        assert_eq!(
            (durable.0, (durable.0 > 0).then_some(durable.1)),
            want,
            "{ctx}: thread {slot}: durable head vs the file"
        );
        assert_eq!(
            store.logs().verify(&a).await?,
            durable,
            "{ctx}: thread {slot}: verify"
        );
        for (seq, h) in model.acked.get(&slot).into_iter().flatten() {
            assert!(
                *seq <= durable.0,
                "{ctx}: thread {slot}: acked #{seq} lost (durable head #{})",
                durable.0
            );
            assert_eq!(
                hashes[*seq as usize - 1],
                *h,
                "{ctx}: thread {slot}: acked #{seq} hash"
            );
        }
        if let Some(r) = store.index().thread(&a.to_string())? {
            assert!(
                r.head_seq <= durable.0,
                "{ctx}: thread {slot}: index row #{} is ahead of the durable log #{}",
                r.head_seq,
                durable.0
            );
            if r.head_seq > 0 {
                assert_eq!(
                    r.head_hash,
                    hashes[r.head_seq as usize - 1],
                    "{ctx}: thread {slot}: index row hash"
                );
            }
        }
        check_snapshots(&store, slot, &hashes, model, rng, ctx, stats).await?;
        all.push(hashes);
    }
    assert_eq!(
        store.logs().bad_logs(),
        0,
        "{ctx}: {:?}",
        store.logs().last_bad_log()
    );
    for (slot, hashes) in all.iter().enumerate() {
        if rng.chance(500) {
            let a = thread(slot);
            if rng.chance(500) {
                store.before_tool(&a).await?;
            } else {
                store.end_turn(&a).await?;
            }
            assert_row_current(&store, slot, hashes, "a flush point", ctx)?;
        }
    }
    let n = store.rebuild_index().await?;
    let with_entries = all.iter().filter(|h| !h.is_empty()).count();
    assert!(
        n >= with_entries,
        "{ctx}: rebuild_index saw {n} threads, {with_entries} have entries"
    );
    for (slot, hashes) in all.iter().enumerate() {
        assert_row_current(&store, slot, hashes, "rebuild_index", ctx)?;
    }
    if !model.dirty {
        assert_eq!(
            store.index_errors(),
            0,
            "{ctx}: {:?}",
            store.last_index_error()
        );
    }
    store.close().await?;
    Ok(())
}

async fn check_or_recover(
    cfg: &StoreConfig,
    model: &mut Model,
    rng: &mut Rng,
    ctx: &str,
    stats: &mut Stats,
) {
    match check(cfg, model, rng, ctx, stats).await {
        Ok(()) => {}
        Err(e) if model.dirty && e.code() == INDEX_CODE => {
            // Reported with a code; its next step (delete the index) must work.
            stats.index_reported_then_deleted += 1;
            match std::fs::remove_file(cfg.index_path()) {
                Ok(()) => {}
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
                Err(err) => panic!("{ctx}: removing index.redb: {err}"),
            }
            model.dirty = false;
            model.snaps.clear();
            let after = format!("{ctx}, index error {e}, then index.redb deleted");
            if let Err(e) = check(cfg, model, rng, &after, stats).await {
                panic!("{after}: {} {e}", e.code());
            }
        }
        Err(e) => panic!("{ctx}: {} {e}", e.code()),
    }
}

#[test]
fn store_survives_kills_and_index_damage() {
    let iters: usize = std::env::var("H7_CRASH_ITERS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(15);
    let seed: u64 = std::env::var("H7_CRASH_SEED")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or_else(|| {
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(1, |d| d.as_nanos() as u64)
        });
    println!("crash_store: seed {seed}, {iters} kills (H7_CRASH_SEED={seed} replays)");
    let mut rng = Rng::new(seed);
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(4)
        .enable_all()
        .build()
        .unwrap();
    let root = tempfile::tempdir().unwrap();
    let mut stats = Stats::default();
    let mut home = PathBuf::new();
    let mut model = Model::default();
    for it in 0..iters {
        if it % HOME_ITERS == 0 {
            if it > 0 {
                let _ = std::fs::remove_dir_all(&home);
            }
            home = root.path().join(format!("h{it}"));
            model = Model::default();
        }
        let child_seed = rng.next();
        let cfg = store_cfg(&home, child_seed);
        let mut ctx = format!("seed {seed} kill {it} (child seed {child_seed})");
        if it % HOME_ITERS > 0
            && rng.chance(DAMAGE_PER_MILLE)
            && let Some(d) = damage_index(&cfg.index_path(), &mut rng)
        {
            model.damaged();
            stats.damaged_before += 1;
            ctx += &format!(", index {d} before the run");
        }
        let plan = KillPlan::pick(&mut rng);
        ctx += &format!(", {plan:?}");
        let run = run_child(&home, child_seed, plan);
        match run.error() {
            None if run.killed => stats.kills += 1,
            None => panic!("{ctx}: the child exited on its own\n{}", run.tail()),
            Some(("OPENERR", code)) if model.dirty && code == INDEX_CODE => {
                stats.child_open_refused += 1;
            }
            Some((_, code)) if model.dirty && code == INDEX_CODE => stats.child_index_errors += 1,
            Some(_) => panic!("{ctx}: the child failed\n{}", run.tail()),
        }
        if run.hit {
            match plan {
                KillPlan::OnSnapshot { .. } => stats.kills_in_snapshot += 1,
                KillPlan::OnRebuild { .. } => stats.kills_in_rebuild += 1,
                KillPlan::After(_) => {}
            }
        }
        stats.acks += run.lines.iter().filter(|l| l.starts_with("ACK ")).count() as u64;
        stats.snaps += run.lines.iter().filter(|l| l.starts_with("SNAP ")).count() as u64;
        model.apply(&run.lines, &ctx);
        if rng.chance(DAMAGE_PER_MILLE)
            && let Some(d) = damage_index(&cfg.index_path(), &mut rng)
        {
            model.damaged();
            stats.damaged_after += 1;
            ctx += &format!(", index {d} after the kill");
        }
        rt.block_on(check_or_recover(
            &cfg, &mut model, &mut rng, &ctx, &mut stats,
        ));
    }
    println!("crash_store: {iters} kills passed: {stats:?}");
}

/// What the damaged-index test does to a copy of a good `index.redb`.
fn damage_copy(good: &[u8], rng: &mut Rng) -> (Vec<u8>, String) {
    let mut bytes = good.to_vec();
    let len = bytes.len() as u64;
    match rng.below(3) {
        0 => {
            let keep = rng.below(len);
            bytes.truncate(keep as usize);
            (bytes, format!("truncated to {keep} of {len}"))
        }
        1 => {
            let off = rng.below(len);
            let n = rng.range(1, (len - off).min(4096));
            for b in &mut bytes[off as usize..(off + n) as usize] {
                *b = rng.next() as u8;
            }
            (bytes, format!("{n} garbage bytes at {off}"))
        }
        _ => {
            let off = rng.below(len);
            let bit = rng.below(8);
            bytes[off as usize] ^= 1 << bit;
            (bytes, format!("bit {bit} flipped at {off}"))
        }
    }
}

/// Opens a damaged index and uses every read and write the facade uses.
fn use_index(path: &Path) -> Result<(), StoreError> {
    let ix = Index::open(path)?;
    let _ = ix.was_created();
    for slot in 0..POOL {
        let key = thread(slot).to_string();
        let _ = ix.thread(&key)?;
        let _ = ix.latest_snapshot(&key)?;
        let _ = ix.snapshot_seqs(&key)?;
    }
    let _ = ix.threads_under("h7://you/", 100)?;
    let key = thread(0).to_string();
    ix.set_heads(&[ThreadRow {
        address: key.clone(),
        head_seq: 1_000,
        head_hash: Hash([7; 32]),
        updated_ms: 1,
    }])?;
    let snap = Snapshot {
        seq: 1_000,
        hash: Hash([7; 32]),
        state: vec![1; 100],
    };
    ix.put_snapshot(&key, &snap, KEEP)
}

/// redb panics on some damaged files (found by the kill test above with a
/// garbage range in index.redb). The index is derived from the logs, so a
/// damaged one must open, or fail with `h7/store_index` (whose next step is
/// to delete it), never take the server down with a panic.
#[test]
fn damaged_index_opens_or_is_reported_never_panics() {
    let cases: u64 = std::env::var("H7_CRASH_ITERS")
        .ok()
        .and_then(|v| v.parse().ok())
        .map_or(300, |n: u64| n.max(300));
    let root = tempfile::tempdir().unwrap();
    let good_path = root.path().join("good.redb");
    {
        let ix = Index::open(&good_path).unwrap();
        let rows: Vec<ThreadRow> = (0..200)
            .map(|i| ThreadRow {
                address: format!("h7://you/laptop/thread/crash-{i}"),
                head_seq: i + 1,
                head_hash: Hash([i as u8; 32]),
                updated_ms: i,
            })
            .collect();
        ix.set_heads(&rows).unwrap();
        for slot in 0..POOL {
            for seq in 1..=4u64 {
                let snap = Snapshot {
                    seq,
                    hash: Hash([seq as u8; 32]),
                    state: snap_state(slot, seq).repeat(200),
                };
                ix.put_snapshot(&thread(slot).to_string(), &snap, KEEP)
                    .unwrap();
            }
        }
    }
    let good = std::fs::read(&good_path).unwrap();
    let mut rng = Rng::new(0x1D3_C0DE);
    let mut panics = Vec::new();
    let (mut opened, mut reported) = (0u64, 0u64);
    for case in 0..cases {
        let (bytes, what) = damage_copy(&good, &mut rng);
        let path = root.path().join(format!("case-{case}.redb"));
        std::fs::write(&path, &bytes).unwrap();
        let res = std::panic::catch_unwind(|| use_index(&path));
        match res {
            Ok(Ok(())) => opened += 1,
            Ok(Err(e)) if e.code() == INDEX_CODE => reported += 1,
            Ok(Err(e)) => panic!("case {case} ({what}): {} {e}", e.code()),
            Err(_) => panics.push(format!("case {case}: {what}")),
        }
        let _ = std::fs::remove_file(&path);
    }
    println!("damaged index: {cases} cases, {opened} opened, {reported} reported");
    assert!(
        panics.is_empty(),
        "redb panicked on {} of {cases} damaged files:\n{}",
        panics.len(),
        panics.join("\n")
    );
}
