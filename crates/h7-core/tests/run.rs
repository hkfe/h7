//! h7_core::run against `fake-cli` (fake-claude's test tool) as `gh`:
//! arguments and input as they are, the exit code, and the time limit.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::path::PathBuf;
use std::time::{Duration, Instant};

use h7_core::run::{Run, find, run};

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

    let started = Instant::now();
    let error = run(&gh, &ask(&["slow"], Duration::from_secs(1))).unwrap_err();
    assert_eq!(error, "gh took longer than 1s and was stopped");
    assert!(started.elapsed() < Duration::from_secs(10));

    let mut gone = ask(&["api"], Duration::from_secs(5));
    gone.cwd = temp.path().join("missing");
    assert!(run(&gh, &gone).unwrap_err().starts_with("no folder"));
}
