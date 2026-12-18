//! The plugin folder's lock, `<home>/scripts/.lock`: one change to the
//! plugins at a time, across processes. The install handler (`h7pkg`)
//! takes it for every command that writes; H7 takes it to seed and reset
//! the default plugins, and checks it before reloading the plugins (a
//! half-done install must not load).
//!
//! The lock is the same as Python's: `flock` on Unix, and on Windows a
//! byte-range lock that covers the first byte, which `msvcrt.locking`
//! locks.
//!
//! A process the holder starts (`h7pkg` runs `h7-server seed --reset`)
//! gets [`HELD_ENV`] and does not take it again: it would wait for its
//! own parent.

use std::fs::{self, File, TryLockError};
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// Set (to `1`) for a process its parent started while holding the lock.
pub const HELD_ENV: &str = "H7_PLUGINS_LOCKED";

/// The lock file.
pub fn path(home: &Path) -> PathBuf {
    home.join("scripts").join(".lock")
}

/// The lock, held until dropped. `None` inside: a parent holds it
/// ([`HELD_ENV`]).
#[derive(Debug)]
pub struct Guard(Option<File>);

impl Guard {
    /// Whether this guard holds the lock itself (not through a parent).
    pub fn own(&self) -> bool {
        self.0.is_some()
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

/// Takes the lock, waiting up to `wait` for whoever has it. A
/// `TimedOut` error when they still do.
pub fn exclusive(home: &Path, wait: Duration) -> io::Result<Guard> {
    if std::env::var_os(HELD_ENV).is_some_and(|v| v == "1") {
        return Ok(Guard(None));
    }
    let file = open(home)?;
    let deadline = Instant::now() + wait;
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(Guard(Some(file))),
            Err(TryLockError::WouldBlock) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(50));
            }
            Err(TryLockError::WouldBlock) => {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "another plugin command is still running; try again once it ends",
                ));
            }
            Err(TryLockError::Error(e)) => return Err(e),
        }
    }
}

/// Whether another process holds the lock now (a plugin command runs).
/// Never waits; a lock file that cannot be opened is not held.
pub fn busy(home: &Path) -> bool {
    if !path(home).exists() {
        return false;
    }
    let Ok(file) = open(home) else {
        return false;
    };
    match file.try_lock() {
        Ok(()) => {
            let _ = file.unlock();
            false
        }
        Err(TryLockError::WouldBlock) => true,
        Err(TryLockError::Error(_)) => false,
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn one_holder_at_a_time() {
        let home = tempfile::tempdir().unwrap();
        assert!(!busy(home.path()));
        let first = exclusive(home.path(), Duration::ZERO).unwrap();
        assert!(first.own());
        assert!(busy(home.path()));
        let err = exclusive(home.path(), Duration::from_millis(100)).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::TimedOut);
        drop(first);
        assert!(!busy(home.path()));
        assert!(exclusive(home.path(), Duration::ZERO).unwrap().own());
    }
}
