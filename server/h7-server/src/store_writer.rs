//! One writer for all the server's plugin stores.

use std::fs;
use std::io;
use std::path::Path;
use std::sync::mpsc::{self, Receiver};
use std::thread;
use std::time::Duration;

use h7_lua::{StoreBook, StoreWrite};

use crate::{kept, log};

/// Wait for a quiet half second, but never postpone a busy store forever.
const QUIET: Duration = Duration::from_millis(500);
const MAX_AGE: Duration = Duration::from_secs(2);
/// A stalled filesystem must not hold up shutdown indefinitely.
const DRAIN_WAIT: Duration = Duration::from_secs(2);

/// The server's handle to the writer. Only the book goes to runtimes.
pub struct StoreWriter {
    book: StoreBook,
    stopped: Receiver<()>,
}

impl StoreWriter {
    /// Start before any plugin loads, including plugins that flush on load.
    pub fn start(book: StoreBook) -> io::Result<Self> {
        let (stop, stopped) = mpsc::channel();
        let stores = book.clone();
        thread::Builder::new()
            .name("store-writer".into())
            .spawn(move || {
                while stores.write_next(QUIET, MAX_AGE, write) {}
                let _ = stop.send(());
            })?;
        Ok(Self { book, stopped })
    }

    /// Write every dirty store now, then exit.
    pub fn drain(self) {
        self.book.begin_drain();
        if let Err(e) = self.stopped.recv_timeout(DRAIN_WAIT) {
            log::write(format!("could not finish writing plugin stores: {e}"));
        }
    }
}

/// A purge requested while H7 holds the home lock takes precedence over
/// writing even if the change was already waiting to go to disk.
fn write(dir: &Path, bytes: &[u8]) -> io::Result<StoreWrite> {
    let save = || {
        if dir.join(".purge").try_exists()? {
            fs::remove_dir_all(dir)?;
            return Ok(StoreWrite::Purged);
        }
        fs::create_dir_all(dir)?;
        kept::write_synced(dir, "store.json", bytes)?;
        #[cfg(unix)]
        fs::File::open(dir)?.sync_all()?;
        Ok(StoreWrite::Written)
    };
    save().inspect_err(|e| log::write(format!("cannot save the store in {}: {e}", dir.display())))
}

#[cfg(test)]
mod tests;
