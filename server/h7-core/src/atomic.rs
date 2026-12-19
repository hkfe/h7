//! Every H7 file is written whole: to a temporary file of this writer's
//! own, synced, then renamed over the old one. A reader never sees half a
//! file, and a write that fails (a full disk above all) leaves the old
//! file as it was and no temporary file behind. The caller keeps what it
//! meant to write in memory and tries again later.
//!
//! A full disk is also news: [`on_change`] hears once when writes start
//! failing for lack of room, and once when one succeeds again, so the
//! server says so once rather than at every failed write.

use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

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
    noted(&result);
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
    // Some wrappers keep only the OS's code.
    #[cfg(windows)]
    const FULL: &[i32] = &[112, 39]; // ERROR_DISK_FULL, ERROR_HANDLE_DISK_FULL
    #[cfg(not(windows))]
    const FULL: &[i32] = &[28, 122]; // ENOSPC, EDQUOT
    error
        .raw_os_error()
        .is_some_and(|code| FULL.contains(&code))
}

/// True while H7's last write failed for lack of room.
pub fn disk_full() -> bool {
    HEALTH.full()
}

/// Sets what hears that the disk became full (`true`) or has room again
/// (`false`); only the first call counts. It is called on the writing
/// thread, once per change.
pub fn on_change(hear: impl Fn(bool) + Send + Sync + 'static) {
    let _ = HEAR.set(Box::new(hear));
}

static HEALTH: Health = Health::new();
type Hear = Box<dyn Fn(bool) + Send + Sync>;
static HEAR: OnceLock<Hear> = OnceLock::new();

fn noted<T>(result: &io::Result<T>) {
    if let Some(full) = HEALTH.record(result)
        && let Some(hear) = HEAR.get()
    {
        hear(full);
    }
}

/// Whether the disk is full, from the writes' results.
struct Health {
    full: AtomicBool,
}

impl Health {
    const fn new() -> Self {
        Self {
            full: AtomicBool::new(false),
        }
    }

    fn full(&self) -> bool {
        self.full.load(Ordering::Relaxed)
    }

    /// Notes a write's result: the new state if it changed. Other errors
    /// say nothing of the room left, and change nothing.
    fn record<T>(&self, result: &io::Result<T>) -> Option<bool> {
        let full = match result {
            Ok(_) => false,
            Err(e) if is_disk_full(e) => true,
            Err(_) => return None,
        };
        (self.full.swap(full, Ordering::Relaxed) != full).then_some(full)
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
    let (temp, mut file) = new_temp(path)?;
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
fn new_temp(path: &Path) -> io::Result<(PathBuf, fs::File)> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let mut retries = 0;
    loop {
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let temp = path.with_file_name(format!("{name}.{}-{n}.tmp", std::process::id()));
        match private(&temp) {
            Ok(file) => return Ok((temp, file)),
            Err(e) if retries < 3 && e.kind() == io::ErrorKind::AlreadyExists => retries += 1,
            Err(e) => return Err(e),
        }
    }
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
        let (temp, _file) = new_temp(&path).unwrap();
        assert_ne!(temp, stale);
        assert_eq!(fs::read_to_string(stale).unwrap(), "old");
    }

    #[test]
    fn a_full_disk_is_news_once_and_room_again_once() {
        let health = Health::new();
        let full: io::Result<()> = Err(enospc());
        assert_eq!(health.record(&full), Some(true));
        assert_eq!(health.record(&full), None, "said once");
        assert!(health.full());
        // Another error says nothing of the room left.
        let other: io::Result<()> = Err(io::ErrorKind::PermissionDenied.into());
        assert_eq!(health.record(&other), None);
        assert!(health.full());
        assert_eq!(health.record(&Ok(())), Some(false));
        assert_eq!(health.record(&Ok(())), None);
        assert!(!health.full());
    }

    #[test]
    fn full_disks_and_quotas_are_known_by_kind_and_by_code() {
        assert!(is_disk_full(&enospc()));
        assert!(is_disk_full(&io::ErrorKind::StorageFull.into()));
        assert!(is_disk_full(&io::ErrorKind::QuotaExceeded.into()));
        assert!(!is_disk_full(&io::ErrorKind::PermissionDenied.into()));
    }
}
