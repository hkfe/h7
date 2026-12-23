//! Every H7 file is written whole: to a temporary file of this writer's
//! own, synced, then renamed over the old one. A reader never sees half a
//! file, and a write that fails (a full disk above all) leaves the old
//! file as it was and no temporary file behind. The caller keeps what it
//! meant to write in memory and tries again later.
//!
//! A full disk is also news: each time writes start failing for lack of
//! room, and each time no file is still waiting for room, is a change
//! ([`take_changes`], in order; [`on_change`] hears that there is one),
//! so the server says so once rather than at every failed write.

use std::collections::{BTreeMap, VecDeque};
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

/// Writes `path` whole (see the module's doc). The new file is private to
/// its owner on Unix, whatever the one it replaces was.
pub fn write(path: &Path, bytes: &[u8]) -> io::Result<()> {
    write_checked(path, bytes, || Ok(()))
}

/// [`write`], calling `before_rename` once the temporary file is synced:
/// an error from it fails the write like any other, the old file kept.
pub fn write_checked(
    path: &Path,
    bytes: &[u8],
    before_rename: impl FnOnce() -> io::Result<()>,
) -> io::Result<()> {
    write_noted(path, bytes, Mode::Private, before_rename)
}

/// [`write_checked`] for a file the user may have opened to others
/// (config.toml, say): a new one is private, one that replaces another
/// on Unix has its mode.
pub fn write_keeping_mode(
    path: &Path,
    bytes: &[u8],
    before_rename: impl FnOnce() -> io::Result<()>,
) -> io::Result<()> {
    write_noted(path, bytes, Mode::Kept, before_rename)
}

/// [`write_keeping_mode`] without syncing the file to the disk first:
/// only for a file H7 makes again whenever it is not as it should be (the
/// git hook wrappers, which every start checks and writes again). A
/// reader still never sees half a file, but after a crash the file may be
/// empty or short, until the next start puts it back. Syncing each one
/// made a home's first start several times slower.
pub fn write_unsynced_keeping_mode(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let result = write_via(
        path,
        bytes,
        Mode::Kept,
        Flush::No,
        || Ok(()),
        |file, bytes| file.write_all(bytes),
    );
    note(path, &result);
    result
}

/// Whether a write syncs its temporary file before the rename.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Flush {
    Yes,
    No,
}

/// Who may read the new file on Unix.
#[derive(Clone, Copy)]
enum Mode {
    /// Its owner only.
    Private,
    /// As the file it replaces (if any) allowed.
    Kept,
}

fn write_noted(
    path: &Path,
    bytes: &[u8],
    mode: Mode,
    before_rename: impl FnOnce() -> io::Result<()>,
) -> io::Result<()> {
    let result = write_via(
        path,
        bytes,
        mode,
        Flush::Yes,
        before_rename,
        |file, bytes| file.write_all(bytes),
    );
    note(path, &result);
    result
}

/// Whether `error` says the disk (or the user's quota on it) is full.
pub fn is_disk_full(error: &io::Error) -> bool {
    if matches!(
        error.kind(),
        io::ErrorKind::StorageFull | io::ErrorKind::QuotaExceeded
    ) {
        return true;
    }
    // Some wrappers keep only the OS's code. EDQUOT differs between
    // Unixes; std already maps it to `QuotaExceeded`.
    #[cfg(windows)]
    const FULL: &[i32] = &[112, 39]; // ERROR_DISK_FULL, ERROR_HANDLE_DISK_FULL
    #[cfg(not(windows))]
    const FULL: &[i32] = &[28]; // ENOSPC
    error
        .raw_os_error()
        .is_some_and(|code| FULL.contains(&code))
}

/// True while some file H7 writes is waiting for room.
pub fn disk_full() -> bool {
    health().full()
}

/// Sets what hears that the disk became full or has room again: it then
/// takes the changes ([`take_changes`]). Only the first call counts. It
/// is called on the writing thread, after each change, and at once if
/// one waits already.
pub fn on_change(hear: impl Fn() + Send + Sync + 'static) {
    if HEAR.set(Box::new(hear)).is_err() {
        return;
    }
    let waiting = !health().changes.is_empty();
    if waiting && let Some(hear) = HEAR.get() {
        hear();
    }
}

/// A writer kept what it could not write for lack of room in memory, the
/// disk already known full: what hears is woken all the same, so that
/// the writer's owner tries again.
pub fn nudge() {
    if let Some(hear) = HEAR.get() {
        hear();
    }
}

/// The changes since the last call, in the order they came: `true` when
/// the disk became full, `false` when it had room again. Only the last
/// two are kept: a full disk and the room after it.
pub fn take_changes() -> Vec<bool> {
    health().changes.drain(..).collect()
}

/// Forgets the files that failed for lack of room and were not written
/// for [`STALE`]: their writers gave up (a one-shot write: a setting, a
/// crash record). Called now and then by the server's news thread while
/// the disk is full, so the news that it has room again comes even when
/// no write follows; then it takes the changes ([`take_changes`]).
pub fn expire() {
    health().expire(Instant::now());
}

/// Notes the result of a write of `path` that did not go through
/// [`write`] (a folder made or synced for it): a full disk counts as for
/// any other write.
pub fn note<T>(path: &Path, result: &io::Result<T>) {
    let change = health().record(path, result, Instant::now());
    // Not under the lock: what hears may write (a panic in it writes a
    // crash record).
    if change.is_some()
        && let Some(hear) = HEAR.get()
    {
        hear();
    }
}

/// A write kept in memory for lack of room is still not written, its
/// retry having failed (for want of room, or of a lock): the disk still
/// counts as full for it, so [`expire`] does not forget it.
pub fn still_waiting(path: &Path) {
    note(
        path,
        &Err::<(), _>(io::Error::from(io::ErrorKind::StorageFull)),
    );
}

/// When `path` last failed for lack of room, if it still waits.
#[cfg(test)]
pub(crate) fn failing_since(path: &Path) -> Option<Instant> {
    health().failing.get(path).copied()
}

static HEALTH: Mutex<Health> = Mutex::new(Health::new());
type Hear = Box<dyn Fn() + Send + Sync>;
static HEAR: OnceLock<Hear> = OnceLock::new();

fn health() -> MutexGuard<'static, Health> {
    HEALTH.lock().unwrap_or_else(|p| p.into_inner())
}

/// A file that failed for lack of room and was not written since is
/// forgotten after this long (once another write succeeds, or at
/// [`expire`]): one its writer gave up on must not keep the disk full for
/// ever. Writers that retry do so well within it.
const STALE: Duration = Duration::from_secs(60);

/// Whether the disk is full, from the writes' results: the files whose
/// last write failed for lack of room, and when; and the changes not yet
/// taken.
struct Health {
    failing: BTreeMap<PathBuf, Instant>,
    changes: VecDeque<bool>,
}

impl Health {
    const fn new() -> Self {
        Self {
            failing: BTreeMap::new(),
            changes: VecDeque::new(),
        }
    }

    fn full(&self) -> bool {
        !self.failing.is_empty()
    }

    /// Notes a write's result: the new state if it changed. The disk has
    /// room again only once no file is waiting for it. Other errors say
    /// nothing of the room left, and change nothing.
    fn record<T>(&mut self, path: &Path, result: &io::Result<T>, now: Instant) -> Option<bool> {
        let was = self.full();
        match result {
            Ok(_) => {
                self.failing.remove(path);
                self.forget_stale(now);
            }
            Err(e) if is_disk_full(e) => {
                self.failing.insert(path.to_path_buf(), now);
            }
            Err(_) => return None,
        }
        self.changed(was)
    }

    /// Forgets the files given up on (see [`STALE`]): the new state if it
    /// changed.
    fn expire(&mut self, now: Instant) -> Option<bool> {
        let was = self.full();
        self.forget_stale(now);
        self.changed(was)
    }

    fn forget_stale(&mut self, now: Instant) {
        self.failing
            .retain(|_, at| now.saturating_duration_since(*at) < STALE);
    }

    /// Notes the change from `was`, if there is one.
    fn changed(&mut self, was: bool) -> Option<bool> {
        let full = self.full();
        if was == full {
            return None;
        }
        // Under the lock, so they are taken in the order they came.
        if self.changes.len() == 2 {
            self.changes.pop_front();
        }
        self.changes.push_back(full);
        Some(full)
    }
}

/// [`write_checked`] with the bytes put in by `put`, so a test can fail
/// it midway.
fn write_via(
    path: &Path,
    bytes: &[u8],
    mode: Mode,
    sync: Flush,
    before_rename: impl FnOnce() -> io::Result<()>,
    put: impl FnOnce(&mut fs::File, &[u8]) -> io::Result<()>,
) -> io::Result<()> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let (temp, mut file) = new_temp(path, &NEXT)?;
    let written = (|| {
        put(&mut file, bytes)?;
        if sync == Flush::Yes {
            file.sync_all()?;
            #[cfg(test)]
            SYNCS.with(|n| n.set(n.get() + 1));
        }
        drop(file);
        // Made owner-only (see [`private`]); a shared one stays shared.
        #[cfg(unix)]
        if matches!(mode, Mode::Kept)
            && let Ok(meta) = fs::metadata(path)
        {
            let _ = fs::set_permissions(&temp, meta.permissions());
        }
        #[cfg(not(unix))]
        let _ = mode;
        before_rename()?;
        replace(&temp, path)
    })();
    if written.is_err() {
        let _ = fs::remove_file(&temp);
    }
    written
}

// The files this thread's writes synced, for the tests.
#[cfg(test)]
thread_local! {
    static SYNCS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// How many files this thread's writes synced so far.
#[cfg(test)]
pub(crate) fn syncs() -> u64 {
    SYNCS.with(std::cell::Cell::get)
}

/// A new temporary file next to `path`, `<name>.<pid>-<n>.tmp`: never one
/// another writer has, nor one a crashed server with the same pid left.
fn new_temp(path: &Path, next: &AtomicU64) -> io::Result<(PathBuf, fs::File)> {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let mut retries = 0;
    loop {
        let n = next.fetch_add(1, Ordering::Relaxed);
        let temp = path.with_file_name(format!("{name}.{}-{n}.tmp", std::process::id()));
        match private(&temp) {
            Ok(file) => return Ok((temp, file)),
            Err(e) if retries < 3 && e.kind() == io::ErrorKind::AlreadyExists => retries += 1,
            Err(e) => return Err(e),
        }
    }
}

/// Removes the temporary files in `dir` that writers killed between
/// writing one and renaming it left behind: those of the files `ours`
/// says yes to (by name), whose writers are known not to run now. Any
/// other file, a temporary one of another program's too, is left alone.
pub fn remove_temps(dir: &Path, ours: impl Fn(&str) -> bool) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if temp_of(&name).is_some_and(&ours) {
            let _ = fs::remove_file(entry.path());
        }
    }
}

/// The file a temporary file of this writer's, `<name>.<pid>-<n>.tmp`,
/// was to become: `<name>`.
pub fn temp_of(name: &str) -> Option<&str> {
    let (name, rest) = name.strip_suffix(".tmp")?.rsplit_once('.')?;
    let (pid, n) = rest.split_once('-')?;
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    (!name.is_empty() && digits(pid) && digits(n)).then_some(name)
}

/// A new file only its owner reads.
fn private(path: &Path) -> io::Result<fs::File> {
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options.open(path)
}

/// Renames `from` over `to`. On Windows a program that has `to` open (an
/// indexer, an antivirus, an editor) makes that fail for a moment: it is
/// tried again a few times.
fn replace(from: &Path, to: &Path) -> io::Result<()> {
    let mut tries = 0;
    loop {
        match fs::rename(from, to) {
            Ok(()) => return Ok(()),
            Err(e) if cfg!(windows) && tries < 10 && held_open(&e) => {
                tries += 1;
                std::thread::sleep(std::time::Duration::from_millis(20 * tries));
            }
            Err(e) => return Err(e),
        }
    }
}

/// Whether a rename failed on Windows because another program has the
/// file open: access denied, or a sharing violation (which std does not
/// name, and calls uncategorized).
fn held_open(error: &io::Error) -> bool {
    // ERROR_ACCESS_DENIED, ERROR_SHARING_VIOLATION, ERROR_LOCK_VIOLATION
    const HELD: &[i32] = &[5, 32, 33];
    error.kind() == io::ErrorKind::PermissionDenied
        || error
            .raw_os_error()
            .is_some_and(|code| HELD.contains(&code))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn a_file_another_program_holds_open_is_tried_again() {
        assert!(held_open(&io::ErrorKind::PermissionDenied.into()));
        // The OS's own codes, as Windows gives them.
        assert!(held_open(&io::Error::from_raw_os_error(32)));
        assert!(held_open(&io::Error::from_raw_os_error(33)));
        assert!(!held_open(&io::ErrorKind::NotFound.into()));
        assert!(!held_open(&io::ErrorKind::StorageFull.into()));
    }

    fn enospc() -> io::Error {
        #[cfg(windows)]
        return io::Error::from_raw_os_error(112);
        #[cfg(not(windows))]
        return io::Error::from_raw_os_error(28);
    }

    fn files(dir: &Path) -> Vec<String> {
        let mut names: Vec<_> = fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn a_full_disk_midway_keeps_the_old_file_and_leaves_no_temporary_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("threads.json");
        fs::write(&path, "old").unwrap();
        let failed = write_via(
            &path,
            b"new and longer",
            Mode::Private,
            Flush::Yes,
            || Ok(()),
            |file, bytes| {
                file.write_all(&bytes[..4])?;
                Err(enospc())
            },
        );
        assert!(is_disk_full(&failed.unwrap_err()));
        assert_eq!(fs::read_to_string(&path).unwrap(), "old");
        assert_eq!(files(dir.path()), ["threads.json"]);
    }

    #[test]
    fn a_failure_before_the_rename_keeps_the_old_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("chats.json");
        fs::write(&path, "old").unwrap();
        let failed = write_checked(&path, b"new", || Err(enospc()));
        assert!(is_disk_full(&failed.unwrap_err()));
        assert_eq!(fs::read_to_string(&path).unwrap(), "old");
        assert_eq!(files(dir.path()), ["chats.json"]);
    }

    #[test]
    fn an_unsynced_write_replaces_the_file_whole_without_a_sync() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("pre-commit");
        fs::write(&path, "old").unwrap();
        let before = syncs();
        write_unsynced_keeping_mode(&path, b"new").unwrap();
        assert_eq!(syncs(), before);
        assert_eq!(fs::read_to_string(&path).unwrap(), "new");
        assert_eq!(files(dir.path()), ["pre-commit"]);
        // A plain write still syncs its file.
        write(&path, b"again").unwrap();
        assert_eq!(syncs(), before + 1);
    }

    #[test]
    fn a_write_replaces_the_file_whole() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        fs::write(&path, "a much longer old text").unwrap();
        write(&path, b"new").unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "new");
        assert_eq!(files(dir.path()), ["config.toml"]);
    }

    #[cfg(unix)]
    #[test]
    fn a_private_file_stays_owner_only_and_a_shared_one_shared() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let mode = |p: &Path| fs::metadata(p).unwrap().permissions().mode() & 0o777;
        let private = dir.path().join("threads.json");
        let shared = dir.path().join("config.toml");
        for path in [&private, &shared] {
            fs::write(path, "old").unwrap();
            fs::set_permissions(path, fs::Permissions::from_mode(0o644)).unwrap();
        }
        write(&private, b"new").unwrap();
        assert_eq!(mode(&private), 0o600);
        write_keeping_mode(&shared, b"new", || Ok(())).unwrap();
        assert_eq!(mode(&shared), 0o644);
        let new = dir.path().join("trusted.json");
        write_keeping_mode(&new, b"new", || Ok(())).unwrap();
        assert_eq!(mode(&new), 0o600);
    }

    #[test]
    fn a_stale_temporary_file_is_skipped_and_left_alone() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("f.json");
        let stale = dir
            .path()
            .join(format!("f.json.{}-0.tmp", std::process::id()));
        fs::write(&stale, "old").unwrap();
        let (temp, _file) = new_temp(&path, &AtomicU64::new(0)).unwrap();
        assert_ne!(temp, stale);
        assert_eq!(fs::read_to_string(stale).unwrap(), "old");
    }

    #[test]
    fn a_full_disk_is_news_once_and_room_again_once() {
        let mut health = Health::new();
        let now = Instant::now();
        let a = Path::new("a");
        let full: io::Result<()> = Err(enospc());
        assert_eq!(health.record(a, &full, now), Some(true));
        assert_eq!(health.record(a, &full, now), None, "said once");
        assert!(health.full());
        // Another error says nothing of the room left.
        let other: io::Result<()> = Err(io::ErrorKind::PermissionDenied.into());
        assert_eq!(health.record(a, &other, now), None);
        assert!(health.full());
        assert_eq!(health.record(a, &Ok(()), now), Some(false));
        assert_eq!(health.record(a, &Ok(()), now), None);
        assert!(!health.full());
        assert_eq!(Vec::from(health.changes.clone()), [true, false]);
    }

    #[test]
    fn changes_are_taken_in_order_and_the_last_two_kept() {
        let mut health = Health::new();
        let now = Instant::now();
        let a = Path::new("a");
        let full: io::Result<()> = Err(enospc());
        // A full disk that clears before anyone took the news: both come.
        health.record(a, &full, now);
        health.record(a, &Ok(()), now);
        assert_eq!(Vec::from(health.changes.clone()), [true, false]);
        health.record(a, &full, now);
        assert_eq!(Vec::from(health.changes.clone()), [false, true]);
    }

    #[test]
    fn the_disk_has_room_again_only_once_no_file_waits_for_it() {
        let mut health = Health::new();
        let now = Instant::now();
        let (a, b) = (Path::new("threads.json"), Path::new("run.state"));
        let full: io::Result<()> = Err(enospc());
        assert_eq!(health.record(a, &full, now), Some(true));
        // A smaller file fits; threads.json still does not.
        assert_eq!(health.record(b, &Ok(()), now), None);
        assert!(health.full());
        assert_eq!(health.record(a, &full, now), None, "no news");
        assert_eq!(health.record(b, &full, now), None);
        assert_eq!(health.record(a, &Ok(()), now), None, "b still waits");
        assert_eq!(health.record(b, &Ok(()), now), Some(false));
    }

    #[test]
    fn a_file_given_up_on_is_forgotten_once_another_write_succeeds() {
        let mut health = Health::new();
        let then = Instant::now();
        let full: io::Result<()> = Err(enospc());
        assert_eq!(health.record(Path::new("a"), &full, then), Some(true));
        let soon = then + STALE / 2;
        assert_eq!(health.record(Path::new("b"), &Ok(()), soon), None);
        let later = then + STALE;
        assert_eq!(health.record(Path::new("b"), &Ok(()), later), Some(false));
    }

    #[test]
    fn a_file_given_up_on_is_forgotten_in_time_with_no_later_write() {
        let mut health = Health::new();
        let then = Instant::now();
        let full: io::Result<()> = Err(enospc());
        assert_eq!(
            health.record(Path::new("config.toml"), &full, then),
            Some(true)
        );
        assert_eq!(health.expire(then + STALE / 2), None);
        assert!(health.full());
        assert_eq!(health.expire(then + STALE), Some(false));
        assert!(!health.full());
        assert_eq!(Vec::from(health.changes.clone()), [true, false]);
        assert_eq!(health.expire(then + STALE * 2), None, "said once");
    }

    #[test]
    fn only_temporary_files_of_this_writer_are_temporary() {
        for (name, of) in [
            ("threads.json.12-0.tmp", "threads.json"),
            ("threads.json.bad.12-345.tmp", "threads.json.bad"),
            ("run.state.7-1.tmp", "run.state"),
            ("store.json.7-1.tmp", "store.json"),
        ] {
            assert_eq!(temp_of(name), Some(of), "{name}");
        }
        for name in [
            "threads.json",
            "threads.json.backup.tmp",
            "threads.json.12.tmp",
            "threads.json.12-.tmp",
            "threads.json.-1.tmp",
            "threads.json.a-1.tmp",
            "threads.json.bad.backup.tmp",
            "threads.json.12-0.tmp.keep",
            ".12-0.tmp",
            "12-0.tmp",
        ] {
            assert_eq!(temp_of(name), None, "{name}");
        }
    }

    #[test]
    fn temporary_files_are_removed_and_others_kept() {
        let dir = tempfile::tempdir().unwrap();
        let names = [
            "run.state.9-3.tmp",
            "run.state",
            "mine.tmp",
            "config.toml.8-0.tmp",
            "other.json.12-0.tmp",
        ];
        for name in names {
            fs::write(dir.path().join(name), "").unwrap();
        }
        // config.toml's writer may be at work; other.json is not H7's.
        remove_temps(dir.path(), |name| name == "run.state");
        assert_eq!(
            files(dir.path()),
            [
                "config.toml.8-0.tmp",
                "mine.tmp",
                "other.json.12-0.tmp",
                "run.state"
            ]
        );
    }

    #[test]
    fn full_disks_and_quotas_are_known_by_kind_and_by_code() {
        assert!(is_disk_full(&enospc()));
        assert!(is_disk_full(&io::ErrorKind::StorageFull.into()));
        assert!(is_disk_full(&io::ErrorKind::QuotaExceeded.into()));
        assert!(!is_disk_full(&io::ErrorKind::PermissionDenied.into()));
    }
}
