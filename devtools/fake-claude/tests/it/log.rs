//! Many fake-claudes sharing one `fake-claude.log`, as a chat's launch and
//! a plugin's one-off call do: every record stays whole, and each launch's
//! environment comes right after its arguments.

#![allow(clippy::unwrap_used)]

use std::fs;
use std::process::{Command, Stdio};

use serde_json::{Value, json};

/// Enough launches at once, each with many arguments, that records made
/// of several writes interleave nearly every run.
const LAUNCHES: usize = 24;
const ARGS: usize = 200;

#[test]
fn launches_at_once_log_whole_records_with_their_environment() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("fake-claude.log-env"), "FAKE_LAUNCH\n").unwrap();
    let children: Vec<_> = (0..LAUNCHES)
        .map(|n| {
            let mut command = Command::new(env!("CARGO_BIN_EXE_fake-claude"));
            command
                .current_dir(dir.path())
                .env("H7_HOME", dir.path().join("home"))
                .env("FAKE_LAUNCH", n.to_string())
                .args(["-p", "--output-format", "json", "--launch", &n.to_string()])
                .args((0..ARGS).map(|a| format!("argument-{n}-{a}")))
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null());
            #[cfg(windows)]
            {
                use std::os::windows::process::CommandExt;
                const CREATE_NO_WINDOW: u32 = 0x0800_0000;
                command.creation_flags(CREATE_NO_WINDOW);
            }
            command.spawn().unwrap()
        })
        .collect();
    for mut child in children {
        child.wait().unwrap();
    }
    let log = fs::read_to_string(dir.path().join("fake-claude.log")).unwrap();
    let records: Vec<Value> = (log.lines())
        .map(|l| serde_json::from_str(l).unwrap_or_else(|e| panic!("{e}: {l}\n{log}")))
        .collect();
    let mut seen = Vec::new();
    for (at, record) in records.iter().enumerate() {
        let Some(args) = record.as_array() else {
            continue;
        };
        assert_eq!(args.len(), 5 + ARGS, "{record}");
        let n = args[4].as_str().unwrap();
        let env = records.get(at + 1).map(|r| &r["env"]);
        assert_eq!(env, Some(&json!({ "FAKE_LAUNCH": n })), "{log}");
        seen.push(n.parse::<usize>().unwrap());
    }
    seen.sort_unstable();
    assert_eq!(seen, (0..LAUNCHES).collect::<Vec<_>>(), "{log}");
}
