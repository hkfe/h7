// server/store/tests/crash_kill.rs
#![allow(clippy::unwrap_used, clippy::expect_used)]
//! Crash safety of the thread logs under a real process kill. Nightly only
//! (layer 2): every test here is `#[ignore = "nightly"]`, so the PR gate
//! never runs it. Run it with
//! `cargo test -p h7-store --test crash_kill -- --ignored --nocapture`.
//!
//! The parent test runs this test binary again as a child writer
//! (`child_writer`, which does nothing unless `H7_CRASH_CHILD` is set). The
//! child appends random entries to random threads and prints
//! `ACK <thread> <seq> <hash>` for every head it knows is durable (from the
//! sync hook and after every flush). The parent kills it at a random point
//! (SIGKILL on unix, TerminateProcess on Windows), reopens the same folder
//! and checks that nothing acknowledged was lost, that the files verify,
//! that nothing was invented, and that a torn tail is moved aside whole on
//! the next write. Later iterations reuse the folder, so each run recovers
//! on top of earlier crashes.
//!
//! Knobs: `H7_CRASH_ITERS` (default 20; the nightly job raises it to fill
//! its time slice), `H7_CRASH_SEED` (default: the clock; printed on
//! failure), `H7_CRASH_GEN` (iterations per folder before it is wiped,
//! default 25, so long runs keep the files small), `H7_CRASH_PROGRESS`
//! (print a progress line every n iterations, default 0 = off). The run
//! time is printed at the end; nothing limits it. A step that takes longer
//! than a minute is reported on stderr so a hang shows in the log.

use std::collections::BTreeMap;
use std::fs::File;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use h7_store::StoreError;
use h7_store::frame::{ChainStart, read_header, read_range, scan_file};
use h7_store::kernel::{Address, Hash};
use h7_store::log::{LogOptions, LogStore, NewEntry, SyncedHead};

/// Threads a child may write (it picks 1..=THREADS of them).
const THREADS: usize = 16;
const CHILD_ENV: &str = "H7_CRASH_CHILD";

/// Kill after a random sleep.
const KILL_SLEEP: u64 = 0;
/// Kill right after the n-th ACK line.
const KILL_AFTER_ACK: u64 = 1;
/// Kill while a ~1 MiB entry is being synced.
const KILL_MID_BIG: u64 = 2;

/// A small seeded xorshift64* generator (no new dependencies).
struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Self {
        Self((seed ^ 0x9E37_79B9_7F4A_7C15) | 1)
    }

    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    /// Uniform in `0..n` (0 when `n` is 0).
    fn below(&mut self, n: u64) -> u64 {
        if n == 0 { 0 } else { self.next() % n }
    }

    /// Uniform in `lo..=hi`.
    fn range(&mut self, lo: u64, hi: u64) -> u64 {
        lo + self.below(hi - lo + 1)
    }

    fn chance(&mut self, pct: u64) -> bool {
        self.below(100) < pct
    }
}

fn env_u64(name: &str) -> Option<u64> {
    std::env::var(name).ok()?.trim().parse().ok()
}

fn addr(i: usize) -> Address {
    format!("h7://you/laptop/thread/{i}").parse().unwrap()
}

fn actor() -> Address {
    "h7://you/laptop/user/1".parse().unwrap()
}

fn log_path(logs: &Path, thread: &Address) -> PathBuf {
    logs.join(format!("{}.log", Hash::of(thread.to_string().as_bytes())))
}

// ---------------------------------------------------------------------------
// Payloads: each names its thread, seq, iteration and writer, and the rest is
// filler derived from those, so the parent can tell a real entry from an
// invented or misplaced one.

#[derive(Debug, PartialEq, Eq)]
struct Tag {
    thread: usize,
    seq: u64,
    iter: u64,
    writer: char,
}

fn filler_seed(thread: usize, seq: u64, iter: u64, writer: char) -> u64 {
    ((thread as u64) << 56)
        ^ seq.wrapping_mul(0x9E37_79B9_7F4A_7C15)
        ^ iter.rotate_left(29)
        ^ u64::from(writer)
}

fn payload(thread: usize, seq: u64, iter: u64, writer: char, len: usize) -> Vec<u8> {
    let mut p = format!("h7crash {thread} {seq} {iter} {writer} {len}\n").into_bytes();
    let start = p.len();
    p.reserve(len);
    let mut r = Rng::new(filler_seed(thread, seq, iter, writer));
    while p.len() - start + 8 <= len {
        p.extend_from_slice(&r.next().to_le_bytes());
    }
    let rest = len - (p.len() - start);
    p.extend_from_slice(&r.next().to_le_bytes()[..rest]);
    p
}

/// Parses a payload and checks its filler.
fn parse_payload(p: &[u8]) -> Result<Tag, String> {
    let nl = p
        .iter()
        .position(|&b| b == b'\n')
        .ok_or("payload has no header line")?;
    let head = std::str::from_utf8(&p[..nl]).map_err(|_| "payload header is not UTF-8")?;
    let f: Vec<&str> = head.split(' ').collect();
    if f.len() != 6 || f[0] != "h7crash" {
        return Err(format!("bad payload header {head:?}"));
    }
    let bad = || format!("bad payload header {head:?}");
    let tag = Tag {
        thread: f[1].parse().map_err(|_| bad())?,
        seq: f[2].parse().map_err(|_| bad())?,
        iter: f[3].parse().map_err(|_| bad())?,
        writer: f[4].chars().next().ok_or_else(bad)?,
    };
    let len: usize = f[5].parse().map_err(|_| bad())?;
    if payload(tag.thread, tag.seq, tag.iter, tag.writer, len) != p {
        return Err(format!("payload filler does not match its header {head:?}"));
    }
    Ok(tag)
}

// ---------------------------------------------------------------------------
// The child writer.

fn say(line: &str) {
    let mut out = std::io::stdout().lock();
    // One write per line, flushed, so the parent sees whole lines only.
    let _ = out.write_all(format!("{line}\n").as_bytes());
    let _ = out.flush();
}

fn ack(thread: &Address, seq: u64, hash: &Hash) {
    if seq > 0 {
        say(&format!("ACK {thread} {seq} {hash}"));
    }
}

/// The child process of `sigkill_at_random_points_never_loses_an_acked_entry`:
/// a no-op unless `H7_CRASH_CHILD` is set.
#[test]
#[ignore = "nightly"]
fn child_writer() {
    let Ok(dir) = std::env::var(CHILD_ENV) else {
        return;
    };
    let seed = env_u64("H7_CRASH_CHILD_SEED").unwrap_or(1);
    let iter = env_u64("H7_CRASH_ITER").unwrap_or(0);
    let mode = env_u64("H7_CRASH_MODE").unwrap_or(KILL_SLEEP);
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(child_main(PathBuf::from(dir), seed, iter, mode));
}

async fn flush_ack(store: &LogStore, t: &Address) {
    store.flush(t).await.expect("child flush");
    let (seq, hash) = store.durable_head(t).await.expect("child durable_head");
    ack(t, seq, &hash);
}

async fn flush_all_ack(store: &LogStore, threads: &[Address]) {
    store.flush_all().await.expect("child flush_all");
    for t in threads {
        let (seq, hash) = store.durable_head(t).await.expect("child durable_head");
        ack(t, seq, &hash);
    }
}

async fn child_main(dir: PathBuf, seed: u64, iter: u64, mode: u64) {
    let mut rng = Rng::new(seed);
    let opts = LogOptions {
        sync_window: if rng.chance(20) {
            Duration::from_secs(3600)
        } else {
            Duration::from_millis(rng.range(1, 50))
        },
        max_tail_bytes: [64 << 10, 1 << 20, 4 << 20, 16 << 20][rng.below(4) as usize],
        checkpoint_every: rng.range(1, 8),
    };
    let store = LogStore::open(&dir.join("logs"), opts).expect("child open");
    store.set_sync_hook(Arc::new(|heads: &[SyncedHead]| {
        for h in heads {
            ack(&h.address, h.seq, &h.hash);
        }
    }));
    let k = rng.range(1, THREADS as u64) as usize;
    let threads: Vec<Address> = (0..k).map(addr).collect();
    let mut next = Vec::with_capacity(k);
    for t in &threads {
        next.push(store.head(t).await.expect("child head").0 + 1);
    }
    let big_pct = if mode == KILL_MID_BIG { 25 } else { 2 };
    // Bounds the bytes one run adds, so a long run's files stay small.
    let mut budget = rng.range(256 << 10, 2 << 20) as i64;
    say(&format!("READY {opts:?} threads={k}"));
    let born = Instant::now();
    loop {
        // The parent kills it long before this; never outlive a dead parent.
        if born.elapsed() > Duration::from_secs(60) {
            std::process::exit(0);
        }
        if budget > 0 {
            let i = rng.below(k as u64) as usize;
            let big = rng.chance(big_pct);
            let len = if big {
                rng.range(900 << 10, 1100 << 10)
            } else if rng.chance(50) {
                rng.below(257)
            } else {
                rng.below((64 << 10) + 1)
            } as usize;
            let seq = next[i];
            let e = NewEntry::new(actor(), "crash", payload(i, seq, iter, 'c', len));
            let got = loop {
                match store.append(&threads[i], e.clone()).await {
                    Ok(a) => break a,
                    Err(StoreError::Busy { .. }) => flush_ack(&store, &threads[i]).await,
                    Err(e) => panic!("child append: {e}"),
                }
            };
            assert_eq!(got.seq, seq, "child is the only writer");
            next[i] += 1;
            budget -= len as i64;
            if big {
                say(&format!("BIG {} {seq}", threads[i]));
                flush_ack(&store, &threads[i]).await;
                continue;
            }
        } else {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        match rng.below(100) {
            0..=9 => {
                let i = rng.below(k as u64) as usize;
                flush_ack(&store, &threads[i]).await;
            }
            10..=12 => flush_all_ack(&store, &threads).await,
            13..=15 => tokio::time::sleep(Duration::from_millis(rng.below(3))).await,
            _ => {}
        }
    }
}

// ---------------------------------------------------------------------------
// The parent.

/// Kills the child if the parent bails out early.
struct Reap(Option<Child>);

impl Drop for Reap {
    fn drop(&mut self) {
        if let Some(c) = self.0.as_mut() {
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}

/// What the parent read from one log file before reopening the store.
struct Disk {
    head: ChainStart,
    /// Just past the last whole frame (0 for a torn header).
    end: u64,
    /// Entry hashes, `hashes[seq - 1]`.
    hashes: Vec<Hash>,
    /// The bytes past `end`: what the next write must move aside.
    tail: Vec<u8>,
    /// blake3 of the bytes before `end`.
    prefix: Hash,
    /// Entries with seq past the last head the parent saw.
    new_entries: Vec<(u64, Tag)>,
}

fn scan_disk(path: &Path, thread: &Address, after: u64) -> Result<Option<Disk>, String> {
    let bytes = match std::fs::read(path) {
        Ok(b) => b,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("read {}: {e}", path.display())),
    };
    let genesis = ChainStart::genesis(thread);
    let header = read_header(path).map_err(|e| format!("header of {thread}: {e}"))?;
    let Some(header) = header else {
        return Ok(Some(Disk {
            head: genesis,
            end: 0,
            hashes: Vec::new(),
            tail: bytes,
            prefix: Hash::of(&[]),
            new_entries: Vec::new(),
        }));
    };
    if header.address != thread.to_string() {
        return Err(format!("{} names {}", path.display(), header.address));
    }
    let scan = scan_file(path, header.len, None, genesis, Some(0), usize::MAX)
        .map_err(|e| format!("scan of {thread}: {e}"))?;
    let end = usize::try_from(scan.end).unwrap();
    let mut new_entries = Vec::new();
    let mut hashes = Vec::with_capacity(scan.entries.len());
    for s in &scan.entries {
        hashes.push(s.hash);
        if s.entry.seq > after {
            let tag = parse_payload(&s.entry.payload)
                .map_err(|e| format!("{thread} #{}: {e}", s.entry.seq))?;
            new_entries.push((s.entry.seq, tag));
        }
    }
    Ok(Some(Disk {
        head: scan.head,
        end: scan.end,
        hashes,
        tail: bytes[end..].to_vec(),
        prefix: Hash::of(&bytes[..end]),
        new_entries,
    }))
}

/// `name -> blake3(content)` of every kept torn tail in `logs`.
fn torn_files(logs: &Path) -> BTreeMap<String, Hash> {
    let mut out = BTreeMap::new();
    let Ok(rd) = std::fs::read_dir(logs) else {
        return out;
    };
    for e in rd {
        let e = e.unwrap();
        let name = e.file_name().to_string_lossy().into_owned();
        if name.contains(".torn-") {
            out.insert(name, Hash::of(&std::fs::read(e.path()).unwrap()));
        }
    }
    out
}

#[derive(Default)]
struct Stats {
    acks: u64,
    torn_tails: u64,
    torn_headers: u64,
    unacked_kept: u64,
    kills: [u64; 3],
    /// After-ack kills that saw all the acks they waited for (the rest timed
    /// out after 5 s and killed with fewer).
    after_ack_on_target: u64,
    entries: u64,
}

/// What the parent is doing, for the watchdog.
struct Phase {
    at: Instant,
    iteration: u64,
    what: &'static str,
}

/// A step that takes longer than this is reported (never stopped).
const SLOW_STEP: Duration = Duration::from_secs(60);

struct Harness {
    phase: Arc<Mutex<Phase>>,
    rng: Rng,
    root: PathBuf,
    data: PathBuf,
    /// The head each thread had after the parent's last flush.
    known: Vec<Option<(u64, Hash)>>,
    stats: Stats,
}

impl Harness {
    fn wipe(&mut self) {
        let _ = std::fs::remove_dir_all(&self.data);
        std::fs::create_dir_all(&self.data).unwrap();
        self.known = vec![None; THREADS];
    }

    fn step(&self, it: u64, what: &'static str) {
        *self.phase.lock().unwrap() = Phase {
            at: Instant::now(),
            iteration: it,
            what,
        };
    }

    fn stderr_path(&self) -> PathBuf {
        self.root.join("child-stderr.txt")
    }

    /// Runs and kills one child; returns its stdout lines.
    fn run_child(&mut self, it: u64) -> Result<Vec<String>, String> {
        self.step(it, "spawning the child");
        let child_seed = self.rng.next();
        let mode = match self.rng.below(4) {
            0 | 1 => KILL_SLEEP,
            2 => KILL_AFTER_ACK,
            _ => KILL_MID_BIG,
        };
        self.stats.kills[mode as usize] += 1;
        let exe = std::env::current_exe().unwrap();
        let child = Command::new(exe)
            .args([
                "--exact",
                "crash_kill::child_writer",
                "--nocapture",
                "--test-threads=1",
                "--ignored",
            ])
            .env(CHILD_ENV, &self.data)
            .env("H7_CRASH_CHILD_SEED", child_seed.to_string())
            .env("H7_CRASH_ITER", it.to_string())
            .env("H7_CRASH_MODE", mode.to_string())
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(File::create(self.stderr_path()).unwrap())
            .spawn()
            .map_err(|e| format!("spawn child: {e}"))?;
        let mut reap = Reap(Some(child));
        let child = reap.0.as_mut().unwrap();
        let stdout = child.stdout.take().unwrap();
        let (tx, rx) = mpsc::channel::<String>();
        let reader = std::thread::spawn(move || {
            let mut r = BufReader::new(stdout);
            let mut buf = Vec::new();
            loop {
                buf.clear();
                match r.read_until(b'\n', &mut buf) {
                    Ok(0) | Err(_) => break,
                    // A line cut by the kill has no newline: not a whole ACK.
                    Ok(_) if buf.ends_with(b"\n") => {
                        let line = String::from_utf8_lossy(&buf).trim_end().to_string();
                        if tx.send(line).is_err() {
                            break;
                        }
                    }
                    Ok(_) => {}
                }
            }
        });
        let mut lines = Vec::new();
        let deadline = Instant::now() + Duration::from_secs(5);
        let wait_for = |lines: &mut Vec<String>, want: &dyn Fn(&[String]) -> bool| {
            while !want(lines.as_slice()) {
                let left = deadline.saturating_duration_since(Instant::now());
                match rx.recv_timeout(left) {
                    Ok(l) => lines.push(l),
                    Err(_) => break,
                }
            }
        };
        match mode {
            KILL_AFTER_ACK => {
                let n = self.rng.range(1, 8) as usize;
                let acked = |l: &[String]| l.iter().filter(|x| x.starts_with("ACK ")).count() >= n;
                wait_for(&mut lines, &acked);
                if acked(lines.as_slice()) {
                    self.stats.after_ack_on_target += 1;
                }
            }
            KILL_MID_BIG => {
                wait_for(&mut lines, &|l| l.iter().any(|x| x.starts_with("BIG ")));
                std::thread::sleep(Duration::from_micros(self.rng.below(4000)));
            }
            _ => std::thread::sleep(Duration::from_millis(self.rng.below(301))),
        }
        if let Ok(Some(status)) = child.try_wait() {
            drop(reader.join());
            lines.extend(rx.try_iter());
            return Err(format!(
                "child exited by itself ({status}); its stdout:\n{}",
                lines.join("\n")
            ));
        }
        self.step(it, "killing the child");
        child.kill().map_err(|e| format!("kill child: {e}"))?;
        child.wait().map_err(|e| format!("wait child: {e}"))?;
        reap.0 = None;
        self.step(it, "reading the rest of the child's stdout");
        drop(reader.join());
        lines.extend(rx.try_iter());
        Ok(lines)
    }

    fn iteration(&mut self, rt: &tokio::runtime::Runtime, it: u64) -> Result<(), String> {
        let lines = self.run_child(it)?;
        let threads: Vec<Address> = (0..THREADS).map(addr).collect();
        let index: BTreeMap<String, usize> = threads
            .iter()
            .enumerate()
            .map(|(i, t)| (t.to_string(), i))
            .collect();
        let mut acks: Vec<(usize, u64, String)> = Vec::new();
        for l in lines.iter().filter(|l| l.starts_with("ACK ")) {
            let f: Vec<&str> = l.split(' ').collect();
            let bad = || format!("bad ACK line {l:?}");
            if f.len() != 4 || f[3].len() != 64 {
                return Err(bad());
            }
            let i = *index.get(f[1]).ok_or_else(bad)?;
            acks.push((i, f[2].parse().map_err(|_| bad())?, f[3].to_string()));
        }
        self.stats.acks += acks.len() as u64;

        // What is on disk before the store touches it.
        let logs = self.data.join("logs");
        self.step(it, "scanning the files");
        let torn_before = torn_files(&logs);
        let mut disks: Vec<Option<Disk>> = Vec::with_capacity(THREADS);
        for (i, t) in threads.iter().enumerate() {
            let after = self.known[i].map_or(0, |k| k.0);
            disks.push(scan_disk(&log_path(&logs, t), t, after)?);
        }

        // Every acknowledged entry is there, with the hash the child saw.
        for (i, seq, hash) in &acks {
            let t = &threads[*i];
            let d = disks[*i]
                .as_ref()
                .ok_or_else(|| format!("{t} #{seq} was acked but {t} has no log"))?;
            if d.head.seq < *seq {
                return Err(format!(
                    "{t} #{seq} was acked but the log ends at #{}",
                    d.head.seq
                ));
            }
            let got = d.hashes[usize::try_from(*seq - 1).unwrap()].to_string();
            if &got != hash {
                return Err(format!("{t} #{seq} hashes to {got}, acked as {hash}"));
            }
        }

        // History never changes, and new entries are this child's, in order.
        for (i, t) in threads.iter().enumerate() {
            let d = disks[i].as_ref();
            if let Some((seq, hash)) = self.known[i] {
                let d = d.ok_or_else(|| format!("{t} lost its log (had #{seq})"))?;
                if d.head.seq < seq || d.hashes[usize::try_from(seq - 1).unwrap()] != hash {
                    return Err(format!("{t} lost or changed #{seq}, head #{}", d.head.seq));
                }
            }
            let Some(d) = d else { continue };
            let max_ack = acks
                .iter()
                .filter(|a| a.0 == i)
                .map(|a| a.1)
                .max()
                .unwrap_or(0);
            self.stats.unacked_kept += d
                .head
                .seq
                .saturating_sub(max_ack.max(self.known[i].map_or(0, |k| k.0)));
            for (seq, tag) in &d.new_entries {
                let want = Tag {
                    thread: i,
                    seq: *seq,
                    iter: it,
                    writer: 'c',
                };
                if *tag != want {
                    return Err(format!("{t} #{seq} is {tag:?}, expected {want:?}"));
                }
            }
            self.stats.entries += d.new_entries.len() as u64;
        }

        // Reopen in process: the kill released the lock, every log reads.
        let parent_opts = LogOptions {
            sync_window: Duration::from_secs(3600),
            max_tail_bytes: 64 << 20,
            checkpoint_every: self.rng.range(1, 8),
        };
        self.step(it, "reopening the store");
        let store = match rt.block_on(async { LogStore::open(&logs, parent_opts) }) {
            Ok(s) => s,
            Err(StoreError::Locked { .. }) => {
                return Err("LOCK still held after the writer was killed".into());
            }
            Err(e) => return Err(format!("reopen: {e}")),
        };
        self.step(it, "checking the store");
        let res = rt.block_on(self.check_store(&store, &threads, &disks, &logs, &torn_before, it));
        rt.block_on(async { store.flush_all().await })
            .map_err(|e| format!("parent flush_all: {e}"))?;
        drop(store);
        res
    }

    async fn check_store(
        &mut self,
        store: &LogStore,
        threads: &[Address],
        disks: &[Option<Disk>],
        logs: &Path,
        torn_before: &BTreeMap<String, Hash>,
        it: u64,
    ) -> Result<(), String> {
        let disk_heads = store.disk_heads().map_err(|e| format!("disk_heads: {e}"))?;
        if store.bad_logs() != 0 {
            return Err(format!(
                "{} bad logs, last: {:?}",
                store.bad_logs(),
                store.last_bad_log()
            ));
        }
        let mut want_heads: Vec<(String, u64)> = disks
            .iter()
            .zip(threads)
            .filter_map(|(d, t)| {
                d.as_ref()
                    .filter(|d| d.head.seq > 0)
                    .map(|d| (t.to_string(), d.head.seq))
            })
            .collect();
        let mut got_heads: Vec<(String, u64)> = disk_heads
            .iter()
            .map(|h| (h.address.to_string(), h.seq))
            .collect();
        want_heads.sort();
        got_heads.sort();
        if want_heads != got_heads {
            return Err(format!("disk_heads {got_heads:?}, expected {want_heads:?}"));
        }

        for (i, t) in threads.iter().enumerate() {
            if store.path_for(t) != log_path(logs, t) {
                return Err(format!("{t}: unexpected log path {:?}", store.path_for(t)));
            }
            let want = disks[i]
                .as_ref()
                .map_or((0, ChainStart::genesis(t).hash), |d| {
                    (d.head.seq, d.head.hash)
                });
            let durable = store
                .durable_head(t)
                .await
                .map_err(|e| format!("durable_head {t}: {e}"))?;
            if durable != want {
                return Err(format!(
                    "{t}: durable_head {durable:?}, the file says {want:?}"
                ));
            }
            let verified = store
                .verify(t)
                .await
                .map_err(|e| format!("verify {t}: {e}"))?;
            if verified != want {
                return Err(format!("{t}: verify {verified:?}, the file says {want:?}"));
            }
        }

        // One append and flush per log: a torn tail is moved aside whole.
        for (i, t) in threads.iter().enumerate() {
            let Some(d) = disks[i].as_ref() else { continue };
            let seq = d.head.seq + 1;
            let len = self.rng.below(512) as usize;
            let e = NewEntry::new(actor(), "crash", payload(i, seq, it, 'p', len));
            let got = store
                .append(t, e)
                .await
                .map_err(|e| format!("parent append {t}: {e}"))?;
            if got.seq != seq {
                return Err(format!(
                    "{t}: parent append got #{}, expected #{seq}",
                    got.seq
                ));
            }
            store
                .flush(t)
                .await
                .map_err(|e| format!("parent flush {t}: {e}"))?;
            let v = store
                .verify(t)
                .await
                .map_err(|e| format!("verify {t} after append: {e}"))?;
            if v != (got.seq, got.hash) || store.durable_head(t).await.ok() != Some(v) {
                return Err(format!("{t}: after append verify {v:?}, appended {got:?}"));
            }
            let path = log_path(logs, t);
            let prefix =
                read_range(&path, 0, Some(d.end)).map_err(|e| format!("read {t} prefix: {e}"))?;
            if Hash::of(&prefix) != d.prefix {
                return Err(format!("{t}: the durable prefix changed on write"));
            }
            self.known[i] = Some((got.seq, got.hash));
        }

        let torn_after = torn_files(logs);
        for (name, hash) in torn_before {
            match torn_after.get(name) {
                Some(h) if h == hash => {}
                Some(_) => return Err(format!("kept torn tail {name} changed")),
                None => return Err(format!("kept torn tail {name} disappeared")),
            }
        }
        let mut fresh: BTreeMap<&String, &Hash> = torn_after
            .iter()
            .filter(|(n, _)| !torn_before.contains_key(*n))
            .collect();
        for (i, t) in threads.iter().enumerate() {
            let Some(d) = disks[i].as_ref() else { continue };
            if d.tail.is_empty() {
                continue;
            }
            self.stats.torn_tails += 1;
            if d.end == 0 {
                self.stats.torn_headers += 1;
            }
            let base = format!(
                "{}.torn-{}",
                log_path(logs, t).file_name().unwrap().to_string_lossy(),
                d.end
            );
            let mine: Vec<String> = fresh
                .keys()
                .filter(|n| {
                    n.as_str() == base
                        || n.strip_prefix(&format!("{base}-"))
                            .is_some_and(|k| k.parse::<u32>().is_ok())
                })
                .map(|n| n.to_string())
                .collect();
            let [name] = mine.as_slice() else {
                return Err(format!(
                    "{t}: {} bytes past #{} at {}: expected one new {base}[-n], found {mine:?}",
                    d.tail.len(),
                    d.head.seq,
                    d.end
                ));
            };
            let kept = std::fs::read(logs.join(name)).map_err(|e| format!("read {name}: {e}"))?;
            if kept != d.tail {
                return Err(format!(
                    "{t}: {name} holds {} bytes, the cut tail was {} bytes (or differs)",
                    kept.len(),
                    d.tail.len()
                ));
            }
            fresh.remove(name);
        }
        if !fresh.is_empty() {
            return Err(format!("unexpected new torn files {:?}", fresh.keys()));
        }
        Ok(())
    }
}

fn tail_of(path: &Path, max: usize) -> String {
    let s = std::fs::read_to_string(path).unwrap_or_default();
    let cut = s.len().saturating_sub(max);
    let cut = (cut..=s.len())
        .find(|&i| s.is_char_boundary(i))
        .unwrap_or(s.len());
    s[cut..].to_string()
}

#[test]
#[ignore = "nightly"]
fn sigkill_at_random_points_never_loses_an_acked_entry() {
    if std::env::var_os(CHILD_ENV).is_some() {
        return;
    }
    let iters = env_u64("H7_CRASH_ITERS").unwrap_or(20);
    let per_dir = env_u64("H7_CRASH_GEN").unwrap_or(25).max(1);
    let seed = env_u64("H7_CRASH_SEED").unwrap_or_else(|| {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(1, |d| d.as_nanos() as u64)
    });
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    let root = tempfile::tempdir().unwrap();
    let every = env_u64("H7_CRASH_PROGRESS").unwrap_or(0);
    let phase = Arc::new(Mutex::new(Phase {
        at: Instant::now(),
        iteration: 0,
        what: "starting",
    }));
    let watched = Arc::downgrade(&phase);
    std::thread::spawn(move || {
        // Reports a slow step once, so a hang names its step in the log
        // instead of showing only as the job running long. It never stops
        // the run: run time is reported, not limited.
        let mut reported: Option<(u64, &'static str, Instant)> = None;
        while let Some(p) = watched.upgrade() {
            let slow = {
                let p = p.lock().unwrap_or_else(|e| e.into_inner());
                let key = (p.iteration, p.what, p.at);
                (p.at.elapsed() > SLOW_STEP && reported != Some(key)).then(|| (key, p.at.elapsed()))
            };
            drop(p);
            if let Some(((it, what, at), for_)) = slow {
                eprintln!(
                    "crash_kill slow step: seed={seed} iteration={it}: {what} for {:.0}s",
                    for_.as_secs_f64()
                );
                reported = Some((it, what, at));
            }
            std::thread::sleep(Duration::from_secs(1));
        }
    });
    let mut h = Harness {
        phase: phase.clone(),
        rng: Rng::new(seed),
        root: root.path().to_path_buf(),
        data: root.path().join("data"),
        known: vec![None; THREADS],
        stats: Stats::default(),
    };
    let started = Instant::now();
    for it in 0..iters {
        if it % per_dir == 0 {
            h.wipe();
        }
        if every > 0 && it > 0 && it % every == 0 {
            let s = &h.stats;
            println!(
                "crash_kill progress: iteration={it} entries={} acks={} torn={} {:.1}s",
                s.entries,
                s.acks,
                s.torn_tails,
                started.elapsed().as_secs_f64()
            );
        }
        if let Err(msg) = h.iteration(&rt, it) {
            panic!(
                "crash_kill failed: seed={seed} iteration={it} \
                 (replay with H7_CRASH_SEED={seed} H7_CRASH_ITERS={iters} H7_CRASH_GEN={per_dir}): \
                 {msg}\nchild stderr tail:\n{}",
                tail_of(&h.stderr_path(), 4000)
            );
        }
    }
    let s = &h.stats;
    println!(
        "crash_kill: seed={seed} iterations={iters} per_dir={per_dir} entries={} acks={} \
         torn_tails={} torn_headers={} unacked_kept={} kills(sleep,after_ack,mid_big)={:?} \
         after_ack_on_target={}/{} failures=0 elapsed={:.1}s",
        s.entries,
        s.acks,
        s.torn_tails,
        s.torn_headers,
        s.unacked_kept,
        s.kills,
        s.after_ack_on_target,
        s.kills[KILL_AFTER_ACK as usize],
        started.elapsed().as_secs_f64()
    );
}
