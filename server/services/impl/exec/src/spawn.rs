//! The running half of `run`: starts a program found with
//! [`find_program`](crate::find_program) with a cleared environment and
//! no window or prompt, and waits for it under its time limit.
//!
//! The time limit covers the whole run, reading the output included: a
//! program that exits but leaves a process behind holding its stdout (a
//! build server, `sh -c 'sleep 30 &'`) does not keep the run open. When
//! the limit passes, or the run is dropped (the call was cancelled or
//! timed out), the program and every process it started are stopped.

use std::path::PathBuf;

/// Variables copied from the server's environment; nothing else of it
/// reaches the program (a secret reaches a child only when injected).
pub const KEPT_ENV: &[&str] = &["PATH", "HOME", "USERPROFILE", "SYSTEMROOT", "TEMP", "TMP", "LANG"];

/// Set after the caller's variables, so they win: nothing may wait for a
/// person (there is no terminal to ask in, and a credential window would
/// steal the user's focus), and nothing pages or colours.
pub const NO_PROMPT_ENV: &[(&str, &str)] = &[
    ("GIT_TERMINAL_PROMPT", "0"),
    ("GCM_INTERACTIVE", "never"),
    // An empty GIT_ASKPASS also stops git using core.askPass or SSH_ASKPASS.
    ("GIT_ASKPASS", ""),
    ("SSH_ASKPASS", ""),
    ("SSH_ASKPASS_REQUIRE", "never"),
    ("GH_PROMPT_DISABLED", "1"),
    ("GIT_PAGER", "cat"),
    ("PAGER", "cat"),
    ("NO_COLOR", "1"),
];

/// One program to run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Job {
    /// The executable, found on `PATH`.
    pub program: PathBuf,
    pub args: Vec<String>,
    /// A folder that exists.
    pub cwd: PathBuf,
    /// Written to its stdin, which is then closed; without it stdin is empty.
    pub stdin: Option<Vec<u8>>,
    /// The caller's variables, over the kept ones.
    pub env: Vec<(String, String)>,
    /// The time limit, in milliseconds.
    pub timeout_ms: u32,
}

/// How a run that ended went. A non-zero exit is a result, not a failure.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ran {
    /// The exit code; `None` when it has none (killed by a signal).
    pub code: Option<i32>,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    /// Whether stdout or stderr had more than [`MAX_OUTPUT`](crate::MAX_OUTPUT), cut.
    pub truncated: bool,
}

/// Why a run has no result.
#[derive(Debug)]
pub enum Failure {
    /// It never started.
    Start(std::io::Error),
    /// It ran past its limit and was stopped, with what it started.
    TimedOut,
    /// Waiting for it failed.
    Wait(std::io::Error),
}

impl std::fmt::Display for Failure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Failure::Start(e) => write!(f, "could not start: {e}"),
            Failure::TimedOut => f.write_str("ran past its time limit and was stopped"),
            Failure::Wait(e) => write!(f, "waiting for it failed: {e}"),
        }
    }
}

/// Runs `job` to its end or its limit.
pub async fn spawn_run(job: Job) -> Result<Ran, Failure> {
    let _ = job;
    Err(Failure::TimedOut)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use std::io::Read;
    use std::time::{Duration, Instant};

    use super::*;
    use crate::MAX_OUTPUT;

    /// What the child run of this test binary does, by `H7_RUN_CHILD`.
    #[test]
    fn child() {
        match std::env::var("H7_RUN_CHILD").as_deref() {
            Ok("env") => print!(
                "[{}][{}][{}]",
                std::env::var("H7_RUN_VALUE").unwrap_or_default(),
                std::env::var("GIT_TERMINAL_PROMPT").unwrap_or_default(),
                std::env::var_os("CARGO_MANIFEST_DIR").is_some(),
            ),
            Ok("big") => print!("{}", "x".repeat(MAX_OUTPUT + 10)),
            Ok("sleep") => std::thread::sleep(Duration::from_secs(30)),
            Ok("echo") => {
                let mut input = String::new();
                std::io::stdin().read_to_string(&mut input).unwrap();
                print!("[{input}]");
            }
            Ok("linger") => {
                // Leaves a process behind that holds stdout for 15 s.
                std::process::Command::new(std::env::current_exe().unwrap())
                    .args(child_args())
                    .env("H7_RUN_CHILD", "sleep")
                    .stdin(std::process::Stdio::null())
                    .spawn()
                    .unwrap();
                print!("[done]");
            }
            _ => {}
        }
    }

    fn child_args() -> Vec<String> {
        ["spawn::tests::child", "--exact", "--nocapture", "--quiet"]
            .map(str::to_owned)
            .to_vec()
    }

    /// A job running this test binary's [`child`] as `what`.
    fn job(what: &str, env: &[(&str, &str)], timeout_ms: u32) -> Job {
        let mut env: Vec<(String, String)> =
            env.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect();
        env.push(("H7_RUN_CHILD".into(), what.into()));
        Job {
            program: std::env::current_exe().unwrap(),
            args: child_args(),
            cwd: std::env::temp_dir(),
            stdin: None,
            env,
            timeout_ms,
        }
    }

    fn text(bytes: &[u8]) -> String {
        String::from_utf8_lossy(bytes).into_owned()
    }

    #[tokio::test]
    async fn the_caller_variables_reach_the_program_but_not_over_the_no_prompt_ones() {
        let ran = spawn_run(job("env", &[("H7_RUN_VALUE", "caller")], 60_000)).await.unwrap();
        assert_eq!(ran.code, Some(0));
        assert!(text(&ran.stdout).contains("[caller][0]"), "{ran:?}");
        assert!(!ran.truncated);
        let ran = spawn_run(job("env", &[("GIT_TERMINAL_PROMPT", "1")], 60_000)).await.unwrap();
        assert!(text(&ran.stdout).contains("[][0]"), "{ran:?}");
    }

    #[tokio::test]
    async fn the_server_environment_does_not_reach_the_program() {
        // cargo sets it for this test process.
        assert!(std::env::var_os("CARGO_MANIFEST_DIR").is_some());
        let ran = spawn_run(job("env", &[], 60_000)).await.unwrap();
        assert!(text(&ran.stdout).contains("[false]"), "{ran:?}");
    }

    #[tokio::test]
    async fn output_past_the_cap_is_cut_and_says_so() {
        let ran = spawn_run(job("big", &[], 60_000)).await.unwrap();
        assert_eq!(ran.stdout.len(), MAX_OUTPUT);
        assert!(ran.truncated);
    }

    #[tokio::test]
    async fn stdin_is_given_then_closed() {
        let mut echo = job("echo", &[], 60_000);
        echo.stdin = Some(b"hello".to_vec());
        let ran = spawn_run(echo).await.unwrap();
        assert!(text(&ran.stdout).contains("[hello]"), "{ran:?}");
        // No input: stdin is empty, not left open.
        let ran = spawn_run(job("echo", &[], 60_000)).await.unwrap();
        assert!(text(&ran.stdout).contains("[]"), "{ran:?}");
    }

    #[tokio::test]
    async fn a_run_past_its_limit_is_stopped() {
        let started = Instant::now();
        let failed = spawn_run(job("sleep", &[], 500)).await.unwrap_err();
        assert!(matches!(failed, Failure::TimedOut), "{failed}");
        assert!(started.elapsed() < Duration::from_secs(10));
    }

    #[tokio::test]
    async fn a_process_left_behind_does_not_hold_the_run() {
        let started = Instant::now();
        let ran = spawn_run(job("linger", &[], 60_000)).await.unwrap();
        assert_eq!(ran.code, Some(0));
        assert!(text(&ran.stdout).contains("[done]"), "{ran:?}");
        assert!(started.elapsed() < Duration::from_secs(10), "{:?}", started.elapsed());
    }

    #[tokio::test]
    async fn a_program_that_cannot_start_is_a_start_failure() {
        let mut missing = job("env", &[], 60_000);
        missing.program = std::env::temp_dir().join("h7-no-such-program");
        let failed = spawn_run(missing).await.unwrap_err();
        assert!(matches!(failed, Failure::Start(_)), "{failed}");
    }

    #[test]
    fn a_run_can_move_between_threads() {
        fn send<T: Send>(_: &T) {}
        let run = spawn_run(job("env", &[], 1));
        send(&run);
    }
}
