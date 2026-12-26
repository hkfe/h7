#![allow(clippy::expect_used, clippy::unwrap_used)]

//! Rotation at the sizes H7 really uses (`[limits] log_size_mb` and
//! `log_files`, built with `LogRotation::from_limits`), with pruning.
//!
//! The core check is the suffix property: reading `server.log.N` down to
//! `server.log.1` and then `server.log` gives, for each writer thread, a
//! run of its lines with no gap and no repeat that ends at its last line.
//! Pruning only ever drops the oldest lines, so what survives is exactly a
//! suffix of what each thread wrote.

use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Barrier, Mutex};

use h7_trace::{LogRotation, RotatingLog};

const MB: u64 = 1024 * 1024;

/// A fixed-size line, `t<thread> n<number> <seq> xxx...\n`, `len` bytes.
fn line(thread: usize, n: usize, seq: u64, len: usize) -> Vec<u8> {
    let head = format!("t{thread:02} n{n:08} s{seq:012} ");
    assert!(head.len() < len, "line length {len} too short");
    let mut out = head.into_bytes();
    out.resize(len - 1, b'x');
    out.push(b'\n');
    out
}

/// `(thread, number, seq)` of a line written by [`line`].
fn parse(text: &str) -> (usize, usize, u64) {
    let mut parts = text.split(' ');
    let t = parts.next().unwrap().strip_prefix('t').unwrap();
    let n = parts.next().unwrap().strip_prefix('n').unwrap();
    let s = parts.next().unwrap().strip_prefix('s').unwrap();
    (t.parse().unwrap(), n.parse().unwrap(), s.parse().unwrap())
}

fn names(dir: &Path) -> Vec<String> {
    let mut out: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    out.sort();
    out
}

/// Every file is `server.log` or `server.log.<1..=files>`, none is above
/// `max_bytes` plus one line, and no line is split. Returns the lines
/// oldest first: `server.log.<files>` down to `.1`, then `server.log`.
fn read_oldest_first(dir: &Path, rotation: LogRotation, line_len: usize) -> Vec<String> {
    let names = names(dir);
    assert!(
        names.len() <= rotation.files + 1,
        "{} files, at most {} allowed: {names:?}",
        names.len(),
        rotation.files + 1
    );
    let mut order: Vec<String> = (1..=rotation.files)
        .rev()
        .map(|n| format!("server.log.{n}"))
        .collect();
    order.push("server.log".to_owned());
    for name in &names {
        assert!(order.contains(name), "unexpected file {name}");
    }
    let mut lines = Vec::new();
    for name in order.iter().filter(|n| names.contains(n)) {
        let text = std::fs::read_to_string(dir.join(name)).unwrap();
        let len = u64::try_from(text.len()).unwrap();
        assert_eq!(text.len() % line_len, 0, "{name}: a line was split");
        assert!(
            len <= rotation.max_bytes + u64::try_from(line_len).unwrap(),
            "{name}: {len} bytes, max {} plus one line",
            rotation.max_bytes
        );
        for l in text.lines() {
            assert_eq!(l.len() + 1, line_len, "{name}: a line was split: {l:.40}");
            lines.push(l.to_owned());
        }
    }
    lines
}

/// The suffix property: per thread, strictly increasing by one and ending
/// at `per_thread - 1`. A thread that ran ahead of the others can have had
/// every line pruned; it then has no run (`None`). Returns where each
/// thread's surviving run starts.
fn assert_suffix(lines: &[String], threads: usize, per_thread: usize) -> Vec<Option<usize>> {
    let mut runs: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    for l in lines {
        let (t, n, _) = parse(l);
        assert!(t < threads, "thread {t}");
        runs.entry(t).or_default().push(n);
    }
    assert!(!runs.is_empty(), "nothing survived");
    (0..threads)
        .map(|t| {
            let run = runs.get(&t)?;
            for pair in run.windows(2) {
                assert_eq!(
                    pair[1],
                    pair[0] + 1,
                    "thread {t}: {} then {} (a gap, a repeat or out of order)",
                    pair[0],
                    pair[1]
                );
            }
            assert_eq!(*run.last()?, per_thread - 1, "thread {t}: newest lost");
            Some(run[0])
        })
        .collect()
}

/// With one mutex the writes have one order, numbered by `seq` under the
/// lock: what survives is exactly the newest `seq`s, `first..total`, with
/// no gap and no repeat. Returns `first`.
fn assert_global_suffix(lines: &[String], total: u64) -> u64 {
    let seqs: Vec<u64> = lines.iter().map(|l| parse(l).2).collect();
    for pair in seqs.windows(2) {
        assert_eq!(pair[1], pair[0] + 1, "seq {} then {}", pair[0], pair[1]);
    }
    assert_eq!(seqs.last().copied(), Some(total - 1), "newest lost");
    seqs[0]
}

/// `threads` threads write their lines `from..to` through one
/// `Arc<Mutex<RotatingLog>>`, numbered from `seq` under the lock. The log
/// is dropped (closed) at the end. Returns the next `seq`.
fn write_through_mutex(
    dir: &Path,
    rotation: LogRotation,
    threads: usize,
    lines: std::ops::Range<usize>,
    line_len: usize,
    seq: u64,
) -> u64 {
    let log = Arc::new(Mutex::new((RotatingLog::open(dir, rotation).unwrap(), seq)));
    let barrier = Arc::new(Barrier::new(threads));
    let handles: Vec<_> = (0..threads)
        .map(|t| {
            let (log, barrier, lines) = (log.clone(), barrier.clone(), lines.clone());
            std::thread::spawn(move || {
                barrier.wait();
                for n in lines {
                    let mut guard = log.lock().unwrap();
                    let (log, seq) = &mut *guard;
                    log.write_all(&line(t, n, *seq, line_len)).unwrap();
                    *seq += 1;
                }
            })
        })
        .collect();
    for h in handles {
        h.join().unwrap();
    }
    let (mut log, next) = Arc::into_inner(log).unwrap().into_inner().unwrap();
    log.flush().unwrap();
    drop(log);
    next
}

/// Total bytes that survived, from the lines read back.
fn bytes(lines: &[String], line_len: usize) -> u64 {
    u64::try_from(lines.len() * line_len).unwrap()
}

/// Once more than `(files + 1) * max_bytes` was written, every kept file
/// is there and the rotated ones are full: at least `files * max_bytes`
/// survived, so pruning dropped no more than it had to.
fn assert_full(dir: &Path, rotation: LogRotation, lines: &[String], line_len: usize) {
    assert_eq!(names(dir).len(), rotation.files + 1, "{:?}", names(dir));
    let kept = bytes(lines, line_len);
    assert!(
        kept > u64::try_from(rotation.files).unwrap() * rotation.max_bytes,
        "only {kept} bytes kept"
    );
}

// [limits] log_size_mb = 1, log_files = 3; 8 threads write about 6.4 MB
// through a mutex.
#[test]
fn one_mb_three_files_under_eight_threads_keeps_a_suffix() {
    const THREADS: usize = 8;
    const PER_THREAD: usize = 800;
    const LEN: usize = 1000;
    let dir = tempfile::tempdir().unwrap();
    let rotation = LogRotation::from_limits(1, 3);
    let total = write_through_mutex(dir.path(), rotation, THREADS, 0..PER_THREAD, LEN, 0);
    let lines = read_oldest_first(dir.path(), rotation, LEN);
    assert_suffix(&lines, THREADS, PER_THREAD);
    assert!(
        assert_global_suffix(&lines, total) > 0,
        "nothing was pruned"
    );
    assert_full(dir.path(), rotation, &lines, LEN);
}

/// `RotatingLog` that reports when the worker thread drops it, which is
/// only after the worker has written and flushed everything it was sent
/// (the `WorkerGuard` waits at most about a second, see #1101).
struct Tracked {
    log: RotatingLog,
    _dropped: std::sync::mpsc::Sender<()>,
}

impl Write for Tracked {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.log.write(buf)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.log.flush()
    }
}

fn write_through_non_blocking(
    dir: &Path,
    rotation: LogRotation,
    threads: usize,
    per_thread: usize,
    line_len: usize,
) {
    let (dropped, worker_done) = std::sync::mpsc::channel();
    let (writer, guard) = tracing_appender::non_blocking::NonBlockingBuilder::default()
        .lossy(false)
        .finish(Tracked {
            log: RotatingLog::open(dir, rotation).unwrap(),
            _dropped: dropped,
        });
    let barrier = Arc::new(Barrier::new(threads));
    let handles: Vec<_> = (0..threads)
        .map(|t| {
            let (mut writer, barrier) = (writer.clone(), barrier.clone());
            std::thread::spawn(move || {
                barrier.wait();
                for n in 0..per_thread {
                    writer.write_all(&line(t, n, 0, line_len)).unwrap();
                }
            })
        })
        .collect();
    for h in handles {
        h.join().unwrap();
    }
    drop(writer);
    drop(guard);
    // Disconnected once the worker has dropped the log.
    assert!(worker_done.recv().is_err());
}

// The same through tracing_appender's non-blocking worker, as the server
// runs it: the channel keeps each thread's order, so the suffix holds.
#[test]
fn one_mb_three_files_through_the_non_blocking_writer_keeps_a_suffix() {
    const THREADS: usize = 8;
    const PER_THREAD: usize = 800;
    const LEN: usize = 1000;
    let dir = tempfile::tempdir().unwrap();
    let rotation = LogRotation::from_limits(1, 3);
    write_through_non_blocking(dir.path(), rotation, THREADS, PER_THREAD, LEN);
    let lines = read_oldest_first(dir.path(), rotation, LEN);
    assert_suffix(&lines, THREADS, PER_THREAD);
    assert_full(dir.path(), rotation, &lines, LEN);
}

// log_files = 1: server.log and server.log.1, nothing more.
#[test]
fn one_old_file_is_the_floor() {
    const LEN: usize = 1000;
    let dir = tempfile::tempdir().unwrap();
    let rotation = LogRotation::from_limits(1, 1);
    let total = write_through_mutex(dir.path(), rotation, 4, 0..1200, LEN, 0); // 4.8 MB
    let lines = read_oldest_first(dir.path(), rotation, LEN);
    assert_suffix(&lines, 4, 1200);
    assert!(
        assert_global_suffix(&lines, total) > 0,
        "nothing was pruned"
    );
    assert_full(dir.path(), rotation, &lines, LEN);
}

// log_files = 100 with about 12 MB written: no file is pruned, so every
// line of every thread is still there.
#[test]
fn a_hundred_files_prune_nothing_below_the_cap() {
    const THREADS: usize = 4;
    const PER_THREAD: usize = 3000;
    const LEN: usize = 1000;
    let dir = tempfile::tempdir().unwrap();
    let rotation = LogRotation::from_limits(1, 100);
    let total = write_through_mutex(dir.path(), rotation, THREADS, 0..PER_THREAD, LEN, 0);
    let lines = read_oldest_first(dir.path(), rotation, LEN);
    let starts = assert_suffix(&lines, THREADS, PER_THREAD);
    assert_eq!(
        starts,
        [Some(0); THREADS],
        "a line was pruned below the cap"
    );
    assert_eq!(assert_global_suffix(&lines, total), 0, "a line was pruned");
    // 12 MB in files of a little over 1 MB each.
    let count = names(dir.path()).len();
    assert!((11..=13).contains(&count), "{count} files");
}

fn open_in(dir: &Path) -> RotatingLog {
    RotatingLog::open(dir, LogRotation::from_limits(1, 3)).unwrap()
}

// A line of exactly log_size_mb does not take server.log past the limit:
// the next line still goes into the same file, the one after rotates.
#[test]
fn a_line_of_exactly_one_mb_does_not_rotate() {
    let dir = tempfile::tempdir().unwrap();
    let mut log = open_in(dir.path());
    let big = line(0, 0, 0, usize::try_from(MB).unwrap());
    let small = line(0, 1, 0, 100);
    log.write_all(&big).unwrap();
    log.write_all(&small).unwrap();
    log.flush().unwrap();
    assert_eq!(names(dir.path()), ["server.log"]);
    log.write_all(&line(0, 2, 0, 100)).unwrap();
    log.flush().unwrap();
    assert_eq!(names(dir.path()), ["server.log", "server.log.1"]);
    let one = std::fs::read(dir.path().join("server.log.1")).unwrap();
    assert_eq!(one, [big, small].concat());
    let now = std::fs::read(dir.path().join("server.log")).unwrap();
    assert_eq!(now, line(0, 2, 0, 100));
}

// One byte more and the next line starts a new file; the big line stays
// whole in server.log.1.
#[test]
fn a_line_of_one_mb_and_a_byte_rotates_before_the_next() {
    let dir = tempfile::tempdir().unwrap();
    let mut log = open_in(dir.path());
    let big = line(0, 0, 0, usize::try_from(MB + 1).unwrap());
    log.write_all(&big).unwrap();
    log.flush().unwrap();
    assert_eq!(names(dir.path()), ["server.log"]);
    let small = line(0, 1, 0, 100);
    log.write_all(&small).unwrap();
    log.flush().unwrap();
    assert_eq!(names(dir.path()), ["server.log", "server.log.1"]);
    assert_eq!(std::fs::read(dir.path().join("server.log.1")).unwrap(), big);
    assert_eq!(std::fs::read(dir.path().join("server.log")).unwrap(), small);
}

// The spec defaults (log_size_mb = 10, log_files = 5): about 70 MB from 16
// threads. Run on the devbox with `-- --ignored`.
#[test]
#[ignore = "writes about 70 MB; run explicitly"]
fn spec_defaults_under_sixteen_threads_keep_a_suffix() {
    const THREADS: usize = 16;
    const PER_THREAD: usize = 4500;
    const LEN: usize = 1024;
    let dir = tempfile::tempdir().unwrap();
    let rotation = LogRotation::from_limits(10, 5);
    let total = write_through_mutex(dir.path(), rotation, THREADS, 0..PER_THREAD, LEN, 0);
    let lines = read_oldest_first(dir.path(), rotation, LEN);
    assert_suffix(&lines, THREADS, PER_THREAD);
    assert!(
        assert_global_suffix(&lines, total) > 0,
        "nothing was pruned"
    );
    assert_full(dir.path(), rotation, &lines, LEN);
}

// The spec defaults through the non-blocking writer.
#[test]
#[ignore = "writes about 70 MB; run explicitly"]
fn spec_defaults_through_the_non_blocking_writer_keep_a_suffix() {
    const THREADS: usize = 16;
    const PER_THREAD: usize = 4500;
    const LEN: usize = 1024;
    let dir = tempfile::tempdir().unwrap();
    let rotation = LogRotation::from_limits(10, 5);
    write_through_non_blocking(dir.path(), rotation, THREADS, PER_THREAD, LEN);
    let lines = read_oldest_first(dir.path(), rotation, LEN);
    assert_suffix(&lines, THREADS, PER_THREAD);
    assert_full(dir.path(), rotation, &lines, LEN);
}

// log_files = 100 past the cap: about 110 MB, exactly 101 files, suffix.
#[test]
#[ignore = "writes about 110 MB; run explicitly"]
fn a_hundred_files_past_the_cap_keep_a_suffix() {
    const THREADS: usize = 8;
    const PER_THREAD: usize = 14_000;
    const LEN: usize = 1000;
    let dir = tempfile::tempdir().unwrap();
    let rotation = LogRotation::from_limits(1, 100);
    let total = write_through_mutex(dir.path(), rotation, THREADS, 0..PER_THREAD, LEN, 0);
    let lines = read_oldest_first(dir.path(), rotation, LEN);
    assert_suffix(&lines, THREADS, PER_THREAD);
    assert!(
        assert_global_suffix(&lines, total) > 0,
        "nothing was pruned"
    );
    assert_full(dir.path(), rotation, &lines, LEN);
}

// A restart: past the limit, drop the log, open it again with the same
// rotation and go on. The count limit and the suffix hold across it.
#[test]
fn a_restart_keeps_the_count_and_the_suffix() {
    const LEN: usize = 1000;
    const FIRST: usize = 2500; // 10 MB first, then 2.8 MB per restart
    const THREADS: usize = 4;
    let dir = tempfile::tempdir().unwrap();
    let rotation = LogRotation::from_limits(1, 3);
    let seq = write_through_mutex(dir.path(), rotation, THREADS, 0..FIRST, LEN, 0);
    let lines = read_oldest_first(dir.path(), rotation, LEN);
    assert_suffix(&lines, THREADS, FIRST);
    assert_global_suffix(&lines, seq);
    // Restart in the middle of a file: server.log is part full.
    let seq = write_through_mutex(dir.path(), rotation, THREADS, FIRST..FIRST + 700, LEN, seq);
    let lines = read_oldest_first(dir.path(), rotation, LEN);
    assert_suffix(&lines, THREADS, FIRST + 700);
    assert_global_suffix(&lines, seq);
    assert_full(dir.path(), rotation, &lines, LEN);
    // And once more, right after.
    let range = FIRST + 700..FIRST + 1400;
    let seq = write_through_mutex(dir.path(), rotation, THREADS, range, LEN, seq);
    let lines = read_oldest_first(dir.path(), rotation, LEN);
    assert_suffix(&lines, THREADS, FIRST + 1400);
    assert_global_suffix(&lines, seq);
    assert_full(dir.path(), rotation, &lines, LEN);
}

// A failed rotation is an Err from the write it came from, and the next
// write that is reported Ok is really on disk. The rotation restarts on a
// fresh, empty server.log (as after another writer rotated it) and cannot
// move it to server.log.1, which is a folder. A failure reported as Ok, or
// a broken file-rotate kept after the failure (it then answers Ok and
// writes nothing), fails here.
#[test]
fn a_failed_rotation_is_an_err_and_the_next_ok_write_is_on_disk() {
    let dir = tempfile::tempdir().unwrap();
    let rotation = LogRotation {
        max_bytes: 100,
        files: 3,
    };
    let mut log = RotatingLog::open(dir.path(), rotation).unwrap();
    // Past max_bytes: the next write rotates first.
    log.write_all(&line(0, 0, 0, 200)).unwrap();
    log.flush().unwrap();
    std::fs::remove_file(dir.path().join("server.log")).unwrap();
    let blocker = dir.path().join("server.log.1");
    std::fs::create_dir(&blocker).unwrap();
    std::fs::write(blocker.join("keep"), b"x").unwrap();

    let failed = line(0, 1, 0, 64);
    assert!(
        log.write_all(&failed).is_err(),
        "a failed rotation was reported Ok"
    );
    let now = std::fs::read(dir.path().join("server.log")).unwrap_or_default();
    assert!(now.is_empty(), "the failed write is on disk: {now:?}");

    // The fresh server.log is below max_bytes, so this write needs no
    // rotation: it must land.
    let next = line(0, 2, 0, 64);
    log.write_all(&next).unwrap();
    log.flush().unwrap();
    assert_eq!(
        std::fs::read(dir.path().join("server.log")).unwrap(),
        next,
        "a write after a failed rotation was reported Ok and is not on disk"
    );
    assert!(blocker.join("keep").exists());
}

/// Files the two-writer race may show besides `files + 1` while rotations
/// are in flight. `file-rotate` renames `server.log.<files>` to
/// `.<files + 1>` and only then deletes it, and it keeps shifting while the
/// next name is in its cached list, so a writer whose last scan caught the
/// other's in-flight `.<files + 1>` shifts that to `.<files + 2>` before
/// deleting it. On the devbox the watcher saw 2 extra names in about a
/// quarter of 62 runs and never 3; the third is headroom against flakes.
const RACE_SLACK: usize = 3;

/// Line length in the two-writer tests.
const TWO_WRITER_LEN: usize = 64;

/// What each writer of [`two_writers`] got: the `(number, seq)` of every
/// write reported Ok, and how many were Errs.
type WriterResult = (Vec<(usize, u64)>, usize);

/// Two `RotatingLog`s on one folder, as two servers on one H7_HOME, each
/// on its own thread, writing `per_writer` lines of `LEN` bytes numbered
/// by one shared `seq`. No panic may escape a writer. While they run, a
/// watcher counts the files in the folder; returns the results and the
/// most files seen at once.
fn two_writers(dir: &Path, rotation: LogRotation, per_writer: usize) -> (Vec<WriterResult>, usize) {
    const LEN: usize = TWO_WRITER_LEN;
    let seq = Arc::new(AtomicU64::new(0));
    let stop = Arc::new(AtomicBool::new(false));
    let most = Arc::new(AtomicUsize::new(0));
    let watcher = {
        let (stop, most, path) = (stop.clone(), most.clone(), dir.to_owned());
        std::thread::spawn(move || {
            while !stop.load(Ordering::Relaxed) {
                // A file can vanish between listing and reading its name.
                if let Ok(entries) = std::fs::read_dir(&path) {
                    let n = entries.filter_map(Result::ok).count();
                    most.fetch_max(n, Ordering::Relaxed);
                }
            }
        })
    };
    let barrier = Arc::new(Barrier::new(2));
    let writers: Vec<_> = (0..2)
        .map(|t| {
            let (seq, barrier, path) = (seq.clone(), barrier.clone(), dir.to_owned());
            std::thread::spawn(move || {
                let mut log = RotatingLog::open(&path, rotation).unwrap();
                barrier.wait();
                let mut ok = Vec::new();
                let mut errs = 0usize;
                for n in 0..per_writer {
                    let s = seq.fetch_add(1, Ordering::SeqCst);
                    match log.write_all(&line(t, n, s, LEN)) {
                        Ok(()) => ok.push((n, s)),
                        Err(_) => errs += 1,
                    }
                }
                let _ = log.flush();
                (ok, errs)
            })
        })
        .collect();
    let results = writers
        .into_iter()
        .map(|h| h.join().expect("a panic escaped a writer"))
        .collect();
    stop.store(true, Ordering::Relaxed);
    watcher.join().unwrap();
    (results, most.load(Ordering::Relaxed))
}

/// Reads what [`two_writers`] left: at most `files + 1` files, all named
/// as rotation names them, every line whole, from a write reported Ok, and
/// there only once. Returns `(thread, number) -> seq` for every line on
/// disk and the seqs in the final `server.log`.
fn read_two_writers(
    dir: &Path,
    rotation: LogRotation,
    results: &[WriterResult],
) -> (BTreeMap<(usize, usize), u64>, Vec<u64>) {
    const LEN: usize = TWO_WRITER_LEN;
    let names = names(dir);
    assert!(names.len() <= rotation.files + 1, "{names:?}");
    let mut on_disk: BTreeMap<(usize, usize), u64> = BTreeMap::new();
    let mut in_server_log = Vec::new();
    for name in &names {
        assert!(
            name == "server.log"
                || name
                    .strip_prefix("server.log.")
                    .and_then(|n| n.parse::<usize>().ok())
                    .is_some_and(|n| (1..=rotation.files).contains(&n)),
            "unexpected file {name}"
        );
        let text = std::fs::read_to_string(dir.join(name)).unwrap();
        assert_eq!(text.len() % LEN, 0, "{name}: a line was split");
        for l in text.lines() {
            assert_eq!(l.len() + 1, LEN, "{name}: a line was split");
            let (t, n, s) = parse(l);
            assert!(on_disk.insert((t, n), s).is_none(), "{l:.40} twice");
            if name == "server.log" {
                in_server_log.push(s);
            }
        }
    }
    let ok: Vec<BTreeSet<usize>> = results
        .iter()
        .map(|(ok, _)| ok.iter().map(|&(n, _)| n).collect())
        .collect();
    for &(t, n) in on_disk.keys() {
        assert!(ok[t].contains(&n), "t{t} n{n} reported Err but on disk");
    }
    (on_disk, in_server_log)
}

// Two writers with small rotations and pruning. No panic escapes; the file
// count stays bounded; a line reported Ok is on disk unless a later
// rotation pruned it. Pruning drops nearly every line here, so this checks
// only the last few hundred writes: the failure path is checked by
// `a_failed_rotation_is_an_err_and_the_next_ok_write_is_on_disk`, and the
// test below prunes nothing (ignored until #1215 is fixed).
#[test]
fn two_writers_on_one_folder_fail_loudly_and_stay_bounded() {
    const PER_WRITER: usize = 20_000;
    let dir = tempfile::tempdir().unwrap();
    let rotation = LogRotation {
        max_bytes: 4096,
        files: 3,
    };
    let (results, most) = two_writers(dir.path(), rotation, PER_WRITER);
    assert!(
        most <= rotation.files + 1 + RACE_SLACK,
        "{most} files at once, cap {} plus slack {RACE_SLACK}",
        rotation.files + 1
    );
    let (on_disk, in_server_log) = read_two_writers(dir.path(), rotation, &results);

    // A line reported Ok and missing was pruned by a later rotation: it is
    // older than everything in the final server.log, which a rotation
    // started after it.
    let newest_start = in_server_log.iter().copied().min().unwrap_or(u64::MAX);
    let mut lost_ok = 0usize;
    for (t, (oks, _)) in results.iter().enumerate() {
        for &(n, s) in oks {
            if !on_disk.contains_key(&(t, n)) {
                lost_ok += 1;
                assert!(
                    s < newest_start,
                    "t{t} n{n} (seq {s}) reported Ok, missing, and not older than \
                     server.log (from seq {newest_start})"
                );
            }
        }
    }
    let errs: Vec<usize> = results.iter().map(|(_, e)| *e).collect();
    eprintln!(
        "two writers: errs {errs:?}, ok lines pruned {lost_ok}, most files at once {most}, \
         lines kept {}",
        on_disk.len()
    );
}

// The same race with room for every rotated file, so nothing is pruned:
// every write reported Ok must be on disk, exactly once. A line one writer
// appends through a handle the other renamed lands in a renamed file, not
// a deleted one. A failed rotation that is reported Ok, or that leaves a
// broken file-rotate answering Ok and writing nothing, loses lines here.
//
// It fails today: file-rotate checks that a rename target is free and then
// renames, and the other writer's cascade can fill the target in between,
// so a whole rotated file is replaced (CI lost 390 and 1747 lines). See
// #1215; drop the ignore once that is fixed.
#[test]
#[ignore = "fails: two writers on one folder lose rotated files, #1215"]
fn two_writers_without_pruning_lose_no_line_reported_ok() {
    const PER_WRITER: usize = 5_000; // about 150 rotations in all
    let dir = tempfile::tempdir().unwrap();
    let rotation = LogRotation {
        max_bytes: 4096,
        files: 10_000,
    };
    let (results, most) = two_writers(dir.path(), rotation, PER_WRITER);
    let (on_disk, _) = read_two_writers(dir.path(), rotation, &results);
    let lost: Vec<(usize, usize, u64)> = results
        .iter()
        .enumerate()
        .flat_map(|(t, (oks, _))| oks.iter().map(move |&(n, s)| (t, n, s)))
        .filter(|&(t, n, _)| !on_disk.contains_key(&(t, n)))
        .collect();
    let errs: Vec<usize> = results.iter().map(|(_, e)| *e).collect();
    let files = names(dir.path()).len();
    eprintln!(
        "two writers, no pruning: errs {errs:?}, lost {}, files {files}, most at once {most}, \
         lines kept {}",
        lost.len(),
        on_disk.len()
    );
    assert!(
        lost.is_empty(),
        "{} lines reported Ok are not on disk (thread, number, seq): {:?}",
        lost.len(),
        &lost[..lost.len().min(20)]
    );
    assert!(files > 50, "only {files} files: too few rotations to race");
}
