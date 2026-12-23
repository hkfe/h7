//! One server per H7 home: `<home>/server.lock`, locked (an OS lock, gone
//! with the process) from before the server seeds or binds until it exits.
//! A server that finds it locked waits a while for it, as the last server
//! may still be stopping (`h7 stop` then `h7`, an upgrade), and gives up at
//! once if a server answers a request on the home's pipe. A pipe that only
//! opens says little: a stopping server's still does, for a moment or (while
//! a request runs) for seconds.

use std::fs::{File, OpenOptions, TryLockError};
use std::io;
use std::path::Path;
use std::time::{Duration, Instant};

use tokio::io::{AsyncReadExt, AsyncWriteExt};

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
    /// A server answers requests on the home's pipe.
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
        if answers(endpoint, deadline)? {
            return Ok(Err(Refused::Served));
        }
        if Instant::now() >= deadline {
            return Ok(Err(Refused::Held));
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// What [`answers`] sends: any request before the hello. A server refuses
/// it and keeps the connection; one that is stopping closes the connection
/// without a word (every release does both).
const PROBE: &[u8] = b"{\"id\":1,\"type\":\"sessions.list\"}\n";

/// True if a server answers on `endpoint` by `deadline`. False at once if
/// nothing listens or the server is stopping; one still starting answers
/// when it is ready.
fn answers(endpoint: &Path, deadline: Instant) -> io::Result<bool> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let reply = async {
        let mut pipe = crate::debug_cmd::open(endpoint).await?;
        pipe.write_all(PROBE).await?;
        pipe.read(&mut [0; 1]).await
    };
    let reply = runtime.block_on(async { tokio::time::timeout_at(deadline.into(), reply).await });
    Ok(matches!(reply, Ok(Ok(1))))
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

    /// Holds `home`'s lock and listens on its pipe for `lasts`, answering
    /// each client `reply` (nothing: it closes the connection, as a
    /// stopping server does).
    fn serve(home: &Path, reply: &'static [u8], lasts: Duration) -> std::thread::JoinHandle<()> {
        let endpoint = h7_protocol::transport::endpoint(home);
        let lock = take(home, &endpoint, Duration::ZERO).unwrap().unwrap();
        let (ready, listening) = std::sync::mpsc::channel();
        let server = std::thread::spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            runtime.block_on(async {
                let mut listener = crate::listener::Listener::bind(&endpoint).unwrap().unwrap();
                ready.send(()).unwrap();
                let _ = tokio::time::timeout(lasts, async {
                    loop {
                        let mut client = listener.accept().await.unwrap();
                        let _ = client.read(&mut [0; 256]).await;
                        let _ = client.write_all(reply).await;
                    }
                })
                .await;
                listener.close().cleanup();
            });
            drop(lock);
        });
        listening.recv().unwrap();
        server
    }

    // A pipe that opened was taken for a running server's, so a server
    // started just after `h7 stop` gave up and none was left.
    #[test]
    fn a_stopping_server_that_still_listens_is_waited_for() {
        let home = tempfile::tempdir().unwrap();
        let endpoint = h7_protocol::transport::endpoint(home.path());
        let last = serve(home.path(), b"", Duration::from_millis(500));
        let next = take(home.path(), &endpoint, Duration::from_secs(10)).unwrap();
        assert_eq!(next.err(), None);
        last.join().unwrap();
    }

    #[test]
    fn a_server_that_answers_is_not_waited_for() {
        let home = tempfile::tempdir().unwrap();
        let endpoint = h7_protocol::transport::endpoint(home.path());
        let running = serve(home.path(), b"{}\n", Duration::from_secs(2));
        let next = take(home.path(), &endpoint, Duration::from_secs(10)).unwrap();
        assert_eq!(next.err(), Some(Refused::Served));
        assert!(!running.is_finished(), "it waited for the server to end");
        running.join().unwrap();
    }
}
