//! The fake `claude` replays a fixture and logs what it was sent.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Command, Stdio};

fn fake_claude() -> PathBuf {
    let exe = std::env::current_exe().expect("test exe path");
    let dir = exe.parent().and_then(|d| d.parent()).expect("target dir");
    let path = dir.join(format!("fake-claude{}", std::env::consts::EXE_SUFFIX));
    assert!(
        path.exists(),
        "fake-claude is not built: run `cargo test --workspace`"
    );
    path
}

fn fixture(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name)
}

#[test]
fn replays_a_turn_after_the_user_message_and_logs_stdin() {
    let log = tempfile::NamedTempFile::new().expect("log file");
    let mut child = Command::new(fake_claude())
        .args(["-p", "--verbose"])
        .env("FAKE_CLAUDE_SCRIPT", fixture("text.jsonl"))
        .env("FAKE_CLAUDE_LOG", log.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("spawn fake-claude");
    let mut stdin = child.stdin.take().expect("stdin");
    writeln!(
        stdin,
        r#"{{"type":"user","message":{{"role":"user","content":"hi"}}}}"#
    )
    .expect("write");
    let stdout = BufReader::new(child.stdout.take().expect("stdout"));
    let mut saw_result = false;
    for line in stdout.lines() {
        let line = line.expect("line");
        if line.contains(r#""type":"result""#) || line.contains(r#""type": "result""#) {
            saw_result = true;
            break;
        }
    }
    drop(stdin);
    assert!(saw_result, "no result line");
    assert!(child.wait().expect("wait").success());
    let logged = std::fs::read_to_string(log.path()).expect("read log");
    let mut lines = logged.lines();
    assert_eq!(lines.next(), Some(r#"["-p","--verbose"]"#));
    assert!(
        lines
            .next()
            .unwrap_or_default()
            .contains("\"content\":\"hi\"")
    );
}
