//! `h7-server debug` (`h7 debug`): the command that watches a running
//! server through the debug tap.

#![allow(clippy::expect_used, clippy::unwrap_used)]

mod support;

use std::fs;
use std::io::{BufRead, BufReader};
use std::process::{Command, Output, Stdio};
use std::sync::mpsc;
use std::time::Duration;

use serde_json::{Value, json};
use support::{Client, Reaped, Server};

fn debug(home: &std::path::Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_h7-server"));
    command.arg("debug").env("H7_HOME", home);
    command
}

fn run(home: &std::path::Path, args: &[&str]) -> Output {
    debug(home).args(args).output().unwrap()
}

/// A server that is up, and a client on it.
async fn up() -> (Server, Client) {
    let server = Server::start();
    let mut client = Client::connect(&server.endpoint).await;
    client
        .hello_v7(json!({"kind":"qa","name":"h7-qa","version":"0.3.0",
                         "caps":[],"instance":"0123456789abcdef"}))
        .await
        .unwrap();
    // The server lists its threads to a client once it has it: after
    // that, `debug state` sees it too.
    client.news().await.unwrap();
    (server, client)
}

#[tokio::test]
async fn state_names_the_server_and_its_clients() {
    let (server, _client) = up().await;
    let done = run(&server.home, &["state", "--json"]);
    assert!(done.status.success(), "{done:?}");
    let state: Value = serde_json::from_slice(&done.stdout).unwrap();
    assert_eq!(state["server"]["protocol"], json!([6, 8]));
    let clients = state["clients"].as_array().unwrap();
    assert!(clients.iter().any(|c| c["name"] == "h7-qa"), "{state}");
    assert!(
        clients
            .iter()
            .any(|c| c["name"] == "h7-debug" && c["kind"] == "debug")
    );

    let table = run(&server.home, &["clients"]);
    assert!(table.status.success(), "{table:?}");
    let text = String::from_utf8(table.stdout).unwrap();
    assert!(text.starts_with("CONN"), "{text}");
    assert!(text.contains("h7-qa"), "{text}");
}

#[test]
fn without_a_server_it_says_so_and_starts_none() {
    let temp = tempfile::tempdir().unwrap();
    let done = run(temp.path(), &["state"]);
    assert_eq!(done.status.code(), Some(1), "{done:?}");
    let err = String::from_utf8_lossy(&done.stderr);
    assert!(err.contains("no H7 server is running"), "{err}");
    // Nothing was made in the home: no server, no key.
    assert_eq!(fs::read_dir(temp.path()).unwrap().count(), 0);
}

#[test]
fn a_bad_argument_shows_the_usage() {
    let temp = tempfile::tempdir().unwrap();
    let done = run(temp.path(), &["--kind", "teleport"]);
    assert_eq!(done.status.code(), Some(2), "{done:?}");
    let err = String::from_utf8_lossy(&done.stderr);
    assert!(err.contains("not a record kind: teleport"), "{err}");
    assert!(err.contains("usage: h7 debug"), "{err}");
}

#[tokio::test]
async fn it_records_what_it_sees_and_views_the_recording() {
    let (server, _client) = up().await;
    let out = server.temp.path().join("trace.jsonl");
    let child = debug(&server.home)
        .args(["--kind", "life", "--count", "2", "--json", "--out"])
        .arg(&out)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut child = Reaped(child);
    // Its first line on stderr says it taps.
    let stderr = child.0.stderr.take().unwrap();
    let (said, told) = mpsc::channel();
    std::thread::spawn(move || {
        let mut line = String::new();
        let _ = BufReader::new(stderr).read_line(&mut line);
        let _ = said.send(line);
    });
    let line = told.recv_timeout(Duration::from_secs(20)).unwrap();
    assert!(line.contains("tapping"), "{line}");

    // A client comes and says hello: two life records.
    let mut other = Client::connect(&server.endpoint).await;
    other
        .hello_v7(json!({"kind":"tui","name":"h7-tui","version":"0.3.0",
                         "caps":[],"instance":"fedcba9876543210"}))
        .await
        .unwrap();
    let status = support::wait_exit(&mut child.0);
    assert!(status.success());

    let recorded = fs::read_to_string(&out).unwrap();
    let records: Vec<Value> = recorded
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(records.len(), 2, "{recorded}");
    assert_eq!(records[0]["body"]["event"], "connected");
    assert_eq!(records[1]["body"]["event"], "hello");
    assert_eq!(records[1]["client_kind"], "tui");

    let viewed = run(&server.home, &["view", out.to_str().unwrap()]);
    assert!(viewed.status.success(), "{viewed:?}");
    let text = String::from_utf8(viewed.stdout).unwrap();
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines.len(), 2, "{text}");
    assert!(lines[1].contains("**  hello  tui"), "{text}");

    let stats = run(&server.home, &["stats", out.to_str().unwrap(), "--json"]);
    assert!(stats.status.success(), "{stats:?}");
    let report: Value = serde_json::from_slice(&stats.stdout).unwrap();
    assert_eq!(report["records"], 2, "{report}");
    assert_eq!(report["connections"], 1, "{report}");
    assert_eq!(report["lost"], 0, "{report}");
}

#[tokio::test]
async fn a_lock_recording_names_each_hub_call_site() {
    let (server, mut client) = up().await;
    let out = server.temp.path().join("locks.jsonl");
    let child = debug(&server.home)
        .args(["--kind", "lock", "--count", "12", "--json", "--out"])
        .arg(&out)
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut child = Reaped(child);
    let stderr = child.0.stderr.take().unwrap();
    let (said, told) = mpsc::channel();
    std::thread::spawn(move || {
        let mut line = String::new();
        let _ = BufReader::new(stderr).read_line(&mut line);
        let _ = said.send(line);
    });
    let line = told.recv_timeout(Duration::from_secs(20)).unwrap();
    assert!(line.contains("tapping"), "{line}");

    // Clients come, say hello and list threads, until it has its holds.
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    let mut n = 0u32;
    while child.0.try_wait().unwrap().is_none() {
        assert!(std::time::Instant::now() < deadline, "too few lock holds");
        let mut other = Client::connect(&server.endpoint).await;
        other
            .hello_v7(json!({"kind":"tui","name":"h7-tui","version":"0.3.0",
                             "caps":[],"instance":format!("{n:016x}")}))
            .await
            .unwrap();
        client
            .request(json!({"type":"sessions.list"}))
            .await
            .unwrap();
        n += 1;
    }
    assert!(child.0.wait().unwrap().success());

    let stats = run(&server.home, &["stats", out.to_str().unwrap(), "--json"]);
    assert!(stats.status.success(), "{stats:?}");
    let report: Value = serde_json::from_slice(&stats.stdout).unwrap();
    let locks = report["locks"].as_object().unwrap();
    // Each `Hub::state` caller is its own site, not the helper's one line.
    let sites: std::collections::BTreeSet<&str> = locks
        .values()
        .filter(|l| l["lock"] == "hub.state")
        .map(|l| l["site"].as_str().unwrap())
        .collect();
    assert!(sites.len() >= 2, "{report}");
    assert!(sites.iter().all(|s| s.contains("src/")), "{report}");
    for held in locks.values() {
        assert!(held["count"].as_u64().unwrap() > 0, "{held}");
        assert!(held["hold_total_ns"].is_u64(), "{held}");
        assert!(held["wait_max_ns"].is_u64(), "{held}");
    }
}
