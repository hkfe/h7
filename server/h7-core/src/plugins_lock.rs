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
//! gets [`HELD_ENV`], set to the home whose lock is held, and does not
//! take that home's lock again: it would wait for its own parent.

use std::fs::{self, File, TryLockError};
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// Set, to the home, for a process its parent started while holding that
/// home's lock.
pub const HELD_ENV: &str = "H7_PLUGINS_LOCKED";

/// Whether a parent holds `home`'s lock for this process.
fn held_by_parent(home: &Path) -> bool {
    let Some(held) = std::env::var_os(HELD_ENV) else {
        return false;
    };
    let same = |a: &Path, b: &Path| {
        a == b
            || (fs::canonicalize(a).ok()).is_some_and(|a| fs::canonicalize(b).is_ok_and(|b| a == b))
    };
    same(Path::new(&held), home)
}

/// The lock file.
pub fn path(home: &Path) -> PathBuf {
    home.join("scripts").join(".lock")
}

/// The lock, held until dropped. `None` inside: a parent holds it
/// ([`HELD_ENV`]), or this thread already does (taking it again inside is
/// fine).
#[derive(Debug)]
pub struct Guard(Option<File>);

impl Guard {
    /// Whether this guard holds the lock itself (not through a parent or
    /// an outer guard).
    pub fn own(&self) -> bool {
        self.0.is_some()
    }

    fn held(file: File) -> Guard {
        DEPTH.with(|d| d.set(d.get() + 1));
        Guard(Some(file))
    }
}

impl Drop for Guard {
    fn drop(&mut self) {
        if self.0.is_some() {
            DEPTH.with(|d| d.set(d.get().saturating_sub(1)));
        }
    }
}

thread_local! {
    /// Guards this thread holds itself.
    static DEPTH: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

/// This thread holds the lock already.
fn inside() -> bool {
    DEPTH.with(|d| d.get() > 0)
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
    if held_by_parent(home) || inside() {
        return Ok(Guard(None));
    }
    let file = open(home)?;
    let deadline = Instant::now() + wait;
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(Guard::held(file)),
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

/// The lock if nobody has it now, without waiting: what the plugin
/// folder holds while the guard lives is whole. `None` while a plugin
/// command runs, or when the lock cannot be taken at all (then nothing
/// is known about the folder either).
pub fn try_hold(home: &Path) -> Option<Guard> {
    if held_by_parent(home) || inside() {
        return Some(Guard(None));
    }
    let file = open(home).ok()?;
    match file.try_lock() {
        Ok(()) => Some(Guard::held(file)),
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
        assert!(first.own());
        let dir = home.path().to_path_buf();
        let elsewhere = std::thread::spawn(move || try_hold(&dir).is_none());
        assert!(elsewhere.join().unwrap(), "another thread got it");
        // Inside, on the same thread: fine.
        assert!(!exclusive(home.path(), Duration::ZERO).unwrap().own());
        // Another thread waits.
        let dir = home.path().to_path_buf();
        let other = std::thread::spawn(move || {
            exclusive(&dir, Duration::from_millis(100)).map(|g| g.own())
        });
        let err = other.join().unwrap().unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::TimedOut);
        drop(first);
        let held = try_hold(home.path()).unwrap();
        assert!(held.own());
        drop(held);
        assert!(exclusive(home.path(), Duration::ZERO).unwrap().own());
    }
}
