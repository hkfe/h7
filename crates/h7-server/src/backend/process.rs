//! A generic driver for agent CLIs that speak JSON lines on stdin and stdout.
//! It knows nothing about any particular CLI: a [`ProcessSpec`] says what to
//! run, and its [`LineCodec`] translates lines in both directions. A codec may
//! keep state; [`StatelessCodec`] wraps plain functions.
//!
//! The child runs with piped stdio and `kill_on_drop`, at the root of a
//! [`ProcessTree`]: every kill below reaches its descendants too. Four tasks:
//!
//! - the stdout reader hands each line to the codec and forwards the events
//!   it returns;
//! - the stderr collector keeps the tail of stderr;
//! - the stdin writer writes the lines it is given, in order. It owns stdin,
//!   so a child that stops reading stdin blocks only this task;
//! - the driver calls the codec for `start` and for each command, hands the
//!   lines that come out to the writer without ever waiting for a write, and
//!   waits for the child.
//!
//! The codec sits behind one lock, shared by the reader and the driver. The
//! lock is held for a single codec call and never across an `.await`, so
//! calls never overlap and a codec must not block. Events returned by a
//! command (or by `start`) are queued by the driver and sent as soon as the
//! event channel has room; they are not ordered against events the reader
//! forwards.
//!
//! What the codec returns for a stdout line is applied replies first: lines to
//! write, and a request to stop, go to the driver over their own channel
//! before the reader forwards the events, so a slow event consumer never
//! delays a reply. A stop does what `Shutdown` does. When the driver's loop
//! ends it closes that channel, releasing a reader blocked on a reply.
//!
//! `Shutdown`, a stop from the codec, or the command channel closing, closes
//! stdin (once the lines already queued are written) and kills the child if
//! it has not exited the spec's `shutdown_grace` later. The event receiver
//! closing kills it at once. Once the child has exited, the stdout events are
//! all forwarded first, then stderr as one `BackendError` if the exit code
//! was not 0, then `SessionExited`, and then the event channel closes.
//!
//! A backend may announce its session more than once; only the first
//! `SessionStarted` is forwarded as such, later announcements are forwarded
//! as `Raw` carrying the stdout line they came from.
//!
//! A stdout line longer than [`STDOUT_LINE_LIMIT`] (half of the protocol's
//! [`MAX_LINE_BYTES`]) is skipped up to its newline and reported as one
//! `BackendError`.
//!
//! A command that cannot be queued because the stdin queue is full means the
//! child has stopped reading its input (the queue and the OS pipe are both
//! full). The driver then reports one `BackendError` saying the command was
//! not delivered and kills the child at once; the stream ends as for any exit.
//! Later commands are dropped with a warning only.

use std::collections::VecDeque;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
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

use super::tree::ProcessTree;
use super::{AgentCommand, BackendHandle};

const CHANNEL_CAPACITY: usize = 256;
/// How long a child may take to exit after its stdin is closed, unless its
/// spec says otherwise.
pub const DEFAULT_SHUTDOWN_GRACE: Duration = Duration::from_secs(2);
/// After the child exits, how long in total to wait on its stdout and stderr
/// pipes for more output or end of file (a grandchild may hold them open).
/// Time spent handing already-read stdout lines to a slow consumer does not
/// count.
const DRAIN_TIMEOUT: Duration = Duration::from_secs(2);
/// Stderr kept for the exit report; older output is dropped.
const STDERR_LIMIT: usize = 64 * 1024;
/// Longest stdout line accepted, in bytes. A backend line reaches clients
/// wrapped in an event envelope and JSON-RPC framing, possibly escaped as a
/// JSON string (in a `Raw` event), and the result must still fit the
/// client's frame limit, [`MAX_LINE_BYTES`]; half of it leaves that room.
const STDOUT_LINE_LIMIT: usize = MAX_LINE_BYTES / 2;

/// What a codec wants done after one call.
#[derive(Debug, Default, PartialEq)]
pub struct CodecOutput {
    /// Forwarded to the session, in order.
    pub events: Vec<AgentEvent>,
    /// Written to the child's stdin, in order. No trailing newline.
    pub lines: Vec<String>,
    /// End the session as `AgentCommand::Shutdown` does: close stdin once
    /// `lines` are written, kill after the spec's grace.
    pub stop: bool,
}

impl CodecOutput {
    pub fn event(event: AgentEvent) -> Self {
        Self {
            events: vec![event],
            ..Self::default()
        }
    }

    pub fn line(line: String) -> Self {
        Self {
            lines: vec![line],
            ..Self::default()
        }
    }
}

/// Translates between one agent CLI's lines and H7. One codec per child; it
/// may keep state. Calls never overlap (the driver holds a lock around each),
/// must not block, and must not rely on the order in which events returned by
/// `on_stdout` and events returned by the command methods reach the session.
pub trait LineCodec: Send + 'static {
    /// Called once, right after the child is spawned.
    fn start(&mut self) -> CodecOutput {
        CodecOutput::default()
    }
    /// One stdout line, without its line ending, never blank.
    fn on_stdout(&mut self, line: &str) -> CodecOutput;
    fn user_message(&mut self, text: &str) -> CodecOutput;
    /// `None`: this CLI has no interrupt; the driver kills the process tree.
    fn interrupt(&mut self) -> Option<CodecOutput>;
    /// The answer to `ApprovalRequested { id, .. }`.
    fn approval(&mut self, _id: &str, _approved: bool) -> CodecOutput {
        CodecOutput::default()
    }
    /// Switches the model. `None`: this CLI cannot; the driver drops the switch (logged).
    fn set_model(&mut self, _model: &str) -> Option<CodecOutput> {
        None
    }
    /// Switches the permission mode. `None`: this CLI cannot; the driver drops the switch (logged).
    fn set_mode(&mut self, _mode: &str) -> Option<CodecOutput> {
        None
    }
}

/// A codec made of pure functions.
#[derive(Clone, Copy)]
pub struct StatelessCodec {
    /// Maps one stdout line (without its line ending) to events.
    pub parse: fn(&str) -> Vec<AgentEvent>,
    /// One stdin line, no trailing newline.
    pub encode_user_message: fn(&str) -> String,
    /// One stdin line that interrupts the running turn. `None`: kill the process instead.
    pub encode_interrupt: Option<fn() -> String>,
    /// One stdin line that answers approval `id` (allowed if the flag is
    /// true). `None`: the backend never asks, and answers are dropped.
    pub encode_approval: Option<fn(&str, bool) -> String>,
    /// One stdin line that switches the model. `None`: switches are dropped.
    pub encode_set_model: Option<fn(&str) -> String>,
    /// One stdin line that switches the mode. `None`: switches are dropped.
    pub encode_set_mode: Option<fn(&str) -> String>,
}

impl LineCodec for StatelessCodec {
    fn on_stdout(&mut self, line: &str) -> CodecOutput {
        CodecOutput {
            events: (self.parse)(line),
            ..CodecOutput::default()
        }
    }

    fn user_message(&mut self, text: &str) -> CodecOutput {
        CodecOutput::line((self.encode_user_message)(text))
    }

    fn interrupt(&mut self) -> Option<CodecOutput> {
        self.encode_interrupt
            .map(|encode| CodecOutput::line(encode()))
    }

    fn approval(&mut self, id: &str, approved: bool) -> CodecOutput {
        match self.encode_approval {
            Some(encode) => CodecOutput::line(encode(id, approved)),
            None => {
                tracing::debug!(approval_id = %id, approved, "this backend takes no approval answers; ignored");
                CodecOutput::default()
            }
        }
    }

    fn set_model(&mut self, model: &str) -> Option<CodecOutput> {
        self.encode_set_model
            .map(|encode| CodecOutput::line(encode(model)))
    }

    fn set_mode(&mut self, mode: &str) -> Option<CodecOutput> {
        self.encode_set_mode
            .map(|encode| CodecOutput::line(encode(mode)))
    }
}

/// How to run one agent CLI and translate its lines.
pub struct ProcessSpec {
    /// Backend name, for logs and for `Raw` events.
    pub backend: &'static str,
    pub program: PathBuf,
    pub args: Vec<String>,
    pub cwd: PathBuf,
    pub codec: Box<dyn LineCodec>,
    /// How long the child may take to exit after its stdin is closed.
    pub shutdown_grace: Duration,
}

/// How much of a line that is not JSON is quoted in the `BackendError` for
/// it. A line can be megabytes long, and JSON escaping can make it several
/// times longer still (six bytes for a control byte), past what one protocol
/// frame may carry.
const UNPARSEABLE_ECHO_LIMIT: usize = 1024;

/// The start of `line`: at most `UNPARSEABLE_ECHO_LIMIT` bytes, cut between
/// characters.
fn echo_prefix(line: &str) -> &str {
    let mut end = line.len().min(UNPARSEABLE_ECHO_LIMIT);
    while !line.is_char_boundary(end) {
        end -= 1;
    }
    &line[..end]
}

/// The `BackendError` for a stdout line of `backend` that is not JSON.
pub(super) fn unparseable_line(backend: &str, error: &serde_json::Error, line: &str) -> AgentEvent {
    let shown = echo_prefix(line);
    let message = if shown.len() == line.len() {
        format!("unparseable {backend} output ({error}): {line}")
    } else {
        format!(
            "unparseable {backend} output ({error}): {shown}... ({} bytes in all)",
            line.len()
        )
    };
    AgentEvent::BackendError { message }
}

/// Starts the child and the tasks that drive it. Must be called within a
/// tokio runtime.
pub fn spawn_json_lines(spec: ProcessSpec) -> anyhow::Result<BackendHandle> {
    // On Windows, std runs `.bat`/`.cmd` programs through `cmd.exe /c` with
    // arguments escaped for cmd, and refuses arguments it cannot escape.
    let mut command = Command::new(&spec.program);
    command
        .args(&spec.args)
        .current_dir(&spec.cwd)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    ProcessTree::prepare(&mut command);
    let mut child = command
        .spawn()
        .with_context(|| format!("start {} ({})", spec.backend, spec.program.display()))?;
    let tree = ProcessTree::attach(&child, spec.backend);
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
    let (stdout_exited, stdout_exited_rx) = oneshot::channel();
    let (stderr_exited, stderr_exited_rx) = oneshot::channel();
    let (reply_tx, replies) = mpsc::channel(CHANNEL_CAPACITY);
    let codec: SharedCodec = Arc::new(Mutex::new(spec.codec));
    let stdout_spec = StdoutSpec {
        backend: spec.backend,
        codec: Arc::clone(&codec),
        replies: reply_tx,
        max_line: STDOUT_LINE_LIMIT,
    };
    let stdout_task = tokio::spawn(
        read_stdout(
            Pipe::new(stdout, stdout_exited_rx),
            stdout_spec,
            event_tx.clone(),
        )
        .with_current_subscriber(),
    );
    let stderr_task = tokio::spawn(read_capped(Pipe::new(stderr, stderr_exited_rx)));
    let (stdin_tx, stdin_rx) = mpsc::channel(CHANNEL_CAPACITY);
    let writer_task =
        tokio::spawn(write_stdin(stdin, stdin_rx, spec.backend).with_current_subscriber());
    let driver = Driver {
        backend: spec.backend,
        codec,
        shutdown_grace: spec.shutdown_grace,
        tree,
        child,
        stdin: Some(stdin_tx),
        events: event_tx,
        notices: VecDeque::new(),
        kill_at: None,
    };
    let tasks = Tasks {
        stdout: stdout_task,
        stderr: stderr_task,
        writer: writer_task,
        stdout_exited,
        stderr_exited,
    };
    tokio::spawn(
        driver
            .run(command_rx, replies, tasks)
            .with_current_subscriber(),
    );
    Ok(BackendHandle { commands, events })
}

/// The tasks the driver owns, and the signals that tell the stdout reader
/// and the stderr collector the child has exited.
struct Tasks {
    stdout: JoinHandle<()>,
    stderr: JoinHandle<String>,
    writer: JoinHandle<()>,
    stdout_exited: oneshot::Sender<()>,
    stderr_exited: oneshot::Sender<()>,
}

/// The codec, shared by the stdout reader and the driver. The lock is held
/// for one codec call and never across an `.await`.
type SharedCodec = Arc<Mutex<Box<dyn LineCodec>>>;

fn lock(codec: &SharedCodec) -> MutexGuard<'_, Box<dyn LineCodec>> {
    codec.lock().unwrap_or_else(PoisonError::into_inner)
}

/// What the stdout reader asks of the driver after one line.
struct Reply {
    lines: Vec<String>,
    stop: bool,
}

struct Driver {
    backend: &'static str,
    codec: SharedCodec,
    shutdown_grace: Duration,
    /// Declared before `child` so it is dropped first: on Unix, dropping it
    /// kills the process group while the child is not yet reaped.
    tree: ProcessTree,
    child: Child,
    /// Lines for the stdin writer. `None` once stdin is being closed, or
    /// once the child was found not reading it.
    stdin: Option<mpsc::Sender<String>>,
    events: mpsc::Sender<AgentEvent>,
    /// Events the driver itself must report (its own errors, and the events
    /// of codec calls made by the driver), sent as soon as the event channel
    /// has room so the loop never waits on the consumer.
    notices: VecDeque<AgentEvent>,
    /// When to kill the child if it has not exited; set once stdin closes.
    kill_at: Option<Instant>,
}

impl Driver {
    async fn run(
        mut self,
        mut commands: mpsc::Receiver<AgentCommand>,
        mut replies: mpsc::Receiver<Reply>,
        tasks: Tasks,
    ) {
        let Tasks {
            stdout: mut stdout_task,
            stderr: mut stderr_task,
            writer: writer_task,
            stdout_exited,
            stderr_exited,
        } = tasks;
        let mut commands_open = true;
        let mut replies_open = true;
        // A permit borrows its sender; reserving on a clone keeps `self`
        // free for the other branches. Dropped when `run` returns.
        let notices = self.events.clone();
        let started = lock(&self.codec).start();
        self.apply(started, "start line");
        let status = loop {
            tokio::select! {
                status = self.child.wait() => break status,
                command = commands.recv(), if commands_open => match command {
                    Some(AgentCommand::UserMessage(text)) => {
                        let out = lock(&self.codec).user_message(&text);
                        self.apply(out, "user message");
                    }
                    Some(AgentCommand::Interrupt) => {
                        let out = lock(&self.codec).interrupt();
                        match out {
                            Some(out) => self.apply(out, "interrupt"),
                            None => self.kill(),
                        }
                    }
                    Some(AgentCommand::Approval { id, approved }) => {
                        let out = lock(&self.codec).approval(&id, approved);
                        self.apply(out, "approval answer");
                    }
                    Some(AgentCommand::SetModel(model)) => {
                        let out = lock(&self.codec).set_model(&model);
                        match out {
                            Some(out) => self.apply(out, "model switch"),
                            None => tracing::debug!(backend = self.backend, %model, "this backend cannot switch models; dropped"),
                        }
                    }
                    Some(AgentCommand::SetMode(mode)) => {
                        let out = lock(&self.codec).set_mode(&mode);
                        match out {
                            Some(out) => self.apply(out, "mode switch"),
                            None => tracing::debug!(backend = self.backend, %mode, "this backend cannot switch modes; dropped"),
                        }
                    }
                    Some(AgentCommand::Shutdown) | None => {
                        if command.is_none() {
                            commands_open = false;
                        }
                        self.close_stdin();
                    }
                },
                reply = replies.recv(), if replies_open => match reply {
                    Some(Reply { lines, stop }) => {
                        let out = CodecOutput { lines, stop, ..CodecOutput::default() };
                        self.apply(out, "reply");
                    }
                    None => replies_open = false,
                },
                () = sleep_until(self.kill_at), if self.kill_at.is_some() => {
                    tracing::warn!(backend = self.backend, "backend did not exit after its stdin closed; killing it");
                    self.kill_at = None;
                    self.kill();
                }
                permit = notices.reserve(), if !self.notices.is_empty() => {
                    // An error means nobody reads the events: the branch
                    // below handles that.
                    if let (Ok(permit), Some(notice)) = (permit, self.notices.pop_front()) {
                        permit.send(notice);
                    }
                }
                () = self.events.closed() => {
                    // Nobody reads the events any more: nothing to keep it for.
                    self.kill();
                    let _ = self.child.wait().await;
                    self.tree.child_reaped();
                    stdout_task.abort();
                    stderr_task.abort();
                    writer_task.abort();
                    return;
                }
            }
        };
        // A reader blocked on sending a reply must not hold up the drain.
        replies.close();
        self.tree.child_reaped();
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
        // stdout reader and the stderr collector limit their own waiting on
        // their pipes from now on (stderr keeps what it read by then); the
        // stdout reader forwards what it has read however long the consumer
        // takes. Both run alongside, so the pipe waits overlap.
        let _ = stdout_exited.send(());
        let _ = stderr_exited.send(());
        let drained = tokio::select! {
            (_, stderr) = async { tokio::join!(&mut stdout_task, &mut stderr_task) } => Some(stderr),
            () = self.events.closed() => None,
        };
        let Some(stderr) = drained else {
            // Nobody reads the events any more.
            stdout_task.abort();
            stderr_task.abort();
            return;
        };
        // Notices the loop had no room to send yet.
        while let Some(notice) = self.notices.pop_front() {
            let _ = self.events.send(notice).await;
        }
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

    /// Applies what a codec call asked for: its lines go to the stdin
    /// writer, its events become notices, and `stop` closes stdin.
    fn apply(&mut self, out: CodecOutput, what: &str) {
        for line in out.lines {
            self.write_line(line, what);
        }
        self.notices.extend(out.events);
        if out.stop {
            self.close_stdin();
        }
    }

    /// Closes stdin once the lines already queued are written (the child sees
    /// end of file) and schedules the kill.
    fn close_stdin(&mut self) {
        self.stdin = None;
        self.kill_at
            .get_or_insert(Instant::now() + self.shutdown_grace);
    }

    /// Queues `line` (the encoded `what`) for the stdin writer, never
    /// waiting. If it cannot be queued while the child runs and no shutdown
    /// was asked for, the child is not reading its input: queue a
    /// `BackendError` notice and kill the child. Otherwise the command is
    /// dropped with a warning.
    fn write_line(&mut self, line: String, what: &str) {
        let Some(stdin) = &self.stdin else {
            tracing::warn!(
                backend = self.backend,
                "stdin is closed; dropping the {what}"
            );
            return;
        };
        match stdin.try_send(line) {
            Ok(()) => return,
            // The queue and the pipe behind it are full.
            Err(TrySendError::Full(_)) => {}
            Err(TrySendError::Closed(_)) => {
                // The writer stopped after a failed write. Shutdown would
                // have cleared `stdin` already, so only the child's state
                // decides.
                self.stdin = None;
                let running = self.child.try_wait();
                if matches!(running, Ok(Some(_))) {
                    // Reaped here; the loop reports the exit next.
                    self.tree.child_reaped();
                }
                if !matches!(running, Ok(None)) {
                    tracing::warn!(
                        backend = self.backend,
                        "stdin is closed; dropping the {what}"
                    );
                    return;
                }
            }
        }
        tracing::warn!(
            backend = self.backend,
            "the backend is not reading its stdin; dropping the {what} and stopping the backend"
        );
        self.stdin = None;
        self.notices.push_back(AgentEvent::BackendError {
            message: format!(
                "{} is not reading its input; the {what} was not delivered. Stopping the backend.",
                self.backend
            ),
        });
        self.kill();
    }

    /// Kills the child and its descendants. Only called before the child is
    /// reaped.
    fn kill(&mut self) {
        self.tree.kill();
        // The tree normally includes the child, but the child is killed
        // directly as well: the tree may have failed to set up, or (on Unix)
        // the child may have left its process group.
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
    codec: SharedCodec,
    /// Where lines the codec wants written (and a stop) go: to the driver.
    replies: mpsc::Sender<Reply>,
    /// Longest line accepted, in bytes, without its newline.
    max_line: usize,
}

/// Parses every stdout line until end of file, until nobody reads the
/// events, or until the pipe's budget runs out after the child exited.
async fn read_stdout(
    mut pipe: Pipe<impl AsyncRead + Unpin>,
    spec: StdoutSpec,
    events: mpsc::Sender<AgentEvent>,
) {
    let mut lines = Lines::new(spec, events);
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
                if error.kind() == std::io::ErrorKind::TimedOut {
                    // As at end of file: a last line without a newline
                    // still counts.
                    lines.end_line().await;
                }
                return;
            }
        };
        if !lines.feed(&chunk[..n]).await {
            return;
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
    /// A pipe with a [`DRAIN_TIMEOUT`] budget.
    fn new(stream: R, exited: oneshot::Receiver<()>) -> Self {
        Self {
            stream,
            exited: Some(exited),
            budget: DRAIN_TIMEOUT,
        }
    }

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
    fn new(spec: StdoutSpec, events: mpsc::Sender<AgentEvent>) -> Self {
        Self {
            spec,
            events,
            line: Vec::new(),
            overlong: false,
            started: false,
        }
    }

    /// Takes the next bytes read from stdout, which may end anywhere in a
    /// line. False once nobody reads the events.
    async fn feed(&mut self, mut bytes: &[u8]) -> bool {
        while !bytes.is_empty() {
            let newline = bytes.iter().position(|&b| b == b'\n');
            let part = &bytes[..newline.unwrap_or(bytes.len())];
            bytes = newline.map_or(&[][..], |i| &bytes[i + 1..]);
            if !self.push(part).await {
                return false;
            }
            if newline.is_some() && !self.end_line().await {
                return false;
            }
        }
        true
    }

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
        let out = lock(&self.spec.codec).on_stdout(line);
        // Replies first: a slow event consumer must never delay them. The
        // driver has gone when this fails; the events still count.
        if !out.lines.is_empty() || out.stop {
            let reply = Reply {
                lines: out.lines,
                stop: out.stop,
            };
            let _ = self.spec.replies.send(reply).await;
        }
        for event in out.events {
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

/// Reads to end of file, or until the pipe's budget runs out after the child
/// exited, keeping the last [`STDERR_LIMIT`] bytes read either way.
async fn read_capped(mut pipe: Pipe<impl AsyncRead + Unpin>) -> String {
    let mut kept = Vec::new();
    let mut chunk = [0u8; 8192];
    loop {
        match pipe.read(&mut chunk).await {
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
    use crate::backend::AgentCommand;

    const WAIT: Duration = Duration::from_secs(10);

    /// The `echo_lines` example, built once per test run.
    fn echo_lines() -> &'static Path {
        static EXE: OnceLock<PathBuf> = OnceLock::new();
        EXE.get_or_init(|| crate::backend::testing::example("echo_lines"))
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

    fn codec() -> StatelessCodec {
        StatelessCodec {
            parse,
            encode_user_message: |text| format!("msg {text}"),
            encode_interrupt: Some(|| "interrupt".to_string()),
            encode_approval: Some(|id, approved| format!("approval {id} {approved}")),
            encode_set_model: None,
            encode_set_mode: None,
        }
    }

    fn shared_codec() -> SharedCodec {
        Arc::new(Mutex::new(Box::new(codec())))
    }

    fn spec_with(codec: impl LineCodec, program: &Path, args: &[String]) -> ProcessSpec {
        ProcessSpec {
            backend: "test",
            program: program.to_path_buf(),
            args: args.to_vec(),
            cwd: std::env::temp_dir(),
            codec: Box::new(codec),
            shutdown_grace: DEFAULT_SHUTDOWN_GRACE,
        }
    }

    fn spec(program: &Path, args: &[String]) -> ProcessSpec {
        spec_with(codec(), program, args)
    }

    /// Spawns `echo_lines` and checks the ready line arrives first.
    fn spawn_with(spec: ProcessSpec) -> BackendHandle {
        spawn_json_lines(spec).unwrap()
    }

    /// Spawns a script the test has just written.
    ///
    /// On Unix a process forked by another test at the wrong moment briefly
    /// holds the script open for writing, and running it then fails with
    /// "Text file busy" (ETXTBSY, 26). That clears as soon as the other
    /// process execs, so the spawn is retried for a short while.
    async fn spawn_script(spec: impl Fn() -> ProcessSpec) -> BackendHandle {
        const ETXTBSY: i32 = 26;
        let mut attempts = 0;
        loop {
            match spawn_json_lines(spec()) {
                Ok(handle) => return handle,
                Err(e)
                    if attempts < 100
                        && e.chain().any(|cause| {
                            cause
                                .downcast_ref::<std::io::Error>()
                                .is_some_and(|io| io.raw_os_error() == Some(ETXTBSY))
                        }) =>
                {
                    attempts += 1;
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
                Err(e) => panic!("{e:#}"),
            }
        }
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

    async fn send(handle: &BackendHandle, command: AgentCommand) {
        handle.commands.send(command).await.unwrap();
    }

    fn message(text: &str) -> AgentCommand {
        AgentCommand::UserMessage(text.into())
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
    async fn set_model_and_mode_write_their_lines() {
        let mut h = spawn_with(spec_with(
            StatelessCodec {
                encode_set_model: Some(|m| format!("model {m}")),
                encode_set_mode: Some(|m| format!("mode {m}")),
                ..codec()
            },
            echo_lines(),
            &[],
        ));
        assert_eq!(next(&mut h).await, Some(started()));
        send(&h, AgentCommand::SetModel("x".into())).await;
        send(&h, AgentCommand::SetMode("y".into())).await;
        assert_eq!(next(&mut h).await, Some(text("model x")));
        assert_eq!(next(&mut h).await, Some(text("mode y")));
        send(&h, AgentCommand::Shutdown).await;
    }

    #[tokio::test]
    async fn without_encoders_the_switches_are_dropped() {
        // `codec()` has no switch encoders.
        let mut h = spawn_echo().await;
        send(&h, AgentCommand::SetModel("x".into())).await;
        send(&h, message("after")).await;
        assert_eq!(next(&mut h).await, Some(text("msg after")));
        send(&h, AgentCommand::Shutdown).await;
    }

    #[tokio::test]
    async fn quit_ends_the_stream_with_the_exit_code() {
        let mut h = spawn_with(spec_with(
            StatelessCodec {
                encode_user_message: |text| text.to_string(),
                ..codec()
            },
            echo_lines(),
            &[],
        ));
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
        let mut h = spawn_with(spec_with(
            StatelessCodec {
                encode_user_message: |text| text.to_string(),
                ..codec()
            },
            echo_lines(),
            &[],
        ));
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
        let (replies, _replies_rx) = mpsc::channel(16);
        let stdout_spec = StdoutSpec {
            backend: "test",
            codec: shared_codec(),
            replies,
            max_line: 16,
        };
        let reader = tokio::spawn(read_stdout(Pipe::new(r, exited), stdout_spec, event_tx));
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

    /// Feeds `chunks` to a `Lines` capped at 16 bytes and returns every
    /// event it forwarded.
    async fn feed_lines(chunks: &[&[u8]]) -> Vec<AgentEvent> {
        let (event_tx, mut events) = mpsc::channel(64);
        let (replies, _replies_rx) = mpsc::channel(64);
        let mut lines = Lines::new(
            StdoutSpec {
                backend: "test",
                codec: shared_codec(),
                replies,
                max_line: 16,
            },
            event_tx,
        );
        for chunk in chunks {
            assert!(lines.feed(chunk).await);
        }
        drop(lines);
        let mut out = Vec::new();
        while let Some(event) = events.recv().await {
            out.push(event);
        }
        out
    }

    fn over_long(events: &[AgentEvent]) -> usize {
        events
            .iter()
            .filter(|e| matches!(e, AgentEvent::BackendError { message } if message.contains("over-long")))
            .count()
    }

    #[tokio::test]
    async fn an_over_long_line_split_just_before_its_newline_resynchronises() {
        let long = [b'x'; 20];
        let events = feed_lines(&[&long, b"\nafter\n"]).await;
        assert_eq!(over_long(&events), 1, "{events:?}");
        assert_eq!(events.len(), 2, "{events:?}");
        assert_eq!(events[1], text("after"));
    }

    #[tokio::test]
    async fn an_over_long_line_split_just_after_its_newline_resynchronises() {
        let mut long = vec![b'x'; 20];
        long.push(b'\n');
        let events = feed_lines(&[&long, b"after\n"]).await;
        assert_eq!(over_long(&events), 1, "{events:?}");
        assert_eq!(events.len(), 2, "{events:?}");
        assert_eq!(events[1], text("after"));
    }

    /// A pipe that has already been told the child exited, with a short
    /// budget.
    fn exited_pipe<R>(stream: R) -> Pipe<R> {
        Pipe {
            stream,
            exited: None,
            budget: Duration::from_millis(100),
        }
    }

    #[tokio::test]
    async fn stderr_read_before_the_budget_runs_out_is_kept() {
        use tokio::io::AsyncWriteExt;

        let (mut w, r) = tokio::io::duplex(64);
        w.write_all(b"partial").await.unwrap();
        // `w` stays open: the pipe never reaches end of file.
        let stderr = tokio::time::timeout(WAIT, read_capped(exited_pipe(r)))
            .await
            .expect("read_capped did not give up");
        assert_eq!(stderr, "partial");
        drop(w);
    }

    #[tokio::test]
    async fn a_last_stdout_line_survives_the_budget_running_out() {
        use tokio::io::AsyncWriteExt;

        let (mut w, r) = tokio::io::duplex(64);
        let (event_tx, mut events) = mpsc::channel(16);
        let (replies, _replies_rx) = mpsc::channel(16);
        let stdout_spec = StdoutSpec {
            backend: "test",
            codec: shared_codec(),
            replies,
            max_line: 16,
        };
        w.write_all(b"first\nlast").await.unwrap();
        // `w` stays open: the pipe never reaches end of file.
        tokio::time::timeout(WAIT, read_stdout(exited_pipe(r), stdout_spec, event_tx))
            .await
            .expect("read_stdout did not give up");
        assert_eq!(events.recv().await, Some(text("first")));
        assert_eq!(events.recv().await, Some(text("last")));
        assert_eq!(events.recv().await, None);
        drop(w);
    }

    /// Lines the child printed before exiting all arrive, however long the
    /// consumer takes to read them.
    #[tokio::test]
    async fn trailing_output_waits_for_a_slow_consumer() {
        let mut h = spawn_with(spec_with(
            StatelessCodec {
                encode_user_message: |text| text.to_string(),
                ..codec()
            },
            echo_lines(),
            &[],
        ));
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
        let mut h = spawn_with(spec_with(
            StatelessCodec {
                encode_user_message: |text| text.to_string(),
                ..codec()
            },
            echo_lines(),
            &[beat.display().to_string()],
        ));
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
    async fn a_child_that_stopped_reading_stdin_is_reported_and_stopped() {
        let dir = tempfile::tempdir().unwrap();
        let beat = dir.path().join("beat");
        let mut h = spawn_deaf(&beat).await;
        let start = Instant::now();
        // The writer is stuck on the first big line and three more are
        // queued, so these overflow the queue. Once the child is gone the
        // command channel may close: ignore send errors.
        for i in 0..CHANNEL_CAPACITY + 8 {
            let _ = h.commands.send(message(&format!("m{i}"))).await;
        }
        let events = tokio::time::timeout(Duration::from_secs(5), rest(&mut h))
            .await
            .unwrap_or_else(|_| panic!("the stream did not end after {:?}", start.elapsed()));
        assert_eq!(events.len(), 2, "{events:?}");
        assert!(
            matches!(&events[0], AgentEvent::BackendError { message }
                if message.contains("is not reading its input")
                    && message.contains("the user message was not delivered")
                    && message.contains("Stopping the backend")),
            "{events:?}"
        );
        assert!(
            matches!(events[1], AgentEvent::SessionExited { code } if code != Some(0)),
            "{events:?}"
        );
        assert_dies(&beat).await;
    }

    #[tokio::test]
    async fn shutdown_ends_a_child_that_stopped_reading_stdin() {
        let dir = tempfile::tempdir().unwrap();
        let beat = dir.path().join("beat");
        let mut h = spawn_deaf(&beat).await;
        let start = Instant::now();
        send(&h, AgentCommand::Shutdown).await;
        let exit = tokio::time::timeout(DEFAULT_SHUTDOWN_GRACE + Duration::from_secs(3), async {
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
        send(&h, AgentCommand::Shutdown).await;
        assert_eq!(
            rest(&mut h).await,
            vec![AgentEvent::SessionExited { code: Some(0) }]
        );
    }

    #[tokio::test]
    async fn shutdown_kills_a_process_that_does_not_exit_within_2_s() {
        let mut h = spawn_with(spec_with(
            StatelessCodec {
                encode_user_message: |text| text.to_string(),
                ..codec()
            },
            echo_lines(),
            &[],
        ));
        send(&h, message("linger")).await;
        let start = Instant::now();
        send(&h, AgentCommand::Shutdown).await;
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
        let mut h = spawn_with(spec_with(
            StatelessCodec {
                encode_user_message: |text| text.to_string(),
                ..codec()
            },
            echo_lines(),
            &[],
        ));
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
        let mut h = spawn_with(spec_with(
            StatelessCodec {
                encode_user_message: |text| text.to_string(),
                ..codec()
            },
            echo_lines(),
            &[],
        ));
        send(&h, message("stderr quiet")).await;
        send(&h, AgentCommand::Shutdown).await;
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
        send(&h, AgentCommand::Interrupt).await;
        assert_eq!(next(&mut h).await, Some(text("interrupt")));
    }

    #[tokio::test]
    async fn approval_writes_the_encoded_line() {
        let mut h = spawn_echo().await;
        send(
            &h,
            AgentCommand::Approval {
                id: "a1".into(),
                approved: true,
            },
        )
        .await;
        assert_eq!(next(&mut h).await, Some(text("approval a1 true")));
        send(
            &h,
            AgentCommand::Approval {
                id: "a2".into(),
                approved: false,
            },
        )
        .await;
        assert_eq!(next(&mut h).await, Some(text("approval a2 false")));
    }

    #[tokio::test]
    async fn approval_without_an_encoding_is_dropped() {
        let mut h = spawn_with(spec_with(
            StatelessCodec {
                encode_approval: None,
                ..codec()
            },
            echo_lines(),
            &[],
        ));
        assert_eq!(next(&mut h).await, Some(started()));
        send(
            &h,
            AgentCommand::Approval {
                id: "a1".into(),
                approved: true,
            },
        )
        .await;
        send(&h, message("after")).await;
        assert_eq!(next(&mut h).await, Some(text("msg after")));
    }

    #[tokio::test]
    async fn interrupt_without_an_encoding_kills_the_process() {
        let mut h = spawn_with(spec_with(
            StatelessCodec {
                encode_interrupt: None,
                ..codec()
            },
            echo_lines(),
            &[],
        ));
        assert_eq!(next(&mut h).await, Some(started()));
        let start = Instant::now();
        send(&h, AgentCommand::Interrupt).await;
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
        let mut h = spawn_with(spec_with(
            StatelessCodec {
                encode_user_message: |text| text.to_string(),
                ..codec()
            },
            echo_lines(),
            &[beat.display().to_string()],
        ));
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

    /// A process started by the child, watched by pid. Killed on drop if it
    /// is still alive, so a failing test does not leave it behind; never once
    /// it has been seen gone, since on Unix its pid may then belong to
    /// another process.
    struct Grandchild {
        pid: u32,
        #[cfg(windows)]
        handle: std::os::windows::io::OwnedHandle,
        /// Set when `alive` has found it gone.
        gone: std::cell::Cell<bool>,
    }

    #[cfg(windows)]
    impl Grandchild {
        fn watch(pid: u32) -> Self {
            use std::os::windows::io::FromRawHandle;
            use windows_sys::Win32::System::Threading::{
                OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_TERMINATE,
            };
            // SAFETY: OpenProcess takes no pointers; it returns a new handle
            // or null.
            let raw = unsafe {
                OpenProcess(
                    PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_TERMINATE,
                    0,
                    pid,
                )
            };
            assert!(!raw.is_null(), "cannot open the grandchild {pid}");
            // SAFETY: `raw` is a valid process handle owned by nothing else.
            let handle = unsafe { std::os::windows::io::OwnedHandle::from_raw_handle(raw) };
            Self {
                pid,
                handle,
                gone: std::cell::Cell::new(false),
            }
        }

        /// Whether it is still running; `None` if that cannot be told.
        fn probe(&self) -> Option<bool> {
            use std::os::windows::io::AsRawHandle;
            use windows_sys::Win32::Foundation::STILL_ACTIVE;
            use windows_sys::Win32::System::Threading::GetExitCodeProcess;
            let mut code = 0u32;
            // SAFETY: the handle is open for the life of `self`, and `code`
            // is a valid place for the exit code.
            let ok = unsafe { GetExitCodeProcess(self.handle.as_raw_handle(), &mut code) };
            (ok != 0).then_some(code == STILL_ACTIVE as u32)
        }

        fn kill(&self) {
            use std::os::windows::io::AsRawHandle;
            use windows_sys::Win32::System::Threading::TerminateProcess;
            // SAFETY: the handle is open for the life of `self` and grants
            // PROCESS_TERMINATE.
            unsafe { TerminateProcess(self.handle.as_raw_handle(), 1) };
        }
    }

    #[cfg(unix)]
    impl Grandchild {
        fn watch(pid: u32) -> Self {
            Self {
                pid,
                gone: std::cell::Cell::new(false),
            }
        }

        /// Whether it is still running; `None` if that cannot be told.
        fn probe(&self) -> Option<bool> {
            let pid = libc::pid_t::try_from(self.pid).ok()?;
            // SAFETY: signal 0 only checks that the process exists.
            if unsafe { libc::kill(pid, 0) } != 0 {
                return Some(false);
            }
            // A zombie has exited; only its parent's reaping is missing.
            #[cfg(target_os = "linux")]
            if let Ok(stat) = std::fs::read_to_string(format!("/proc/{pid}/stat")) {
                let state = stat.rsplit(')').next().unwrap_or("").trim_start();
                if state.starts_with('Z') {
                    return Some(false);
                }
            }
            Some(true)
        }

        fn kill(&self) {
            let Ok(pid) = libc::pid_t::try_from(self.pid) else {
                return;
            };
            // SAFETY: kill takes no pointers. Only called right after
            // `probe` saw the process, and never after it was seen gone.
            unsafe { libc::kill(pid, libc::SIGKILL) };
        }
    }

    impl Grandchild {
        fn alive(&self) -> bool {
            let alive = self
                .probe()
                .unwrap_or_else(|| panic!("cannot query the grandchild {}", self.pid));
            if !alive {
                self.gone.set(true);
            }
            alive
        }
    }

    impl Drop for Grandchild {
        /// Never panics: it may run while a failed test unwinds.
        fn drop(&mut self) {
            if !self.gone.get() && self.probe() == Some(true) {
                self.kill();
            }
        }
    }

    /// Spawns `echo_lines`, has it start a grandchild that sleeps for a
    /// minute, and keeps the child running after its stdin closes.
    async fn spawn_with_grandchild() -> (BackendHandle, Grandchild) {
        spawn_with_grandchild_using(Some(|| "interrupt".to_string())).await
    }

    async fn spawn_with_grandchild_using(
        encode_interrupt: Option<fn() -> String>,
    ) -> (BackendHandle, Grandchild) {
        let mut h = spawn_with(spec_with(
            StatelessCodec {
                encode_user_message: |text| text.to_string(),
                encode_interrupt,
                ..codec()
            },
            echo_lines(),
            &[],
        ));
        send(&h, message("spawn-child")).await;
        assert_eq!(next(&mut h).await, Some(started()));
        assert_eq!(next(&mut h).await, Some(text("spawn-child")));
        let Some(AgentEvent::AssistantText { text: line, .. }) = next(&mut h).await else {
            panic!("no pid line");
        };
        let pid: Value = serde_json::from_str(&line).unwrap();
        let pid = u32::try_from(pid["child_pid"].as_u64().unwrap()).unwrap();
        let grandchild = Grandchild::watch(pid);
        assert!(grandchild.alive(), "the grandchild {pid} is not running");
        (h, grandchild)
    }

    /// Fails unless the grandchild is gone within 5 s.
    async fn assert_gone(grandchild: &Grandchild) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while grandchild.alive() {
            assert!(
                Instant::now() < deadline,
                "the grandchild {} is still running",
                grandchild.pid
            );
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }

    #[tokio::test]
    async fn dropping_the_handle_kills_the_grandchild() {
        let (h, grandchild) = spawn_with_grandchild().await;
        drop(h);
        assert_gone(&grandchild).await;
    }

    #[tokio::test]
    async fn shutdown_kills_the_grandchild_after_the_grace_period() {
        let (mut h, grandchild) = spawn_with_grandchild().await;
        send(&h, AgentCommand::Shutdown).await;
        let events = rest(&mut h).await;
        assert!(
            matches!(events.last(), Some(AgentEvent::SessionExited { code }) if *code != Some(0)),
            "{events:?}"
        );
        assert_gone(&grandchild).await;
    }

    #[tokio::test]
    async fn interrupt_without_an_encoding_kills_the_grandchild() {
        let (mut h, grandchild) = spawn_with_grandchild_using(None).await;
        send(&h, AgentCommand::Interrupt).await;
        let events = rest(&mut h).await;
        assert!(
            matches!(events.as_slice(), [AgentEvent::SessionExited { code }] if *code != Some(0)),
            "{events:?}"
        );
        assert_gone(&grandchild).await;
    }

    /// A child that exits by itself, cleanly, does not leave its descendants
    /// running: the group is killed once more right after the child is
    /// reaped. (Windows kills them when the job handle closes.)
    #[cfg(unix)]
    #[tokio::test]
    async fn a_clean_exit_kills_the_grandchild() {
        let (mut h, grandchild) = spawn_with_grandchild().await;
        // `burst 0` prints nothing more and exits with code 0.
        send(&h, message("burst 0")).await;
        let events = rest(&mut h).await;
        assert!(
            matches!(
                events.last(),
                Some(AgentEvent::SessionExited { code: Some(0) })
            ),
            "{events:?}"
        );
        assert_gone(&grandchild).await;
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
        let mut h = spawn_script(|| spec(&script, &[beat.display().to_string()])).await;
        assert_eq!(next(&mut h).await, Some(started()));
        send(&h, message("through the shim")).await;
        assert_eq!(next(&mut h).await, Some(text("msg through the shim")));
        assert!(heartbeat(&beat) > 0, "the argument was not passed through");
        send(&h, AgentCommand::Shutdown).await;
        assert_eq!(
            rest(&mut h).await,
            vec![AgentEvent::SessionExited { code: Some(0) }]
        );
    }

    /// Echo codec with scripted reactions. Stdout lines are final text unless stated.
    #[derive(Default)]
    struct Scripted {
        seen: u32,
    }

    impl LineCodec for Scripted {
        fn start(&mut self) -> CodecOutput {
            CodecOutput::line("from-start".into())
        }

        fn on_stdout(&mut self, line: &str) -> CodecOutput {
            self.seen += 1;
            match line {
                r#"{"ready":true}"# => CodecOutput::event(started()),
                "ping" => CodecOutput {
                    events: vec![text("ping")],
                    lines: vec!["reply".into()],
                    stop: false,
                },
                "count" => CodecOutput::event(text(&format!("seen {}", self.seen))),
                "stop-now" => CodecOutput {
                    stop: true,
                    ..CodecOutput::default()
                },
                "flood" => CodecOutput {
                    events: (0..300).map(|i| text(&format!("e{i}"))).collect(),
                    lines: vec!["quit".into()],
                    stop: false,
                },
                other => CodecOutput::event(text(other)),
            }
        }

        fn user_message(&mut self, text_in: &str) -> CodecOutput {
            match text_in {
                "local" => CodecOutput::event(text("local only")),
                other => CodecOutput::line(other.to_string()),
            }
        }

        fn interrupt(&mut self) -> Option<CodecOutput> {
            Some(CodecOutput::default())
        }
    }

    fn spawn_scripted(args: &[String]) -> BackendHandle {
        spawn_with(spec_with(Scripted::default(), echo_lines(), args))
    }

    #[tokio::test]
    async fn start_lines_are_written_before_any_command() {
        let mut h = spawn_scripted(&[]);
        assert_eq!(next(&mut h).await, Some(started()));
        assert_eq!(next(&mut h).await, Some(text("from-start")));
    }

    #[tokio::test]
    async fn a_reply_to_a_stdout_line_reaches_stdin() {
        let mut h = spawn_scripted(&[]);
        assert_eq!(next(&mut h).await, Some(started()));
        assert_eq!(next(&mut h).await, Some(text("from-start")));
        send(&h, message("ping")).await;
        assert_eq!(next(&mut h).await, Some(text("ping")));
        assert_eq!(next(&mut h).await, Some(text("reply")));
    }

    #[tokio::test]
    async fn a_codec_keeps_state_across_lines() {
        let mut h = spawn_scripted(&[]);
        assert_eq!(next(&mut h).await, Some(started()));
        assert_eq!(next(&mut h).await, Some(text("from-start")));
        send(&h, message("count")).await;
        assert_eq!(next(&mut h).await, Some(text("seen 3")));
    }

    #[tokio::test]
    async fn events_returned_by_a_command_are_forwarded() {
        let mut h = spawn_scripted(&[]);
        assert_eq!(next(&mut h).await, Some(started()));
        assert_eq!(next(&mut h).await, Some(text("from-start")));
        send(&h, message("local")).await;
        assert_eq!(next(&mut h).await, Some(text("local only")));
        // Nothing reached stdin: the next stdout line is still the third.
        send(&h, message("count")).await;
        assert_eq!(next(&mut h).await, Some(text("seen 3")));
    }

    #[tokio::test]
    async fn a_codec_can_stop_the_session() {
        let mut h = spawn_scripted(&[]);
        send(&h, message("stop-now")).await;
        let events = rest(&mut h).await;
        assert_eq!(
            events.last(),
            Some(&AgentEvent::SessionExited { code: Some(0) }),
            "{events:?}"
        );
    }

    #[tokio::test]
    async fn a_reply_is_not_held_up_by_a_slow_consumer() {
        let dir = tempfile::tempdir().unwrap();
        let beat = dir.path().join("beat");
        let mut h = spawn_scripted(&[beat.display().to_string()]);
        send(&h, message("flood")).await;
        // No event is read: 300 events exceed the event channel, yet the
        // reply `quit` must reach the child.
        assert_dies(&beat).await;
        let events = rest(&mut h).await;
        let flood: Vec<AgentEvent> = (0..300).map(|i| text(&format!("e{i}"))).collect();
        assert_eq!(
            events.last(),
            Some(&AgentEvent::SessionExited { code: Some(3) })
        );
        let position = events
            .iter()
            .position(|e| *e == text("e0"))
            .expect("e0 missing");
        assert_eq!(events[position..position + 300], flood[..], "{events:?}");
    }

    #[tokio::test]
    async fn interrupt_with_nothing_to_write_does_not_kill() {
        let mut h = spawn_scripted(&[]);
        assert_eq!(next(&mut h).await, Some(started()));
        assert_eq!(next(&mut h).await, Some(text("from-start")));
        send(&h, AgentCommand::Interrupt).await;
        send(&h, message("count")).await;
        assert_eq!(next(&mut h).await, Some(text("seen 3")));
    }

    #[tokio::test]
    async fn the_shutdown_grace_comes_from_the_spec() {
        let mut h = spawn_with(ProcessSpec {
            shutdown_grace: Duration::from_millis(300),
            ..spec_with(
                StatelessCodec {
                    encode_user_message: |text| text.to_string(),
                    ..codec()
                },
                echo_lines(),
                &[],
            )
        });
        send(&h, message("linger")).await;
        let start = Instant::now();
        send(&h, AgentCommand::Shutdown).await;
        let events = rest(&mut h).await;
        assert!(
            start.elapsed() < Duration::from_millis(1500),
            "{:?}",
            start.elapsed()
        );
        assert!(
            matches!(events.last(), Some(AgentEvent::SessionExited { code }) if *code != Some(0)),
            "{events:?}"
        );
    }

    #[test]
    fn a_stateless_codec_calls_its_functions() {
        let mut c = codec();
        assert_eq!(c.on_stdout("hi"), CodecOutput::event(text("hi")));
        assert_eq!(c.user_message("x"), CodecOutput::line("msg x".into()));
        assert_eq!(c.interrupt(), Some(CodecOutput::line("interrupt".into())));
        assert_eq!(
            c.approval("a", false),
            CodecOutput::line("approval a false".into())
        );
        assert_eq!(c.start(), CodecOutput::default());
        assert_eq!(c.set_model("m"), None);
    }

    #[test]
    fn a_stateless_codec_encodes_the_switches_it_has() {
        let mut c = StatelessCodec {
            encode_set_model: Some(|m| format!("model {m}")),
            ..codec()
        };
        assert_eq!(c.set_model("m"), Some(CodecOutput::line("model m".into())));
        assert_eq!(c.set_mode("x"), None);
    }

    #[test]
    fn a_stateless_codec_without_functions_does_nothing() {
        let mut c = StatelessCodec {
            encode_interrupt: None,
            encode_approval: None,
            ..codec()
        };
        assert_eq!(c.interrupt(), None);
        assert_eq!(c.approval("a", true), CodecOutput::default());
    }
}
