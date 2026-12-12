//! Plugin code cannot overflow the native stack of a plugin thread.
//!
//! Recursion between Rust and Luau uses native stack, and a native stack
//! overflow kills the whole process (the server, here). Each case runs in a
//! child process (`examples/stack_probe.rs`) so that an overflow fails the
//! test, naming the case, instead of killing the test run.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::io::Read;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const CASES: usize = 12;
/// The probe gives its case 30 s; a child that outlives this is stuck.
const CHILD_TIMEOUT: Duration = Duration::from_secs(120);

/// Asks cargo where the example is (and has it built): the layout of the
/// target directory differs between cargo versions.
fn probe_path() -> PathBuf {
    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    let output = Command::new(cargo)
        .args([
            "build",
            "--quiet",
            "-p",
            "h7-plugin",
            "--example",
            "stack_probe",
            "--message-format=json",
        ])
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .stderr(Stdio::inherit())
        .output()
        .expect("run cargo build");
    assert!(output.status.success(), "building stack_probe failed");
    let path = String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        .filter(|message| {
            message["reason"] == "compiler-artifact" && message["target"]["name"] == "stack_probe"
        })
        .filter_map(|message| message["executable"].as_str().map(PathBuf::from))
        .next_back()
        .expect("cargo reported no executable for stack_probe");
    assert!(path.exists(), "{} missing", path.display());
    path
}

/// Runs one case; `Err` says what went wrong.
fn run_case(probe: &PathBuf, case: usize) -> Result<(), String> {
    let mut child = Command::new(probe)
        .arg(case.to_string())
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| format!("case {case}: cannot start the probe: {error}"))?;
    // The probe writes a few hundred bytes at most, so the pipes cannot
    // fill up while we wait.
    let started = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if started.elapsed() > CHILD_TIMEOUT => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!(
                    "case {case}: still running after {CHILD_TIMEOUT:?}"
                ));
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(20)),
            Err(error) => return Err(format!("case {case}: {error}")),
        }
    };
    let mut stdout = String::new();
    let mut stderr = String::new();
    if let Some(mut pipe) = child.stdout.take() {
        let _ = pipe.read_to_string(&mut stdout);
    }
    if let Some(mut pipe) = child.stderr.take() {
        let _ = pipe.read_to_string(&mut stderr);
    }
    if status.success() && stdout.contains("survived") {
        println!("{}", stderr.trim());
        Ok(())
    } else {
        Err(format!(
            "case {case}: the probe died ({status}), stdout {stdout:?}, stderr {stderr:?}"
        ))
    }
}

#[test]
fn deep_recursion_never_overflows_the_native_stack() {
    let probe = probe_path();
    // All at once: each child is one busy thread for a few seconds at most.
    let children: Vec<_> = (0..CASES)
        .map(|case| {
            let probe = probe.clone();
            std::thread::spawn(move || run_case(&probe, case))
        })
        .collect();
    let failures: Vec<String> = children
        .into_iter()
        .map(|child| child.join().expect("the waiting thread does not panic"))
        .filter_map(Result::err)
        .collect();
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
