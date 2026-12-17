//! `<h7-home>/server.log`: one line per thing worth knowing later.

use std::fmt::Display;
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::Path;
use std::sync::{Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

static LOG: OnceLock<Mutex<File>> = OnceLock::new();

/// Opens the log for appending. Without it, lines are dropped.
pub fn init(home: &Path) {
    if let Ok(file) = open(&home.join("server.log")) {
        let _ = LOG.set(Mutex::new(file));
    }
}

/// Opens a log file for appending; on Unix one this makes is readable by
/// its owner only.
fn open(path: &Path) -> std::io::Result<File> {
    let mut options = OpenOptions::new();
    options.create(true).append(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options.open(path)
}

/// Writes one line, prefixed with the Unix time in seconds.
pub fn write(text: impl Display) {
    let Some(log) = LOG.get() else { return };
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let mut file = log.lock().unwrap_or_else(|p| p.into_inner());
    let _ = writeln!(file, "{secs} {text}");
}

#[cfg(all(test, unix))]
mod tests {
    #![allow(clippy::unwrap_used)]

    use std::os::unix::fs::PermissionsExt;

    // What the server did is not for other users to read.
    #[test]
    fn the_log_is_the_owner_s_only() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("server.log");
        super::open(&path).unwrap();
        let mode = std::fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o077, 0, "{mode:o}");
    }
}
