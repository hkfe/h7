//! `<H7_HOME>/server.log`, rotated by size (`[limits] log_size_mb`,
//! `log_files`).

use std::fs::OpenOptions;
use std::io::{self, Write};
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
/// `open` turns every failure it can see into an `Err`. After that,
/// `file-rotate` drops writes if it cannot reopen `server.log` after a
/// rotation, and panics if the folder is gone and cannot be made again.
pub struct RotatingLog {
    inner: FileRotate<AppendCount>,
    path: PathBuf,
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
        // `FileRotate::new` returns no error when it cannot open the file
        // (it would drop lines later), so open it once here to find out.
        drop(log_options().open(&path)?);
        let limit = usize::try_from(rotation.max_bytes)
            .unwrap_or(usize::MAX)
            .max(1);
        let inner = FileRotate::new(
            absolute,
            AppendCount::new(rotation.files.max(1)),
            ContentLimit::BytesSurpassed(limit),
            Compression::None,
            Some(log_options()),
        );
        Ok(RotatingLog { inner, path })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Write for RotatingLog {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.inner.write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}
