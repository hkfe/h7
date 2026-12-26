//! The harness itself: homes, scenarios, the fake CLI and processes.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::io::ErrorKind;
use std::time::{Duration, Instant};

use h7_e2e::{Home, Proc, Skip, agent, fake_claude, require, scenario, thread};

#[test]
fn home_is_created_and_cleaned_up() {
    let home = Home::new().unwrap();
    let path = home.path().to_path_buf();
    assert!(path.is_dir());
    let chat = home.chat("first").unwrap();
    assert!(chat.is_dir());
    assert!(chat.starts_with(&path));
    // Asking again gives the same folder.
    assert_eq!(home.chat("first").unwrap(), chat);
    let (key, value) = home.env();
    assert_eq!((key, value), ("H7_HOME", path.as_path()));
    drop(home);
    assert!(!path.exists(), "{} was left behind", path.display());
}

#[test]
fn scenario_copies_the_tools_scenario() {
    let home = Home::new().unwrap();
    let chat = home.chat("tools").unwrap();
    scenario("tools", &chat).unwrap();
    for file in ["fake-claude.jsonl", "about.txt"] {
        let copied = std::fs::read(chat.join(file)).unwrap();
        let recorded = std::fs::read(h7_e2e::scenarios().join("tools").join(file)).unwrap();
        assert_eq!(copied, recorded, "{file}");
    }
}

#[test]
fn a_missing_scenario_is_an_error_that_names_it() {
    let home = Home::new().unwrap();
    let chat = home.chat("none").unwrap();
    let error = scenario("no-such-scenario", &chat).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::NotFound);
    assert!(error.to_string().contains("no-such-scenario"), "{error}");
}

#[test]
fn fake_claude_is_found_or_skipped_with_the_reason() {
    match fake_claude() {
        Ok(path) => assert!(path.is_file(), "{}", path.display()),
        Err(Skip(reason)) => {
            assert!(
                reason.contains("cargo build -p fake-claude") || reason.contains("H7_E2E_FAKE"),
                "{reason}"
            );
            h7_e2e::skip("harness-fake-claude", &reason);
        }
    }
}

#[test]
fn addresses_nest_threads_and_agents() {
    let t = thread(42).unwrap();
    assert_eq!(t.to_string(), "h7://e2e/box/thread/42");
    let a = agent(&t, "7").unwrap();
    assert_eq!(a.to_string(), "h7://e2e/box/thread/42/agent/7");
    assert_eq!(a.parent(), Some(t.clone()));
    let nested = agent(&a, "x").unwrap();
    assert!(nested.is_within(&t));
    assert!(agent(&t, "a/b").is_err());
}

#[tokio::test]
async fn proc_reads_the_help_of_fake_claude() {
    let fake = require!("harness-proc-help", fake_claude());
    let home = Home::new().unwrap();
    let mut proc = Proc::spawn(&fake, ["--help"], home.path(), &[home.env()]).unwrap();
    let first = proc.next_line().await.unwrap();
    assert_eq!(first.as_deref(), Some("Usage: claude [options]"));
    let status = proc.wait().await.unwrap();
    assert!(status.success(), "{status:?}: {}", proc.stderr());
}

#[tokio::test]
async fn proc_replays_the_tools_scenario_to_its_result() {
    let fake = require!("harness-proc-tools", fake_claude());
    let home = Home::new().unwrap();
    let chat = home.chat("tools").unwrap();
    scenario("tools", &chat).unwrap();
    let mut proc = Proc::spawn(
        &fake,
        [
            "--output-format",
            "stream-json",
            "--input-format",
            "stream-json",
        ],
        &chat,
        &[home.env()],
    )
    .unwrap();
    proc.write_line(r#"{"type":"user","message":{"role":"user","content":"read it"}}"#)
        .await
        .unwrap();
    let mut kinds = Vec::new();
    loop {
        let line = proc.next_line().await.unwrap();
        let Some(line) = line else {
            panic!("stdout ended before a result: {kinds:?}; {}", proc.stderr());
        };
        let value: serde_json::Value = serde_json::from_str(&line).unwrap();
        let kind = value["type"].as_str().unwrap_or_default().to_owned();
        kinds.push(kind.clone());
        if kind == "result" {
            break;
        }
    }
    assert_eq!(
        kinds.first().map(String::as_str),
        Some("system"),
        "{kinds:?}"
    );
    let status = proc.wait().await.unwrap();
    assert!(status.success(), "{status:?}: {}", proc.stderr());
    let log = std::fs::read_to_string(chat.join("fake-claude.log")).unwrap();
    assert!(log.contains("read it"), "{log}");
}

#[tokio::test]
async fn next_line_times_out_on_a_stalled_fake_claude() {
    let fake = require!("harness-proc-stall", fake_claude());
    let home = Home::new().unwrap();
    let chat = home.chat("stall").unwrap();
    std::fs::write(chat.join("fake-claude.stall"), "").unwrap();
    let mut proc = Proc::spawn(&fake, ["--print"], &chat, &[home.env()]).unwrap();
    let started = Instant::now();
    let error = proc
        .next_line_within(Duration::from_secs(2))
        .await
        .unwrap_err();
    assert_eq!(error.kind(), ErrorKind::TimedOut, "{error}");
    assert!(error.to_string().contains("fake-claude"), "{error}");
    // It gave up at the limit, well before the fake's own 30 s exit.
    assert!(
        started.elapsed() < Duration::from_secs(20),
        "{:?}",
        started.elapsed()
    );
    proc.kill().await.unwrap();
}

#[tokio::test]
async fn write_line_after_close_fails_instead_of_panicking() {
    let fake = require!("harness-proc-closed", fake_claude());
    let home = Home::new().unwrap();
    let mut proc = Proc::spawn(&fake, ["--help"], home.path(), &[home.env()]).unwrap();
    proc.close_stdin();
    let error = proc.write_line("{}").await.unwrap_err();
    assert_eq!(error.kind(), ErrorKind::BrokenPipe, "{error}");
    proc.wait().await.unwrap();
}

#[tokio::test]
async fn spawning_a_missing_binary_names_it() {
    let home = Home::new().unwrap();
    let missing = home.path().join("not-a-binary");
    let Err(error) = Proc::spawn(&missing, ["--help"], home.path(), &[]) else {
        panic!("a missing binary started");
    };
    assert!(error.to_string().contains("not-a-binary"), "{error}");
}
