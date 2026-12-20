//! The `testkit` feature's hooks, as a chaos test sees them (only in a
//! build with the feature: `cargo nextest run -p h7-server --features
//! testkit`). Without it, the variables do nothing (h7-core's tests).

#![cfg(feature = "testkit")]
#![allow(clippy::expect_used, clippy::unwrap_used)]

mod support;

use std::fs;
use std::process::Command;

use support::{Client, Server};

#[test]
fn a_testkit_build_says_so() {
    let out = Command::new(env!("CARGO_BIN_EXE_h7-server"))
        .arg("--version")
        .output()
        .unwrap();
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(text.trim_end().ends_with("+testkit"), "{text}");
}

// A full disk when the epoch is written: the server does not start (QF-1),
// and the log line carries the test clock's time.
#[test]
fn a_full_disk_at_the_epoch_stops_the_start_at_the_test_clock() {
    let mut server = Server::start_with(&[
        ("H7_CHAOS", "kept.write=enospc"),
        ("H7_TEST_CLOCK", "1700000000123"),
    ]);
    let status = server.wait_exit();
    assert!(!status.success(), "{status:?}");
    let log = fs::read_to_string(server.home.join("server.log")).unwrap();
    let line = log
        .lines()
        .find(|l| l.contains("cannot record the server epoch"))
        .unwrap_or_else(|| panic!("{log}"));
    assert!(line.starts_with("1700000000 "), "{line}");
}

// A log that cannot be written loses its lines, not the server.
#[tokio::test]
async fn a_log_that_cannot_be_written_loses_lines_not_the_server() {
    let mut server = Server::start_with(&[("H7_CHAOS", "log.write=epipe")]);
    let hello = Client::connect(&server.endpoint).await.hello().await;
    assert_eq!(hello["epoch"], 1);
    // The file is made; no line reaches it.
    let log = fs::read_to_string(server.home.join("server.log")).unwrap();
    assert!(!log.contains("listening"), "{log}");
    server.kill();
}

// A pause holds the server where it is until the test lets it go.
#[tokio::test]
async fn a_pause_waits_for_the_go() {
    let mut server = Server::start_with(&[("H7_CHAOS", "kept.write=pause:1")]);
    let reached = server.home.join("chaos.kept.write.reached");
    let waited = std::time::Instant::now();
    while !reached.exists() {
        assert!(
            waited.elapsed() < std::time::Duration::from_secs(20),
            "never paused"
        );
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    // Held before the epoch is written: nobody is served yet.
    std::thread::sleep(std::time::Duration::from_millis(300));
    assert!(!server.home.join("threads.json").exists());
    fs::write(server.home.join("chaos.kept.write.go"), b"").unwrap();
    let hello = Client::connect(&server.endpoint).await.hello().await;
    assert_eq!(hello["epoch"], 1);
    server.kill();
}
