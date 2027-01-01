//! Run the fake in a fresh chat folder and check its stdout byte for byte.

#![allow(clippy::unwrap_used)]

use std::fs::{self, File};
use std::path::Path;
use std::process::{Child, Command, ExitStatus, Output};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::Value;

const USER: &str = "{\"type\":\"user\"}\n";
const SCRIPT: [&str; 3] = [
    r#"{"type":"system","subtype":"init"}"#,
    // The byte midpoint splits the crab in the torn write test.
    r#"{"text":"hello world🦀","type":"assistant"}"#,
    r#"{"type":"result"}"#,
];

fn lines(n: usize) -> String {
    format!("{}\n", SCRIPT[..n].join("\n"))
}

fn chat(chaos: Option<&str>) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("fake-claude.jsonl"), lines(3)).unwrap();
    fs::write(dir.path().join("stdin"), USER).unwrap();
    if let Some(chaos) = chaos {
        fs::write(dir.path().join("fake-claude.chaos.json"), chaos).unwrap();
    }
    dir
}

struct Fake<'a> {
    dir: &'a Path,
    child: Child,
    deadline: Instant,
}

impl<'a> Fake<'a> {
    fn start(dir: &'a Path, args: &[&str]) -> Self {
        let mut command = Command::new(env!("CARGO_BIN_EXE_fake-claude"));
        // Files let us inspect a paused child without blocking on a pipe.
        command
            .current_dir(dir)
            .env("H7_HOME", dir.join("home"))
            .args(args)
            .stdin(File::open(dir.join("stdin")).unwrap())
            .stdout(File::create(dir.join("stdout")).unwrap())
            .stderr(File::create(dir.join("stderr")).unwrap());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            command.creation_flags(CREATE_NO_WINDOW);
        }
        Self {
            dir,
            child: command.spawn().unwrap(),
            deadline: Instant::now() + Duration::from_secs(20),
        }
    }

    fn poll(&mut self) -> Option<ExitStatus> {
        // An exit is taken even when the machine was too slow to look.
        let status = self.child.try_wait().unwrap();
        assert!(
            status.is_some() || Instant::now() < self.deadline,
            "fake-claude timed out"
        );
        status
    }

    fn wait(mut self) -> Output {
        loop {
            if let Some(status) = self.poll() {
                return Output {
                    status,
                    stdout: fs::read(self.dir.join("stdout")).unwrap(),
                    stderr: fs::read(self.dir.join("stderr")).unwrap(),
                };
            }
            thread::sleep(Duration::from_millis(10));
        }
    }
}

impl Drop for Fake<'_> {
    fn drop(&mut self) {
        // Also runs on timeout or a failed assertion while paused.
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn run(chaos: &str) -> Output {
    let dir = chat(Some(chaos));
    Fake::start(dir.path(), &[]).wait()
}

#[test]
fn abort_after_lines_crashes() {
    let out = run(r#"{"abort_after_lines":2,"code":137}"#);
    assert!(!out.status.success());
    assert_ne!(out.status.code(), Some(137));
    assert_eq!(out.stdout, lines(2).as_bytes());
    // A crash, not an exit: a signal on Unix.
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        assert!(out.status.signal().is_some(), "{:?}", out.status);
    }
}

#[test]
fn exit_after_lines_counts_init_as_one() {
    let out = run(r#"{"exit_after_lines":1}"#);
    assert_eq!(out.status.code(), Some(1));
    assert_eq!(out.stdout, lines(1).as_bytes());
}

#[test]
fn code_overrides_the_default_exit_status() {
    let out = run(r#"{"exit_after_lines":2,"code":137}"#);
    assert_eq!(out.status.code(), Some(137));
    assert_eq!(out.stdout, lines(2).as_bytes());
}

#[test]
fn pause_after_lines_waits_for_go() {
    let folder = chat(Some(r#"{"pause_after_lines":2}"#));
    let dir = folder.path();
    let reached = dir.join("fake-claude.reached");
    let mut fake = Fake::start(dir, &[]);
    while !reached.exists() {
        assert!(fake.poll().is_none(), "exited before reaching the pause");
        thread::sleep(Duration::from_millis(10));
    }
    assert!(fake.poll().is_none());
    assert_eq!(fs::read(dir.join("stdout")).unwrap(), lines(2).as_bytes());
    fs::write(dir.join("fake-claude.go"), "").unwrap();
    let out = fake.wait();
    assert!(out.status.success());
    assert_eq!(out.stdout, lines(3).as_bytes());
    // Both markers go: the next launch here pauses again.
    assert!(!reached.exists());
    assert!(!dir.join("fake-claude.go").exists());
    let mut again = Fake::start(dir, &[]);
    while !reached.exists() {
        assert!(again.poll().is_none(), "the second launch did not pause");
        thread::sleep(Duration::from_millis(10));
    }
    fs::write(dir.join("fake-claude.go"), "").unwrap();
    assert!(again.wait().status.success());
}

#[test]
fn line_delay_ms_applies_to_each_line() {
    let start = Instant::now();
    let out = run(r#"{"line_delay_ms":100}"#);
    assert!(out.status.success());
    assert_eq!(out.stdout, lines(3).as_bytes());
    // Three sleeps, with some room for timer granularity.
    assert!(start.elapsed() >= Duration::from_millis(275));
}

#[test]
fn garbage_after_lines_inserts_one_line_without_counting_it() {
    let out = run(r#"{"garbage_after_lines":1,"exit_after_lines":2}"#);
    assert_eq!(out.status.code(), Some(1));
    let parts: Vec<_> = out.stdout.split(|&b| b == b'\n').collect();
    assert_eq!(parts.len(), 4);
    assert_eq!(parts[0], SCRIPT[0].as_bytes());
    assert!(std::str::from_utf8(parts[1]).is_err());
    assert!(parts[1].contains(&b'{'));
    assert_eq!(parts[2], SCRIPT[1].as_bytes());
    assert!(parts[3].is_empty());
}

#[test]
fn truncate_line_leaves_half_a_line_without_a_newline() {
    let out = run(r#"{"truncate_line":2,"code":42}"#);
    let mut expected = lines(1).into_bytes();
    expected.extend_from_slice(&SCRIPT[1].as_bytes()[..SCRIPT[1].len() / 2]);
    assert_eq!(out.status.code(), Some(42));
    assert_eq!(out.stdout, expected);
}

#[test]
fn control_replies_do_not_count_as_script_lines() {
    let folder = chat(Some(r#"{"exit_after_lines":1}"#));
    let dir = folder.path();
    let request = r#"{"type":"control_request","request_id":"abc","request":{"subtype":"initialize","hooks":null}}"#;
    fs::write(dir.join("stdin"), format!("{request}\n{USER}")).unwrap();
    let out = Fake::start(dir, &[]).wait();
    assert_eq!(out.status.code(), Some(1));
    let mut parts = out.stdout.splitn(2, |&b| b == b'\n');
    let reply: Value = serde_json::from_slice(parts.next().unwrap()).unwrap();
    assert_eq!(reply["type"], "control_response");
    assert_eq!(reply["response"]["subtype"], "success");
    assert_eq!(reply["response"]["request_id"], "abc");
    assert_eq!(parts.next().unwrap(), lines(1).as_bytes());
}

#[test]
fn initialize_is_answered_as_scripted_or_not_at_all() {
    let request = r#"{"type":"control_request","request_id":"abc","request":{"subtype":"initialize","hooks":null}}"#;
    let mode = r#"{"type":"control_request","request_id":"def","request":{"subtype":"set_permission_mode","mode":"plan"}}"#;
    let folder = chat(None);
    let dir = folder.path();
    fs::write(dir.join("stdin"), format!("{request}\n{mode}\n")).unwrap();
    let answers = |control: &str| -> Vec<Value> {
        fs::write(dir.join("fake-claude.control.json"), control).unwrap();
        let out = Fake::start(dir, &[]).wait();
        assert!(out.status.success());
        (out.stdout.split(|&b| b == b'\n'))
            .filter(|line| !line.is_empty())
            .map(|line| serde_json::from_slice(line).unwrap())
            .collect()
    };
    let seen = answers(r#"{"models":{"a":"b"},"initialize":{"models":[{"value":"x"}]}}"#);
    assert_eq!(seen[0]["response"]["request_id"], "abc");
    assert_eq!(
        seen[0]["response"]["response"]["models"][0]["value"], "x",
        "{seen:?}"
    );
    // Only `initialize` gets it.
    assert!(seen[1]["response"]["response"]["models"].is_null());
    let seen = answers(r#"{"initialize":false}"#);
    assert_eq!(seen.len(), 1, "{seen:?}");
    assert_eq!(seen[0]["response"]["request_id"], "def");
}

#[test]
fn malformed_control_responses_are_test_errors() {
    for line in [
        r#"{"type":"control_response","response":{"request_id":"abc"}}"#,
        r#"{"type":"control_response","request_id":"abc","response":{"subtype":"success"}}"#,
    ] {
        let dir = chat(None);
        fs::write(dir.path().join("stdin"), line).unwrap();
        let out = Fake::start(dir.path(), &[]).wait();
        assert_eq!(out.status.code(), Some(2), "{line}");
        assert!(String::from_utf8_lossy(&out.stderr).contains("control_response"));
    }
}

#[test]
fn pid_is_appended_on_each_launch_even_without_chaos() {
    let dir = chat(None);
    let first = Fake::start(dir.path(), &[]);
    let pid = first.child.id();
    let out = first.wait();
    assert!(out.status.success());
    assert_eq!(out.stdout, lines(3).as_bytes());
    let headless = Fake::start(dir.path(), &["--output-format", "json"]);
    let next = headless.child.id();
    assert!(headless.wait().status.success());
    let pids = fs::read_to_string(dir.path().join("fake-claude.pid")).unwrap();
    assert_eq!(pids, format!("{pid}\n{next}\n"));
}

#[test]
fn invalid_chaos_is_a_test_error() {
    for chaos in [
        "{",
        "null",
        "[]",
        r#"{"unknown":1}"#,
        r#"{"code":"1"}"#,
        r#"{"truncate_line":null}"#,
        r#"{"line_delay_ms":-1}"#,
        // An exit code Unix would report as another.
        r#"{"code":256}"#,
        r#"{"code":-1}"#,
    ] {
        let out = run(chaos);
        assert_eq!(out.status.code(), Some(2), "{chaos}");
        let said = String::from_utf8_lossy(&out.stderr);
        assert!(said.contains("fake-claude.chaos.json"), "{chaos}: {said}");
        assert!(out.stdout.is_empty(), "{chaos}");
    }
}
