//! Nightly, Linux only: proves from the real syscalls that the store's
//! flush points reach the disk, in the right order, before they return.
//! It needs `strace` on the runner and is `#[ignore = "nightly"]`, so the
//! PR gate never runs it; the nightly job runs it with `--ignored`.
//!
//! The parent test re-runs this test binary under `strace -f` as a child
//! (`child_trace`, which does nothing unless `H7_CRASH_CHILD` is set). The
//! child brackets each operation with marker `statx` calls on
//! `/nonexistent/H7MARK-<begin|end>-<op>-<n>`, with a one hour sync window
//! so the background syncer never runs. The parent parses the trace, maps
//! fds to paths through `openat`/`close`, and checks between the markers:
//!
//! - `flush` with an unsynced tail writes the thread's `.log` and then
//!   fdatasyncs that same fd; a new log's folder is fsynced after that.
//! - `flush` with nothing unsynced writes nothing and syncs nothing.
//! - a torn tail is copied to `<log>.torn-<off>`, the copy fdatasynced and
//!   the folder fsynced BEFORE the log is cut (`ftruncate` to `<off>`).
//! - the `.idx` sidecar is a cache: it is never fsynced anywhere in the
//!   trace, and its writes come after the log's fdatasync.
//! - `atomic::write` fsyncs its temporary file before the rename, and the
//!   caller's `atomic::sync_dir` fsyncs the folder after the rename.
//! - `atomic::write_unsynced_keeping_mode` never fsyncs its temporary file.
//! - a log's first frames written over an empty file a killed writer left
//!   also fsync the folder (that writer never made the name durable).
//! - opening a new blob space fsyncs its folder, the blobs folder and the
//!   blobs folder's parent (made just now); the first blob of a prefix
//!   fsyncs its temporary file before the rename, then the prefix folder,
//!   then the space's folder; a second blob of that prefix fsyncs only the
//!   prefix folder; a dedupe hit writes and syncs nothing.
//!
//! These replace counters of fsync calls inside the crate: the trace
//! checks what reaches the disk, not which function was called.
//!
//! No strace (`$H7_STRACE`, `PATH`, the Nix store, or `sudo -n apt-get`),
//! or ptrace not allowed: the test prints `SKIP` and the reason, unless
//! `H7_FSYNC_TRACE_REQUIRED` is set, when it fails instead (the nightly job
//! sets it). `H7_FSYNC_TRACE_ITERS` repeats the whole traced run.
#![cfg(target_os = "linux")]
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::HashMap;
use std::fmt::Write as _;
use std::io::Write as _;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::Duration;

use h7_store::atomic;
use h7_store::blob::{BlobSpace, BlobStore};
use h7_store::kernel::{Address, Hash};
use h7_store::log::{LogOptions, LogStore, NewEntry};

const CHILD_ENV: &str = "H7_CRASH_CHILD";
const DIR_ENV: &str = "H7_CRASH_DIR";
const MARK: &str = "H7MARK-";

/// Bytes left past the durable end, as a crash mid-write leaves them.
const GARBAGE: &[u8] = b"\x07torn-tail-bytes";

/// The syscalls traced, as a regex so a name the arch lacks (`rename` on
/// aarch64) is not an error. `close` keeps the fd map honest when tokio
/// reuses a number for an eventfd or a pipe.
const TRACE: &str = "trace=/^(openat|close|write|pwrite64|writev|pwritev|pwritev2|\
copy_file_range|sendfile|fdatasync|fsync|ftruncate|rename|renameat|renameat2|\
statx|newfstatat|stat|lstat)$";

// ---------------------------------------------------------------- child

fn addr(i: usize) -> Address {
    format!("h7://you/laptop/thread/{i}").parse().unwrap()
}

fn actor() -> Address {
    "h7://you/laptop/user/1".parse().unwrap()
}

fn mark(edge: &str, op: &str) {
    let _ = std::fs::metadata(format!("/nonexistent/{MARK}{edge}-{op}"));
}

async fn append(s: &LogStore, t: &Address, n: usize) {
    for i in 0..n {
        let e = NewEntry::new(actor(), "k", format!("payload {i}").into_bytes());
        s.append(t, e).await.unwrap();
    }
}

#[test]
#[ignore = "nightly"]
fn child_trace() {
    let Some(work) = std::env::var_os(CHILD_ENV).and(std::env::var_os(DIR_ENV)) else {
        return;
    };
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(child_main(Path::new(&work)));
}

async fn child_main(work: &Path) {
    let logs = work.join("logs");
    let s = LogStore::open(
        &logs,
        LogOptions {
            // The background syncer never runs: every sync is a flush.
            sync_window: Duration::from_secs(3600),
            max_tail_bytes: 4 << 20,
            // Checkpoints at every even seq, so each flush writes the sidecar.
            checkpoint_every: 2,
        },
    )
    .unwrap();
    let (a, b, c) = (addr(1), addr(2), addr(3));
    // libtest prints `test child_trace ... ` first, with no newline.
    let mut out = String::from("\n");
    writeln!(out, "H7PATH logs {}", logs.display()).unwrap();
    for (name, t) in [("a", &a), ("b", &b), ("c", &c)] {
        writeln!(out, "H7PATH {name} {}", s.path_for(t).display()).unwrap();
    }

    // A new log: header and three entries.
    append(&s, &a, 3).await;
    mark("begin", "flush-new-1");
    s.flush(&a).await.unwrap();
    mark("end", "flush-new-1");

    // Nothing unsynced.
    mark("begin", "flush-empty-2");
    s.flush(&a).await.unwrap();
    mark("end", "flush-empty-2");

    // An existing log.
    append(&s, &a, 3).await;
    mark("begin", "flush-more-3");
    s.flush(&a).await.unwrap();
    mark("end", "flush-more-3");

    // A torn tail past the durable end.
    let log = s.path_for(&a);
    let off = std::fs::metadata(&log).unwrap().len();
    std::fs::OpenOptions::new()
        .append(true)
        .open(&log)
        .unwrap()
        .write_all(GARBAGE)
        .unwrap();
    writeln!(out, "H7TORN {off}").unwrap();
    append(&s, &a, 2).await;
    mark("begin", "flush-torn-4");
    s.flush(&a).await.unwrap();
    mark("end", "flush-torn-4");
    assert_eq!(s.verify(&a).await.unwrap().0, 8);

    // Two new logs at once.
    append(&s, &b, 2).await;
    append(&s, &c, 1).await;
    mark("begin", "flush-all-5");
    s.flush_all().await.unwrap();
    mark("end", "flush-all-5");

    // A whole-file write and its folder sync.
    let dir = work.join("atomic");
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("x.bin");
    writeln!(out, "H7PATH atomic {}", file.display()).unwrap();
    mark("begin", "atomic-6");
    atomic::write(&file, b"whole file").unwrap();
    atomic::sync_dir(&dir).unwrap();
    mark("end", "atomic-6");

    // An empty log a killed writer created: its name may not be durable yet.
    let d = addr(4);
    let stale = s.path_for(&d);
    writeln!(out, "H7PATH d {}", stale.display()).unwrap();
    std::fs::File::create(&stale).unwrap();
    append(&s, &d, 2).await;
    mark("begin", "flush-stale-7");
    s.flush(&d).await.unwrap();
    mark("end", "flush-stale-7");

    // A whole-file write that skips the sync.
    let unsynced = dir.join("y.bin");
    writeln!(out, "H7PATH unsynced {}", unsynced.display()).unwrap();
    mark("begin", "atomic-unsynced-8");
    atomic::write_unsynced_keeping_mode(&unsynced, b"remade on demand").unwrap();
    mark("end", "atomic-unsynced-8");

    // Blobs: a new space under a blobs folder made just now.
    let blobs = work.join("blobs");
    writeln!(out, "H7PATH blobs {}", blobs.display()).unwrap();
    writeln!(out, "H7PATH work {}", work.display()).unwrap();
    let space = BlobSpace::Workspace("ws://o/n/w".parse().unwrap());
    mark("begin", "blob-open-9");
    let b = BlobStore::open(&blobs, &space).unwrap();
    mark("end", "blob-open-9");
    writeln!(out, "H7PATH space {}", b.root().display()).unwrap();
    let first = b"first blob".as_slice();
    let h = Hash::of(first);
    let prefix = &h.to_string()[..2];
    // Another blob with the same 2-hex prefix.
    let second = (0u32..)
        .map(|i| format!("other {i}").into_bytes())
        .find(|c| &Hash::of(c).to_string()[..2] == prefix)
        .unwrap();
    writeln!(out, "H7PATH blob {}", b.path_of(&h).display()).unwrap();
    writeln!(
        out,
        "H7PATH blob2 {}",
        b.path_of(&Hash::of(&second)).display()
    )
    .unwrap();
    mark("begin", "blob-first-10");
    b.put(first).unwrap();
    mark("end", "blob-first-10");
    mark("begin", "blob-second-11");
    b.put(&second).unwrap();
    mark("end", "blob-second-11");
    mark("begin", "blob-dedupe-12");
    b.put(first).unwrap();
    mark("end", "blob-dedupe-12");

    out.push_str("H7DONE\n");
    print!("{out}");
}

// --------------------------------------------------------------- parent

/// `strace`: `$H7_STRACE`, else on `PATH`, else one in the Nix store (the
/// devbox), else installed with `sudo -n apt-get`; then a check that ptrace
/// works here. `Err` says why the test cannot run.
fn find_strace() -> Result<String, String> {
    let runs = |s: &str| {
        Command::new(s)
            .arg("-V")
            .stdin(Stdio::null())
            .output()
            .is_ok_and(|o| o.status.success())
    };
    let nix = || {
        std::fs::read_dir("/nix/store").ok().and_then(|d| {
            d.flatten()
                .map(|e| e.path().join("bin/strace"))
                .find(|p| p.is_file())
                .map(|p| p.to_string_lossy().into_owned())
        })
    };
    let mut why = Vec::new();
    let mut found = std::env::var("H7_STRACE").ok().filter(|s| runs(s));
    if found.is_none() && runs("strace") {
        found = Some("strace".into());
    }
    if found.is_none() {
        found = nix().filter(|s| runs(s));
    }
    if found.is_none() {
        match Command::new("sudo")
            .args(["-n", "apt-get", "install", "-y", "-qq", "strace"])
            .stdin(Stdio::null())
            .output()
        {
            Ok(o) => why.push(String::from_utf8_lossy(&o.stderr).trim().to_string()),
            Err(e) => why.push(format!("sudo: {e}")),
        }
        found = runs("strace").then(|| "strace".into());
    }
    let Some(strace) = found else {
        return Err(format!(
            "no strace ($H7_STRACE, PATH, /nix/store) and `sudo -n apt-get install strace` failed: {}",
            why.join("; ")
        ));
    };
    match Command::new(&strace)
        .args(["-o", "/dev/null", "true"])
        .stdin(Stdio::null())
        .output()
    {
        Ok(o) if o.status.success() => Ok(strace),
        Ok(o) => Err(format!(
            "strace cannot trace here: {}",
            String::from_utf8_lossy(&o.stderr).trim()
        )),
        Err(e) => Err(format!("strace cannot run: {e}")),
    }
}

/// One traced syscall: its name, raw argument text and return value.
#[derive(Clone, Debug)]
struct Raw {
    name: String,
    args: String,
    ret: i64,
}

fn parse_call(s: &str) -> Option<Raw> {
    let open = s.find('(')?;
    let eq = s.rfind(" = ")?;
    let args = s[open + 1..eq].trim_end().strip_suffix(')')?;
    let ret = s[eq + 3..].split_whitespace().next()?.parse().ok()?;
    Some(Raw {
        name: s[..open].trim().to_string(),
        args: args.to_string(),
        ret,
    })
}

/// Parses `strace -f -tt` output, joining `<unfinished ...>` with its
/// `<... resumed>` line (per pid) and keeping the call where it started.
fn parse_trace(text: &str) -> Vec<Raw> {
    let mut out: Vec<Option<Raw>> = Vec::new();
    let mut pending: HashMap<String, (usize, String)> = HashMap::new();
    for line in text.lines() {
        let mut rest = line.trim_start();
        let mut pid = String::new();
        if let Some((first, more)) = rest.split_once(' ')
            && first.bytes().all(|b| b.is_ascii_digit())
        {
            pid = first.to_string();
            rest = more.trim_start();
        }
        if let Some((first, more)) = rest.split_once(' ')
            && first.contains(':')
            && first
                .bytes()
                .all(|b| b.is_ascii_digit() || b == b':' || b == b'.')
        {
            rest = more.trim_start();
        }
        if rest.starts_with("+++") || rest.starts_with("---") {
            continue;
        }
        if let Some(head) = rest.strip_suffix("<unfinished ...>") {
            pending.insert(pid, (out.len(), head.trim_end().to_string()));
            out.push(None);
            continue;
        }
        if rest.starts_with("<... ") {
            if let Some(at) = rest.find(" resumed>")
                && let Some((slot, head)) = pending.remove(&pid)
            {
                let tail = rest[at + " resumed>".len()..].trim_start();
                out[slot] = parse_call(&format!("{head}{tail}"));
            }
            continue;
        }
        out.push(parse_call(rest));
    }
    out.into_iter().flatten().collect()
}

/// The quoted strings in an argument list (paths here: never escaped).
fn quoted(args: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut it = args.chars();
    while let Some(c) = it.next() {
        if c != '"' {
            continue;
        }
        let mut s = String::new();
        let mut esc = false;
        for c in it.by_ref() {
            match (esc, c) {
                (false, '\\') => esc = true,
                (false, '"') => break,
                _ => {
                    esc = false;
                    s.push(c);
                }
            }
        }
        out.push(s);
    }
    out
}

fn arg(args: &str, i: usize) -> Option<i64> {
    args.split(',').nth(i)?.trim().parse().ok()
}

/// A syscall with its fds resolved to paths (`?` when not opened in the trace).
#[derive(Clone, Debug, PartialEq)]
enum Ev {
    Open { fd: i64, path: String, create: bool },
    Write { fd: i64, path: String },
    Sync { fd: i64, path: String, data: bool },
    Trunc { fd: i64, path: String, len: u64 },
    Rename { from: String, to: String },
    Mark(String),
}

fn resolve(raws: &[Raw]) -> Vec<Ev> {
    let mut fds: HashMap<i64, String> = HashMap::new();
    let path_of = |fds: &HashMap<i64, String>, fd: Option<i64>| {
        fd.and_then(|fd| fds.get(&fd).cloned())
            .unwrap_or_else(|| "?".into())
    };
    let mut out = Vec::new();
    for r in raws {
        let fd0 = arg(&r.args, 0);
        match r.name.as_str() {
            "openat" if r.ret >= 0 => {
                if let Some(path) = quoted(&r.args).into_iter().next() {
                    fds.insert(r.ret, path.clone());
                    out.push(Ev::Open {
                        fd: r.ret,
                        path,
                        create: r.args.contains("O_CREAT"),
                    });
                }
            }
            "close" => {
                if let Some(fd) = fd0 {
                    fds.remove(&fd);
                }
            }
            "write" | "pwrite64" | "writev" | "pwritev" | "pwritev2" | "sendfile" if r.ret >= 0 => {
                out.push(Ev::Write {
                    fd: fd0.unwrap_or(-1),
                    path: path_of(&fds, fd0),
                });
            }
            "copy_file_range" if r.ret >= 0 => {
                let fd = arg(&r.args, 2);
                out.push(Ev::Write {
                    fd: fd.unwrap_or(-1),
                    path: path_of(&fds, fd),
                });
            }
            "fdatasync" | "fsync" if r.ret == 0 => out.push(Ev::Sync {
                fd: fd0.unwrap_or(-1),
                path: path_of(&fds, fd0),
                data: r.name == "fdatasync",
            }),
            "ftruncate" if r.ret == 0 => out.push(Ev::Trunc {
                fd: fd0.unwrap_or(-1),
                path: path_of(&fds, fd0),
                len: r
                    .args
                    .split(',')
                    .nth(1)
                    .and_then(|s| s.trim().parse().ok())
                    .unwrap_or(u64::MAX),
            }),
            "rename" | "renameat" | "renameat2" if r.ret == 0 => {
                let q = quoted(&r.args);
                if let [from, to, ..] = q.as_slice() {
                    out.push(Ev::Rename {
                        from: from.clone(),
                        to: to.clone(),
                    });
                }
            }
            _ => {
                if let Some(m) = quoted(&r.args).into_iter().find(|q| q.contains(MARK))
                    && let Some((_, m)) = m.split_once(MARK)
                {
                    out.push(Ev::Mark(m.to_string()));
                }
            }
        }
    }
    out
}

/// The events strictly between `begin-<op>` and `end-<op>`.
fn segment<'a>(evs: &'a [Ev], op: &str) -> &'a [Ev] {
    let at = |m: String| {
        let hits: Vec<_> = evs
            .iter()
            .enumerate()
            .filter(|(_, e)| **e == Ev::Mark(m.clone()))
            .map(|(i, _)| i)
            .collect();
        assert_eq!(hits.len(), 1, "marker {m} seen {} times", hits.len());
        hits[0]
    };
    let (b, e) = (at(format!("begin-{op}")), at(format!("end-{op}")));
    assert!(b < e, "{op}: end marker before begin");
    &evs[b + 1..e]
}

fn find(seg: &[Ev], f: impl Fn(&Ev) -> bool) -> Vec<usize> {
    seg.iter()
        .enumerate()
        .filter(|(_, e)| f(e))
        .map(|(i, _)| i)
        .collect()
}

fn writes_to(seg: &[Ev], p: &str) -> Vec<usize> {
    find(seg, |e| matches!(e, Ev::Write { path, .. } if path == p))
}

fn syncs_of(seg: &[Ev], p: &str) -> Vec<usize> {
    find(seg, |e| matches!(e, Ev::Sync { path, .. } if path == p))
}

fn fd_at(seg: &[Ev], i: usize) -> i64 {
    match &seg[i] {
        Ev::Write { fd, .. } | Ev::Sync { fd, .. } | Ev::Trunc { fd, .. } | Ev::Open { fd, .. } => {
            *fd
        }
        _ => -1,
    }
}

/// The first sync of `p` after `after`, on the same fd as event `after`.
fn sync_after(seg: &[Ev], p: &str, after: usize, what: &str) -> usize {
    let fd = fd_at(seg, after);
    *syncs_of(seg, p)
        .iter()
        .find(|&&s| s > after && fd_at(seg, s) == fd)
        .unwrap_or_else(|| panic!("{what}: no fdatasync/fsync of {p} (fd {fd}) after its write"))
}

struct Paths {
    logs: String,
    a: String,
    b: String,
    c: String,
    d: String,
    atomic: String,
    unsynced: String,
    work: String,
    blobs: String,
    space: String,
    blob: String,
    blob2: String,
    torn_off: u64,
}

fn paths(stdout: &str) -> Paths {
    let mut m = HashMap::new();
    let mut torn_off = None;
    for l in stdout.lines() {
        if let Some(rest) = l.strip_prefix("H7PATH ")
            && let Some((k, v)) = rest.split_once(' ')
        {
            m.insert(k.to_string(), v.to_string());
        }
        if let Some(rest) = l.strip_prefix("H7TORN ") {
            torn_off = rest.trim().parse().ok();
        }
    }
    let get = |k: &str| m.get(k).cloned().unwrap_or_else(|| panic!("no path {k}"));
    Paths {
        logs: get("logs"),
        a: get("a"),
        b: get("b"),
        c: get("c"),
        d: get("d"),
        atomic: get("atomic"),
        unsynced: get("unsynced"),
        work: get("work"),
        blobs: get("blobs"),
        space: get("space"),
        blob: get("blob"),
        blob2: get("blob2"),
        torn_off: torn_off.expect("no torn offset"),
    }
}

/// What a flush did to one log, for the report line.
#[derive(Default)]
struct Counts {
    log_writes: usize,
    log_datasyncs: usize,
    dir_fsyncs: usize,
    idx_writes: usize,
}

/// One log's flush inside `seg`: written then synced on the same fd; a new
/// log's folder fsynced after; sidecar writes after the log sync.
fn check_flush(seg: &[Ev], op: &str, log: &str, logs: &str, new: bool) -> Counts {
    let idx = format!("{}.idx", log.strip_suffix(".log").unwrap());
    let w = writes_to(seg, log);
    let last_w = *w
        .last()
        .unwrap_or_else(|| panic!("{op}: no write to {log}"));
    let s = sync_after(seg, log, last_w, op);
    let dir = syncs_of(seg, logs);
    if new {
        let open = find(
            seg,
            |e| matches!(e, Ev::Open { path, create: true, .. } if path == log),
        );
        assert!(
            open.first().is_some_and(|&o| o < w[0]),
            "{op}: {log} not created before its first write"
        );
        assert!(
            dir.iter().any(|&d| d > s),
            "{op}: new log {log}: no fsync of {logs} after the log's fdatasync"
        );
    }
    let iw = writes_to(seg, &idx);
    for &i in &iw {
        assert!(
            i > s,
            "{op}: .idx written at event {i}, before the log fdatasync at {s}"
        );
    }
    Counts {
        log_writes: w.len(),
        log_datasyncs: find(
            seg,
            |e| matches!(e, Ev::Sync { path, data: true, .. } if path == log),
        )
        .len(),
        dir_fsyncs: dir.len(),
        idx_writes: iw.len(),
    }
}

fn report(op: &str, c: &Counts) -> String {
    format!(
        "{op}: log writes={} log fdatasyncs={} dir fsyncs={} idx writes={} idx syncs=0",
        c.log_writes, c.log_datasyncs, c.dir_fsyncs, c.idx_writes
    )
}

fn run_once(strace: &str, iter: usize) -> Vec<String> {
    let tmp = tempfile::tempdir().unwrap();
    let work = tmp.path().join("w");
    std::fs::create_dir(&work).unwrap();
    let trace = tmp.path().join("trace.txt");
    let out = Command::new(strace)
        .args(["-f", "-tt", "-qq", "-s", "16", "-e", TRACE, "-o"])
        .arg(&trace)
        .arg(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "child_trace",
            "--nocapture",
            "--test-threads=1",
            "--ignored",
        ])
        .env(CHILD_ENV, "1")
        .env(DIR_ENV, &work)
        .stdin(Stdio::null())
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.status.success() && stdout.contains("H7DONE"),
        "traced child failed ({}):\n{stdout}\n{}",
        out.status,
        String::from_utf8_lossy(&out.stderr)
    );
    let p = paths(&stdout);
    let text = std::fs::read_to_string(&trace).unwrap();
    let evs = resolve(&parse_trace(&text));
    let mut lines = vec![format!(
        "iter {iter}: {} trace lines, {} events",
        text.lines().count(),
        evs.len()
    )];

    // The sidecar is a cache: never synced, anywhere.
    let idx_syncs = find(
        &evs,
        |e| matches!(e, Ev::Sync { path, .. } if path.ends_with(".idx")),
    );
    assert!(
        idx_syncs.is_empty(),
        "a .idx was fsynced: {:?}",
        evs[idx_syncs[0]]
    );

    let seg = segment(&evs, "flush-new-1");
    let c = check_flush(seg, "flush-new", &p.a, &p.logs, true);
    assert!(c.idx_writes > 0, "flush-new: checkpoint at #2 not written");
    assert!(
        find(seg, |e| matches!(e, Ev::Trunc { .. })).is_empty(),
        "flush-new: a cut with no torn tail"
    );
    lines.push(report("flush-new", &c));

    let seg = segment(&evs, "flush-empty-2");
    let busy = find(seg, |e| {
        matches!(e, Ev::Write { .. } | Ev::Sync { .. } | Ev::Trunc { .. })
    });
    assert!(
        busy.is_empty(),
        "flush-empty: nothing unsynced but did {:?}",
        busy.iter().map(|&i| &seg[i]).collect::<Vec<_>>()
    );
    lines.push("flush-empty: writes=0 syncs=0".into());

    let seg = segment(&evs, "flush-more-3");
    let c = check_flush(seg, "flush-more", &p.a, &p.logs, false);
    lines.push(report("flush-more", &c));

    let seg = segment(&evs, "flush-torn-4");
    let torn = format!("{}.torn-{}", p.a, p.torn_off);
    let tw = writes_to(seg, &torn);
    let last_tw = *tw
        .last()
        .unwrap_or_else(|| panic!("flush-torn: {torn} not written"));
    let ts = sync_after(seg, &torn, last_tw, "flush-torn copy");
    let td = *syncs_of(seg, &p.logs)
        .iter()
        .find(|&&d| d > ts)
        .unwrap_or_else(|| panic!("flush-torn: no fsync of {} after the copy's", p.logs));
    let cuts = find(seg, |e| matches!(e, Ev::Trunc { path, .. } if *path == p.a));
    assert_eq!(cuts.len(), 1, "flush-torn: expected one cut of {}", p.a);
    let tr = cuts[0];
    assert!(
        matches!(&seg[tr], Ev::Trunc { len, .. } if *len == p.torn_off),
        "flush-torn: cut to the wrong length: {:?}",
        seg[tr]
    );
    assert!(
        ts < tr && td < tr,
        "flush-torn: the log was cut (event {tr}) before the copy was synced ({ts}) \
         and its folder fsynced ({td})"
    );
    let c = check_flush(seg, "flush-torn", &p.a, &p.logs, false);
    assert!(
        writes_to(seg, &p.a).iter().all(|&w| w > tr),
        "flush-torn: frames written before the cut"
    );
    assert_eq!(std::fs::read(&torn).unwrap(), GARBAGE, "kept copy");
    lines.push(format!(
        "{} | torn copy writes={} fdatasyncs={} cut after copy sync+dir fsync",
        report("flush-torn", &c),
        tw.len(),
        syncs_of(seg, &torn).len()
    ));

    let seg = segment(&evs, "flush-all-5");
    for (name, log) in [("b", &p.b), ("c", &p.c)] {
        let c = check_flush(seg, "flush-all", log, &p.logs, true);
        lines.push(report(&format!("flush-all[{name}]"), &c));
    }

    let seg = segment(&evs, "atomic-6");
    let dir = Path::new(&p.atomic)
        .parent()
        .unwrap()
        .to_string_lossy()
        .into_owned();
    let prefix = format!("{}.", p.atomic);
    let temps = find(
        seg,
        |e| matches!(e, Ev::Open { path, create: true, .. } if path.starts_with(&prefix) && path.ends_with(".tmp")),
    );
    assert_eq!(temps.len(), 1, "atomic: one temporary file");
    let Ev::Open { path: temp, .. } = seg[temps[0]].clone() else {
        unreachable!()
    };
    let w = writes_to(seg, &temp);
    let last_w = *w.last().expect("atomic: temp not written");
    let s = sync_after(seg, &temp, last_w, "atomic temp");
    let r = find(
        seg,
        |e| matches!(e, Ev::Rename { from, to } if *from == temp && *to == p.atomic),
    );
    assert_eq!(r.len(), 1, "atomic: one rename of the temp over the file");
    assert!(s < r[0], "atomic: renamed before the temp was synced");
    let d = syncs_of(seg, &dir);
    assert!(
        d.iter().any(|&d| d > r[0]),
        "atomic: no fsync of {dir} after the rename"
    );
    lines.push(format!(
        "atomic: temp writes={} temp fsyncs={} rename after sync, dir fsyncs after rename={}",
        w.len(),
        syncs_of(seg, &temp).len(),
        d.iter().filter(|&&d| d > r[0]).count()
    ));

    // A flush that writes a log's first frames makes its name durable, even
    // when an empty file was already there (a writer killed before its first
    // write never fsynced the folder for it).
    let seg = segment(&evs, "flush-stale-7");
    let c = check_flush(seg, "flush-stale", &p.d, &p.logs, true);
    lines.push(report("flush-stale", &c));

    let seg = segment(&evs, "atomic-unsynced-8");
    let prefix = format!("{}.", p.unsynced);
    let temp = find(
        seg,
        |e| matches!(e, Ev::Open { path, create: true, .. } if path.starts_with(&prefix) && path.ends_with(".tmp")),
    );
    assert_eq!(temp.len(), 1, "atomic-unsynced: one temporary file");
    let Ev::Open { path: temp, .. } = seg[temp[0]].clone() else {
        unreachable!()
    };
    assert!(
        syncs_of(seg, &temp).is_empty(),
        "atomic-unsynced: the temporary file was synced"
    );
    assert_eq!(
        find(
            seg,
            |e| matches!(e, Ev::Rename { to, .. } if *to == p.unsynced)
        )
        .len(),
        1,
        "atomic-unsynced: one rename over the file"
    );
    lines.push("atomic-unsynced: temp syncs=0".into());

    lines.extend(check_blobs(&evs, &p));
    lines
}

/// The blob ops: a new space, a prefix's first and second blob, a dedupe hit.
fn check_blobs(evs: &[Ev], p: &Paths) -> Vec<String> {
    let mut lines = Vec::new();
    let seg = segment(evs, "blob-open-9");
    for dir in [&p.space, &p.blobs, &p.work] {
        assert!(
            !syncs_of(seg, dir).is_empty(),
            "blob-open: no fsync of {dir} for a new space"
        );
    }
    let key = format!("{}/WORKSPACE", p.space);
    let r = find(seg, |e| matches!(e, Ev::Rename { to, .. } if *to == key));
    assert_eq!(r.len(), 1, "blob-open: one rename of {key}");
    assert!(
        syncs_of(seg, &p.space).iter().any(|&s| s > r[0]),
        "blob-open: no fsync of {} after {key} was renamed in",
        p.space
    );
    lines.push(format!(
        "blob-open: space fsyncs={} blobs fsyncs={} parent fsyncs={}",
        syncs_of(seg, &p.space).len(),
        syncs_of(seg, &p.blobs).len(),
        syncs_of(seg, &p.work).len()
    ));

    let prefix_dir = Path::new(&p.blob)
        .parent()
        .unwrap()
        .to_string_lossy()
        .into_owned();
    let tmp_dir = format!("{}/tmp/", p.space);
    let seg = segment(evs, "blob-first-10");
    let temps = find(
        seg,
        |e| matches!(e, Ev::Open { path, create: true, .. } if path.starts_with(&tmp_dir)),
    );
    assert_eq!(temps.len(), 1, "blob-first: one temporary file");
    let Ev::Open { path: temp, .. } = seg[temps[0]].clone() else {
        unreachable!()
    };
    let w = writes_to(seg, &temp);
    let last_w = *w.last().expect("blob-first: temp not written");
    let s = sync_after(seg, &temp, last_w, "blob-first temp");
    let r = find(
        seg,
        |e| matches!(e, Ev::Rename { from, to } if *from == temp && *to == p.blob),
    );
    assert_eq!(r.len(), 1, "blob-first: one rename of the temp to the blob");
    assert!(s < r[0], "blob-first: renamed before the temp was synced");
    let d = *syncs_of(seg, &prefix_dir)
        .iter()
        .find(|&&d| d > r[0])
        .unwrap_or_else(|| panic!("blob-first: no fsync of {prefix_dir} after the rename"));
    assert!(
        syncs_of(seg, &p.space).iter().any(|&x| x > d),
        "blob-first: no fsync of {} after the prefix folder's",
        p.space
    );
    lines.push("blob-first: temp fsync, rename, prefix fsync, space fsync".into());

    let seg = segment(evs, "blob-second-11");
    let r = find(
        seg,
        |e| matches!(e, Ev::Rename { to, .. } if *to == p.blob2),
    );
    assert_eq!(r.len(), 1, "blob-second: one rename to the blob");
    assert!(
        syncs_of(seg, &prefix_dir).iter().any(|&d| d > r[0]),
        "blob-second: no fsync of {prefix_dir} after the rename"
    );
    assert!(
        syncs_of(seg, &p.space).is_empty(),
        "blob-second: the prefix folder exists, but {} was fsynced",
        p.space
    );
    lines.push("blob-second: prefix fsync only".into());

    let seg = segment(evs, "blob-dedupe-12");
    let busy = find(seg, |e| {
        matches!(
            e,
            Ev::Write { .. } | Ev::Sync { .. } | Ev::Trunc { .. } | Ev::Rename { .. }
        )
    });
    assert!(
        busy.is_empty(),
        "blob-dedupe: a dedupe hit did {:?}",
        busy.iter().map(|&i| &seg[i]).collect::<Vec<_>>()
    );
    lines.push("blob-dedupe: writes=0 syncs=0".into());
    lines
}

#[test]
#[ignore = "nightly"]
fn fsync_order_matches_the_contract() {
    let strace = match find_strace() {
        Ok(s) => s,
        Err(why) => {
            assert!(
                std::env::var_os("H7_FSYNC_TRACE_REQUIRED").is_none(),
                "H7_FSYNC_TRACE_REQUIRED is set but: {why}"
            );
            println!("SKIP crash_fsync_trace: {why}");
            return;
        }
    };
    let iters = std::env::var("H7_FSYNC_TRACE_ITERS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(1usize);
    for i in 0..iters {
        let lines = run_once(&strace, i);
        if i == 0 || i + 1 == iters {
            for l in lines {
                println!("fsync-trace {l}");
            }
        }
    }
    println!("fsync-trace: {iters} traced runs passed");
}

#[test]
#[ignore = "nightly"]
fn the_trace_parser_joins_resumed_calls_and_maps_fds() {
    let text = "\
101 10:00:00.000001 openat(AT_FDCWD, \"/w/logs/a.log\", O_WRONLY|O_CREAT|O_CLOEXEC, 0666) = 5
102 10:00:00.000002 write(5, \"\\x01H7\"..., 40 <unfinished ...>
101 10:00:00.000003 statx(AT_FDCWD, \"/nonexistent/H7MARK-begin-x\", AT_STATX_SYNC_AS_STAT, STATX_ALL, 0x7ffd) = -1 ENOENT (No such file or directory)
102 10:00:00.000004 <... write resumed>) = 40
102 10:00:00.000005 fdatasync(5) = 0
102 10:00:00.000006 close(5) = 0
102 10:00:00.000007 fsync(5) = 0
101 10:00:00.000008 rename(\"/w/x.tmp\", \"/w/x\") = 0
101 10:00:00.000009 +++ exited with 0 +++
";
    let evs = resolve(&parse_trace(text));
    let log = "/w/logs/a.log".to_string();
    assert_eq!(
        evs,
        vec![
            Ev::Open {
                fd: 5,
                path: log.clone(),
                create: true
            },
            Ev::Write {
                fd: 5,
                path: log.clone()
            },
            Ev::Mark("begin-x".into()),
            Ev::Sync {
                fd: 5,
                path: log,
                data: true
            },
            Ev::Sync {
                fd: 5,
                path: "?".into(),
                data: false
            },
            Ev::Rename {
                from: "/w/x.tmp".into(),
                to: "/w/x".into()
            },
        ]
    );
}
