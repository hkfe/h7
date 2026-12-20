//! `<h7-home>/server.log`: one line per thing worth knowing later.

use std::fmt::Display;
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::UNIX_EPOCH;

static LOG: OnceLock<Mutex<File>> = OnceLock::new();

/// Past this, the log is moved to `server.log.1` when a server starts.
const MAX_LOG: u64 = 8 * 1024 * 1024;

/// Opens the log for appending. Without it, lines are dropped.
pub fn init(home: &Path) {
    let path = home.join("server.log");
    rotate(&path, MAX_LOG);
    if let Ok(file) = open(&path) {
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

/// Moves `path` to `<path>.1` (replacing an older one) once it is over
/// `max` bytes: the log never grows without end.
fn rotate(path: &Path, max: u64) {
    if fs::metadata(path).is_ok_and(|m| m.len() > max) {
        let mut old = path.as_os_str().to_owned();
        old.push(".1");
        let _ = fs::rename(path, PathBuf::from(old));
    }
}

/// Writes one line, prefixed with the Unix time in seconds.
pub fn write(text: impl Display) {
    crate::tap::emit(|| {
        let body = serde_json::json!({ "msg": text.to_string() });
        crate::tap::record(h7_protocol::debug::TapKind::Log, None, None, body)
    });
    let Some(log) = LOG.get() else { return };
    if h7_core::testkit::fault("log.write").is_err() {
        return;
    }
    let secs = h7_core::testkit::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let mut file = log.lock().unwrap_or_else(|p| p.into_inner());
    let _ = writeln!(file, "{secs} {text}");
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn a_long_log_is_moved_aside() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("server.log");
        fs::write(&path, "short\n").unwrap();
        rotate(&path, 100);
        assert!(path.exists());
        fs::write(&path, "x".repeat(101)).unwrap();
        rotate(&path, 100);
        assert!(!path.exists());
        let old = temp.path().join("server.log.1");
        assert_eq!(fs::read_to_string(old).unwrap().len(), 101);
    }

    // What the server did is not for other users to read.
    #[cfg(unix)]
    #[test]
    fn the_log_is_the_owner_s_only() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("server.log");
        open(&path).unwrap();
        let mode = fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o077, 0, "{mode:o}");
    }
}
