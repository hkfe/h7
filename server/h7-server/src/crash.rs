//! Crash records: `<home>/crashes/server-<id>.json`, one a panic, private
//! (owner-only on Unix), the newest [`KEEP`] kept. They stay on this
//! machine: `h7 bug` reads them, scrubbed, and only when asked.
//!
//! The panic hook writes the record on the panicking thread with plain
//! `std::fs` (no locks: the panic may have happened holding one) and
//! swallows its own errors. A request handler runs in [`guarded`], which
//! catches the panic and marks its record `recovered`: the server goes on
//! and the client gets an error.

use std::cell::RefCell;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock, PoisonError};
use std::time::{Duration, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

/// How many records are kept: older ones are deleted.
pub const KEEP: usize = 20;

/// The folder the records are in.
pub const DIR: &str = "crashes";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Crash {
    /// The record's format: 1.
    pub v: u32,
    /// `<yyyymmddThhmmssZ>-<nanos>-<pid>-<n>`, each part padded: unique,
    /// and in time order as text.
    pub id: String,
    /// When, RFC 3339 UTC.
    pub at: String,
    pub component: Component,
    pub kind: Kind,
    /// The server went on (a request's handler panicked, not the server).
    pub recovered: bool,
    pub version: String,
    pub protocol: u32,
    pub os: String,
    pub arch: String,
    pub thread: Option<String>,
    /// The panic's message. It can hold user text: it stays here, and
    /// leaves only scrubbed and with the user's yes.
    pub message: String,
    /// `file:line:col`.
    pub location: Option<String>,
    pub backtrace: Vec<String>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Component {
    Server,
    Tui,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Panic,
    UncleanExit,
    Uncaught,
}

static HOME: OnceLock<PathBuf> = OnceLock::new();

thread_local! {
    /// The id of the record of this thread's last panic.
    static LAST_PANIC: RefCell<Option<String>> = const { RefCell::new(None) };
}

/// Records every panic in `home` from now on, then runs the hook there
/// was (which prints the message to stderr).
pub fn install_hook(home: PathBuf) {
    if HOME.set(home).is_err() {
        return;
    }
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        if let Some(home) = HOME.get() {
            let crash = panic_record(info);
            if record(home, &crash).is_ok() {
                // A panic while the thread ends has no thread-local left.
                let _ = LAST_PANIC.try_with(|last| *last.borrow_mut() = Some(crash.id));
            }
        }
        previous(info);
    }));
}

fn panic_record(info: &std::panic::PanicHookInfo<'_>) -> Crash {
    let payload = info.payload();
    let message = payload
        .downcast_ref::<&str>()
        .map(|s| (*s).to_string())
        .or_else(|| payload.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "a panic without a message".to_string());
    let backtrace = std::backtrace::Backtrace::force_capture().to_string();
    Crash {
        thread: std::thread::current().name().map(String::from),
        location: info
            .location()
            .map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column())),
        backtrace: backtrace
            .lines()
            .map(|l| l.trim_end().to_string())
            .collect(),
        ..new(Kind::Panic, message)
    }
}

/// A record of `kind` made now, by this server.
pub fn new(kind: Kind, message: String) -> Crash {
    let (id, at) = stamp();
    Crash {
        v: 1,
        id,
        at,
        component: Component::Server,
        kind,
        recovered: false,
        version: env!("CARGO_PKG_VERSION").to_string(),
        protocol: h7_protocol::PROTOCOL,
        os: std::env::consts::OS.to_string(),
        arch: std::env::consts::ARCH.to_string(),
        thread: None,
        message,
        location: None,
        backtrace: Vec::new(),
    }
}

/// A unique id and the RFC 3339 time, both from now.
fn stamp() -> (String, String) {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let since = h7_core::testkit::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    let (date, time) = civil(since.as_secs());
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    let id = format!(
        "{}T{}Z-{:09}-{:010}-{n:06}",
        date.replace('-', ""),
        time.replace(':', ""),
        since.subsec_nanos(),
        std::process::id(),
    );
    (id, format!("{date}T{time}Z"))
}

/// `yyyy-mm-dd` and `hh:mm:ss` (UTC) of a Unix time.
pub(crate) fn civil(secs: u64) -> (String, String) {
    let days = (secs / 86_400) as i64;
    let rest = secs % 86_400;
    // Howard Hinnant's days-to-civil.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    (
        format!("{year:04}-{month:02}-{day:02}"),
        format!("{:02}:{:02}:{:02}", rest / 3600, rest / 60 % 60, rest % 60),
    )
}

/// Writes `crash` as a new file (never over another), then deletes all
/// but the newest [`KEEP`] records.
pub fn record(home: &Path, crash: &Crash) -> io::Result<PathBuf> {
    let dir = home.join(DIR);
    let path = dir.join(file_name(crash));
    let text = serde_json::to_vec_pretty(crash).map_err(io::Error::other)?;
    // The name is taken first, empty (readers skip a record that does
    // not parse, and [`prune`] removes one a killed writer left), then
    // the record written whole over it: a full disk leaves no half
    // record. A full disk here shows as for any write.
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let reserved = std::fs::create_dir_all(&dir).and_then(|()| options.open(&path));
    if reserved.is_err() {
        h7_core::atomic::note(&path, &reserved);
    }
    drop(reserved?);
    if let Err(e) = h7_core::atomic::write(&path, &text) {
        let _ = std::fs::remove_file(&path);
        return Err(e);
    }
    prune(&dir, KEEP);
    Ok(path)
}

fn file_name(crash: &Crash) -> String {
    let component = match crash.component {
        Component::Server => "server",
        Component::Tui => "tui",
    };
    format!("{component}-{}.json", crash.id)
}

/// The records in `dir`, oldest first (by id: ids start with the time).
/// Only `server-<id>.json` and `tui-<id>.json`: nothing else there is
/// ever touched.
fn records(dir: &Path) -> Vec<(String, PathBuf)> {
    let mut found: Vec<(String, PathBuf)> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            let (component, id) = name.strip_suffix(".json")?.split_once('-')?;
            let stamped = id.len() > 16
                && id.as_bytes()[8] == b'T'
                && id[..8].bytes().all(|b| b.is_ascii_digit());
            (matches!(component, "server" | "tui") && stamped)
                .then(|| (id.to_string(), entry.path()))
        })
        .collect();
    found.sort();
    found
}

/// Deletes all but the newest `keep` records. An empty one left for
/// [`ABANDONED`] is a name a writer killed before writing its record
/// took: it is no record, and goes. A younger one may be a name whose
/// record is still being written (the server and the TUI each write a
/// temporary file, then rename it over the name): it stays, and counts
/// for nothing.
fn prune(dir: &Path, keep: usize) {
    let mut found = records(dir);
    found.retain(|(_, path)| {
        let Ok(meta) = std::fs::metadata(path) else {
            return true;
        };
        if meta.len() > 0 {
            return true;
        }
        let old = meta
            .modified()
            .ok()
            .and_then(|at| at.elapsed().ok())
            .is_some_and(|age| age >= ABANDONED);
        if old {
            let _ = std::fs::remove_file(path);
        }
        false
    });
    for (_, path) in &found[..found.len().saturating_sub(keep)] {
        let _ = std::fs::remove_file(path);
    }
}

/// How long an empty record must be left before [`prune`] takes it for
/// one a killed writer left.
const ABANDONED: Duration = Duration::from_secs(60);

/// Every record in `home`, oldest first; unreadable ones are skipped.
pub fn all(home: &Path) -> Vec<Crash> {
    records(&home.join(DIR))
        .into_iter()
        .filter_map(|(_, path)| serde_json::from_slice(&std::fs::read(path).ok()?).ok())
        .collect()
}

/// `<home>/run.state`: `running <pid> <unix-secs>` while a server serves,
/// `stopped` once it stopped cleanly.
pub const RUN_STATE: &str = "run.state";

/// Called once the server serves, holding the home's lock. A `running`
/// left by the last server means it ended without a clean stop (killed,
/// crashed, the machine went down): that is recorded, linked to the last
/// panic recorded since it started, if any. Then this server is `running`.
pub fn started(home: &Path) -> Option<PathBuf> {
    let path = home.join(RUN_STATE);
    let last = std::fs::read_to_string(&path).unwrap_or_default();
    let recorded = unclean(&last).and_then(|(pid, since)| {
        let panic = all(home).into_iter().rev().find(|c| {
            c.kind == Kind::Panic
                && c.component == Component::Server
                && c.at.as_str() >= since.as_str()
        });
        let mut message =
            format!("h7-server (pid {pid}, started {since}) ended without a clean stop");
        if let Some(panic) = panic {
            message.push_str(&format!(" after panic {}", panic.id));
        }
        record(home, &new(Kind::UncleanExit, message)).ok()
    });
    let since = h7_core::testkit::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let running = format!("running {} {since}\n", std::process::id());
    let mut waiting = held(&RUNNING_UNWRITTEN);
    let written = write_or_remove(&path, &running, write_state);
    *waiting = still_waiting(written).then_some((path, running));
    recorded
}

/// Called on a clean stop. A `running` still waiting for room is no
/// longer written.
pub fn stopped(home: &Path) {
    let mut waiting = held(&RUNNING_UNWRITTEN);
    *waiting = None;
    let _ = write_or_remove(&home.join(RUN_STATE), "stopped\n", write_state);
}

/// The `running` a start could not write for lack of room, and where:
/// tried again by [`retry_running`] until there is room, so a later
/// unclean exit is still recorded. Held while run.state is written.
static RUNNING_UNWRITTEN: Mutex<Option<(PathBuf, String)>> = Mutex::new(None);

fn held<T>(lock: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    lock.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Whether a write that came to `written` waits for room.
fn still_waiting(written: io::Result<()>) -> bool {
    written.is_err_and(|e| h7_core::atomic::is_disk_full(&e))
}

/// Writes the `running` a start could not write for lack of room, if
/// it still waits: called while the server serves, as other writes are
/// tried again. It waits on while the disk is still full.
pub fn retry_running() {
    retry_running_with(&RUNNING_UNWRITTEN, write_state);
}

fn retry_running_with(
    waiting: &Mutex<Option<(PathBuf, String)>>,
    write: impl FnOnce(&Path, &str) -> io::Result<()>,
) {
    let mut waiting = held(waiting);
    let Some((path, state)) = waiting.as_ref() else {
        return;
    };
    if !still_waiting(write_or_remove(path, state, write)) {
        *waiting = None;
    }
}

/// Writes run.state `state` at `path`, with `write`. A write that fails
/// (a full disk has no room for the new file) removes the file: what was
/// there would be wrong. A `running` left at a clean stop would be an
/// unclean exit; one of an earlier server left at a start would blame a
/// later unclean exit on that server, and record it again.
fn write_or_remove(
    path: &Path,
    state: &str,
    write: impl FnOnce(&Path, &str) -> io::Result<()>,
) -> io::Result<()> {
    let written = write(path, state);
    if written.is_err() {
        let _ = std::fs::remove_file(path);
    }
    written
}

/// The pid and start (RFC 3339) of a server `state` says was running.
fn unclean(state: &str) -> Option<(u32, String)> {
    let mut words = state.split_whitespace();
    if words.next()? != "running" {
        return None;
    }
    let pid = words.next()?.parse().ok()?;
    let secs: u64 = words.next()?.parse().ok()?;
    let (date, time) = civil(secs);
    Some((pid, format!("{date}T{time}Z")))
}

fn write_state(path: &Path, text: &str) -> io::Result<()> {
    h7_core::atomic::write(path, text.as_bytes())
}

/// Runs `f`; a panic in it is caught, its record marked `recovered`, and
/// returned as `Err`.
pub fn guarded<R>(f: impl FnOnce() -> R) -> std::thread::Result<R> {
    LAST_PANIC.with(|last| last.borrow_mut().take());
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(f));
    if result.is_err()
        && let Some(id) = LAST_PANIC.with(|last| last.borrow_mut().take())
        && let Some(home) = HOME.get()
    {
        let _ = recovered(home, &id);
    }
    result
}

/// Rewrites record `id` with `recovered: true`.
fn recovered(home: &Path, id: &str) -> io::Result<()> {
    let dir = home.join(DIR);
    let path = dir.join(format!("server-{id}.json"));
    let mut crash: Crash =
        serde_json::from_slice(&std::fs::read(&path)?).map_err(io::Error::other)?;
    crash.recovered = true;
    let text = serde_json::to_vec_pretty(&crash).map_err(io::Error::other)?;
    let replaced = h7_core::atomic::write(&path, &text);
    // Newer records may have come meanwhile: this one is not brought back
    // past the limit.
    prune(&dir, KEEP);
    replaced
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn times_are_utc_dates() {
        assert_eq!(civil(0), ("1970-01-01".into(), "00:00:00".into()));
        assert_eq!(civil(951_782_400), ("2000-02-29".into(), "00:00:00".into()));
        assert_eq!(
            civil(1_700_000_000),
            ("2023-11-14".into(), "22:13:20".into())
        );
        assert_eq!(
            civil(4_102_444_799),
            ("2099-12-31".into(), "23:59:59".into())
        );
    }

    #[test]
    fn ids_are_unique_and_in_order() {
        let ids: Vec<String> = (0..30)
            .map(|_| new(Kind::Panic, String::new()).id)
            .collect();
        let mut sorted = ids.clone();
        sorted.sort();
        sorted.dedup();
        assert_eq!(sorted, ids);
        assert!(
            ids[0].len() > 16 && ids[0].as_bytes()[8] == b'T',
            "{}",
            ids[0]
        );
    }

    #[test]
    fn older_records_go_first_whatever_their_process_or_component() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().join(DIR);
        std::fs::create_dir_all(&dir).unwrap();
        // Same second: an early panic of a high pid, a later one of a low
        // pid, a TUI one in between; and a file that is not a record.
        let names = [
            "server-20260101T000000Z-100000000-0000099999-000000.json",
            "tui-20260101T000000Z-500000000-0000000002-000000.json",
            "server-20260101T000000Z-900000000-0000000001-000000.json",
        ];
        for name in names {
            std::fs::write(dir.join(name), "{}").unwrap();
        }
        std::fs::write(dir.join("notes-000.json"), "{}").unwrap();
        prune(&dir, 1);
        let left: Vec<String> = std::fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect::<std::collections::BTreeSet<_>>()
            .into_iter()
            .collect();
        assert_eq!(left, ["notes-000.json", names[2]]);
    }

    #[test]
    fn records_round_trip_and_only_the_newest_are_kept() {
        let temp = tempfile::tempdir().unwrap();
        let mut ids = Vec::new();
        for i in 0..KEEP + 5 {
            let crash = new(Kind::Panic, format!("panic {i}"));
            ids.push(crash.id.clone());
            record(temp.path(), &crash).unwrap();
        }
        let kept = all(temp.path());
        assert_eq!(kept.len(), KEEP);
        assert_eq!(kept.last().unwrap().message, format!("panic {}", KEEP + 4));
        let kept_ids: Vec<&str> = kept.iter().map(|c| c.id.as_str()).collect();
        assert!(!kept_ids.contains(&ids[0].as_str()));
    }

    #[test]
    fn an_empty_record_a_killed_writer_left_goes_and_counts_for_nothing() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().join(DIR);
        std::fs::create_dir_all(&dir).unwrap();
        let empty = dir.join("server-20260101T000000Z-100000000-0000099999-000000.json");
        std::fs::write(&empty, "").unwrap();
        let long_ago = std::time::SystemTime::now() - ABANDONED * 2;
        let file = std::fs::File::options().write(true).open(&empty).unwrap();
        file.set_modified(long_ago).unwrap();
        drop(file);
        for i in 0..KEEP {
            record(temp.path(), &new(Kind::Panic, format!("panic {i}"))).unwrap();
        }
        assert!(!empty.exists());
        assert_eq!(all(temp.path()).len(), KEEP);
        assert_eq!(all(temp.path())[0].message, "panic 0");
    }

    #[test]
    fn an_empty_record_still_being_written_stays() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().join(DIR);
        std::fs::create_dir_all(&dir).unwrap();
        // The TUI has made its record's name and not yet written it.
        let fresh = dir.join("tui-20260101T000000Z-100000000-0000099999-000000.json");
        std::fs::write(&fresh, "").unwrap();
        for i in 0..KEEP + 2 {
            record(temp.path(), &new(Kind::Panic, format!("panic {i}"))).unwrap();
        }
        assert!(fresh.exists());
        assert_eq!(all(temp.path()).len(), KEEP);
    }

    #[test]
    fn a_record_is_never_written_over() {
        let temp = tempfile::tempdir().unwrap();
        let crash = new(Kind::Panic, "once".into());
        record(temp.path(), &crash).unwrap();
        assert!(record(temp.path(), &crash).is_err());
    }

    #[test]
    fn a_record_is_written_whole_and_leaves_nothing_else() {
        let temp = tempfile::tempdir().unwrap();
        let crash = new(Kind::Panic, "whole".into());
        let path = record(temp.path(), &crash).unwrap();
        let names: Vec<_> = std::fs::read_dir(temp.path().join(DIR))
            .unwrap()
            .map(|e| e.unwrap().path())
            .collect();
        assert_eq!(names, [path]);
        assert_eq!(all(temp.path())[0].message, "whole");
    }

    #[test]
    fn the_json_names_its_kinds_in_snake_case() {
        let text = serde_json::to_value(new(Kind::UncleanExit, String::new())).unwrap();
        assert_eq!(text["kind"], "unclean_exit");
        assert_eq!(text["component"], "server");
        assert_eq!(text["v"], 1);
    }

    #[test]
    fn a_server_that_did_not_stop_cleanly_is_recorded_once() {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path();
        // The first start: nothing before it.
        assert!(started(home).is_none());
        // It ends without `stopped`: the next start records it.
        let panic = new(Kind::Panic, "boom".into());
        record(home, &panic).unwrap();
        let path = started(home).unwrap();
        let crash: Crash = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
        assert_eq!(crash.kind, Kind::UncleanExit);
        assert!(
            crash
                .message
                .ends_with(&format!("after panic {}", panic.id)),
            "{}",
            crash.message
        );
        // This one stops cleanly: the next start records nothing.
        stopped(home);
        assert!(started(home).is_none());
        assert_eq!(all(home).len(), 2);
    }

    #[test]
    fn a_clean_stop_on_a_full_disk_is_no_unclean_exit_at_the_next_start() {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path();
        assert!(started(home).is_none());
        let written = write_or_remove(&home.join(RUN_STATE), "stopped\n", |_, _| {
            Err(io::ErrorKind::StorageFull.into())
        });
        assert!(written.is_err());
        assert!(!home.join(RUN_STATE).exists());
        assert!(started(home).is_none());
        assert!(all(home).is_empty());
    }

    #[test]
    fn a_start_that_cannot_say_running_leaves_no_earlier_server_to_blame() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join(RUN_STATE);
        std::fs::write(&path, "running 42 0\n").unwrap();
        let written = write_or_remove(&path, "running 43 1\n", |_, _| {
            Err(io::ErrorKind::StorageFull.into())
        });
        assert!(written.is_err());
        assert!(!path.exists());
    }

    #[test]
    fn a_running_state_the_disk_had_no_room_for_is_written_once_it_has() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join(RUN_STATE);
        // RUNNING_UNWRITTEN's stand-in: other tests start and stop.
        static WAITING: Mutex<Option<(PathBuf, String)>> = Mutex::new(None);
        *held(&WAITING) = Some((path.clone(), "running 43 1\n".into()));
        // Still full: it waits on.
        retry_running_with(&WAITING, |_, _| Err(io::ErrorKind::StorageFull.into()));
        assert!(held(&WAITING).is_some());
        assert!(!path.exists());
        // Room again: written, and no longer waits.
        retry_running_with(&WAITING, write_state);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "running 43 1\n");
        assert!(held(&WAITING).is_none());
        // Another error is not waited on for ever.
        *held(&WAITING) = Some((path.clone(), "running 43 1\n".into()));
        retry_running_with(&WAITING, |_, _| Err(io::ErrorKind::PermissionDenied.into()));
        assert!(held(&WAITING).is_none());
    }

    #[test]
    fn run_states_are_read_strictly() {
        assert_eq!(
            unclean("running 42 0\n"),
            Some((42, "1970-01-01T00:00:00Z".into()))
        );
        assert_eq!(unclean("stopped\n"), None);
        assert_eq!(unclean(""), None);
        assert_eq!(unclean("running x 0"), None);
        assert_eq!(unclean("running 42"), None);
    }

    #[cfg(unix)]
    #[test]
    fn a_record_is_the_owner_s_only() {
        use std::os::unix::fs::PermissionsExt;
        let temp = tempfile::tempdir().unwrap();
        let path = record(temp.path(), &new(Kind::Panic, "x".into())).unwrap();
        let mode = std::fs::metadata(path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }
}
