//! A shell's view of `h7-qa repl`, with a real server and fake-claude.

#![allow(clippy::unwrap_used)]

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use serde_json::Value;

/// CI builds fake-claude for the Rust tests, but a package-only run may
/// not have built h7-server. Look beside the binaries as Bins::find does.
fn repl() -> Option<Command> {
    let qa = Path::new(env!("CARGO_BIN_EXE_h7-qa"));
    let exe = std::env::consts::EXE_SUFFIX;
    let server = std::env::var_os("H7_SERVER")
        .map(PathBuf::from)
        .unwrap_or_else(|| qa.with_file_name(format!("h7-server{exe}")));
    let fake = std::env::var_os("H7_FAKE_CLAUDE")
        .map(PathBuf::from)
        .unwrap_or_else(|| server.with_file_name(format!("fake-claude{exe}")));
    for bin in [&server, &fake] {
        if !bin.is_file() {
            // CI builds both: a missing one there is a failure, not a skip.
            assert!(
                std::env::var_os("CI").is_none(),
                "{} is missing",
                bin.display()
            );
            eprintln!("skipping repl test, {} is missing", bin.display());
            return None;
        }
    }
    let mut command = Command::new(qa);
    command
        .args(["repl", "--server"])
        .arg(server)
        .env("H7_FAKE_CLAUDE", fake);
    Some(command)
}

fn pipe(command: &mut Command, input: &str) -> Output {
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(input.as_bytes())
        .unwrap();
    child.wait_with_output().unwrap()
}

#[test]
fn a_heredoc_opens_sends_and_waits() {
    let Some(mut command) = repl() else { return };
    let output = pipe(
        &mut command,
        r#"{"type":"sessions.list"}
#wait {"type":"ok"} 5000
"#,
    );
    assert!(output.status.success(), "{output:?}");
    let stdout = std::str::from_utf8(&output.stdout).unwrap();
    let messages: Vec<Value> = stdout
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert!(
        messages.iter().any(|m| m["type"] == "ok"
            && m["id"].is_u64()
            && m["result"]["sessions"] == serde_json::json!([])),
        "{stdout}"
    );
}

#[test]
fn a_failed_wait_exits_1() {
    let Some(mut command) = repl() else { return };
    // The failed REPL keeps its sandbox. Give it a temp folder we can remove.
    // Keep the socket path short on macOS.
    let temp = std::env::temp_dir().join(format!("q{:x}", std::process::id()));
    std::fs::create_dir(&temp).unwrap();
    command
        .env("TMPDIR", &temp)
        .env("TMP", &temp)
        .env("TEMP", &temp);
    let output = pipe(&mut command, "#wait {\"type\":\"nope\"} 300\n");
    std::fs::remove_dir_all(temp).unwrap();
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    let stderr = std::str::from_utf8(&output.stderr).unwrap();
    assert!(
        stderr.contains("nope") && stderr.contains("hello_ok"),
        "{stderr}"
    );
}

#[test]
fn a_saved_session_opens_in_another_client() {
    let Some(mut command) = repl() else { return };
    command.args(["--client", "a", "--client", "b"]);
    let output = pipe(
        &mut command,
        r#"{"type":"session.open","cwd":"$WORK"}
#wait ok 5000
#save sid result.session.session_id
#client b
{"type":"session.open","id":42,"session_id":"${sid}","cwd":""}
#wait {"type":"ok", "id":42, "result":{"session":{"session_id":"${sid}"}}} 5000
"#,
    );
    assert!(output.status.success(), "{output:?}");
    let stdout = std::str::from_utf8(&output.stdout).unwrap();
    let mut replies = Vec::new();
    for line in stdout.lines() {
        let (client, json) = line.split_once('\t').unwrap();
        let message: Value = serde_json::from_str(json).unwrap();
        if message["type"] == "ok" {
            replies.push(client);
        }
    }
    assert_eq!(replies, ["a", "b"], "{stdout}");
}
