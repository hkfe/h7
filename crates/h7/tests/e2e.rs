#![allow(clippy::unwrap_used, clippy::expect_used)]
//! End-to-end tests: run the real `h7` binary, with the server as a detached
//! process, each test under its own `H7_HOME`.

use std::path::Path;
use std::process::{Command, Output, Stdio};
use std::time::Duration;

/// The built binary with `H7_HOME` and the fake backend set through the child's
/// environment only, so tests can run in parallel.
fn h7(home: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_h7"));
    command
        .env("H7_HOME", home)
        .env("H7_ENABLE_FAKE_BACKEND", "1")
        .env_remove("H7_SERVER_EXE")
        .stdin(Stdio::null());
    command
}

/// Stops the test's server when dropped, on every exit path including panics.
struct ServerGuard<'a> {
    home: &'a Path,
}

impl<'a> ServerGuard<'a> {
    fn new(home: &'a Path) -> Self {
        Self { home }
    }
}

impl Drop for ServerGuard<'_> {
    fn drop(&mut self) {
        // Best effort: a failure here must not mask the test's own result.
        let _ = h7(self.home).args(["server", "stop"]).output();
    }
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn describe(output: &Output) -> String {
    format!(
        "status {:?}\nstdout: {}\nstderr: {}",
        output.status.code(),
        stdout(output),
        String::from_utf8_lossy(&output.stderr)
    )
}

/// Parses N out of "server running (pid N)".
fn started_pid(output: &Output) -> u32 {
    let text = stdout(output);
    text.trim()
        .strip_prefix("server running (pid ")
        .and_then(|rest| rest.strip_suffix(')'))
        .and_then(|pid| pid.parse().ok())
        .unwrap_or_else(|| panic!("unexpected start output: {}", describe(output)))
}

#[test]
fn server_start_status_stop() {
    let home = tempfile::tempdir().unwrap();
    let _guard = ServerGuard::new(home.path());

    let status = h7(home.path()).args(["server", "status"]).output().unwrap();
    assert_eq!(status.status.code(), Some(1), "{}", describe(&status));
    assert!(
        stdout(&status).contains("not running"),
        "{}",
        describe(&status)
    );

    let start = h7(home.path()).args(["server", "start"]).output().unwrap();
    assert!(start.status.success(), "{}", describe(&start));

    let status = h7(home.path()).args(["server", "status"]).output().unwrap();
    assert!(status.status.success(), "{}", describe(&status));
    assert!(stdout(&status).contains("pid"), "{}", describe(&status));

    let stop = h7(home.path()).args(["server", "stop"]).output().unwrap();
    assert!(stop.status.success(), "{}", describe(&stop));

    let status = h7(home.path()).args(["server", "status"]).output().unwrap();
    assert_eq!(status.status.code(), Some(1), "{}", describe(&status));
}

#[test]
fn autostart_race() {
    let home = tempfile::tempdir().unwrap();
    let _guard = ServerGuard::new(home.path());

    let children: Vec<_> = (0..5)
        .map(|_| {
            h7(home.path())
                .args(["server", "start"])
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap()
        })
        .collect();
    let outputs: Vec<Output> = children
        .into_iter()
        .map(|c| c.wait_with_output().unwrap())
        .collect();

    for output in &outputs {
        assert!(output.status.success(), "{}", describe(output));
    }
    let pids: Vec<u32> = outputs.iter().map(started_pid).collect();
    assert!(
        pids.iter().all(|p| *p == pids[0]),
        "clients saw different servers: {pids:?}"
    );
}

#[test]
fn server_outlives_client() {
    let home = tempfile::tempdir().unwrap();
    let _guard = ServerGuard::new(home.path());

    let start = h7(home.path()).args(["server", "start"]).output().unwrap();
    assert!(start.status.success(), "{}", describe(&start));
    let pid = started_pid(&start);

    std::thread::sleep(Duration::from_secs(1));

    let status = h7(home.path()).args(["server", "status"]).output().unwrap();
    assert!(status.status.success(), "{}", describe(&status));
    assert!(
        stdout(&status).contains(&format!("pid: {pid}")),
        "{}",
        describe(&status)
    );
}
