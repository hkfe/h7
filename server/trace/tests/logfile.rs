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

// Each server.log a rotation starts is the owner's only too.
#[cfg(unix)]
#[test]
fn a_rotated_in_log_is_the_owner_s_only() {
    use std::os::unix::fs::PermissionsExt;

    let dir = tempfile::tempdir().unwrap();
    let mut log = RotatingLog::open(
        dir.path(),
        LogRotation {
            max_bytes: 10,
            files: 2,
        },
    )
    .unwrap();
    for _ in 0..3 {
        log.write_all(b"0123456789ab\n").unwrap();
    }
    log.flush().unwrap();
    assert!(dir.path().join("server.log.1").exists());
    for name in ["server.log", "server.log.1"] {
        let mode = std::fs::metadata(dir.path().join(name))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o077, 0, "{name}: {mode:o}");
    }
}

// A server.log some other tool left readable by others is made the
// owner's at open, so its rotated copies are too.
#[cfg(unix)]
#[test]
fn an_old_world_readable_log_is_made_the_owner_s() {
    use std::os::unix::fs::PermissionsExt;

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("server.log");
    std::fs::write(&path, b"old\n").unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
    let _log = RotatingLog::open(dir.path(), LogRotation::from_limits(1, 1)).unwrap();
    let mode = std::fs::metadata(&path).unwrap().permissions().mode();
    assert_eq!(mode & 0o077, 0, "{mode:o}");
}

fn line(n: usize) -> String {
    format!("line {n:02} {}\n", "x".repeat(51)) // 60 bytes
}

// file-rotate asserts when a rotated log is on disk but not in its cached
// list (a delete that failed, another writer). Each rotation rescans the
// folder first, so a stray one is shifted like the others: no panic (even
// a caught one runs the panic hook) and no lost line.
#[test]
fn a_stray_rotated_log_is_shifted_not_a_panic() {
    let dir = tempfile::tempdir().unwrap();
    let mut log = RotatingLog::open(
        dir.path(),
        LogRotation {
            max_bytes: 100,
            files: 2,
        },
    )
    .unwrap();
    log.write_all(line(1).as_bytes()).unwrap();
    log.write_all(line(2).as_bytes()).unwrap();
    std::fs::write(dir.path().join("server.log.1"), b"stray\n").unwrap();

    log.write_all(line(3).as_bytes()).unwrap();
    log.flush().unwrap();

    assert_eq!(
        names(dir.path()),
        ["server.log", "server.log.1", "server.log.2"]
    );
    let read = |name: &str| std::fs::read_to_string(dir.path().join(name)).unwrap();
    assert_eq!(read("server.log.2"), "stray\n");
    assert_eq!(read("server.log.1"), line(1) + &line(2));
    assert_eq!(read("server.log"), line(3));
}

// The same after a restart: the reopened log lists the folder at open, so
// a stray rotated log that turns up after the reopen is not in its list.
// The next rotation still shifts it: no panic and no lost line. (The
// trace_rotating_log_faults fuzz target found this one.)
#[test]
fn a_stray_rotated_log_found_after_reopen_is_shifted_not_a_panic() {
    let dir = tempfile::tempdir().unwrap();
    let rotation = LogRotation {
        max_bytes: 100,
        files: 2,
    };
    let mut log = RotatingLog::open(dir.path(), rotation).unwrap();
    log.write_all(line(1).as_bytes()).unwrap();
    log.write_all(line(2).as_bytes()).unwrap();
    log.flush().unwrap();
    drop(log);

    let mut log = RotatingLog::open(dir.path(), rotation).unwrap();
    std::fs::write(dir.path().join("server.log.1"), b"stray\n").unwrap();
    log.write_all(line(3).as_bytes()).unwrap();
    log.flush().unwrap();

    assert_eq!(
        names(dir.path()),
        ["server.log", "server.log.1", "server.log.2"]
    );
    let read = |name: &str| std::fs::read_to_string(dir.path().join(name)).unwrap();
    assert_eq!(read("server.log.2"), "stray\n");
    assert_eq!(read("server.log.1"), line(1) + &line(2));
    assert_eq!(read("server.log"), line(3));
}

// A rotated log deleted behind the log's back (a user cleaning up): the
// next rotation does not trip on it.
#[test]
fn a_deleted_rotated_log_is_not_an_error() {
    let dir = tempfile::tempdir().unwrap();
    let mut log = RotatingLog::open(
        dir.path(),
        LogRotation {
            max_bytes: 100,
            files: 2,
        },
    )
    .unwrap();
    for n in 1..=3 {
        log.write_all(line(n).as_bytes()).unwrap();
    }
    std::fs::remove_file(dir.path().join("server.log.1")).unwrap();
    for n in 4..=5 {
        log.write_all(line(n).as_bytes()).unwrap();
    }
    log.flush().unwrap();
    assert_eq!(names(dir.path()), ["server.log", "server.log.1"]);
    let read = |name: &str| std::fs::read_to_string(dir.path().join(name)).unwrap();
    assert_eq!(read("server.log.1"), line(3) + &line(4));
    assert_eq!(read("server.log"), line(5));
}

// Two writers on one folder (a second server on the same H7_HOME): the
// one whose view of the folder went stale rescans it and keeps writing.
#[test]
fn a_second_writer_on_the_folder_does_not_panic() {
    let dir = tempfile::tempdir().unwrap();
    let rotation = LogRotation {
        max_bytes: 100,
        files: 3,
    };
    let mut a = RotatingLog::open(dir.path(), rotation).unwrap();
    let mut b = RotatingLog::open(dir.path(), rotation).unwrap();
    for n in 0..3 {
        a.write_all(line(n).as_bytes()).unwrap();
    }
    assert!(dir.path().join("server.log.1").exists());
    for n in 10..14 {
        b.write_all(line(n).as_bytes()).unwrap();
    }
    b.write_all(line(20).as_bytes()).unwrap();
    b.flush().unwrap();
    for name in names(dir.path()) {
        assert!(name.starts_with("server.log"), "{name}");
    }
}

// Rotation happens before the write that finds the log past max_bytes,
// and each file holds exactly the lines written while it was current, in
// order (mutation testing: the old checks passed with `>` turned to `<`).
#[test]
fn each_rotated_log_holds_its_own_lines_in_order() {
    let dir = tempfile::tempdir().unwrap();
    let mut log = RotatingLog::open(
        dir.path(),
        LogRotation {
            max_bytes: 100,
            files: 2,
        },
    )
    .unwrap();
    for n in 1..=10 {
        log.write_all(line(n).as_bytes()).unwrap();
    }
    log.flush().unwrap();
    let read = |name: &str| std::fs::read_to_string(dir.path().join(name)).unwrap();
    assert_eq!(
        names(dir.path()),
        ["server.log", "server.log.1", "server.log.2"]
    );
    assert_eq!(read("server.log"), line(9) + &line(10));
    assert_eq!(read("server.log.1"), line(7) + &line(8));
    assert_eq!(read("server.log.2"), line(5) + &line(6));
}

// "Past max_bytes" is strictly past: a log exactly at the limit takes one
// more write before it moves aside (mutation testing: `>` vs `>=`).
#[test]
fn a_log_exactly_at_the_limit_is_not_rotated_yet() {
    let dir = tempfile::tempdir().unwrap();
    let mut log = RotatingLog::open(
        dir.path(),
        LogRotation {
            max_bytes: 120,
            files: 2,
        },
    )
    .unwrap();
    for n in 1..=3 {
        log.write_all(line(n).as_bytes()).unwrap();
    }
    log.flush().unwrap();
    assert_eq!(names(dir.path()), ["server.log"]);
    log.write_all(line(4).as_bytes()).unwrap();
    log.flush().unwrap();
    assert_eq!(names(dir.path()), ["server.log", "server.log.1"]);
    let read = |name: &str| std::fs::read_to_string(dir.path().join(name)).unwrap();
    assert_eq!(read("server.log.1"), line(1) + &line(2) + &line(3));
    assert_eq!(read("server.log"), line(4));
}

// Bytes already in a server.log from an earlier run count toward the
// limit: the first write of a new run rotates a full old log.
#[test]
fn an_old_full_log_is_rotated_on_the_first_write() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("server.log"), line(0).repeat(3)).unwrap();
    let mut log = RotatingLog::open(
        dir.path(),
        LogRotation {
            max_bytes: 100,
            files: 2,
        },
    )
    .unwrap();
    log.write_all(line(1).as_bytes()).unwrap();
    log.flush().unwrap();
    let read = |name: &str| std::fs::read_to_string(dir.path().join(name)).unwrap();
    assert_eq!(read("server.log.1"), line(0).repeat(3));
    assert_eq!(read("server.log"), line(1));
}

// No silent failures (spec 1.2): a failed rotation is an Err from the write
// it came from, and the next write reported Ok is really on disk. Here the
// rotation restarts on a fresh, empty server.log (as after another writer
// rotated it) and cannot move it to server.log.1, which is a folder.
#[test]
fn a_failed_rotation_is_an_err_and_the_next_ok_write_is_on_disk() {
    let dir = tempfile::tempdir().unwrap();
    let mut log = RotatingLog::open(
        dir.path(),
        LogRotation {
            max_bytes: 100,
            files: 3,
        },
    )
    .unwrap();
    // Past max_bytes: the next write rotates first.
    log.write_all(line(0).repeat(2).as_bytes()).unwrap();
    log.flush().unwrap();
    std::fs::remove_file(dir.path().join("server.log")).unwrap();
    let blocker = dir.path().join("server.log.1");
    std::fs::create_dir(&blocker).unwrap();
    std::fs::write(blocker.join("keep"), b"x").unwrap();

    assert!(
        log.write_all(line(1).as_bytes()).is_err(),
        "a failed rotation was reported Ok"
    );
    let now = std::fs::read(dir.path().join("server.log")).unwrap_or_default();
    assert!(now.is_empty(), "the failed write is on disk: {now:?}");

    // The fresh server.log is below max_bytes, so this write needs no
    // rotation: it must land.
    log.write_all(line(2).as_bytes()).unwrap();
    log.flush().unwrap();
    assert_eq!(
        std::fs::read_to_string(dir.path().join("server.log")).unwrap(),
        line(2),
        "a write after a failed rotation was reported Ok and is not on disk"
    );
    assert!(blocker.join("keep").exists());
}
