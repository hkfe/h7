//! Every file the store writes whole goes to a temporary file of this
//! writer's own, is synced, then renamed over the old one. A reader never
//! sees half a file, and a write that fails (a full disk above all) leaves
//! the old file as it was and no temporary file behind.
//!
//! Ported from `h7-core/src/atomic.rs` without its process-global
//! disk-full news: the caller gets the `io::Error` (see [`is_disk_full`])
//! and the owning actor raises a coded notice. The only global state left
//! is the counter that names temporary files.

use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

/// Writes `path` whole (see the module's doc). The new file is private to
/// its owner on Unix, whatever the one it replaces was. The rename itself
/// is durable only after [`sync_dir`] on `path`'s directory: callers that
/// need it call that, once per batch of writes to one directory.
///
/// Blocking (it may sleep, see [`replace`]): call it off the async runtime.
pub fn write(path: &Path, bytes: &[u8]) -> io::Result<()> {
    write_checked(path, bytes, || Ok(()))
}

/// [`write`], calling `before_rename` once the temporary file is synced:
/// an error from it fails the write like any other, the old file kept.
/// As with [`write`], the rename is durable only after [`sync_dir`].
pub fn write_checked(
    path: &Path,
    bytes: &[u8],
    before_rename: impl FnOnce() -> io::Result<()>,
) -> io::Result<()> {
    write_via(
        path,
        bytes,
        Mode::Private,
        Flush::Yes,
        before_rename,
        |file, bytes| file.write_all(bytes),
    )
}

/// [`write_checked`] for a file the user may have opened to others: a new
/// one is private, one that replaces another on Unix has its mode.
pub fn write_keeping_mode(
    path: &Path,
    bytes: &[u8],
    before_rename: impl FnOnce() -> io::Result<()>,
) -> io::Result<()> {
    write_via(
        path,
        bytes,
        Mode::Kept,
        Flush::Yes,
        before_rename,
        |file, bytes| file.write_all(bytes),
    )
}

/// [`write_keeping_mode`] without syncing the file to the disk first: only
/// for a file H7 makes again whenever it is not as it should be. A reader
/// still never sees half a file, but after a crash the file may be empty
/// or short until it is written again.
pub fn write_unsynced_keeping_mode(path: &Path, bytes: &[u8]) -> io::Result<()> {
    write_via(
        path,
        bytes,
        Mode::Kept,
        Flush::No,
        || Ok(()),
        |file, bytes| file.write_all(bytes),
    )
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

/// The write path: a temporary file next to `path`, `put` fills it, it is
/// synced (if asked), given the old file's mode (if asked), checked by
/// `before_rename`, then renamed over `path`. On any error the temporary
/// file is removed and `path` is left as it was.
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

#[cfg(test)]
thread_local! {
    /// How many temporary files this thread synced.
    static SYNCS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
fn syncs() -> u64 {
    SYNCS.with(std::cell::Cell::get)
}

/// A new temporary file next to `path`, named `<name>.<pid>-<n>.tmp`: the
/// process id keeps two processes apart, the counter two writers in one.
/// One left by a killed writer with the same name is skipped, not reused.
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

/// Removes temporary files in `dir` left by killed writers, for the files
/// `ours` says yes to (by name). Any other file is left alone, and errors
/// are ignored: this is best effort. Call it only before any writer for
/// `dir` starts: it does not know a live writer's temporary file from a
/// dead one's, and removing a live one fails that write (`NotFound`).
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

/// The file a temporary file `<name>.<pid>-<n>.tmp` was to become, or
/// `None` when `name` is not a temporary file of this module.
pub fn temp_of(name: &str) -> Option<&str> {
    let (name, rest) = name.strip_suffix(".tmp")?.rsplit_once('.')?;
    let (pid, n) = rest.split_once('-')?;
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    (!name.is_empty() && digits(pid) && digits(n)).then_some(name)
}

/// Creates `path`, which must not exist yet, readable by its owner only
/// on Unix.
fn private(path: &Path) -> io::Result<fs::File> {
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options.open(path)
}

/// Syncs `dir`, so that a rename or a new file in it survives a crash
/// (Unix). A no-op on Windows, where the file system journals the rename.
pub fn sync_dir(dir: &Path) -> io::Result<()> {
    #[cfg(unix)]
    fs::File::open(dir)?.sync_all()?;
    #[cfg(not(unix))]
    let _ = dir;
    Ok(())
}

/// Renames `from` over `to`. On Windows another program (an indexer, an
/// antivirus) may hold `to` open for a moment: the rename is tried again
/// up to [`RENAME_RETRIES`] times, waiting a little longer each time (about
/// 1.1 s in all). A directory at `to` fails at once, not after the waits.
///
/// Blocking (`std::thread::sleep`): call it off the async runtime, from
/// `spawn_blocking` or the store's own thread, never on a tokio worker.
pub fn replace(from: &Path, to: &Path) -> io::Result<()> {
    replace_with(
        from,
        to,
        cfg!(windows),
        |a, b| fs::rename(a, b),
        std::thread::sleep,
    )
}

/// How many times [`replace`] tries a held-open rename again.
pub const RENAME_RETRIES: u64 = 10;

/// [`replace`] with the rename and the wait passed in, and retrying only
/// when `retry` (Windows) says so, so the loop can be tested anywhere.
fn replace_with(
    from: &Path,
    to: &Path,
    retry: bool,
    mut rename: impl FnMut(&Path, &Path) -> io::Result<()>,
    mut sleep: impl FnMut(std::time::Duration),
) -> io::Result<()> {
    let mut tries = 0;
    loop {
        match rename(from, to) {
            Ok(()) => return Ok(()),
            Err(e) if retry && tries < RENAME_RETRIES && held_open(&e) && !to.is_dir() => {
                tries += 1;
                sleep(std::time::Duration::from_millis(20 * tries));
            }
            Err(e) => return Err(e),
        }
    }
}

/// Whether a failed rename says another program holds the file open.
fn held_open(error: &io::Error) -> bool {
    const HELD: &[i32] = &[5, 32, 33]; // ACCESS_DENIED, SHARING_VIOLATION, LOCK_VIOLATION
    error.kind() == io::ErrorKind::PermissionDenied
        || error
            .raw_os_error()
            .is_some_and(|code| HELD.contains(&code))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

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
    fn a_write_replaces_the_file_whole() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        fs::write(&path, "a much longer old text").unwrap();
        write(&path, b"new").unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "new");
        assert_eq!(files(dir.path()), ["config.toml"]);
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
        write(&path, b"again").unwrap();
        assert_eq!(syncs(), before + 1);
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
        let fresh = dir.path().join("fresh.toml");
        write_keeping_mode(&fresh, b"new", || Ok(())).unwrap();
        assert_eq!(mode(&fresh), 0o600);
        let unsynced = dir.path().join("hook");
        write_unsynced_keeping_mode(&unsynced, b"new").unwrap();
        assert_eq!(mode(&unsynced), 0o600);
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
    fn only_temporary_files_of_this_writer_are_temporary() {
        for (name, of) in [
            ("threads.json.12-0.tmp", "threads.json"),
            ("threads.json.bad.12-345.tmp", "threads.json.bad"),
            ("run.state.7-1.tmp", "run.state"),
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
            ".12-0.tmp",
            "12-0.tmp",
        ] {
            assert_eq!(temp_of(name), None, "{name}");
        }
    }

    #[test]
    fn temporary_files_are_removed_and_others_kept() {
        let dir = tempfile::tempdir().unwrap();
        for name in [
            "run.state.9-3.tmp",
            "run.state",
            "mine.tmp",
            "config.toml.8-0.tmp",
        ] {
            fs::write(dir.path().join(name), "").unwrap();
        }
        remove_temps(dir.path(), |name| name == "run.state");
        assert_eq!(
            files(dir.path()),
            ["config.toml.8-0.tmp", "mine.tmp", "run.state"]
        );
    }

    #[test]
    fn held_open_files_are_recognised() {
        assert!(held_open(&io::ErrorKind::PermissionDenied.into()));
        assert!(held_open(&io::Error::from_raw_os_error(32)));
        assert!(held_open(&io::Error::from_raw_os_error(33)));
        assert!(!held_open(&io::ErrorKind::NotFound.into()));
    }

    /// Runs `replace_with` (retrying) over a rename that answers from
    /// `answers` in turn; returns the result, the renames and the waits.
    fn replace_counting(
        to: &Path,
        answers: impl Fn(u64) -> io::Result<()>,
    ) -> (io::Result<()>, u64, Vec<u64>) {
        let (mut renames, mut waits) = (0, Vec::new());
        let done = replace_with(
            Path::new("from"),
            to,
            true,
            |_, _| {
                renames += 1;
                answers(renames)
            },
            |d| waits.push(d.as_millis() as u64),
        );
        (done, renames, waits)
    }

    #[test]
    fn a_file_held_open_for_a_moment_is_renamed_on_a_later_try() {
        let dir = tempfile::tempdir().unwrap();
        let (done, renames, waits) = replace_counting(&dir.path().join("f"), |n| {
            if n < 3 {
                Err(io::Error::from_raw_os_error(32))
            } else {
                Ok(())
            }
        });
        done.unwrap();
        assert_eq!(renames, 3);
        assert_eq!(waits, [20, 40]);
    }

    #[test]
    fn a_file_held_open_for_good_fails_after_the_last_try() {
        let dir = tempfile::tempdir().unwrap();
        let (done, renames, waits) = replace_counting(&dir.path().join("f"), |_| {
            Err(io::Error::from_raw_os_error(32))
        });
        assert_eq!(done.unwrap_err().raw_os_error(), Some(32));
        assert_eq!(renames, RENAME_RETRIES + 1);
        assert_eq!(waits.len() as u64, RENAME_RETRIES);
        assert_eq!(waits.iter().sum::<u64>(), 1100);
    }

    #[test]
    fn other_rename_errors_and_directories_are_not_tried_again() {
        let dir = tempfile::tempdir().unwrap();
        let (done, renames, waits) = replace_counting(&dir.path().join("f"), |_| {
            Err(io::ErrorKind::NotFound.into())
        });
        assert_eq!(done.unwrap_err().kind(), io::ErrorKind::NotFound);
        assert_eq!((renames, waits.len()), (1, 0));
        let (done, renames, waits) =
            replace_counting(dir.path(), |_| Err(io::ErrorKind::PermissionDenied.into()));
        assert_eq!(done.unwrap_err().kind(), io::ErrorKind::PermissionDenied);
        assert_eq!((renames, waits.len()), (1, 0));
    }

    #[test]
    fn a_failed_rename_leaves_no_temporary_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("taken");
        fs::create_dir(&path).unwrap();
        fs::write(path.join("inside"), "x").unwrap();
        assert!(write(&path, b"new").is_err());
        assert_eq!(files(dir.path()), ["taken"]);
        assert_eq!(files(&path), ["inside"]);
    }

    #[test]
    fn a_temporary_name_taken_too_often_gives_up() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("f.json");
        for n in 0..4 {
            let stale = format!("f.json.{}-{n}.tmp", std::process::id());
            fs::write(dir.path().join(stale), "old").unwrap();
        }
        let failed = new_temp(&path, &AtomicU64::new(0)).unwrap_err();
        assert_eq!(failed.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(files(dir.path()).len(), 4);
    }

    #[test]
    fn a_write_to_a_root_fails_without_a_panic() {
        assert!(write(Path::new("/"), b"x").is_err());
    }

    #[test]
    fn a_renamed_file_and_its_directory_can_be_synced() {
        let dir = tempfile::tempdir().unwrap();
        let (from, to) = (dir.path().join("a.tmp"), dir.path().join("a"));
        fs::write(&from, "x").unwrap();
        replace(&from, &to).unwrap();
        sync_dir(dir.path()).unwrap();
        assert_eq!(files(dir.path()), ["a"]);
    }

    #[test]
    fn full_disks_and_quotas_are_known_by_kind_and_by_code() {
        assert!(is_disk_full(&enospc()));
        assert!(is_disk_full(&io::ErrorKind::StorageFull.into()));
        assert!(is_disk_full(&io::ErrorKind::QuotaExceeded.into()));
        assert!(!is_disk_full(&io::ErrorKind::PermissionDenied.into()));
    }
}
