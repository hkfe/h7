//! `<H7_HOME>/server.log`, rotated by size (`[limits] log_size_mb`,
//! `log_files`).

use std::fs::OpenOptions;
use std::io::{self, Write};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};

use file_rotate::compression::Compression;
use file_rotate::suffix::AppendCount;
use file_rotate::{ContentLimit, FileRotate};

/// When server.log moves aside, and how many old ones stay.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LogRotation {
    pub max_bytes: u64,
    /// Old logs kept besides `server.log` (`server.log.1` is the newest).
    pub files: usize,
}

impl LogRotation {
    pub fn from_limits(log_size_mb: u32, log_files: u32) -> LogRotation {
        LogRotation {
            max_bytes: u64::from(log_size_mb) * 1024 * 1024,
            files: usize::try_from(log_files).unwrap_or(usize::MAX),
        }
    }
}

/// `<dir>/server.log`. Once a write takes it past `max_bytes` it moves to
/// `server.log.1` (older ones shift to `.2`...), and at most `files` old
/// logs are kept. A write is never split across files, so lines stay
/// whole. On Unix the files are readable by their owner only.
///
/// No silent failures (spec 1.2): every failure is an `Err` from `open` or
/// `write`, never a panic and never a dropped line reported as written.
/// `RotatingLog` counts the bytes itself and asks `file-rotate` to rotate.
/// `file-rotate` asserts when its cached list of rotated files no longer
/// matches the disk (a stray or deleted `server.log.N`, a second writer on
/// the folder), so every rotation first restarts it on the folder as it is
/// now, and its panics are still caught for a race with another writer.
/// After a failed rotation the write returns `Err` and the next write
/// starts `file-rotate` again.
pub struct RotatingLog {
    /// `None` after a failed rotation, until the next write restarts it.
    inner: Option<FileRotate<AppendCount>>,
    path: PathBuf,
    absolute: PathBuf,
    rotation: LogRotation,
    /// Bytes in the current `server.log`.
    written: u64,
}

/// Why a `server.log` write failed, carried inside the `io::Error` that
/// `io::Write` must return (spec 10.2: no plain-string errors).
#[derive(Debug, thiserror::Error)]
enum LogFileError {
    #[error("server.log: starting the log rotation panicked")]
    StartPanicked,
    #[error("server.log: the rotation panicked (a rotated log on disk it did not expect)")]
    RotationPanicked,
    #[error("server.log: could not be reopened after a rotation")]
    NotReopened,
    #[error("server.log: not open")]
    NotOpen,
}

/// How every `server.log` is opened, the first one and each one a rotation
/// starts. `file-rotate` asks for read, create and append.
fn log_options() -> OpenOptions {
    let mut options = OpenOptions::new();
    options.read(true).create(true).append(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options
}

impl RotatingLog {
    pub fn open(dir: &Path, rotation: LogRotation) -> io::Result<RotatingLog> {
        std::fs::create_dir_all(dir)?;
        let path = dir.join("server.log");
        // `file-rotate` unwraps the current folder for a relative path and
        // the folder listing: make both safe here so they cannot panic.
        let absolute = std::path::absolute(&path)?;
        drop(std::fs::read_dir(dir)?);
        let mut log = RotatingLog {
            inner: None,
            path,
            absolute,
            rotation,
            written: 0,
        };
        log.start()?;
        Ok(log)
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// (Re)starts `file-rotate` on the folder as it is on disk now.
    fn start(&mut self) -> io::Result<()> {
        // `FileRotate::new` returns no error when it cannot open the file
        // (it would drop lines later), so open it once here to find out.
        let file = log_options().open(&self.path)?;
        // `mode` only applies to a new file: an old server.log left
        // readable by others is made the owner's too.
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            file.set_permissions(std::fs::Permissions::from_mode(0o600))?;
        }
        self.written = file.metadata()?.len();
        drop(file);
        let absolute = self.absolute.clone();
        let files = self.rotation.files.max(1);
        let inner = catch_unwind(move || {
            FileRotate::new(
                absolute,
                AppendCount::new(files),
                ContentLimit::None,
                Compression::None,
                Some(log_options()),
            )
        })
        .map_err(|_| io::Error::other(LogFileError::StartPanicked))?;
        self.inner = Some(inner);
        Ok(())
    }

    fn rotate(&mut self) -> io::Result<()> {
        // Rescan the folder first. `file-rotate` asserts (panics) when its
        // cached list of rotated logs no longer matches the disk: a stray
        // `server.log.N`, one deleted behind its back, a second writer.
        // Even caught, that panic runs the process's panic hook (a crash
        // record, a message on stderr, an abort under a fuzzer) and the
        // write it came from is lost. With a fresh scan it can only happen
        // in a race with another writer. A rotation is rare (once per
        // `max_bytes`), so the rescan costs nothing that matters.
        if let Some(mut stale) = self.inner.take() {
            stale.flush()?;
        }
        self.start()?;
        let Some(inner) = self.inner.as_mut() else {
            return Err(io::Error::other("server.log: not open"));
        };
        let outcome = catch_unwind(AssertUnwindSafe(|| inner.rotate()))
            .unwrap_or_else(|_| Err(io::Error::other(LogFileError::RotationPanicked)));
        // `file-rotate` reopens server.log without reporting a failure:
        // the rename moved it away, so it exists only if the reopen worked.
        let outcome = outcome.and_then(|()| {
            if self.path.exists() {
                Ok(())
            } else {
                Err(io::Error::other(LogFileError::NotReopened))
            }
        });
        match outcome {
            Ok(()) => {
                self.written = 0;
                Ok(())
            }
            Err(e) => {
                self.inner = None;
                Err(e)
            }
        }
    }
}

impl Write for RotatingLog {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if self.inner.is_none() {
            self.start()?;
        }
        if self.written > self.rotation.max_bytes {
            self.rotate()?;
        }
        let inner = self
            .inner
            .as_mut()
            .ok_or_else(|| io::Error::other(LogFileError::NotOpen))?;
        inner.write_all(buf)?;
        self.written = self
            .written
            .saturating_add(u64::try_from(buf.len()).unwrap_or(u64::MAX));
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        match self.inner.as_mut() {
            Some(inner) => inner.flush(),
            None => Ok(()),
        }
    }
}
