//! Every H7 file is written whole: to a temporary file of this writer's
//! own, synced, then renamed over the old one. A reader never sees half a
//! file, and a write that fails (a full disk above all) leaves the old
//! file as it was and no temporary file behind. The caller keeps what it
//! meant to write in memory and tries again later.
//!
//! A full disk is also news: [`on_change`] hears once when writes start
//! failing for lack of room, and once when no file is still waiting for
//! room, so the server says so once rather than at every failed write.

use std::collections::BTreeMap;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

/// Writes `path` whole (see the module's doc). The new file is private to
/// its owner on Unix, as the one it replaces was.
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
    let result = write_via(path, bytes, before_rename, |file, bytes| {
        file.write_all(bytes)
    });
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

/// Sets what hears that the disk became full (`true`) or has room again
/// (`false`); only the first call counts. It is called on the writing
/// thread, once per change, and at once if the disk is already full.
/// Two changes close together may be heard out of order: [`disk_full`]
/// is the state now.
pub fn on_change(hear: impl Fn(bool) + Send + Sync + 'static) {
    if HEAR.set(Box::new(hear)).is_ok()
        && disk_full()
        && let Some(hear) = HEAR.get()
    {
        hear(true);
    }
}

/// Notes the result of a write of `path` that did not go through
/// [`write`] (a folder made or synced for it): a full disk counts as for
/// any other write.
pub fn note<T>(path: &Path, result: &io::Result<T>) {
    let change = health().record(path, result, Instant::now());
    // Not under the lock: what hears may write (a panic in it writes a
    // crash record).
    if let Some(full) = change
        && let Some(hear) = HEAR.get()
    {
        hear(full);
    }
}

static HEALTH: Mutex<Health> = Mutex::new(Health::new());
type Hear = Box<dyn Fn(bool) + Send + Sync>;
static HEAR: OnceLock<Hear> = OnceLock::new();

fn health() -> MutexGuard<'static, Health> {
    HEALTH.lock().unwrap_or_else(|p| p.into_inner())
}

/// A file that failed for lack of room and was not written since is
/// forgotten after this long once another write succeeds: one its writer
/// gave up on must not keep the disk full for ever. Writers that retry
/// do so well within it.
const STALE: Duration = Duration::from_secs(60);

/// Whether the disk is full, from the writes' results: the files whose
/// last write failed for lack of room, and when.
struct Health {
    failing: BTreeMap<PathBuf, Instant>,
}

impl Health {
    const fn new() -> Self {
        Self {
            failing: BTreeMap::new(),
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
                self.failing
                    .retain(|_, at| now.saturating_duration_since(*at) < STALE);
            }
            Err(e) if is_disk_full(e) => {
                self.failing.insert(path.to_path_buf(), now);
            }
            Err(_) => return None,
        }
        let full = self.full();
        (was != full).then_some(full)
    }
}

/// [`write_checked`] with the bytes put in by `put`, so a test can fail
/// it midway.
fn write_via(
    path: &Path,
    bytes: &[u8],
    before_rename: impl FnOnce() -> io::Result<()>,
    put: impl FnOnce(&mut fs::File, &[u8]) -> io::Result<()>,
) -> io::Result<()> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let (temp, mut file) = new_temp(path, &NEXT)?;
    let written = (|| {
        put(&mut file, bytes)?;
        file.sync_all()?;
        drop(file);
        // The new file is as private as the one it replaces.
        #[cfg(unix)]
        if let Ok(meta) = fs::metadata(path) {
            let _ = fs::set_permissions(&temp, meta.permissions());
        }
        before_rename()?;
        replace(&temp, path)
    })();
    if written.is_err() {
        let _ = fs::remove_file(&temp);
    }
    written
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
/// writing one and renaming it left behind, but those of the files named
/// in `others`: writers that may be at work now. Only while no other
/// writer of the rest runs.
pub fn remove_temps(dir: &Path, others: &[&str]) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let theirs = others
            .iter()
            .any(|file| name.strip_prefix(file).is_some_and(|r| r.starts_with('.')));
        if is_temp(&name) && !theirs {
            let _ = fs::remove_file(entry.path());
        }
    }
}

/// A name this writer gives its temporary files: `<name>.<pid>-<n>.tmp`.
pub fn is_temp(name: &str) -> bool {
    let Some((name, rest)) = name.strip_suffix(".tmp").and_then(|r| r.rsplit_once('.')) else {
        return false;
    };
    let Some((pid, n)) = rest.split_once('-') else {
        return false;
    };
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    !name.is_empty() && digits(pid) && digits(n)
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
            Err(e)
                if cfg!(windows) && tries < 10 && e.kind() == io::ErrorKind::PermissionDenied =>
            {
                tries += 1;
                std::thread::sleep(std::time::Duration::from_millis(20 * tries));
            }
            Err(e) => return Err(e),
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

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
    fn a_write_replaces_the_file_whole() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        fs::write(&path, "a much longer old text").unwrap();
        write(&path, b"new").unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "new");
        assert_eq!(files(dir.path()), ["config.toml"]);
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
    fn only_temporary_files_of_this_writer_are_temporary() {
        for name in [
            "threads.json.12-0.tmp",
            "threads.json.bad.12-345.tmp",
            "run.state.7-1.tmp",
            "store.json.7-1.tmp",
        ] {
            assert!(is_temp(name), "{name}");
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
            assert!(!is_temp(name), "{name}");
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
        ];
        for name in names {
            fs::write(dir.path().join(name), "").unwrap();
        }
        // Another writer's, maybe at work.
        remove_temps(dir.path(), &["config.toml"]);
        assert_eq!(
            files(dir.path()),
            ["config.toml.8-0.tmp", "mine.tmp", "run.state"]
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
