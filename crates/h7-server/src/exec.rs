//! Runs a program for a plugin (`h7.exec`): its whole process tree is killed on
//! timeout and when the caller stops waiting; output is capped per stream.
//! The permission check happens in the plugin host before this is called.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::process::Command;

use crate::tree::ProcessTree;

pub const EXEC_DEFAULT_TIMEOUT: Duration = Duration::from_secs(30);
pub const EXEC_MAX_TIMEOUT: Duration = Duration::from_secs(600);
/// Kept per stream; the rest is read and dropped, and `truncated` is set.
pub const EXEC_OUTPUT_BYTES: usize = 1024 * 1024;
pub const EXEC_STDIN_BYTES: usize = 1024 * 1024;

/// One program run. `program` is already resolved and allowed.
#[derive(Debug, Clone)]
pub struct ExecRequest {
    pub program: PathBuf,
    pub args: Vec<String>,
    pub cwd: PathBuf,
    pub stdin: Option<String>,
    pub timeout: Duration,
    /// Bytes kept per stream.
    pub output_limit: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExecOutput {
    /// `None` when it was killed (timeout) or ended by a signal.
    pub code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
    /// Some output was dropped (over `output_limit`).
    pub truncated: bool,
    pub timed_out: bool,
}

/// An absolute path to an existing file, or a name found on `PATH`.
pub fn resolve_program(program: &str) -> Option<PathBuf> {
    let path = Path::new(program);
    if path.is_absolute() {
        return path.is_file().then(|| path.to_path_buf());
    }
    which::which(program).ok()
}

pub async fn run(request: ExecRequest) -> std::io::Result<ExecOutput> {
    let mut command = Command::new(&request.program);
    command
        .args(&request.args)
        .current_dir(&request.cwd)
        .stdin(if request.stdin.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    ProcessTree::prepare(&mut command);
    let mut child = command.spawn()?;
    let mut tree = ProcessTree::attach(&child, "exec");
    #[cfg(test)]
    test_hooks::set_last_child_pid(child.id());
    if let (Some(text), Some(mut stdin)) = (request.stdin, child.stdin.take()) {
        // Written in the background so a program that does not read cannot block us.
        tokio::spawn(async move {
            let _ = stdin.write_all(text.as_bytes()).await;
        });
    }
    let limit = request.output_limit;
    let stdout = tokio::spawn(read_capped(child.stdout.take(), limit));
    let stderr = tokio::spawn(read_capped(child.stderr.take(), limit));
    let (code, timed_out) = match tokio::time::timeout(request.timeout, child.wait()).await {
        Ok(status) => {
            let status = status?;
            tree.child_reaped();
            (status.code(), false)
        }
        Err(_) => {
            tree.kill();
            let _ = child.kill().await;
            (None, true)
        }
    };
    let (out, out_cut) = stdout.await.unwrap_or_default();
    let (err, err_cut) = stderr.await.unwrap_or_default();
    Ok(ExecOutput {
        code,
        stdout: String::from_utf8_lossy(&out).into_owned(),
        stderr: String::from_utf8_lossy(&err).into_owned(),
        truncated: out_cut || err_cut,
        timed_out,
    })
}

/// Reads a pipe to its end, keeping at most `limit` bytes.
async fn read_capped<R: AsyncRead + Unpin>(pipe: Option<R>, limit: usize) -> (Vec<u8>, bool) {
    let Some(mut pipe) = pipe else {
        return (Vec::new(), false);
    };
    let mut kept = Vec::new();
    let mut cut = false;
    let mut buf = [0u8; 8192];
    loop {
        match pipe.read(&mut buf).await {
            Ok(0) | Err(_) => return (kept, cut),
            Ok(n) => {
                let room = limit.saturating_sub(kept.len());
                kept.extend_from_slice(&buf[..n.min(room)]);
                cut |= n > room;
            }
        }
    }
}

#[cfg(test)]
pub(crate) mod test_hooks {
    use std::sync::Mutex;

    /// Held by every test that calls `run`, so none overwrites the recorded pid.
    pub(crate) static SERIAL: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    static LAST: Mutex<Option<u32>> = Mutex::new(None);

    pub(crate) fn set_last_child_pid(pid: Option<u32>) {
        *LAST
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = pid;
    }

    pub(crate) fn last_child_pid() -> Option<u32> {
        *LAST
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use serde_json::Value;

    use super::*;
    use crate::backend::testing::{Grandchild, assert_gone, echo_lines};

    fn request(args: &[&str], stdin: Option<&str>) -> ExecRequest {
        ExecRequest {
            program: echo_lines().to_path_buf(),
            args: args.iter().map(|a| a.to_string()).collect(),
            cwd: std::env::temp_dir(),
            stdin: stdin.map(str::to_string),
            timeout: Duration::from_secs(10),
            output_limit: EXEC_OUTPUT_BYTES,
        }
    }

    #[tokio::test]
    async fn output_and_exit_code() {
        let _serial = test_hooks::SERIAL.lock().await;
        let out = run(request(&[], Some("hello\nstderr oops\nquit\n")))
            .await
            .unwrap();
        assert_eq!(out.code, Some(3));
        assert!(out.stdout.contains("hello"), "{}", out.stdout);
        assert!(out.stderr.contains("oops"), "{}", out.stderr);
        assert!(!out.truncated && !out.timed_out);
    }

    #[tokio::test]
    async fn output_is_capped() {
        let _serial = test_hooks::SERIAL.lock().await;
        let out = run(ExecRequest {
            output_limit: 100,
            ..request(&[], Some("burst 1000\n"))
        })
        .await
        .unwrap();
        assert_eq!(out.stdout.len(), 100);
        assert!(out.truncated);
        assert_eq!(out.code, Some(0));
    }

    #[tokio::test]
    async fn a_timeout_kills_the_whole_tree() {
        let _serial = test_hooks::SERIAL.lock().await;
        let started = Instant::now();
        let out = run(ExecRequest {
            timeout: Duration::from_millis(500),
            ..request(&[], Some("spawn-child\n"))
        })
        .await
        .unwrap();
        assert!(out.timed_out);
        assert_eq!(out.code, None);
        assert!(started.elapsed() < Duration::from_secs(5));
        let pid = out
            .stdout
            .lines()
            .find_map(|l| {
                serde_json::from_str::<Value>(l)
                    .ok()?
                    .get("child_pid")?
                    .as_u64()
            })
            .unwrap();
        // Already gone and released is the expected outcome; otherwise it must go soon.
        if let Some(grandchild) = Grandchild::try_watch(u32::try_from(pid).unwrap()) {
            assert_gone(&grandchild).await;
        }
    }

    /// The plugin's budget or its stop drops the `run` future: the program goes with it.
    #[tokio::test]
    async fn dropping_the_future_kills_the_program() {
        let _serial = test_hooks::SERIAL.lock().await;
        let task = tokio::spawn(run(request(&[], Some("spawn-child\n"))));
        tokio::time::sleep(Duration::from_millis(500)).await;
        // `run` records the pid of the child it spawned (test builds only). Watched
        // before the abort, so the handle is open while the process still runs.
        let child = Grandchild::watch(test_hooks::last_child_pid().unwrap());
        task.abort();
        let _ = task.await;
        assert_gone(&child).await;
    }

    #[tokio::test]
    async fn a_missing_program_or_cwd_is_an_error() {
        let _serial = test_hooks::SERIAL.lock().await;
        assert!(
            run(ExecRequest {
                program: "/no/such/program".into(),
                ..request(&[], None)
            })
            .await
            .is_err()
        );
        assert!(
            run(ExecRequest {
                cwd: "/no/such/dir".into(),
                ..request(&[], None)
            })
            .await
            .is_err()
        );
    }

    #[test]
    fn programs_resolve_on_path_or_by_absolute_path() {
        assert!(
            resolve_program("git").is_some(),
            "git is on PATH on every CI runner"
        );
        assert_eq!(
            resolve_program(&echo_lines().display().to_string()).as_deref(),
            Some(echo_lines())
        );
        assert_eq!(resolve_program("no-such-program-h7"), None);
        assert_eq!(resolve_program("/no/such/program"), None);
    }
}
