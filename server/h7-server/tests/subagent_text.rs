//! `--forward-subagent-text` through a real server: switched on, the
//! server asks `claude --help` at startup, so chats get the flag without
//! asking again; switched off, it never asks.

#![allow(clippy::expect_used, clippy::unwrap_used)]

mod support;

use std::fs;
use std::path::Path;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use support::Server;

/// The `--help` runs fake-claude logged in `file`.
fn helps(file: &Path) -> usize {
    fs::read_to_string(file).unwrap_or_default().lines().count()
}

/// Waits until `file` logs `n` `--help` runs.
fn wait_helps(file: &Path, n: usize) {
    let start = Instant::now();
    while helps(file) < n {
        assert!(start.elapsed() < Duration::from_secs(10), "{n} --help runs");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Starts a chat in new folder `name` and returns the args of its
/// `claude`.
async fn chat_args(server: &Server, name: &str) -> Vec<String> {
    let dir = server.folder(name, "text.jsonl");
    let mut client = server.client().await;
    let opened = client
        .request(json!({"type":"session.open","cwd":dir}))
        .await
        .unwrap();
    let id = opened["session"]["session_id"].clone();
    client
        .request(json!({"type":"session.send","session_id":id,"text":"ping"}))
        .await
        .unwrap();
    let log = dir.join("fake-claude.log");
    let start = Instant::now();
    loop {
        let text = fs::read_to_string(&log).unwrap_or_default();
        if let Some(line) = text.lines().next().filter(|_| text.contains('\n')) {
            let args: Value = serde_json::from_str(line).unwrap();
            return serde_json::from_value(args).unwrap();
        }
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "claude never ran"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

// The startup probe's answer reaches chats: once the server holds it, a
// chat has the flag, and no chat had to ask --help again.
#[tokio::test]
async fn switched_on_chats_get_subagent_text() {
    let temp = tempfile::tempdir().unwrap();
    let help_log = temp.path().join("help.log");
    let server = Server::start_with(&[
        ("FAKE_CLAUDE_FORWARD_SUBAGENT_TEXT", "1"),
        ("H7_CLAUDE_FORWARD_SUBAGENT_TEXT", "1"),
        ("FAKE_CLAUDE_HELP_LOG", help_log.to_str().unwrap()),
    ]);
    // One --help for forks at a message, one for this flag: asked once the
    // server has started up, which it has when it serves a window.
    server.client().await;
    wait_helps(&help_log, 2);
    // The server keeps the answer a moment after fake-claude logs it:
    // chats until then go without the flag.
    let start = Instant::now();
    let mut chats = 0;
    for n in 0.. {
        let args = chat_args(&server, &format!("chat{n}")).await;
        chats += 1;
        if args.iter().any(|a| a == "--forward-subagent-text") {
            break;
        }
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "no chat got the flag: {args:?}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    // Only the fork probe may ask again: at most once for each chat's own
    // folder, where a shim may pick another `claude`.
    tokio::time::sleep(Duration::from_millis(500)).await;
    let asked = helps(&help_log);
    assert!(
        (2..=2 + chats).contains(&asked),
        "{asked} --help runs for {chats} chats"
    );
}

// Switched off, only the fork probes ask --help, and no chat has the flag.
#[tokio::test]
async fn switched_off_nothing_asks_for_subagent_text() {
    let temp = tempfile::tempdir().unwrap();
    let help_log = temp.path().join("help.log");
    let server = Server::start_with(&[
        ("FAKE_CLAUDE_FORWARD_SUBAGENT_TEXT", "1"),
        ("H7_CLAUDE_FORWARD_SUBAGENT_TEXT", "0"),
        ("FAKE_CLAUDE_HELP_LOG", help_log.to_str().unwrap()),
    ]);
    // Not before the server has started up (it serves a window then): the
    // probe's wait counted the start of a server on a loaded machine.
    server.client().await;
    wait_helps(&help_log, 1);
    let args = chat_args(&server, "chat").await;
    assert!(
        !args.iter().any(|a| a == "--forward-subagent-text"),
        "{args:?}"
    );
    // At most the fork probe for the chat's own folder.
    tokio::time::sleep(Duration::from_millis(500)).await;
    let asked = helps(&help_log);
    assert!((1..=2).contains(&asked), "{asked} --help runs");
}
