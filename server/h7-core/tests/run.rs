//! h7_core::run against `fake-cli` (fake-claude's test tool) as `gh`:
//! arguments and input as they are, the exit code, and the time limit,
//! which covers processes the program leaves behind.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

use h7_core::run::{Run, find, run};

/// One test at a time: on Linux, a copied program another test's spawn
/// still holds open for writing fails to start ("Text file busy").
fn one_at_a_time() -> MutexGuard<'static, ()> {
    static ONE: Mutex<()> = Mutex::new(());
    ONE.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn fake_gh(dir: &std::path::Path) -> PathBuf {
    let exe = std::env::current_exe().unwrap();
    let target = exe
        .ancestors()
        .find(|d| {
            d.join(format!("fake-claude{}", std::env::consts::EXE_SUFFIX))
                .is_file()
        })
        .expect("fake-claude is not built: run `cargo build -p fake-claude`");
    let suffix = std::env::consts::EXE_SUFFIX;
    let fake = target.join(format!("fake-cli{suffix}"));
    assert!(
        fake.exists(),
        "fake-cli is not built: run `cargo test --workspace`"
    );
    let gh = dir.join(format!("gh{suffix}"));
    std::fs::copy(fake, &gh).unwrap();
    gh
}

#[test]
fn a_run_passes_arguments_and_input_and_stops_at_its_time_limit() {
    let _one = one_at_a_time();
    let temp = tempfile::tempdir().unwrap();
    let gh = fake_gh(temp.path());
    assert_eq!(find("gh", Some(temp.path().into())), Some(gh.clone()));
    std::fs::write(
        temp.path().join("fake-cli.json"),
        r#"{"gh api": {"stdout": "out", "stderr": "err", "code": 3},
            "gh slow": {"sleep_ms": 20000}}"#,
    )
    .unwrap();
    let ask = |args: &[&str], timeout| Run {
        cmd: "gh".into(),
        args: args.iter().map(|a| a.to_string()).collect(),
        cwd: temp.path().into(),
        timeout,
        input: Some("in put".into()),
    };
    let out = run(&gh, &ask(&["api", "a b", "\"q\""], Duration::from_secs(20))).unwrap();
    assert_eq!(
        (out.code, out.stdout.as_str(), out.stderr.as_str()),
        (Some(3), "out", "err")
    );
    let log = std::fs::read_to_string(temp.path().join("fake-cli.log")).unwrap();
    let line: serde_json::Value = serde_json::from_str(log.lines().next().unwrap()).unwrap();
    assert_eq!(line["args"], serde_json::json!(["api", "a b", "\"q\""]));
    assert_eq!(line["input"], "in put");
    // Nothing may ask for a password: no prompt, no askpass window.
    assert_eq!(line["env"]["GIT_TERMINAL_PROMPT"], "0");
    assert_eq!(line["env"]["SSH_ASKPASS_REQUIRE"], "never");
    for askpass in ["GIT_ASKPASS", "SSH_ASKPASS"] {
        let value = &line["env"][askpass];
        assert!(value.is_null() || value == "", "{askpass} is {value}");
    }

    let started = Instant::now();
    let error = run(&gh, &ask(&["slow"], Duration::from_secs(1))).unwrap_err();
    assert_eq!(error, "gh took longer than 1s and was stopped");
    assert!(started.elapsed() < Duration::from_secs(10));

    let mut gone = ask(&["api"], Duration::from_secs(5));
    gone.cwd = temp.path().join("missing");
    assert!(run(&gh, &gone).unwrap_err().starts_with("no folder"));
}

#[test]
fn a_process_left_holding_the_output_does_not_keep_the_run_open() {
    let _one = one_at_a_time();
    let temp = tempfile::tempdir().unwrap();
    let gh = fake_gh(temp.path());
    std::fs::write(
        temp.path().join("fake-cli.json"),
        r#"{"gh build": {"stdout": "built", "leave_ms": 15000}}"#,
    )
    .unwrap();
    let started = Instant::now();
    let out = run(
        &gh,
        &Run {
            cmd: "gh".into(),
            args: vec!["build".into()],
            cwd: temp.path().into(),
            timeout: Duration::from_secs(60),
            input: None,
        },
    )
    .unwrap();
    assert_eq!((out.code, out.stdout.as_str()), (Some(0), "built"));
    assert!(
        started.elapsed() < Duration::from_secs(10),
        "took {:?}",
        started.elapsed()
    );
}

#[test]
fn stopping_a_run_stops_the_processes_it_started() {
    let _one = one_at_a_time();
    let temp = tempfile::tempdir().unwrap();
    let gh = fake_gh(temp.path());
    std::fs::write(
        temp.path().join("fake-cli.json"),
        r#"{"gh serve": {"leave_ms": 3000, "sleep_ms": 20000}}"#,
    )
    .unwrap();
    let started = Instant::now();
    let error = run(
        &gh,
        &Run {
            cmd: "gh".into(),
            args: vec!["serve".into()],
            cwd: temp.path().into(),
            timeout: Duration::from_secs(1),
            input: None,
        },
    )
    .unwrap_err();
    assert_eq!(error, "gh took longer than 1s and was stopped");
    assert!(started.elapsed() < Duration::from_secs(10));
    // The process it left would write this after 3s had it lived.
    std::thread::sleep(Duration::from_secs(5));
    assert!(!temp.path().join("fake-cli.left").exists());
}
