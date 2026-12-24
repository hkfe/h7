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
    marks(std::env::var_os(HELD_ENV).as_deref(), home)
}

/// Whether marker `held` (the value of [`HELD_ENV`]) names `home`.
fn marks(held: Option<&std::ffi::OsStr>, home: &Path) -> bool {
    let Some(held) = held else {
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

/// The lock, held until dropped. Without a file inside: a parent holds
/// it ([`HELD_ENV`]), or an outer guard of this thread does (taking it
/// again inside is fine; the inner guard must not outlive the outer one,
/// and a guard stays on its thread).
#[derive(Debug)]
pub struct Guard {
    file: Option<File>,
    home: PathBuf,
    _thread: std::marker::PhantomData<std::rc::Rc<()>>,
}

impl Guard {
    /// Whether this guard holds the lock itself (not through a parent or
    /// an outer guard).
    pub fn own(&self) -> bool {
        self.file.is_some()
    }

    fn inner(home: &Path) -> Guard {
        Guard {
            file: None,
            home: home.to_path_buf(),
            _thread: std::marker::PhantomData,
        }
    }

    fn held(home: &Path, file: File) -> Guard {
        HELD.with(|held| held.borrow_mut().push(home.to_path_buf()));
        Guard {
            file: Some(file),
            home: home.to_path_buf(),
            _thread: std::marker::PhantomData,
        }
    }
}

impl Drop for Guard {
    fn drop(&mut self) {
        if let Some(file) = &self.file {
            // Unlock before the file closes. A child another thread is
            // starting right now holds a copy of the handle until its exec
            // (or for good, on a system that lets it inherit), and the
            // lock lives as long as any copy: closing ours alone would
            // leave it held, and the next taker would wait or give up.
            let _ = file.unlock();
            HELD.with(|held| {
                let mut held = held.borrow_mut();
                if let Some(at) = held.iter().rposition(|h| *h == self.home) {
                    held.remove(at);
                }
            });
        }
    }
}

thread_local! {
    /// The homes whose lock this thread holds itself.
    static HELD: std::cell::RefCell<Vec<PathBuf>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// This thread holds `home`'s lock already.
fn inside(home: &Path) -> bool {
    HELD.with(|held| held.borrow().iter().any(|h| h == home))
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
    if held_by_parent(home) || inside(home) {
        return Ok(Guard::inner(home));
    }
    let file = open(home)?;
    let deadline = Instant::now() + wait;
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(Guard::held(home, file)),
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
    if held_by_parent(home) || inside(home) {
        return Some(Guard::inner(home));
    }
    let file = open(home).ok()?;
    match file.try_lock() {
        Ok(()) => Some(Guard::held(home, file)),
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

    #[test]
    fn a_dropped_guard_frees_the_lock_while_a_copy_of_its_file_lives() {
        // A copy of the handle, as a child forked by another thread holds
        // until its exec: dropping the guard must still free the lock.
        let home = tempfile::tempdir().unwrap();
        let guard = exclusive(home.path(), Duration::ZERO).unwrap();
        let copy = guard.file.as_ref().unwrap().try_clone().unwrap();
        drop(guard);
        let dir = home.path().to_path_buf();
        let taken = std::thread::spawn(move || try_hold(&dir).is_some_and(|g| g.own()));
        assert!(taken.join().unwrap(), "the lock stayed held by the copy");
        drop(copy);
    }

    #[test]
    fn holding_one_home_does_not_hold_another() {
        let (a, b) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let held = exclusive(a.path(), Duration::ZERO).unwrap();
        let other = exclusive(b.path(), Duration::ZERO).unwrap();
        assert!(other.own(), "b was not locked");
        let dir = b.path().to_path_buf();
        let elsewhere = std::thread::spawn(move || try_hold(&dir).is_none());
        assert!(elsewhere.join().unwrap());
        drop(other);
        drop(held);
    }

    #[test]
    fn a_marker_counts_for_its_own_home_only() {
        let home = tempfile::tempdir().unwrap();
        let other = home.path().join("other");
        assert!(!marks(None, home.path()));
        assert!(!marks(Some(other.as_os_str()), home.path()));
        assert!(marks(Some(home.path().as_os_str()), home.path()));
        // The same folder spelled another way.
        let spelled = home.path().join("scripts").join("..");
        std::fs::create_dir_all(home.path().join("scripts")).unwrap();
        assert!(marks(Some(spelled.as_os_str()), home.path()));
        // The old marker, "1", names no home.
        assert!(!marks(Some(std::ffi::OsStr::new("1")), home.path()));
    }
}
