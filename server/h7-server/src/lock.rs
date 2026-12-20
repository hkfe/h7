//! One server per H7 home: `<home>/server.lock`, locked (an OS lock, gone
//! with the process) from before the server seeds or binds until it exits.
//! A server that finds it locked waits a while for it, as the last server
//! may still be stopping (`h7 stop` then `h7`, an upgrade), and gives up at
//! once if a server answers on the home's pipe.

use std::fs::{File, OpenOptions, TryLockError};
use std::io;
use std::path::Path;
use std::time::{Duration, Instant};

/// The lock file, in the H7 home.
pub const FILE: &str = "server.lock";

/// How long a new server waits for the last one to let go.
pub const WAIT: Duration = Duration::from_secs(15);

/// Held for the server's life: the home is this server's.
pub struct HomeLock {
    _file: File,
}

/// Why the home is not this server's.
#[derive(Debug, PartialEq)]
pub enum Refused {
    /// A server answers on the home's pipe.
    Served,
    /// The lock stayed held for [`WAIT`].
    Held,
}

/// Takes the home for this server, waiting up to `wait` for another to
/// let go of it.
pub fn take(home: &Path, endpoint: &Path, wait: Duration) -> io::Result<Result<HomeLock, Refused>> {
    let deadline = Instant::now() + wait;
    let file = OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(home.join(FILE))?;
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(Ok(HomeLock { _file: file })),
            Err(TryLockError::WouldBlock) => {}
            Err(TryLockError::Error(e)) => return Err(e),
        }
        if answers(endpoint) {
            return Ok(Err(Refused::Served));
        }
        if Instant::now() >= deadline {
            return Ok(Err(Refused::Held));
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// True if a server listens on `endpoint`.
#[cfg(unix)]
fn answers(endpoint: &Path) -> bool {
    std::os::unix::net::UnixStream::connect(endpoint).is_ok()
}

/// True if a server listens on `endpoint` (all its pipe instances busy
/// counts).
#[cfg(windows)]
fn answers(endpoint: &Path) -> bool {
    const ERROR_PIPE_BUSY: i32 = 231;
    match OpenOptions::new().read(true).write(true).open(endpoint) {
        Ok(_) => true,
        Err(e) => e.raw_os_error() == Some(ERROR_PIPE_BUSY),
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn a_second_taker_waits_then_gets_it_once_the_first_lets_go() {
        let home = tempfile::tempdir().unwrap();
        let endpoint = home.path().join("nobody-listens");
        let first = take(home.path(), &endpoint, Duration::ZERO)
            .unwrap()
            .unwrap();
        let refused = take(home.path(), &endpoint, Duration::from_millis(100)).unwrap();
        assert_eq!(refused.err(), Some(Refused::Held));
        let (home_path, endpoint2) = (home.path().to_path_buf(), endpoint.clone());
        let second =
            std::thread::spawn(move || take(&home_path, &endpoint2, Duration::from_secs(5)));
        std::thread::sleep(Duration::from_millis(200));
        drop(first);
        assert!(second.join().unwrap().unwrap().is_ok());
    }
}
