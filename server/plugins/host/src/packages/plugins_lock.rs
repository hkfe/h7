//! The plugin folder's lock, `<home>/plugins/.lock`: one change to the
//! plugins at a time, across processes. Install, update and remove take
//! it for every change they write, and the host checks it before loading
//! the plugins (a half-done install must not load).
//!
//! The lock is `flock` on Unix, and on Windows a byte-range lock that
//! covers the first byte (std's `File::lock`).
//!
//! Ported from 0.5's `h7-core/src/plugins_lock.rs` without its re-entrancy
//! and its parent marker: both served 0.5's Python `h7pkg` child, which
//! 0.6 does not have (decision 13), and no 0.6 caller nests the lock. So
//! [`Held`] carries no thread state and is `Send`: install takes it on a
//! blocking thread and holds it across the consent prompt.

use std::fs::{self, File, TryLockError};
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use super::lockfile;

/// The lock file.
pub fn path(home: &Path) -> PathBuf {
    lockfile::plugins_dir(home).join(".lock")
}

/// The lock, held until dropped. Taking it again while it is held, on any
/// thread of this process or another, waits or fails.
#[derive(Debug)]
pub struct Held {
    file: File,
    _home: PathBuf,
}

impl Drop for Held {
    fn drop(&mut self) {
        // Unlock before the file closes. A child another thread is
        // starting right now holds a copy of the handle until its exec
        // (or for good, on a system that lets it inherit), and the lock
        // lives as long as any copy: closing ours alone would leave it
        // held, and the next taker would wait or give up.
        let _ = self.file.unlock();
    }
}

fn open(home: &Path) -> io::Result<File> {
    let path = path(home);
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(path)
}

fn held(home: &Path, file: File) -> Held {
    Held {
        file,
        _home: home.to_path_buf(),
    }
}

/// Takes the lock, waiting up to `wait` for whoever has it, then removes
/// the lockfile temps that killed writers left. A `TimedOut` error when
/// they still do.
pub fn exclusive(home: &Path, wait: Duration) -> io::Result<Held> {
    let file = open(home)?;
    let deadline = Instant::now() + wait;
    loop {
        match file.try_lock() {
            Ok(()) => {
                // No other writer is live now: what killed ones left goes.
                lockfile::remove_lock_temps(&lockfile::plugins_dir(home));
                return Ok(held(home, file));
            }
            Err(TryLockError::WouldBlock) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(50));
            }
            Err(TryLockError::WouldBlock) => {
                // h7-lint: allow(plain-error) ported 0.5 registry code: the text is the reason; the installer (Task 15) codes it
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "another plugin command is still running; try again once it ends",
                ));
            }
            Err(TryLockError::Error(e)) => return Err(e),
        }
    }
}

/// The lock if nobody has it now, without waiting: what the plugin
/// folder holds while the guard lives is whole. `None` while a plugin
/// command runs, or when the lock cannot be taken at all (then nothing
/// is known about the folder either).
pub fn try_hold(home: &Path) -> Option<Held> {
    let file = open(home).ok()?;
    match file.try_lock() {
        Ok(()) => Some(held(home, file)),
        Err(_) => None,
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn one_holder_at_a_time() {
        let home = tempfile::tempdir().unwrap();
        assert!(try_hold(home.path()).is_some());
        let first = exclusive(home.path(), Duration::ZERO).unwrap();
        let dir = home.path().to_path_buf();
        let elsewhere = std::thread::spawn(move || try_hold(&dir).is_none());
        assert!(elsewhere.join().unwrap(), "another thread got it");
        // No re-entrancy: the same thread waits like anyone else.
        let again = exclusive(home.path(), Duration::ZERO).unwrap_err();
        assert_eq!(again.kind(), io::ErrorKind::TimedOut);
        // Another thread waits.
        let dir = home.path().to_path_buf();
        let other = std::thread::spawn(move || exclusive(&dir, Duration::from_millis(100)));
        let err = other.join().unwrap().unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::TimedOut);
        drop(first);
        let held = try_hold(home.path()).unwrap();
        drop(held);
        exclusive(home.path(), Duration::ZERO).unwrap();
    }

    #[test]
    fn a_dropped_guard_frees_the_lock_while_a_copy_of_its_file_lives() {
        // A copy of the handle, as a child forked by another thread holds
        // until its exec: dropping the guard must still free the lock.
        let home = tempfile::tempdir().unwrap();
        let guard = exclusive(home.path(), Duration::ZERO).unwrap();
        let copy = guard.file.try_clone().unwrap();
        drop(guard);
        let dir = home.path().to_path_buf();
        let taken = std::thread::spawn(move || try_hold(&dir).is_some());
        assert!(taken.join().unwrap(), "the lock stayed held by the copy");
        drop(copy);
    }

    #[test]
    fn holding_one_home_does_not_hold_another() {
        let (a, b) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let held = exclusive(a.path(), Duration::ZERO).unwrap();
        let other = exclusive(b.path(), Duration::ZERO).unwrap();
        let dir = b.path().to_path_buf();
        let elsewhere = std::thread::spawn(move || try_hold(&dir).is_none());
        assert!(elsewhere.join().unwrap(), "b was not locked");
        drop(other);
        drop(held);
    }

    #[test]
    fn the_lock_lives_in_the_plugins_folder() {
        let home = tempfile::tempdir().unwrap();
        let _held = exclusive(home.path(), Duration::ZERO).unwrap();
        assert!(home.path().join("plugins").join(".lock").is_file());
    }

    #[test]
    fn held_is_send() {
        // Install takes the lock on a blocking thread and holds it across
        // an await.
        fn send<T: Send + Sync>() {}
        send::<Held>();
    }
}
