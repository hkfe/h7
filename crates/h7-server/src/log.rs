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
    if let Ok(file) = OpenOptions::new()
        .create(true)
        .append(true)
        .open(home.join("server.log"))
    {
        let _ = LOG.set(Mutex::new(file));
    }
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
