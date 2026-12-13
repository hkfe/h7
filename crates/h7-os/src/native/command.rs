//! Runs a short-lived system tool: arguments as argv (never a shell), optional stdin, stdout as
//! text, killed after 5 s. A tool that is not installed is `Unsupported`.

use std::io::{Read, Write};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use crate::OsError;

pub(crate) const TOOL_TIMEOUT: Duration = Duration::from_secs(5);
/// How long the output is still read after the tool exits (a forked daemon may hold the pipes).
const DRAIN_TIMEOUT: Duration = Duration::from_millis(500);

pub(crate) fn run(
    program: &str,
    args: &[&str],
    stdin: Option<&str>,
    env: &[(&str, &str)],
) -> Result<String, OsError> {
    run_within(program, args, stdin, env, TOOL_TIMEOUT)
}

pub(crate) fn run_within(
    program: &str,
    args: &[&str],
    stdin: Option<&str>,
    env: &[(&str, &str)],
    timeout: Duration,
) -> Result<String, OsError> {
    let mut child = Command::new(program)
        .args(args)
        .envs(env.iter().copied())
        .stdin(if stdin.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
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
    // A tool may fork a daemon that keeps our pipes open (xclip does): the output is read on a
    // thread, and once the tool itself has exited it is waited for only briefly.
    let mut stdout = child.stdout.take();
    let mut stderr = child.stderr.take();
    let (done, output) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut out = Vec::new();
        let mut err = Vec::new();
        if let Some(pipe) = stdout.as_mut() {
            let _ = pipe
                .take(crate::CLIPBOARD_MAX_BYTES as u64 + 1)
                .read_to_end(&mut out);
        }
        if let Some(pipe) = stderr.as_mut() {
            let _ = pipe.take(4096).read_to_end(&mut err);
        }
        let _ = done.send((out, err));
    });
    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(10)),
            Ok(None) => {
                let _ = child.kill();
                let _ = child.wait();
                // The reader thread ends by itself once the killed child's pipes close.
                return Err(OsError::Failed(format!(
                    "{program} did not finish within {} ms",
                    timeout.as_millis()
                )));
            }
            Err(e) => return Err(OsError::Failed(format!("{program}: {e}"))),
        }
    };
    let (out, err) = output.recv_timeout(DRAIN_TIMEOUT).unwrap_or_default();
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
