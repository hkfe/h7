//! Helpers for tests that need an isolated `H7_HOME`. Not part of the public API.

use std::path::Path;
use std::sync::{Mutex, MutexGuard};

static ENV_LOCK: Mutex<()> = Mutex::new(());

/// Process-wide lock serialising every test that touches environment variables.
/// Recovers from poisoning so one failed test does not fail the rest.
pub fn env_lock() -> MutexGuard<'static, ()> {
    ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

/// A fresh temporary `H7_HOME`. Holds the env lock for its whole life; dropping
/// it unsets `H7_HOME` and deletes the directory.
pub struct TempHome {
    // Field order matters: the guard is released last, after the directory is gone.
    dir: Option<tempfile::TempDir>,
    _guard: MutexGuard<'static, ()>,
}

impl TempHome {
    /// Creates the directory, sets `H7_HOME` to it and takes the lock.
    ///
    /// # Panics
    /// If the temporary directory cannot be created (test-only helper).
    pub fn new() -> Self {
        let guard = env_lock();
        #[allow(clippy::expect_used)]
        let dir = tempfile::tempdir().expect("create temp dir for H7_HOME");
        // SAFETY: every test that reads or writes the environment holds
        // `env_lock()`, so no other thread accesses it concurrently.
        unsafe { std::env::set_var("H7_HOME", dir.path()) };
        Self {
            dir: Some(dir),
            _guard: guard,
        }
    }

    pub fn path(&self) -> &Path {
        match &self.dir {
            Some(d) => d.path(),
            None => Path::new(""),
        }
    }
}

impl Default for TempHome {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for TempHome {
    fn drop(&mut self) {
        // SAFETY: the lock is still held (`_guard` drops after this body).
        unsafe { std::env::remove_var("H7_HOME") };
        self.dir.take();
    }
}
