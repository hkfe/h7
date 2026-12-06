//! A generic driver for agent CLIs that speak JSON lines on stdin and stdout.
//! It knows nothing about any particular CLI: a [`ProcessSpec`] says what to
//! run and how to translate lines in both directions.
//!
//! The child runs with piped stdio and `kill_on_drop`. One task reads stdout,
//! translating each line with `parse`; another collects stderr; the driver
//! task writes commands to stdin and waits for the child. `Shutdown`, or the
//! command channel closing, closes stdin and kills the child if it has not
//! exited [`SHUTDOWN_GRACE`] later. The event receiver closing kills it at
//! once. Once the child has exited, the stdout events are all forwarded
//! first, then stderr as one `BackendError` if the exit code was not 0, then
//! `SessionExited`, and then the event channel closes.
//!
//! Only the first `SessionStarted` is forwarded: some CLIs (Claude Code)
//! announce the session again on every turn.

use std::path::PathBuf;
use std::process::Stdio;
use std::time::Duration;

use anyhow::Context;
use h7_protocol::event::AgentEvent;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, Command};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio::time::Instant;
use tracing::instrument::WithSubscriber;

use super::{BackendCommand, BackendHandle};

const CHANNEL_CAPACITY: usize = 256;
/// How long the child may take to exit after its stdin is closed.
const SHUTDOWN_GRACE: Duration = Duration::from_secs(2);
/// How long to wait for stdout and stderr to reach end of file after the
/// child exits (a grandchild may hold them open).
const DRAIN_TIMEOUT: Duration = Duration::from_secs(2);
/// Stderr kept for the exit report; older output is dropped.
const STDERR_LIMIT: usize = 64 * 1024;

/// How to run one agent CLI and translate its lines.
pub struct ProcessSpec {
    /// Backend name, for logs.
    pub backend: &'static str,
    pub program: PathBuf,
    pub args: Vec<String>,
    pub cwd: PathBuf,
    /// Maps one stdout line (without its line ending) to events.
    pub parse: fn(&str) -> Vec<AgentEvent>,
    /// One stdin line, no trailing newline.
    pub encode_user_message: fn(&str) -> String,
    /// One stdin line that interrupts the running turn. `None`: kill the process instead.
    pub encode_interrupt: Option<fn() -> String>,
}

/// Starts the child and the tasks that drive it. Must be called within a
/// tokio runtime.
pub fn spawn_json_lines(spec: ProcessSpec) -> anyhow::Result<BackendHandle> {
    // On Windows, std runs `.bat`/`.cmd` programs through `cmd.exe /c` with
    // arguments escaped for cmd, and refuses arguments it cannot escape.
    let mut child = Command::new(&spec.program)
        .args(&spec.args)
        .current_dir(&spec.cwd)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .with_context(|| format!("start {} ({})", spec.backend, spec.program.display()))?;
    let (Some(stdin), Some(stdout), Some(stderr)) =
        (child.stdin.take(), child.stdout.take(), child.stderr.take())
    else {
        anyhow::bail!("{}: child stdio was not piped", spec.backend);
    };
    tracing::info!(
        backend = spec.backend,
        pid = child.id(),
        "backend process started"
    );

    let (commands, command_rx) = mpsc::channel(CHANNEL_CAPACITY);
    let (event_tx, events) = mpsc::channel(CHANNEL_CAPACITY);
    let stdout_task =
        tokio::spawn(read_stdout(stdout, spec.parse, event_tx.clone()).with_current_subscriber());
    let stderr_task = tokio::spawn(read_capped(stderr));
    let driver = Driver {
        backend: spec.backend,
        encode_user_message: spec.encode_user_message,
        encode_interrupt: spec.encode_interrupt,
        child,
        stdin: Some(stdin),
        events: event_tx,
    };
    tokio::spawn(
        driver
            .run(command_rx, stdout_task, stderr_task)
            .with_current_subscriber(),
    );
    Ok(BackendHandle { commands, events })
}

struct Driver {
    backend: &'static str,
    encode_user_message: fn(&str) -> String,
    encode_interrupt: Option<fn() -> String>,
    child: Child,
    /// `None` once closed.
    stdin: Option<ChildStdin>,
    events: mpsc::Sender<AgentEvent>,
}

impl Driver {
    async fn run(
        mut self,
        mut commands: mpsc::Receiver<BackendCommand>,
        stdout_task: JoinHandle<()>,
        stderr_task: JoinHandle<String>,
    ) {
        let mut commands_open = true;
        let mut kill_at: Option<Instant> = None;
        let status = loop {
            tokio::select! {
                status = self.child.wait() => break status,
                command = commands.recv(), if commands_open => match command {
                    Some(BackendCommand::UserMessage(text)) => {
                        let line = (self.encode_user_message)(&text);
                        self.write_line(line).await;
                    }
                    Some(BackendCommand::Interrupt) => match self.encode_interrupt {
                        Some(encode) => self.write_line(encode()).await,
                        None => self.kill(),
                    },
                    Some(BackendCommand::Shutdown) | None => {
                        if command.is_none() {
                            commands_open = false;
                        }
                        // Dropping stdin closes it: the child sees end of file.
                        self.stdin = None;
                        kill_at.get_or_insert(Instant::now() + SHUTDOWN_GRACE);
                    }
                },
                () = sleep_until(kill_at), if kill_at.is_some() => {
                    tracing::warn!(backend = self.backend, "backend did not exit after its stdin closed; killing it");
                    kill_at = None;
                    self.kill();
                }
                () = self.events.closed() => {
                    // Nobody reads the events any more: nothing to keep it for.
                    self.kill();
                    let _ = self.child.wait().await;
                    stdout_task.abort();
                    stderr_task.abort();
                    return;
                }
            }
        };
        let code = match status {
            Ok(status) => status.code(),
            Err(error) => {
                tracing::warn!(backend = self.backend, %error, "cannot wait for the backend");
                None
            }
        };
        tracing::info!(backend = self.backend, ?code, "backend process exited");

        // Everything the child printed comes before the exit report.
        // Drained together, so the wait stays within one `DRAIN_TIMEOUT`.
        let ((), stderr) = tokio::join!(
            async {
                drain(stdout_task).await;
            },
            drain(stderr_task)
        );
        let stderr = stderr.unwrap_or_default();
        let stderr = stderr.trim();
        if code != Some(0) && !stderr.is_empty() {
            let _ = self
                .events
                .send(AgentEvent::BackendError {
                    message: stderr.to_string(),
                })
                .await;
        }
        let _ = self.events.send(AgentEvent::SessionExited { code }).await;
    }

    /// Writes `line` and a newline to stdin. A failure (the child is going
    /// away) closes stdin; the exit is reported when the child is reaped.
    async fn write_line(&mut self, mut line: String) {
        let Some(stdin) = &mut self.stdin else {
            tracing::warn!(
                backend = self.backend,
                "stdin is closed; dropping a command"
            );
            return;
        };
        line.push('\n');
        let written = async {
            stdin.write_all(line.as_bytes()).await?;
            stdin.flush().await
        };
        if let Err(error) = written.await {
            tracing::warn!(backend = self.backend, %error, "cannot write to the backend");
            self.stdin = None;
        }
    }

    fn kill(&mut self) {
        if let Err(error) = self.child.start_kill() {
            // Already exited: `wait` will report it.
            tracing::debug!(backend = self.backend, %error, "kill failed");
        }
    }
}

async fn sleep_until(deadline: Option<Instant>) {
    match deadline {
        Some(deadline) => tokio::time::sleep_until(deadline).await,
        None => std::future::pending().await,
    }
}

/// Waits up to [`DRAIN_TIMEOUT`] for `task`; aborts it if it takes longer.
async fn drain<T>(mut task: JoinHandle<T>) -> Option<T> {
    match tokio::time::timeout(DRAIN_TIMEOUT, &mut task).await {
        Ok(result) => result.ok(),
        Err(_) => {
            task.abort();
            None
        }
    }
}

/// Parses every stdout line until end of file or until nobody reads the events.
async fn read_stdout(
    stdout: impl AsyncRead + Unpin,
    parse: fn(&str) -> Vec<AgentEvent>,
    events: mpsc::Sender<AgentEvent>,
) {
    let mut reader = BufReader::new(stdout);
    let mut buf = Vec::new();
    let mut started = false;
    loop {
        buf.clear();
        match reader.read_until(b'\n', &mut buf).await {
            Ok(0) => return,
            Ok(_) => {}
            Err(error) => {
                tracing::warn!(%error, "cannot read the backend's stdout");
                return;
            }
        }
        let line = String::from_utf8_lossy(&buf);
        let line = line.trim_end_matches(['\r', '\n']);
        if line.trim().is_empty() {
            continue;
        }
        for event in parse(line) {
            if matches!(event, AgentEvent::SessionStarted { .. }) {
                if started {
                    continue;
                }
                started = true;
            }
            if events.send(event).await.is_err() {
                return;
            }
        }
    }
}

/// Reads to end of file, keeping the last [`STDERR_LIMIT`] bytes.
async fn read_capped(mut stream: impl AsyncRead + Unpin) -> String {
    let mut kept = Vec::new();
    let mut chunk = [0u8; 8192];
    loop {
        match stream.read(&mut chunk).await {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                kept.extend_from_slice(&chunk[..n]);
                if kept.len() > STDERR_LIMIT {
                    kept.drain(..kept.len() - STDERR_LIMIT);
                }
            }
        }
    }
    String::from_utf8_lossy(&kept).into_owned()
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::sync::OnceLock;
    use std::time::{Duration, Instant};

    use super::*;
    use crate::backend::BackendCommand;

    const WAIT: Duration = Duration::from_secs(10);

    /// The `echo_lines` example, built once per test run.
    fn echo_lines() -> &'static Path {
        static EXE: OnceLock<PathBuf> = OnceLock::new();
        EXE.get_or_init(|| {
            let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".into());
            let status = std::process::Command::new(cargo)
                .args([
                    "build",
                    "--quiet",
                    "-p",
                    "h7-server",
                    "--example",
                    "echo_lines",
                ])
                .current_dir(env!("CARGO_MANIFEST_DIR"))
                .status()
                .expect("run cargo build");
            assert!(status.success(), "building echo_lines failed");
            // The test binary is <target>/debug/deps/<name>; examples live in
            // <target>/debug/examples. This also holds with CARGO_TARGET_DIR.
            let exe = std::env::current_exe().unwrap();
            let profile_dir = exe.parent().unwrap().parent().unwrap();
            let path = profile_dir
                .join("examples")
                .join(format!("echo_lines{}", std::env::consts::EXE_SUFFIX));
            assert!(path.exists(), "{} missing", path.display());
            path
        })
    }

    /// `{"ready":true}` is the session start; any other line is final text.
    fn parse(line: &str) -> Vec<AgentEvent> {
        if line == r#"{"ready":true}"# {
            vec![AgentEvent::SessionStarted {
                backend: "test".into(),
                model: None,
                backend_session_id: None,
            }]
        } else {
            vec![text(line)]
        }
    }

    fn text(text: &str) -> AgentEvent {
        AgentEvent::AssistantText {
            text: text.into(),
            partial: false,
        }
    }

    fn started() -> AgentEvent {
        AgentEvent::SessionStarted {
            backend: "test".into(),
            model: None,
            backend_session_id: None,
        }
    }

    fn spec(program: &Path, args: &[String]) -> ProcessSpec {
        ProcessSpec {
            backend: "test",
            program: program.to_path_buf(),
            args: args.to_vec(),
            cwd: std::env::temp_dir(),
            parse,
            encode_user_message: |text| format!("msg {text}"),
            encode_interrupt: Some(|| "interrupt".to_string()),
        }
    }

    /// Spawns `echo_lines` and checks the ready line arrives first.
    fn spawn_with(spec: ProcessSpec) -> BackendHandle {
        spawn_json_lines(spec).unwrap()
    }

    async fn spawn_echo() -> BackendHandle {
        let mut handle = spawn_with(spec(echo_lines(), &[]));
        assert_eq!(next(&mut handle).await, Some(started()));
        handle
    }

    async fn next(handle: &mut BackendHandle) -> Option<AgentEvent> {
        tokio::time::timeout(WAIT, handle.events.recv())
            .await
            .expect("timed out waiting for an event")
    }

    /// Every remaining event, until the channel closes.
    async fn rest(handle: &mut BackendHandle) -> Vec<AgentEvent> {
        let mut events = Vec::new();
        while let Some(event) = next(handle).await {
            events.push(event);
        }
        events
    }

    async fn send(handle: &BackendHandle, command: BackendCommand) {
        handle.commands.send(command).await.unwrap();
    }

    fn message(text: &str) -> BackendCommand {
        BackendCommand::UserMessage(text.into())
    }

    #[tokio::test]
    async fn stdout_lines_become_events_and_messages_reach_stdin() {
        let mut h = spawn_echo().await;
        send(&h, message("hello")).await;
        assert_eq!(next(&mut h).await, Some(text("msg hello")));
        send(&h, message("again")).await;
        assert_eq!(next(&mut h).await, Some(text("msg again")));
    }

    #[tokio::test]
    async fn quit_ends_the_stream_with_the_exit_code() {
        let mut h = spawn_with(ProcessSpec {
            encode_user_message: |text| text.to_string(),
            ..spec(echo_lines(), &[])
        });
        send(&h, message("quit")).await;
        assert_eq!(
            rest(&mut h).await,
            vec![
                started(),
                text("quit"),
                AgentEvent::SessionExited { code: Some(3) }
            ]
        );
    }

    #[tokio::test]
    async fn only_the_first_session_started_is_forwarded() {
        let mut h = spawn_with(ProcessSpec {
            encode_user_message: |text| text.to_string(),
            ..spec(echo_lines(), &[])
        });
        send(&h, message(r#"{"ready":true}"#)).await;
        send(&h, message("after")).await;
        assert_eq!(next(&mut h).await, Some(started()));
        assert_eq!(next(&mut h).await, Some(text("after")));
    }

    #[tokio::test]
    async fn shutdown_closes_stdin() {
        let mut h = spawn_echo().await;
        send(&h, BackendCommand::Shutdown).await;
        assert_eq!(
            rest(&mut h).await,
            vec![AgentEvent::SessionExited { code: Some(0) }]
        );
    }

    #[tokio::test]
    async fn shutdown_kills_a_process_that_does_not_exit_within_2_s() {
        let mut h = spawn_with(ProcessSpec {
            encode_user_message: |text| text.to_string(),
            ..spec(echo_lines(), &[])
        });
        send(&h, message("linger")).await;
        let start = Instant::now();
        send(&h, BackendCommand::Shutdown).await;
        let events = rest(&mut h).await;
        let elapsed = start.elapsed();
        assert!(elapsed >= Duration::from_millis(1900), "{elapsed:?}");
        assert!(elapsed < Duration::from_secs(8), "{elapsed:?}");
        assert_eq!(events[..2], [started(), text("linger")]);
        let exit = events.last().unwrap();
        assert!(
            matches!(exit, AgentEvent::SessionExited { code } if *code != Some(0)),
            "{events:?}"
        );
    }

    #[tokio::test]
    async fn stderr_is_forwarded_when_the_exit_code_is_not_zero() {
        let mut h = spawn_with(ProcessSpec {
            encode_user_message: |text| text.to_string(),
            ..spec(echo_lines(), &[])
        });
        send(&h, message("stderr boom")).await;
        send(&h, message("quit")).await;
        let events = rest(&mut h).await;
        let n = events.len();
        assert!(
            matches!(&events[n - 2], AgentEvent::BackendError { message } if message.contains("boom")),
            "{events:?}"
        );
        assert_eq!(events[n - 1], AgentEvent::SessionExited { code: Some(3) });
    }

    #[tokio::test]
    async fn stderr_is_dropped_when_the_exit_code_is_zero() {
        let mut h = spawn_with(ProcessSpec {
            encode_user_message: |text| text.to_string(),
            ..spec(echo_lines(), &[])
        });
        send(&h, message("stderr quiet")).await;
        send(&h, BackendCommand::Shutdown).await;
        assert_eq!(
            rest(&mut h).await,
            vec![
                started(),
                text("stderr quiet"),
                AgentEvent::SessionExited { code: Some(0) }
            ]
        );
    }

    #[tokio::test]
    async fn interrupt_writes_the_encoded_line() {
        let mut h = spawn_echo().await;
        send(&h, BackendCommand::Interrupt).await;
        assert_eq!(next(&mut h).await, Some(text("interrupt")));
    }

    #[tokio::test]
    async fn interrupt_without_an_encoding_kills_the_process() {
        let mut h = spawn_with(ProcessSpec {
            encode_interrupt: None,
            ..spec(echo_lines(), &[])
        });
        assert_eq!(next(&mut h).await, Some(started()));
        let start = Instant::now();
        send(&h, BackendCommand::Interrupt).await;
        let events = rest(&mut h).await;
        assert!(
            start.elapsed() < Duration::from_secs(2),
            "{:?}",
            start.elapsed()
        );
        assert!(
            matches!(events.as_slice(), [AgentEvent::SessionExited { code }] if *code != Some(0)),
            "{events:?}"
        );
    }

    #[test]
    fn a_missing_program_fails_to_spawn() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let _guard = runtime.enter();
        let missing = std::env::temp_dir().join("h7-no-such-program");
        assert!(spawn_json_lines(spec(&missing, &[])).is_err());
    }

    /// Size of the heartbeat file `echo_lines` writes while alive.
    fn heartbeat(path: &Path) -> u64 {
        std::fs::metadata(path).map_or(0, |m| m.len())
    }

    /// Waits until the heartbeat file stops growing; fails after `WAIT`.
    async fn assert_dies(path: &Path) {
        let deadline = Instant::now() + WAIT;
        loop {
            let before = heartbeat(path);
            tokio::time::sleep(Duration::from_millis(300)).await;
            if heartbeat(path) == before {
                return;
            }
            assert!(Instant::now() < deadline, "the child is still running");
        }
    }

    async fn spawn_lingering(beat: &Path) -> BackendHandle {
        let mut h = spawn_with(ProcessSpec {
            encode_user_message: |text| text.to_string(),
            ..spec(echo_lines(), &[beat.display().to_string()])
        });
        send(&h, message("linger")).await;
        assert_eq!(next(&mut h).await, Some(started()));
        assert_eq!(next(&mut h).await, Some(text("linger")));
        assert!(heartbeat(beat) > 0);
        h
    }

    #[tokio::test]
    async fn dropping_the_handle_kills_the_child() {
        let dir = tempfile::tempdir().unwrap();
        let beat = dir.path().join("beat");
        let h = spawn_lingering(&beat).await;
        drop(h);
        assert_dies(&beat).await;
    }

    #[tokio::test]
    async fn dropping_the_event_receiver_kills_the_child() {
        let dir = tempfile::tempdir().unwrap();
        let beat = dir.path().join("beat");
        let BackendHandle { commands, events } = spawn_lingering(&beat).await;
        drop(events);
        let start = Instant::now();
        assert_dies(&beat).await;
        // Killed at once, not after the shutdown grace period.
        assert!(
            start.elapsed() < Duration::from_secs(2),
            "{:?}",
            start.elapsed()
        );
        drop(commands);
    }

    /// A script shim (`.cmd` on Windows, a shell script elsewhere) runs like a program.
    #[tokio::test]
    async fn a_script_shim_can_be_spawned() {
        let dir = tempfile::tempdir().unwrap();
        let exe = echo_lines().display().to_string();
        #[cfg(windows)]
        let script = {
            let path = dir.path().join("shim test.cmd");
            std::fs::write(&path, format!("@\"{exe}\" %*\r\n")).unwrap();
            path
        };
        #[cfg(unix)]
        let script = {
            use std::os::unix::fs::PermissionsExt;
            let path = dir.path().join("shim test.sh");
            std::fs::write(&path, format!("#!/bin/sh\nexec '{exe}' \"$@\"\n")).unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
            path
        };
        let beat = dir.path().join("beat file");
        let mut h = spawn_with(spec(&script, &[beat.display().to_string()]));
        assert_eq!(next(&mut h).await, Some(started()));
        send(&h, message("through the shim")).await;
        assert_eq!(next(&mut h).await, Some(text("msg through the shim")));
        assert!(heartbeat(&beat) > 0, "the argument was not passed through");
        send(&h, BackendCommand::Shutdown).await;
        assert_eq!(
            rest(&mut h).await,
            vec![AgentEvent::SessionExited { code: Some(0) }]
        );
    }
}
