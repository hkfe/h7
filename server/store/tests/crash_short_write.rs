// server/store/tests/crash_short_write.rs
//! Short writes from the real kernel. A child (this test binary run again,
//! `child_short`) writes under `ulimit -f` with SIGXFSZ ignored, so a write
//! that crosses the file size limit is cut short and the next one fails
//! with EFBIG. The limit is picked per run so the cut lands in a log header
//! (a long thread address), inside frames, or inside the copy of a torn
//! tail the parent planted. The child appends and flushes on several
//! threads, writes `atomic::write` files and blobs, and prints what
//! returned Ok. The parent then reopens with no limit and checks that
//! nothing acknowledged is lost and nothing half written is believed.
//!
//! With `sudo -n` (CI runners, the devbox) a second test does the same on a
//! 256 KiB tmpfs for a real ENOSPC, which also reaches the `.idx` append (a
//! file size limit cannot: a sidecar is always smaller than its log).
//!
//! `H7_CRASH_ITERS` (default 10) runs per test, `H7_CRASH_SEED` to replay.
#![cfg(target_os = "linux")]
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::BTreeMap;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use h7_store::StoreError;
use h7_store::atomic;
use h7_store::blob::{BlobSpace, BlobStore};
use h7_store::frame::{self, ChainStart};
use h7_store::kernel::{Address, Hash, LogEntry, genesis_hash};
use h7_store::log::{LogOptions, LogStore, NewEntry};

const CHILD_ENV: &str = "H7_CRASH_CHILD";
const SEED_ENV: &str = "H7_CRASH_CHILD_SEED";
const CUT_ENV: &str = "H7_CRASH_CHILD_CUT";
const SRC_ENV: &str = "H7_CRASH_CHILD_SRC";
/// The unit of bash's `ulimit -f` outside POSIX mode.
const BLOCK: u64 = 1024;
const EFBIG: i32 = 27;
const ENOSPC: i32 = 28;
/// A child that takes longer than this is hung.
const CHILD_TIMEOUT: Duration = Duration::from_secs(180);

// ---------------------------------------------------------------- helpers

/// xorshift64*, seeded per run so a failure replays with `H7_CRASH_SEED`.
struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Self {
        let mut z = seed.wrapping_add(0x9E37_79B9_7F4A_7C15);
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        Self((z ^ (z >> 31)) | 1)
    }

    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    /// A number in `lo..=hi`.
    fn range(&mut self, lo: u64, hi: u64) -> u64 {
        lo + self.next() % (hi - lo + 1)
    }

    fn bytes(&mut self, n: usize) -> Vec<u8> {
        (0..n).map(|_| self.next() as u8).collect()
    }
}

/// The bytes of file or blob number `k` of a run.
fn content(seed: u64, k: u64, n: usize) -> Vec<u8> {
    Rng::new(seed ^ k.wrapping_mul(0x1000_0000_01B3)).bytes(n)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Cut {
    /// One 1 KiB block: a thread address over 1 KiB puts the cut in its header.
    Header,
    /// 2 to 12 blocks: cuts inside frames.
    Frame,
    /// A planted torn tail longer than the limit: the cut is in its copy.
    TornCopy,
    /// No size limit: a full 256 KiB tmpfs.
    Enospc,
}

impl Cut {
    fn name(self) -> &'static str {
        match self {
            Cut::Header => "header",
            Cut::Frame => "frame",
            Cut::TornCopy => "torn-copy",
            Cut::Enospc => "enospc",
        }
    }

    fn parse(s: &str) -> Self {
        match s {
            "header" => Cut::Header,
            "frame" => Cut::Frame,
            "torn-copy" => Cut::TornCopy,
            "enospc" => Cut::Enospc,
            other => panic!("unknown cut {other:?}"),
        }
    }

    fn errno(self) -> i32 {
        if self == Cut::Enospc { ENOSPC } else { EFBIG }
    }
}

/// Everything a run does, derived from its seed alone so parent and child agree.
struct Plan {
    cut: Cut,
    /// `ulimit -f` blocks (unused for `Enospc`).
    blocks: u64,
    checkpoint_every: u64,
    /// 0 short, 1 long (header over 1 KiB), 2 has a planted torn tail, 3 nested.
    threads: Vec<Address>,
    /// Entries thread 2 has before the child runs.
    preseed: usize,
    /// Planted torn tail of thread 2: its length, and zeros or a cut frame.
    torn_len: usize,
    torn_zero: bool,
    rounds: usize,
    max_payload: usize,
    /// `atomic::write` files: size, and the size of an old version if any.
    files: Vec<(usize, Option<usize>)>,
    blobs: Vec<usize>,
    blob_files: Vec<usize>,
}

impl Plan {
    fn new(seed: u64, cut: Cut) -> Self {
        let mut r = Rng::new(seed);
        let blocks = match cut {
            Cut::Header => 1,
            Cut::Frame => r.range(2, 12),
            Cut::TornCopy => r.range(1, 8),
            Cut::Enospc => 0,
        };
        let limit = (blocks * BLOCK) as usize;
        let torn_len = match cut {
            // Longer than the limit: the copy itself is cut short.
            Cut::TornCopy => limit + r.range(1, 4096) as usize,
            // Fits under any limit (at least 1 KiB) as a file of its own.
            _ => r.range(0, 600) as usize,
        };
        let (rounds, max_payload) = match cut {
            Cut::Header => (12, 400),
            Cut::Frame => (30, 700),
            Cut::TornCopy => (20, 500),
            Cut::Enospc => (60, 4000),
        };
        let big = if cut == Cut::Enospc {
            96 << 10
        } else {
            3 * limit
        };
        let files = (0..6)
            .map(|_| {
                let size = r.range(0, big as u64) as usize;
                let old = r
                    .next()
                    .is_multiple_of(2)
                    .then(|| r.range(0, 2000) as usize);
                (size, old)
            })
            .collect();
        let blobs = (0..6).map(|_| r.range(0, big as u64) as usize).collect();
        let blob_files = (0..3).map(|_| r.range(0, big as u64) as usize).collect();
        let target = r.range(1100, 1500) as usize;
        let threads = vec![
            "h7://crash/box/thread/a".parse().unwrap(),
            long_address(&mut r, target),
            "h7://crash/box/thread/torn".parse().unwrap(),
            "h7://crash/box/thread/b/agent/c".parse().unwrap(),
        ];
        Plan {
            cut,
            blocks,
            checkpoint_every: r.range(1, 4),
            threads,
            preseed: r.range(1, 3) as usize,
            torn_len,
            torn_zero: r.next().is_multiple_of(3),
            rounds,
            max_payload,
            files,
            blobs,
            blob_files,
        }
    }

    fn limit(&self) -> u64 {
        self.blocks * BLOCK
    }

    fn opts(&self, window_ms: u64) -> LogOptions {
        LogOptions {
            sync_window: Duration::from_millis(window_ms),
            max_tail_bytes: 4 << 20,
            checkpoint_every: self.checkpoint_every,
        }
    }
}

/// A thread address of at least `target` bytes (segments of 120 chars).
fn long_address(r: &mut Rng, target: usize) -> Address {
    const ALNUM: &[u8] = b"abcdefghijklmnopqrstuvwxyz0123456789";
    let mut s = String::from("h7://crash/box/thread/long");
    let mut k = 0;
    while s.len() < target {
        let id: String = (0..120)
            .map(|_| ALNUM[(r.next() % ALNUM.len() as u64) as usize] as char)
            .collect();
        s.push_str(&format!("/k{k}/{id}"));
        k += 1;
    }
    s.parse().unwrap()
}

fn actor() -> Address {
    "h7://crash/box/user/1".parse().unwrap()
}

fn space() -> BlobSpace {
    BlobSpace::Workspace("ws://crash/box/w".parse().unwrap())
}

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(4)
        .enable_all()
        .build()
        .unwrap()
}

fn errno_of(e: &StoreError) -> i32 {
    match e {
        StoreError::Io(e) => e.raw_os_error().unwrap_or(-1),
        _ => -1,
    }
}

fn log_name(a: &Address) -> String {
    format!("{}.log", Hash::of(a.to_string().as_bytes()))
}

fn iters() -> u64 {
    std::env::var("H7_CRASH_ITERS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(10)
}

fn base_seed() -> u64 {
    std::env::var("H7_CRASH_SEED")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or_else(|| {
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos() as u64)
                .unwrap_or(7)
        })
}

/// `<log>.torn-<start>[-<n>]` files in `dir`, by name.
fn torn_files(dir: &Path) -> BTreeMap<String, Vec<u8>> {
    fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap())
        .filter(|e| e.file_name().to_string_lossy().contains(".torn-"))
        .map(|e| {
            (
                e.file_name().to_string_lossy().into_owned(),
                fs::read(e.path()).unwrap(),
            )
        })
        .collect()
}

/// The start offset in a torn copy's name, if it is a copy of `log`.
fn torn_start(name: &str, log: &str) -> Option<u64> {
    let rest = name.strip_prefix(log)?.strip_prefix(".torn-")?;
    let start = rest.split_once('-').map_or(rest, |(s, _)| s);
    start.parse().ok()
}

/// Names of files in `dir` that are temporary files of `atomic`.
fn temps(dir: &Path) -> Vec<String> {
    let Ok(rd) = fs::read_dir(dir) else {
        return Vec::new();
    };
    rd.map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|n| atomic::temp_of(n).is_some())
        .collect()
}

// ------------------------------------------------------------------ child

/// The writer. A no-op unless the parent set `H7_CRASH_CHILD`.
#[test]
#[ignore = "child of the short-write tests: runs only with H7_CRASH_CHILD set"]
fn child_short() {
    let Some(root) = std::env::var_os(CHILD_ENV).map(PathBuf::from) else {
        return;
    };
    let seed: u64 = std::env::var(SEED_ENV).unwrap().parse().unwrap();
    let plan = Plan::new(seed, Cut::parse(&std::env::var(CUT_ENV).unwrap()));
    let src = PathBuf::from(std::env::var(SRC_ENV).unwrap());
    println!("LIMIT {}", file_size_limit());
    child_logs(&root, &plan, seed);
    child_files(&root, &plan, seed);
    child_blobs(&root, &src, &plan, seed);
    println!("DONE");
}

/// This process's RLIMIT_FSIZE in bytes, as the kernel reports it.
fn file_size_limit() -> String {
    let limits = fs::read_to_string("/proc/self/limits").unwrap();
    let line = limits
        .lines()
        .find(|l| l.starts_with("Max file size"))
        .unwrap();
    line.split_whitespace().nth(3).unwrap().to_owned()
}

fn child_logs(root: &Path, plan: &Plan, seed: u64) {
    let rt = runtime();
    rt.block_on(async {
        let s = match LogStore::open(&root.join("logs"), plan.opts(5)) {
            Ok(s) => s,
            Err(e) => {
                println!("OPEN logs {} {}", errno_of(&e), e.code());
                return;
            }
        };
        let mut tasks = Vec::new();
        for (t, a) in plan.threads.iter().enumerate() {
            let (s, a) = (s.clone(), a.clone());
            let mut r = Rng::new(seed ^ ((t as u64 + 1) << 48));
            let (rounds, max) = (plan.rounds, plan.max_payload as u64);
            tasks.push(tokio::spawn(async move {
                let (mut fails, mut failed) = (0, false);
                for _ in 0..rounds {
                    let mut last = None;
                    for _ in 0..r.range(1, 3) {
                        let size = r.range(0, max) as usize;
                        let payload = r.bytes(size);
                        match s.append(&a, NewEntry::new(actor(), "crash", payload)).await {
                            Ok(got) => {
                                println!("APP {t} {} {}", got.seq, got.hash);
                                last = Some(got.seq);
                            }
                            Err(e) => println!("APPERR {t} {}", e.code()),
                        }
                    }
                    match s.flush(&a).await {
                        Ok(()) => {
                            fails = 0;
                            if let Some(seq) = last {
                                println!("ACK {t} {seq}");
                            }
                        }
                        Err(e) => {
                            println!("ERR {t} {} {}", errno_of(&e), e.code());
                            failed = true;
                            fails += 1;
                            if fails == 3 {
                                break;
                            }
                        }
                    }
                }
                failed
            }));
        }
        let mut failed = false;
        for t in tasks {
            failed |= t.await.unwrap();
        }
        if failed {
            // The syncer retries the failing threads (they stay dirty) and counts it.
            let until = Instant::now() + Duration::from_secs(20);
            while s.sync_errors() == 0 && Instant::now() < until {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        }
        println!("SYNC_ERRORS {}", s.sync_errors());
        println!("IDX_ERRORS {}", s.idx_errors());
    });
}

fn child_files(root: &Path, plan: &Plan, seed: u64) {
    let dir = root.join("files");
    for (i, (size, _)) in plan.files.iter().enumerate() {
        let bytes = content(seed, 100 + i as u64, *size);
        match atomic::write(&dir.join(format!("f{i}")), &bytes) {
            Ok(()) => println!("FILE {i} OK {}", Hash::of(&bytes)),
            Err(e) => println!("FILE {i} ERR {}", e.raw_os_error().unwrap_or(-1)),
        }
    }
}

fn child_blobs(root: &Path, src: &Path, plan: &Plan, seed: u64) {
    let b = match BlobStore::open(&root.join("blobs"), &space()) {
        Ok(b) => b,
        Err(e) => {
            println!("OPEN blobs {} {}", errno_of(&e), e.code());
            return;
        }
    };
    for (i, size) in plan.blobs.iter().enumerate() {
        match b.put(&content(seed, 200 + i as u64, *size)) {
            Ok(h) => println!("BLOB {i} OK {h}"),
            Err(e) => println!("BLOB {i} ERR {}", errno_of(&e)),
        }
    }
    for i in 0..plan.blob_files.len() {
        match b.put_file(&src.join(format!("s{i}"))) {
            Ok(h) => println!("BLOBF {i} OK {h}"),
            Err(e) => println!("BLOBF {i} ERR {}", errno_of(&e)),
        }
    }
}

// ----------------------------------------------------------------- parent

/// What the child printed.
#[derive(Default, Debug)]
struct ChildOut {
    limit: Option<String>,
    /// Per thread: seq -> hash of every append that returned Ok.
    app: BTreeMap<usize, BTreeMap<u64, String>>,
    /// Per thread: the highest seq a flush returned Ok for.
    ack: BTreeMap<usize, u64>,
    /// (thread, errno, code) of every failed flush.
    errs: Vec<(usize, i32, String)>,
    sync_errors: Option<u64>,
    idx_errors: Option<u64>,
    files: BTreeMap<usize, Result<String, i32>>,
    blobs: BTreeMap<usize, Result<String, i32>>,
    blob_files: BTreeMap<usize, Result<String, i32>>,
    other: Vec<String>,
    done: bool,
}

fn parse(stdout: &str) -> ChildOut {
    let mut out = ChildOut::default();
    let result = |w: &[&str]| match w[2] {
        "OK" => Ok(w[3].to_owned()),
        _ => Err(w[3].parse::<i32>().unwrap()),
    };
    for line in stdout.lines() {
        // The first line shares its line with libtest's `test child_short ... `.
        let line = line.rsplit_once(" ... ").map_or(line, |(_, rest)| rest);
        let w: Vec<&str> = line.split_whitespace().collect();
        let n = |i: usize| w[i].parse::<u64>().unwrap();
        match w.first().copied() {
            Some("LIMIT") => out.limit = Some(w[1].to_owned()),
            Some("APP") => {
                out.app
                    .entry(n(1) as usize)
                    .or_default()
                    .insert(n(2), w[3].to_owned());
            }
            Some("ACK") => {
                let e = out.ack.entry(n(1) as usize).or_default();
                *e = (*e).max(n(2));
            }
            Some("ERR") => out
                .errs
                .push((n(1) as usize, w[2].parse().unwrap(), w[3].to_owned())),
            Some("SYNC_ERRORS") => out.sync_errors = Some(n(1)),
            Some("IDX_ERRORS") => out.idx_errors = Some(n(1)),
            Some("FILE") => {
                out.files.insert(n(1) as usize, result(&w));
            }
            Some("BLOB") => {
                out.blobs.insert(n(1) as usize, result(&w));
            }
            Some("BLOBF") => {
                out.blob_files.insert(n(1) as usize, result(&w));
            }
            Some("DONE") => out.done = true,
            Some("APPERR" | "OPEN") => out.other.push(line.to_owned()),
            _ => {}
        }
    }
    out
}

/// What the parent planted before the child ran.
struct Seeded {
    /// Thread 2's log length before its torn tail.
    s0: u64,
    torn: Vec<u8>,
    /// Thread 2's planted entries: seq -> hash.
    preseed: BTreeMap<u64, String>,
    planted: Vec<PathBuf>,
}

/// Thread 2 gets `preseed` flushed entries then a torn tail; old versions
/// of some files, the blob space, `put_file` sources and stale temporary
/// files are planted too.
fn plant(root: &Path, src: &Path, plan: &Plan, seed: u64) -> Seeded {
    let logs = root.join("logs");
    let a = &plan.threads[2];
    let rt = runtime();
    let (preseed, head) = rt.block_on(async {
        let s = LogStore::open(&logs, plan.opts(3_600_000)).unwrap();
        let mut got = BTreeMap::new();
        let mut head = (0, genesis_hash(a));
        for i in 0..plan.preseed {
            let e = NewEntry::new(actor(), "seed", vec![i as u8; 20]);
            let app = s.append(a, e).await.unwrap();
            got.insert(app.seq, app.hash.to_string());
            head = (app.seq, app.hash);
        }
        s.flush_all().await.unwrap();
        (got, head)
    });
    drop(rt);
    let path = logs.join(log_name(a));
    let s0 = fs::metadata(&path).unwrap().len();
    let torn = if plan.torn_zero {
        vec![0; plan.torn_len]
    } else {
        // The start of a frame that chains on: a valid length, a short body.
        let next = LogEntry {
            seq: head.0 + 1,
            prev_hash: head.1,
            time_ms: 1,
            cause: None,
            actor: actor(),
            kind: "torn".into(),
            taint: 0,
            payload: content(seed, 1, plan.torn_len).into(),
        };
        frame::encode_frame(&next).unwrap().0[..plan.torn_len].to_vec()
    };
    let mut log = fs::read(&path).unwrap();
    log.extend_from_slice(&torn);
    fs::write(&path, &log).unwrap();

    let files = root.join("files");
    fs::create_dir_all(&files).unwrap();
    for (i, (_, old)) in plan.files.iter().enumerate() {
        if let Some(n) = old {
            fs::write(
                files.join(format!("f{i}")),
                content(seed, 50 + i as u64, *n),
            )
            .unwrap();
        }
    }
    let blobs = BlobStore::open(&root.join("blobs"), &space()).unwrap();
    fs::create_dir_all(src).unwrap();
    for (i, n) in plan.blob_files.iter().enumerate() {
        fs::write(src.join(format!("s{i}")), content(seed, 300 + i as u64, *n)).unwrap();
    }
    // Left by a killed writer: the child's opens must clear the log and
    // blob ones; the files one is cleared by `atomic::remove_temps`.
    let planted = vec![
        logs.join(format!("{}.4242-7.tmp", log_name(&plan.threads[0]))),
        blobs.root().join("tmp").join("4242-7.tmp"),
        files.join("f0.4242-7.tmp"),
    ];
    for p in &planted {
        fs::write(p, b"half").unwrap();
    }
    Seeded {
        s0,
        torn,
        preseed,
        planted,
    }
}

/// Runs the child (under `ulimit -f blocks` when given) and returns its
/// stdout; panics with its output if it failed or hung.
fn run_child(root: &Path, src: &Path, seed: u64, cut: Cut, blocks: Option<u64>) -> String {
    let exe = std::env::current_exe().unwrap();
    let mut cmd = match blocks {
        Some(b) => {
            let mut c = Command::new("bash");
            c.arg("-c")
                .arg(r#"trap "" XFSZ; ulimit -f "$1"; shift; exec "$@""#)
                .arg("_")
                .arg(b.to_string())
                .arg(&exe);
            c
        }
        None => Command::new(&exe),
    };
    cmd.args([
        "--exact",
        "child_short",
        "--nocapture",
        "--test-threads=1",
        "--ignored",
    ])
    .env(CHILD_ENV, root)
    .env(SEED_ENV, seed.to_string())
    .env(CUT_ENV, cut.name())
    .env(SRC_ENV, src)
    .stdin(Stdio::null())
    .stdout(Stdio::piped())
    .stderr(Stdio::piped());
    let mut child = cmd.spawn().unwrap();
    let drain = |mut r: Box<dyn Read + Send>| {
        std::thread::spawn(move || {
            let mut s = String::new();
            let _ = r.read_to_string(&mut s);
            s
        })
    };
    let out = drain(Box::new(child.stdout.take().unwrap()));
    let err = drain(Box::new(child.stderr.take().unwrap()));
    let until = Instant::now() + CHILD_TIMEOUT;
    let status = loop {
        if let Some(st) = child.try_wait().unwrap() {
            break Some(st);
        }
        if Instant::now() > until {
            let _ = child.kill();
            let _ = child.wait();
            break None;
        }
        std::thread::sleep(Duration::from_millis(2));
    };
    let (out, err) = (out.join().unwrap(), err.join().unwrap());
    match status {
        Some(st) if st.success() => out,
        st => panic!(
            "seed {seed} {}: child {st:?}\n--- stdout\n{out}\n--- stderr\n{err}",
            cut.name()
        ),
    }
}

/// A log as found on disk: its verified entries, where they end, its length.
struct OnDisk {
    entries: Vec<(u64, String)>,
    end: u64,
    bytes: Vec<u8>,
    header_len: u64,
}

fn on_disk(path: &Path, a: &Address, ctx: &str) -> OnDisk {
    let bytes = fs::read(path).unwrap_or_default();
    let header_len = frame::header_len(&a.to_string());
    let header = frame::read_header(path).unwrap_or_else(|e| panic!("{ctx}: header: {e}"));
    let Some(h) = header else {
        return OnDisk {
            entries: Vec::new(),
            end: 0,
            bytes,
            header_len,
        };
    };
    assert_eq!(h.address, a.to_string(), "{ctx}");
    let scan = frame::scan_file(
        path,
        h.len,
        None,
        ChainStart::genesis(a),
        Some(0),
        usize::MAX,
    )
    .unwrap_or_else(|e| panic!("{ctx}: a short write made the log unreadable: {e}"));
    OnDisk {
        entries: scan
            .entries
            .iter()
            .map(|e| (e.entry.seq, e.hash.to_string()))
            .collect(),
        end: scan.end,
        bytes,
        header_len,
    }
}

/// What a run of the parent saw, for the coverage summary.
#[derive(Default, Debug)]
struct Seen {
    runs: u64,
    mid_header: u64,
    mid_frame: u64,
    mid_copy: u64,
    failed_flushes: u64,
    failed_files: u64,
    failed_blobs: u64,
    idx_errors: u64,
    cut_rewritten: u64,
    cut_copied: u64,
}

/// One run: plant, run the child, check everything with no limit.
/// `before` and `after` run around the child (the tmpfs shrinks, then grows).
fn run_once(
    root: &Path,
    src: &Path,
    seed: u64,
    cut: Cut,
    seen: &mut Seen,
    before: impl FnOnce(),
    after: impl FnOnce(),
) {
    let plan = Plan::new(seed, cut);
    let ctx = format!("seed {seed} {}", cut.name());
    let seeded = plant(root, src, &plan, seed);
    before();
    let stdout = run_child(
        root,
        src,
        seed,
        cut,
        (cut != Cut::Enospc).then_some(plan.blocks),
    );
    after();
    let out = parse(&stdout);
    let ctx = format!("{ctx}\n--- child stdout\n{stdout}");
    assert!(out.done, "{ctx}");
    assert!(out.other.is_empty(), "{ctx}");
    if cut != Cut::Enospc {
        // bash outside POSIX mode counts `ulimit -f` in 1024-byte blocks.
        assert_eq!(
            out.limit.as_deref(),
            Some(plan.limit().to_string().as_str()),
            "{ctx}"
        );
    }
    seen.runs += 1;
    for (t, errno, code) in &out.errs {
        assert_eq!(*errno, cut.errno(), "thread {t} flush failed {code}: {ctx}");
    }
    if !out.errs.is_empty() {
        seen.failed_flushes += 1;
        assert!(
            out.sync_errors.unwrap() > 0,
            "flushes failed but the syncer counted no failure: {ctx}"
        );
    }
    seen.idx_errors += u64::from(out.idx_errors.unwrap_or(0) > 0);
    for p in &seeded.planted[..2] {
        assert!(!p.exists(), "{} not cleared on open: {ctx}", p.display());
    }

    check_files(root, &plan, &out, seed, seen, &ctx);
    check_blobs(root, src, &plan, &out, seed, seen, &ctx);
    check_logs(root, &plan, &out, &seeded, seen, &ctx);
}

fn check_files(root: &Path, plan: &Plan, out: &ChildOut, seed: u64, seen: &mut Seen, ctx: &str) {
    let dir = root.join("files");
    assert_eq!(out.files.len(), plan.files.len(), "{ctx}");
    for (i, (size, old)) in plan.files.iter().enumerate() {
        let path = dir.join(format!("f{i}"));
        let found = fs::read(&path);
        match &out.files[&i] {
            Ok(h) => {
                let found = found.unwrap();
                assert_eq!(Hash::of(&found).to_string(), *h, "f{i}: {ctx}");
                assert_eq!(found, content(seed, 100 + i as u64, *size), "f{i}: {ctx}");
            }
            Err(errno) => {
                seen.failed_files += 1;
                assert_eq!(*errno, plan.cut.errno(), "f{i}: {ctx}");
                match old {
                    Some(n) => assert_eq!(
                        found.unwrap(),
                        content(seed, 50 + i as u64, *n),
                        "f{i}: a failed write must keep the old file: {ctx}"
                    ),
                    None => assert!(found.is_err(), "f{i}: a failed write left a file: {ctx}"),
                }
            }
        }
    }
    // A failed write removes its own temporary file; only the planted one
    // is left, and `remove_temps` (run at open by owners) clears it.
    assert_eq!(temps(&dir), ["f0.4242-7.tmp"], "{ctx}");
    atomic::remove_temps(&dir, |_| true);
    assert!(temps(&dir).is_empty(), "{ctx}");
}

fn check_blobs(
    root: &Path,
    src: &Path,
    plan: &Plan,
    out: &ChildOut,
    seed: u64,
    seen: &mut Seen,
    ctx: &str,
) {
    let b = BlobStore::open(&root.join("blobs"), &space()).unwrap();
    assert_eq!(
        fs::read_dir(b.root().join("tmp")).unwrap().count(),
        0,
        "tmp/ not cleared on open: {ctx}"
    );
    let mut check = |res: &Result<String, i32>, bytes: Vec<u8>, what: String| {
        let hash = Hash::of(&bytes);
        match res {
            Ok(h) => {
                assert_eq!(hash.to_string(), *h, "{what}: {ctx}");
                assert_eq!(b.get(&hash).unwrap(), Some(bytes), "{what}: {ctx}");
            }
            Err(errno) => {
                seen.failed_blobs += 1;
                assert_eq!(*errno, plan.cut.errno(), "{what}: {ctx}");
                // Absent, or whole (never a partial file under the final name).
                match b.get(&hash) {
                    Ok(None) => {}
                    Ok(Some(got)) => assert_eq!(got, bytes, "{what}: {ctx}"),
                    Err(e) => panic!("{what}: a failed put left a bad blob: {e}: {ctx}"),
                }
            }
        }
    };
    assert_eq!(out.blobs.len(), plan.blobs.len(), "{ctx}");
    for (i, n) in plan.blobs.iter().enumerate() {
        check(
            &out.blobs[&i],
            content(seed, 200 + i as u64, *n),
            format!("blob {i}"),
        );
    }
    assert_eq!(out.blob_files.len(), plan.blob_files.len(), "{ctx}");
    for (i, n) in plan.blob_files.iter().enumerate() {
        let bytes = fs::read(src.join(format!("s{i}"))).unwrap();
        assert_eq!(bytes.len(), *n);
        check(&out.blob_files[&i], bytes, format!("blob file {i}"));
    }
    // Every file under a final name holds the bytes its name says.
    for prefix in fs::read_dir(b.root()).unwrap().map(|e| e.unwrap()) {
        let name = prefix.file_name().to_string_lossy().into_owned();
        if name.len() != 2 || !prefix.path().is_dir() {
            continue;
        }
        for blob in fs::read_dir(prefix.path()).unwrap().map(|e| e.unwrap()) {
            let rest = blob.file_name().to_string_lossy().into_owned();
            let bytes = fs::read(blob.path()).unwrap();
            assert_eq!(
                Hash::of(&bytes).to_string(),
                format!("{name}{rest}"),
                "a partial blob under its final name: {ctx}"
            );
        }
    }
}

fn check_logs(
    root: &Path,
    plan: &Plan,
    out: &ChildOut,
    seeded: &Seeded,
    seen: &mut Seen,
    ctx: &str,
) {
    let logs = root.join("logs");
    let torn_log = log_name(&plan.threads[2]);

    // Torn copies the child made. The only bytes it had to keep aside were
    // the planted tail: kept whole, under `.torn-<s0>`, or (when that copy
    // failed) not at all. Any other copy is a copy of the store's own
    // unsynced frames, or a partial copy of a copy that failed.
    let after_child = torn_files(&logs);
    let want = format!("{torn_log}.torn-{}", seeded.s0);
    for (name, bytes) in &after_child {
        assert!(
            *name == want && *bytes == seeded.torn,
            "unexpected torn copy {name} ({} bytes; planted tail {} bytes at {}): {:?}: {ctx}",
            bytes.len(),
            seeded.torn.len(),
            seeded.s0,
            after_child.keys().collect::<Vec<_>>()
        );
    }
    if !seeded.torn.is_empty() && matches!(plan.cut, Cut::Header | Cut::Frame) {
        assert!(
            after_child.contains_key(&want),
            "the planted tail was not kept: {ctx}"
        );
    }
    if plan.cut == Cut::TornCopy && out.errs.iter().any(|(t, _, _)| *t == 2) {
        seen.mid_copy += 1;
    }

    // I1 and I3 from the files alone.
    let mut disk = Vec::new();
    for (t, a) in plan.threads.iter().enumerate() {
        let path = logs.join(log_name(a));
        let d = on_disk(&path, a, &format!("thread {t}: {ctx}"));
        let mut appended = out.app.get(&t).cloned().unwrap_or_default();
        let mut acked = out.ack.get(&t).copied().unwrap_or(0);
        if t == 2 {
            appended.extend(seeded.preseed.clone());
            acked = acked.max(seeded.preseed.len() as u64);
        }
        for (seq, hash) in &d.entries {
            assert_eq!(
                appended.get(seq),
                Some(hash),
                "thread {t} #{seq} on disk was never appended: {ctx}"
            );
        }
        assert!(
            d.entries.len() as u64 >= acked,
            "thread {t}: #{acked} was acknowledged, the log has {}: {ctx}",
            d.entries.len()
        );
        let len = d.bytes.len() as u64;
        if t == 1 && len > 0 && len < d.header_len {
            seen.mid_header += 1;
        }
        if len > d.end && d.end >= d.header_len && t != 2 {
            seen.mid_frame += 1;
        }
        disk.push(d);
    }

    // Reopen with no limit: same heads, verify passes, nothing bad, and a
    // later append and flush succeed.
    let rt = runtime();
    rt.block_on(async {
        let s = LogStore::open(&logs, plan.opts(3_600_000)).unwrap();
        for (t, a) in plan.threads.iter().enumerate() {
            let d = &disk[t];
            let want = d
                .entries
                .last()
                .map_or((0, genesis_hash(a).to_string()), |(s, h)| (*s, h.clone()));
            let (seq, h) = s.durable_head(a).await.unwrap();
            assert_eq!((seq, h.to_string()), want, "thread {t}: {ctx}");
            let (seq, h) = s.verify(a).await.unwrap();
            assert_eq!((seq, h.to_string()), want, "thread {t}: {ctx}");
        }
        let heads = s.disk_heads().unwrap();
        assert_eq!(s.bad_logs(), 0, "{:?}: {ctx}", s.last_bad_log());
        let nonempty = disk.iter().filter(|d| !d.entries.is_empty()).count();
        assert_eq!(heads.len(), nonempty, "{ctx}");
        let mut after = Vec::new();
        for a in &plan.threads {
            let e = NewEntry::new(actor(), "after", b"after".to_vec());
            after.push(s.append(a, e).await.unwrap());
        }
        for a in &plan.threads {
            s.flush(a).await.unwrap_or_else(|e| panic!("{e}: {ctx}"));
        }
        for (t, a) in plan.threads.iter().enumerate() {
            assert_eq!(after[t].seq, disk[t].entries.len() as u64 + 1, "{ctx}");
            assert_eq!(
                s.verify(a).await.unwrap(),
                (after[t].seq, after[t].hash),
                "{ctx}"
            );
        }
    });
    drop(rt);

    // I4: the copies the child kept are untouched; every byte the reopened
    // store cut is either kept in exactly one new copy or was rewritten in
    // place (it was a prefix of what was written over it).
    let now = torn_files(&logs);
    for (name, bytes) in &after_child {
        assert_eq!(now.get(name), Some(bytes), "{name} was changed: {ctx}");
    }
    let mut new: Vec<&String> = now
        .keys()
        .filter(|n| !after_child.contains_key(*n))
        .collect();
    for (t, a) in plan.threads.iter().enumerate() {
        let d = &disk[t];
        let name = log_name(a);
        let cut_bytes = &d.bytes[d.end as usize..];
        let copies: Vec<&String> = new
            .iter()
            .copied()
            .filter(|n| torn_start(n, &name).is_some())
            .collect();
        new.retain(|n| torn_start(n, &name).is_none());
        if cut_bytes.is_empty() {
            assert!(copies.is_empty(), "thread {t}: {copies:?}: {ctx}");
            continue;
        }
        assert!(copies.len() <= 1, "thread {t}: {copies:?}: {ctx}");
        if let Some(c) = copies.first() {
            assert_eq!(torn_start(c, &name), Some(d.end), "{ctx}");
            assert_eq!(now[*c], cut_bytes, "thread {t}: {c}: {ctx}");
            seen.cut_copied += 1;
        } else {
            let log = fs::read(logs.join(&name)).unwrap();
            let at = d.end as usize;
            assert!(
                log.get(at..at + cut_bytes.len()) == Some(cut_bytes),
                "thread {t}: {} cut bytes at {} were neither kept nor rewritten: {ctx}",
                cut_bytes.len(),
                d.end
            );
            seen.cut_rewritten += 1;
        }
    }
    assert!(new.is_empty(), "{new:?}: {ctx}");

    // I5: the heads are the same with or without the `.idx` sidecars.
    let heads = |logs: &Path| {
        let rt = runtime();
        rt.block_on(async {
            let s = LogStore::open(logs, plan.opts(3_600_000)).unwrap();
            let mut got = Vec::new();
            for a in &plan.threads {
                got.push(s.verify(a).await.unwrap());
            }
            assert_eq!(s.disk_heads().unwrap().len(), plan.threads.len(), "{ctx}");
            assert_eq!(s.bad_logs(), 0, "{ctx}");
            got
        })
    };
    let with_idx = heads(&logs);
    for e in fs::read_dir(&logs).unwrap().map(|e| e.unwrap()) {
        if e.path().extension().is_some_and(|x| x == "idx") {
            fs::remove_file(e.path()).unwrap();
        }
    }
    assert_eq!(heads(&logs), with_idx, "{ctx}");
}

#[test]
fn short_writes_under_a_file_size_limit_lose_nothing_acknowledged() {
    let base = base_seed();
    let n = iters();
    println!("short writes: {n} runs, H7_CRASH_SEED={base}");
    let mut seen = Seen::default();
    for i in 0..n {
        let cut = [Cut::Header, Cut::Frame, Cut::TornCopy][(i % 3) as usize];
        let seed = base.wrapping_add(i);
        let dir = tempfile::tempdir().unwrap();
        let (root, src) = (dir.path().join("home"), dir.path().join("src"));
        run_once(&root, &src, seed, cut, &mut seen, || {}, || {});
    }
    println!("short writes: {seen:?}");
    if n >= 3 {
        assert!(seen.mid_header > 0, "no run cut a header: {seen:?}");
        assert!(seen.mid_frame > 0, "no run cut a frame: {seen:?}");
        assert!(seen.mid_copy > 0, "no run cut a torn copy: {seen:?}");
        assert!(seen.failed_files > 0 && seen.failed_blobs > 0, "{seen:?}");
    }
}

/// `sudo -n <args>`; the error says why it could not run.
fn sudo(args: &[&str]) -> Result<(), String> {
    let out = Command::new("sudo")
        .arg("-n")
        .args(args)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| e.to_string())?;
    if out.status.success() {
        Ok(())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_owned())
    }
}

/// A tmpfs mounted for the test, unmounted on drop.
struct Tmpfs(PathBuf);

impl Tmpfs {
    fn resize(&self, size: &str) {
        let opt = format!("remount,size={size}");
        sudo(&["mount", "-o", &opt, &self.0.to_string_lossy()]).unwrap();
    }

    /// Bytes in use, from `df`.
    fn used(&self) -> u64 {
        let out = Command::new("df")
            .args(["-B1", "--output=used"])
            .arg(&self.0)
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&out.stdout).into_owned();
        text.lines().nth(1).unwrap().trim().parse().unwrap()
    }
}

impl Drop for Tmpfs {
    fn drop(&mut self) {
        let p = self.0.to_string_lossy().into_owned();
        if sudo(&["umount", &p]).is_err() {
            let _ = sudo(&["umount", "-l", &p]);
        }
    }
}

#[test]
fn a_full_tmpfs_loses_nothing_acknowledged() {
    if let Err(why) = sudo(&["true"]) {
        println!("skipped: `sudo -n true` failed ({why}), so no tmpfs for a real ENOSPC");
        return;
    }
    let mnt = tempfile::tempdir().unwrap();
    let path = mnt.path().to_string_lossy().into_owned();
    if let Err(why) = sudo(&[
        "mount",
        "-t",
        "tmpfs",
        "-o",
        "size=16m,mode=1777",
        "tmpfs",
        &path,
    ]) {
        println!("skipped: cannot mount a tmpfs ({why})");
        return;
    }
    let fs_ = Tmpfs(mnt.path().to_path_buf());
    let base = base_seed();
    let n = iters();
    println!("tmpfs: {n} runs, H7_CRASH_SEED={base}");
    let mut seen = Seen::default();
    let src_dir = tempfile::tempdir().unwrap();
    for i in 0..n {
        let seed = base.wrapping_add(i);
        let root = fs_.0.join(format!("home{i}"));
        let src = src_dir.path().join(format!("src{i}"));
        fs_.resize("16m");
        run_once(
            &root,
            &src,
            seed,
            Cut::Enospc,
            &mut seen,
            || {
                // 256 KiB free (whole pages) for the child.
                let size = (fs_.used() + (256 << 10)).div_ceil(4096) * 4096;
                fs_.resize(&size.to_string());
            },
            || fs_.resize("16m"),
        );
        fs::remove_dir_all(&root).unwrap();
        fs::remove_dir_all(&src).unwrap();
    }
    println!("tmpfs: {seen:?}");
    if n >= 3 {
        assert!(seen.failed_flushes > 0, "the disk never filled: {seen:?}");
    }
}

// ------------------------------------------- write_frames after a failure

#[test]
fn a_retry_over_its_own_short_write_keeps_no_copy_and_syncs_the_folder() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("t.log");
    // What a write of these bytes that the disk cut short left behind.
    fs::write(&path, b"head").unwrap();
    let syncs = frame::write_frames(&path, 0, b"header and frames").unwrap();
    assert_eq!(fs::read(&path).unwrap(), b"header and frames");
    assert!(torn_files(dir.path()).is_empty());
    // The failed write may have made the file: its name is synced too.
    assert_eq!(syncs, 2);
}

#[test]
fn a_retry_into_an_empty_file_it_made_syncs_the_folder() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("t.log");
    fs::write(&path, b"").unwrap();
    assert_eq!(frame::write_frames(&path, 0, b"header").unwrap(), 2);
    // Appending to a log that is whole syncs only the data.
    assert_eq!(frame::write_frames(&path, 6, b"frame").unwrap(), 1);
    assert_eq!(fs::read(&path).unwrap(), b"headerframe");
}
