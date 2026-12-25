#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::io::Write;

use h7_trace::{LogRotation, RotatingLog};

fn names(dir: &std::path::Path) -> Vec<String> {
    let mut out: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    out.sort();
    out
}

#[test]
fn limits_turn_into_bytes_and_files() {
    assert_eq!(
        LogRotation::from_limits(10, 5),
        LogRotation {
            max_bytes: 10 * 1024 * 1024,
            files: 5
        }
    );
}

#[test]
fn the_log_is_server_log_in_the_folder() {
    let dir = tempfile::tempdir().unwrap();
    let log = RotatingLog::open(&dir.path().join("home"), LogRotation::from_limits(1, 1)).unwrap();
    assert_eq!(log.path(), dir.path().join("home").join("server.log"));
}

// No silent failures (spec 1.2): a server.log H7 cannot write is an error
// at start, not lines lost later.
#[test]
fn a_log_that_cannot_be_opened_is_an_error() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("server.log")).unwrap();
    assert!(RotatingLog::open(dir.path(), LogRotation::from_limits(1, 1)).is_err());
}

#[test]
fn a_full_log_moves_aside_and_old_ones_are_capped() {
    let dir = tempfile::tempdir().unwrap();
    let mut log = RotatingLog::open(
        dir.path(),
        LogRotation {
            max_bytes: 100,
            files: 2,
        },
    )
    .unwrap();
    let line = format!("{}\n", "x".repeat(59)); // 60 bytes
    for _ in 0..10 {
        log.write_all(line.as_bytes()).unwrap();
    }
    log.flush().unwrap();
    let names = names(dir.path());
    assert_eq!(names, ["server.log", "server.log.1", "server.log.2"]);
    for name in names {
        let len = std::fs::metadata(dir.path().join(&name)).unwrap().len();
        assert_eq!(len % 60, 0, "{name}: a line was split");
        assert!(len <= 160, "{name}: {len} bytes");
    }
}

// What the server did is not for other users to read.
#[cfg(unix)]
#[test]
fn the_log_is_the_owner_s_only() {
    use std::os::unix::fs::PermissionsExt;

    let dir = tempfile::tempdir().unwrap();
    let mut log = RotatingLog::open(dir.path(), LogRotation::from_limits(1, 1)).unwrap();
    log.write_all(b"x\n").unwrap();
    log.flush().unwrap();
    let mode = std::fs::metadata(log.path()).unwrap().permissions().mode();
    assert_eq!(mode & 0o077, 0, "{mode:o}");
}
