//! A generic driver for agent CLIs that speak JSON lines on stdin and stdout.
//! It knows nothing about any particular CLI: a [`ProcessSpec`] says what to
//! run and how to translate lines in both directions.
//!
//! The child runs with piped stdio and `kill_on_drop`. Four tasks:
//!
//! - the stdout reader translates each line with `parse` and forwards the
//!   events;
//! - the stderr collector keeps the tail of stderr;
//! - the stdin writer writes the lines it is given, in order. It owns stdin,
//!   so a child that stops reading stdin blocks only this task;
//! - the driver handles commands, hands lines to the writer without ever
//!   waiting for a write, and waits for the child.
//!
//! `Shutdown`, or the command channel closing, closes stdin (once the lines
//! already queued are written) and kills the child if it has not exited
//! [`SHUTDOWN_GRACE`] later. The event receiver closing kills it at once.
//! Once the child has exited, the stdout events are all forwarded first, then
//! stderr as one `BackendError` if the exit code was not 0, then
//! `SessionExited`, and then the event channel closes.
//!
//! A backend may announce its session more than once; only the first
//! `SessionStarted` is forwarded as such, later announcements are forwarded
//! as `Raw` carrying the stdout line they came from.
//!
//! A stdout line longer than [`MAX_LINE_BYTES`] is skipped up to its newline
//! and reported as one `BackendError`.

use std::path::PathBuf;
use std::process::Stdio;
use std::time::Duration;

use anyhow::Context;
use h7_protocol::codec::MAX_LINE_BYTES;
use h7_protocol::event::AgentEvent;
use serde_json::Value;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::process::{Child, ChildStdin, Command};
use tokio::sync::mpsc::error::TrySendError;
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle;
use tokio::time::Instant;
use tracing::instrument::WithSubscriber;

use super::{BackendCommand, BackendHandle};

const CHANNEL_CAPACITY: usize = 256;
/// How long the child may take to exit after its stdin is closed.
const SHUTDOWN_GRACE: Duration = Duration::from_secs(2);
/// After the child exits, how long in total to wait on its stdout and stderr
/// pipes for more output or end of file (a grandchild may hold them open).
/// Time spent handing already-read stdout lines to a slow consumer does not
/// count.
const DRAIN_TIMEOUT: Duration = Duration::from_secs(2);
/// Stderr kept for the exit report; older output is dropped.
const STDERR_LIMIT: usize = 64 * 1024;

/// How to run one agent CLI and translate its lines.
pub struct ProcessSpec {
    /// Backend name, for logs and for `Raw` events.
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
    let (exited, exited_rx) = oneshot::channel();
    let stdout_spec = StdoutSpec {
        backend: spec.backend,
        parse: spec.parse,
        max_line: MAX_LINE_BYTES,
    };
    let stdout_task = tokio::spawn(
        read_stdout(stdout, stdout_spec, exited_rx, event_tx.clone()).with_current_subscriber(),
    );
    let stderr_task = tokio::spawn(read_capped(stderr));
    let (stdin_tx, stdin_rx) = mpsc::channel(CHANNEL_CAPACITY);
    let writer_task =
        tokio::spawn(write_stdin(stdin, stdin_rx, spec.backend).with_current_subscriber());
    let driver = Driver {
        backend: spec.backend,
        encode_user_message: spec.encode_user_message,
        encode_interrupt: spec.encode_interrupt,
        child,
        stdin: Some(stdin_tx),
        events: event_tx,
    };
    let tasks = Tasks {
        stdout: stdout_task,
        stderr: stderr_task,
        writer: writer_task,
        exited,
    };
    tokio::spawn(driver.run(command_rx, tasks).with_current_subscriber());
    Ok(BackendHandle { commands, events })
}

/// The tasks the driver owns, and the signal that tells the stdout reader
/// the child has exited.
struct Tasks {
    stdout: JoinHandle<()>,
    stderr: JoinHandle<String>,
    writer: JoinHandle<()>,
    exited: oneshot::Sender<()>,
}

struct Driver {
    backend: &'static str,
    encode_user_message: fn(&str) -> String,
    encode_interrupt: Option<fn() -> String>,
    child: Child,
    /// Lines for the stdin writer. `None` once stdin is being closed.
    stdin: Option<mpsc::Sender<String>>,
    events: mpsc::Sender<AgentEvent>,
}

impl Driver {
    async fn run(mut self, mut commands: mpsc::Receiver<BackendCommand>, tasks: Tasks) {
        let Tasks {
            stdout: mut stdout_task,
            stderr: mut stderr_task,
            writer: writer_task,
            exited,
        } = tasks;
        let mut commands_open = true;
        let mut kill_at: Option<Instant> = None;
        let status = loop {
            tokio::select! {
                status = self.child.wait() => break status,
                command = commands.recv(), if commands_open => match command {
                    Some(BackendCommand::UserMessage(text)) => {
                        let line = (self.encode_user_message)(&text);
                        self.write_line(line);
                    }
                    Some(BackendCommand::Interrupt) => match self.encode_interrupt {
                        Some(encode) => self.write_line(encode()),
                        None => self.kill(),
                    },
                    Some(BackendCommand::Shutdown) | None => {
                        if command.is_none() {
                            commands_open = false;
                        }
                        // The writer closes stdin once it has written the
                        // lines already queued: the child sees end of file.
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
                    writer_task.abort();
                    return;
                }
            }
        };
        // Lines still queued for an exited child cannot be delivered.
        writer_task.abort();
        self.stdin = None;
        let code = match status {
            Ok(status) => status.code(),
            Err(error) => {
                tracing::warn!(backend = self.backend, %error, "cannot wait for the backend");
                None
            }
        };
        tracing::info!(backend = self.backend, ?code, "backend process exited");

        // Everything the child printed comes before the exit report. The
        // stdout reader limits its own waiting on the pipe from now on, but
        // forwards what it has read however long the consumer takes; stderr
        // is drained alongside, so the pipe waits overlap.
        let _ = exited.send(());
        let drained = tokio::select! {
            (_, stderr) = async { tokio::join!(&mut stdout_task, drain(&mut stderr_task)) } => Some(stderr),
            () = self.events.closed() => None,
        };
        let Some(stderr) = drained else {
            // Nobody reads the events any more.
            stdout_task.abort();
            stderr_task.abort();
            return;
        };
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

    /// Queues `line` for the stdin writer, never waiting: a command that
    /// cannot be queued is dropped with a warning.
    fn write_line(&mut self, line: String) {
        let Some(stdin) = &self.stdin else {
            tracing::warn!(
                backend = self.backend,
                "stdin is closed; dropping a command"
            );
            return;
        };
        match stdin.try_send(line) {
            Ok(()) => {}
            Err(TrySendError::Full(_)) => tracing::warn!(
                backend = self.backend,
                "the backend is not reading its stdin; dropping a command"
            ),
            Err(TrySendError::Closed(_)) => {
                // The writer stopped after a failed write.
                tracing::warn!(
                    backend = self.backend,
                    "stdin is closed; dropping a command"
                );
                self.stdin = None;
            }
        }
    }

    fn kill(&mut self) {
        // Known limit: this kills only the direct child. A script shim's real
        // process (e.g. the program a `.cmd` runs through `cmd.exe`) or the
        // CLI's own subprocesses can outlive it. Planned fix: run the child
        // in a Windows job object / a Unix process group and kill that.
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
async fn drain<T>(task: &mut JoinHandle<T>) -> Option<T> {
    match tokio::time::timeout(DRAIN_TIMEOUT, &mut *task).await {
        Ok(result) => result.ok(),
        Err(_) => {
            task.abort();
            None
        }
    }
}

/// Writes each line and a newline to stdin until the sender is dropped, then
/// closes stdin by dropping it. Stops at the first failed write (the child is
/// going away; its exit is reported when it is reaped).
async fn write_stdin(
    mut stdin: ChildStdin,
    mut lines: mpsc::Receiver<String>,
    backend: &'static str,
) {
    while let Some(mut line) = lines.recv().await {
        line.push('\n');
        let written = async {
            stdin.write_all(line.as_bytes()).await?;
            stdin.flush().await
        };
        if let Err(error) = written.await {
            tracing::warn!(backend, %error, "cannot write to the backend");
            return;
        }
    }
}

struct StdoutSpec {
    backend: &'static str,
    parse: fn(&str) -> Vec<AgentEvent>,
    /// Longest line accepted, in bytes, without its newline.
    max_line: usize,
}

/// Parses every stdout line until end of file, until nobody reads the
/// events, or until the pipe has been waited on for [`DRAIN_TIMEOUT`] in
/// total after `exited` fires.
async fn read_stdout(
    stdout: impl AsyncRead + Unpin,
    spec: StdoutSpec,
    exited: oneshot::Receiver<()>,
    events: mpsc::Sender<AgentEvent>,
) {
    let mut pipe = Pipe {
        stream: stdout,
        exited: Some(exited),
        budget: DRAIN_TIMEOUT,
    };
    let mut lines = Lines {
        spec,
        events,
        line: Vec::new(),
        overlong: false,
        started: false,
    };
    let mut chunk = vec![0u8; 8192];
    loop {
        let n = match pipe.read(&mut chunk).await {
            Ok(0) => {
                // A last line without a newline still counts.
                lines.end_line().await;
                return;
            }
            Ok(n) => n,
            Err(error) => {
                tracing::warn!(
                    backend = lines.spec.backend,
                    %error,
                    "cannot read the backend's stdout"
                );
                return;
            }
        };
        let mut rest = &chunk[..n];
        while !rest.is_empty() {
            let newline = rest.iter().position(|&b| b == b'\n');
            let part = &rest[..newline.unwrap_or(rest.len())];
            rest = newline.map_or(&[][..], |i| &rest[i + 1..]);
            if !lines.push(part).await {
                return;
            }
            if newline.is_some() && !lines.end_line().await {
                return;
            }
        }
    }
}

/// A pipe whose reads, once `exited` fires, may wait `budget` in total.
struct Pipe<R> {
    stream: R,
    /// `None` once the child has exited.
    exited: Option<oneshot::Receiver<()>>,
    budget: Duration,
}

impl<R: AsyncRead + Unpin> Pipe<R> {
    async fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if let Some(exited) = &mut self.exited {
            let read = tokio::select! {
                biased;
                read = self.stream.read(buf) => Some(read),
                // A dropped sender also means the driver is done waiting.
                _ = exited => None,
            };
            match read {
                Some(read) => return read,
                // `read` is cancel safe: nothing was lost.
                None => self.exited = None,
            }
        }
        let start = Instant::now();
        tokio::select! {
            biased;
            read = self.stream.read(buf) => {
                self.budget = self.budget.saturating_sub(start.elapsed());
                read
            }
            () = tokio::time::sleep(self.budget) => Err(std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                "the pipe stayed open after the backend exited",
            )),
        }
    }
}

/// Splits stdout into lines and forwards their events.
struct Lines {
    spec: StdoutSpec,
    events: mpsc::Sender<AgentEvent>,
    line: Vec<u8>,
    /// True while skipping the rest of a line that exceeded `max_line`.
    overlong: bool,
    started: bool,
}

impl Lines {
    /// Adds `part` to the current line. False once nobody reads the events.
    async fn push(&mut self, part: &[u8]) -> bool {
        if self.overlong {
            return true;
        }
        if self.line.len() + part.len() <= self.spec.max_line {
            self.line.extend_from_slice(part);
            return true;
        }
        self.overlong = true;
        self.line = Vec::new();
        let message = format!(
            "{} produced an over-long stdout line (more than {} bytes); skipped it",
            self.spec.backend, self.spec.max_line
        );
        self.send(AgentEvent::BackendError { message }).await
    }

    /// Parses the current line and forwards its events. False once nobody
    /// reads the events.
    async fn end_line(&mut self) -> bool {
        if std::mem::take(&mut self.overlong) {
            return true;
        }
        let text = String::from_utf8_lossy(&self.line).into_owned();
        self.line.clear();
        let line = text.trim_end_matches(['\r', '\n']);
        if line.trim().is_empty() {
            return true;
        }
        for event in (self.spec.parse)(line) {
            let event = match event {
                AgentEvent::SessionStarted { .. } if self.started => AgentEvent::Raw {
                    backend: self.spec.backend.into(),
                    data: serde_json::from_str(line)
                        .unwrap_or_else(|_| Value::String(line.to_string())),
                },
                AgentEvent::SessionStarted { .. } => {
                    self.started = true;
                    event
                }
                event => event,
            };
            if !self.send(event).await {
                return false;
            }
        }
        true
    }

    async fn send(&self, event: AgentEvent) -> bool {
        self.events.send(event).await.is_ok()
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

    /// `{"ready":true}` (or the non-JSON `ready again`) is the session start;
    /// any other line is final text.
    fn parse(line: &str) -> Vec<AgentEvent> {
        if line == r#"{"ready":true}"# || line == "ready again" {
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
    async fn later_session_announcements_are_forwarded_as_raw() {
        let mut h = spawn_with(ProcessSpec {
            encode_user_message: |text| text.to_string(),
            ..spec(echo_lines(), &[])
        });
        send(&h, message(r#"{"ready":true}"#)).await;
        send(&h, message("ready again")).await;
        send(&h, message("after")).await;
        assert_eq!(next(&mut h).await, Some(started()));
        assert_eq!(
            next(&mut h).await,
            Some(AgentEvent::Raw {
                backend: "test".into(),
                data: serde_json::json!({"ready": true}),
            })
        );
        assert_eq!(
            next(&mut h).await,
            Some(AgentEvent::Raw {
                backend: "test".into(),
                data: serde_json::json!("ready again"),
            })
        );
        assert_eq!(next(&mut h).await, Some(text("after")));
    }

    #[tokio::test]
    async fn an_over_long_line_is_reported_and_skipped() {
        use tokio::io::AsyncWriteExt;

        let (mut w, r) = tokio::io::duplex(64);
        let (event_tx, mut events) = mpsc::channel(16);
        let (_exited_tx, exited) = tokio::sync::oneshot::channel();
        let stdout_spec = StdoutSpec {
            backend: "test",
            parse,
            max_line: 16,
        };
        let reader = tokio::spawn(read_stdout(r, stdout_spec, exited, event_tx));
        async fn recv(events: &mut mpsc::Receiver<AgentEvent>) -> Option<AgentEvent> {
            tokio::time::timeout(WAIT, events.recv())
                .await
                .expect("timed out waiting for an event")
        }
        w.write_all(b"short\n").await.unwrap();
        assert_eq!(recv(&mut events).await, Some(text("short")));
        // Reported as soon as the cap is passed, before any newline.
        w.write_all(&[b'x'; 100]).await.unwrap();
        let error = recv(&mut events).await;
        assert!(
            matches!(&error, Some(AgentEvent::BackendError { message }) if message.contains("over-long")),
            "{error:?}"
        );
        w.write_all(&[b'y'; 100]).await.unwrap();
        w.write_all(b"\nafter\nexactly 16 bytes\nlast")
            .await
            .unwrap();
        drop(w);
        assert_eq!(recv(&mut events).await, Some(text("after")));
        assert_eq!(recv(&mut events).await, Some(text("exactly 16 bytes")));
        assert_eq!(recv(&mut events).await, Some(text("last")));
        assert_eq!(recv(&mut events).await, None);
        reader.await.unwrap();
    }

    /// Lines the child printed before exiting all arrive, however long the
    /// consumer takes to read them.
    #[tokio::test]
    async fn trailing_output_waits_for_a_slow_consumer() {
        let mut h = spawn_with(ProcessSpec {
            encode_user_message: |text| text.to_string(),
            ..spec(echo_lines(), &[])
        });
        // More lines than the event channel holds, so the stdout reader is
        // blocked forwarding when the child exits.
        send(&h, message("burst 400")).await;
        tokio::time::sleep(DRAIN_TIMEOUT + Duration::from_secs(1)).await;
        let mut expected = vec![started(), text("burst 400")];
        expected.extend((0..400).map(|i| text(&format!("line {i}"))));
        expected.push(AgentEvent::SessionExited { code: Some(0) });
        assert_eq!(rest(&mut h).await, expected);
    }

    /// Spawns `echo_lines`, makes it stop reading stdin, then queues enough
    /// data to fill the stdin pipe several times over.
    async fn spawn_deaf(beat: &Path) -> BackendHandle {
        let mut h = spawn_with(ProcessSpec {
            encode_user_message: |text| text.to_string(),
            ..spec(echo_lines(), &[beat.display().to_string()])
        });
        send(&h, message("deaf")).await;
        assert_eq!(next(&mut h).await, Some(started()));
        assert_eq!(next(&mut h).await, Some(text("deaf")));
        let big = "x".repeat(1024 * 1024);
        for _ in 0..4 {
            send(&h, message(&big)).await;
        }
        // Let the driver start writing into the full pipe.
        tokio::time::sleep(Duration::from_millis(300)).await;
        h
    }

    #[tokio::test]
    async fn dropping_the_handle_kills_a_child_that_stopped_reading_stdin() {
        let dir = tempfile::tempdir().unwrap();
        let beat = dir.path().join("beat");
        let h = spawn_deaf(&beat).await;
        drop(h);
        assert_dies(&beat).await;
    }

    #[tokio::test]
    async fn shutdown_ends_a_child_that_stopped_reading_stdin() {
        let dir = tempfile::tempdir().unwrap();
        let beat = dir.path().join("beat");
        let mut h = spawn_deaf(&beat).await;
        let start = Instant::now();
        send(&h, BackendCommand::Shutdown).await;
        let exit = tokio::time::timeout(SHUTDOWN_GRACE + Duration::from_secs(3), async {
            loop {
                match h.events.recv().await {
                    Some(AgentEvent::SessionExited { code }) => break code,
                    Some(_) => {}
                    None => panic!("the stream ended without SessionExited"),
                }
            }
        })
        .await
        .unwrap_or_else(|_| panic!("no SessionExited after {:?}", start.elapsed()));
        assert_ne!(exit, Some(0));
        assert_eq!(next(&mut h).await, None);
        assert_dies(&beat).await;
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
