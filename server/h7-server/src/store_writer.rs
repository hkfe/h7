//! One writer for all the server's plugin stores.

use std::fs;
use std::io;
use std::path::Path;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use h7_lua::{StoreBook, StoreWrite};

use crate::{kept, log};

/// Wait for a quiet half second, but never postpone a busy store forever.
const QUIET: Duration = Duration::from_millis(500);
const MAX_AGE: Duration = Duration::from_secs(2);
/// A stalled filesystem must not hold up shutdown indefinitely.
const DRAIN_WAIT: Duration = Duration::from_secs(10);

/// The server's handle to the writer. Only the book goes to runtimes.
pub struct StoreWriter {
    book: StoreBook,
    thread: JoinHandle<()>,
    stopped: Receiver<()>,
}

impl StoreWriter {
    /// Start before any plugin loads, including plugins that flush on load.
    pub fn start(book: StoreBook) -> io::Result<Self> {
        let (stop, stopped) = mpsc::channel();
        let stores = book.clone();
        let thread = thread::Builder::new()
            .name("store-writer".into())
            .spawn(move || {
                if let Some(home) = stores.home() {
                    while stores.write_next_reporting(
                        QUIET,
                        MAX_AGE,
                        |dir, bytes| write(home, dir, bytes),
                        report,
                    ) {}
                }
                let _ = stop.send(());
            })?;
        Ok(Self {
            book,
            thread,
            stopped,
        })
    }

    /// True if the writer stopped with every store saved.
    pub fn drain(self) -> bool {
        self.drain_until(Instant::now() + DRAIN_WAIT, log::write)
    }

    fn drain_until(self, deadline: Instant, report: fn(String)) -> bool {
        self.book.begin_drain();
        let wait = deadline.saturating_duration_since(Instant::now());
        let stopped = self.stopped.recv_timeout(wait);
        let unwritten = self.book.finish_drain();
        // The stalled writer may hold the log lock, so report the timeout
        // from a thread of its own: shutdown never waits for it.
        if stopped == Err(RecvTimeoutError::Timeout) && !self.thread.is_finished() {
            let count = unwritten.len();
            let _ = thread::Builder::new()
                .name("store-drain-report".into())
                .spawn(move || {
                    report(format!(
                        "timed out writing plugin stores at shutdown ({count} left unwritten)"
                    ))
                });
            return false;
        }
        // A disconnected sender can also mean the writer panicked.
        let joined = self.thread.join().is_ok();
        if !joined {
            report("plugin store writer panicked".into());
        }
        for dir in &unwritten {
            report(format!(
                "plugin store in {} left unwritten at shutdown",
                dir.display()
            ));
        }
        joined && unwritten.is_empty()
    }
}

/// Logs a store that could not be written, unless for lack of room
/// while the disk is known full: that is said once (see
/// [`h7_core::atomic::on_change`]), and the store stays in memory and is
/// tried again.
fn report(error: &io::Error, message: String) {
    if !(h7_core::atomic::is_disk_full(error) && h7_core::atomic::disk_full()) {
        log::write(message);
    }
}

/// A purge requested while H7 holds the home lock takes precedence over
/// writing even if the change was already waiting to go to disk.
fn write(_home: &Path, dir: &Path, bytes: &[u8]) -> io::Result<StoreWrite> {
    // Leave the marker in place until the book can retire the cache
    // and the on-disk store together, also checking again after sync.
    if dir.join(".purge").try_exists()? {
        return Ok(StoreWrite::Purged);
    }
    // A full disk for the folder counts as for any file, until the whole
    // write gets through.
    let made = fs::create_dir_all(dir);
    if made.is_err() {
        h7_core::atomic::note(dir, &made);
    }
    made?;
    kept::write_synced(dir, "store.json", bytes)?;
    // Persist the rename and each directory entry create_dir_all may
    // have added, including plugin-data in the home.
    #[cfg(unix)]
    for parent in dir.ancestors().take_while(|p| p.starts_with(_home)) {
        let synced = fs::File::open(parent).and_then(|d| d.sync_all());
        if synced.is_err() {
            h7_core::atomic::note(dir, &synced);
        }
        synced?;
    }
    h7_core::atomic::note(dir, &Ok(()));
    Ok(StoreWrite::Written)
}

#[cfg(test)]
mod tests;
