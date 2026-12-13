//! Runs a short-lived system tool: arguments as argv (never a shell), optional stdin, stdout as
//! text, killed after 5 s. A tool that is not installed is `Unsupported`.

use std::io::{Read, Write};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use crate::OsError;

pub(crate) const TOOL_TIMEOUT: Duration = Duration::from_secs(5);
/// How long the output is still read after the tool exits.
const DRAIN_TIMEOUT: Duration = Duration::from_millis(500);

pub(crate) fn run(
    program: &str,
    args: &[&str],
    stdin: Option<&str>,
    env: &[(&str, &str)],
) -> Result<String, OsError> {
    run_within(program, args, stdin, env, TOOL_TIMEOUT)
}

/// For a tool that forks an owner process and leaves it running (`xclip -in`, `xsel --input`,
/// `wl-copy`): its stdout and stderr go nowhere, so the owner holds no pipe of ours and no
/// reader thread is left waiting for it. A failure is reported by its exit code only.
#[cfg_attr(
    target_os = "macos",
    allow(dead_code, reason = "used by the Linux backend")
)]
pub(crate) fn run_quiet(
    program: &str,
    args: &[&str],
    stdin: Option<&str>,
    env: &[(&str, &str)],
) -> Result<(), OsError> {
    spawn_and_wait(program, args, stdin, env, TOOL_TIMEOUT, false).map(drop)
}

pub(crate) fn run_within(
    program: &str,
    args: &[&str],
    stdin: Option<&str>,
    env: &[(&str, &str)],
    timeout: Duration,
) -> Result<String, OsError> {
    spawn_and_wait(program, args, stdin, env, timeout, true)
}

fn piped_if(yes: bool) -> Stdio {
    if yes { Stdio::piped() } else { Stdio::null() }
}

/// Keeps the first `limit` bytes of `pipe` and reads (and drops) the rest to its end, on a
/// thread of its own, so the tool never blocks on a full pipe.
fn drain<R: Read + Send + 'static>(pipe: Option<R>, limit: u64) -> mpsc::Receiver<Vec<u8>> {
    let (done, bytes) = mpsc::channel();
    if let Some(mut pipe) = pipe {
        std::thread::spawn(move || {
            let mut out = Vec::new();
            let _ = (&mut pipe).take(limit).read_to_end(&mut out);
            let _ = std::io::copy(&mut pipe, &mut std::io::sink());
            let _ = done.send(out);
        });
    }
    bytes
}

fn spawn_and_wait(
    program: &str,
    args: &[&str],
    stdin: Option<&str>,
    env: &[(&str, &str)],
    timeout: Duration,
    output: bool,
) -> Result<String, OsError> {
    let mut child = Command::new(program)
        .args(args)
        .envs(env.iter().copied())
        .stdin(piped_if(stdin.is_some()))
        .stdout(piped_if(output))
        .stderr(piped_if(output))
        .spawn()
        .map_err(|e| match e.kind() {
            std::io::ErrorKind::NotFound => {
                OsError::Unsupported(format!("{program} is not installed"))
            }
            _ => OsError::Failed(format!("cannot start {program}: {e}")),
        })?;
    if let (Some(text), Some(mut pipe)) = (stdin, child.stdin.take()) {
        // On its own thread: a tool that does not read cannot block us past the deadline. The
        // pipe is dropped when the write ends, so the tool sees end of input.
        let text = text.to_owned();
        std::thread::spawn(move || {
            let _ = pipe.write_all(text.as_bytes());
        });
    }
    // Each stream is read on its own thread, so a full stderr cannot stall stdout.
    let stdout = drain(child.stdout.take(), crate::CLIPBOARD_MAX_BYTES as u64 + 1);
    let stderr = drain(child.stderr.take(), 4096);
    let deadline = Instant::now() + timeout;
    let status = loop {
        let failure = match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(10));
                continue;
            }
            Ok(None) => format!("{program} did not finish within {} ms", timeout.as_millis()),
            Err(e) => format!("{program}: {e}"),
        };
        // The reader threads end by themselves once the killed child's pipes close.
        let _ = child.kill();
        let _ = child.wait();
        return Err(OsError::Failed(failure));
    };
    // Once the tool has exited, its output is waited for only briefly.
    let drained = Instant::now() + DRAIN_TIMEOUT;
    let rest = |bytes: mpsc::Receiver<Vec<u8>>| {
        bytes
            .recv_timeout(drained.saturating_duration_since(Instant::now()))
            .unwrap_or_default()
    };
    let (out, err) = (rest(stdout), rest(stderr));
    if !status.success() {
        let code = status
            .code()
            .map_or_else(|| "a signal".to_owned(), |c| c.to_string());
        let err = String::from_utf8_lossy(&err).trim().to_owned();
        return Err(OsError::Failed(format!(
            "{program} exited with {code}: {err}"
        )));
    }
    if out.len() > crate::CLIPBOARD_MAX_BYTES {
        return Err(OsError::Failed(format!(
            "more than {} bytes",
            crate::CLIPBOARD_MAX_BYTES
        )));
    }
    String::from_utf8(out)
        .map_err(|_| OsError::Failed(format!("{program} printed text that is not UTF-8")))
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn runs_with_stdin_and_reads_stdout() {
        assert_eq!(run("cat", &[], Some("hé"), &[]).unwrap(), "hé");
        assert_eq!(
            run("sh", &["-c", "printf %s \"$X\""], None, &[("X", "y")]).unwrap(),
            "y"
        );
    }

    #[test]
    fn a_failure_names_the_program_and_its_stderr() {
        let error = run("sh", &["-c", "echo nope >&2; exit 3"], None, &[]).unwrap_err();
        assert_eq!(error, OsError::Failed("sh exited with 3: nope".into()));
        let missing = run("h7-no-such-tool", &[], None, &[]).unwrap_err();
        assert!(matches!(missing, OsError::Unsupported(_)), "{missing:?}");
    }

    #[test]
    fn a_full_stderr_does_not_stall_stdout() {
        let script = "head -c 100000 /dev/zero >&2; printf ok";
        let started = Instant::now();
        assert_eq!(run("sh", &["-c", script], None, &[]).unwrap(), "ok");
        assert!(started.elapsed() < Duration::from_secs(4));
    }

    #[test]
    fn a_quiet_tool_reports_its_exit_code() {
        assert!(run_quiet("cat", &[], Some("x"), &[]).is_ok());
        let error = run_quiet("sh", &["-c", "exit 4"], None, &[]).unwrap_err();
        assert_eq!(error, OsError::Failed("sh exited with 4: ".into()));
    }

    #[test]
    fn a_tool_that_hangs_is_killed() {
        let started = Instant::now();
        let error =
            run_within("sleep", &["30"], None, &[], Duration::from_millis(200)).unwrap_err();
        assert!(
            matches!(error, OsError::Failed(ref m) if m.contains("did not finish")),
            "{error:?}"
        );
        assert!(started.elapsed() < Duration::from_secs(5));
    }
}
