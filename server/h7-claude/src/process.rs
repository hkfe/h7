//! Runs one `claude` process: its arguments, a thread that writes its
//! stdin, and a thread that turns its stdout into events.
//!
//! Nothing here blocks its caller on the process. The stdin writer takes
//! control replies and interrupts before bounded user input. Dropping a
//! [`Claude`] lets it exit (or stops it) on a thread of its own.

use std::collections::{BTreeMap, VecDeque};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant};

use h7_backend::tree::{self, Tree};
use h7_backend::{Approval, Event};
use serde_json::{Value, json};

use crate::parse::Parser;
use crate::wire;

/// How to start `claude`.
#[derive(Debug, Clone, PartialEq)]
pub struct Launch {
    /// The `claude` executable.
    pub program: PathBuf,
    /// The chat's folder.
    pub cwd: PathBuf,
    /// A session to continue.
    pub resume: Option<String>,
    pub model: Option<String>,
    pub permission_mode: Option<String>,
    /// How hard Claude thinks: `low`, `medium`, `high`, `xhigh` or `max`.
    /// The CLI takes it only at launch.
    pub effort: Option<String>,
    /// How full the resumed chat's context was: a turn that ends before
    /// Claude's first message reports this, not 0.
    pub context_tokens: u64,
    /// Whether the folder's own Claude settings (`.claude/settings.json`,
    /// `.claude/settings.local.json`) and MCP servers (`.mcp.json`) load.
    /// `-p` skips Claude's own "trust this folder?" check, so for a folder
    /// the user has not trusted they are left out: only the user's own
    /// settings load, and no MCP servers.
    pub project_settings: bool,
    /// Resume `resume` as a new chat with a new id (`--fork-session`): the
    /// resumed one is left as it was.
    pub fork_session: bool,
    /// With `fork_session`: the message the fork ends at
    /// (`--resume-session-at`), when the CLI can.
    pub resume_at: Option<String>,
    /// Register every hook in the first stdin line (`initialize`): the
    /// CLI then calls H7 back on each, and H7 answers at once.
    pub hooks: bool,
}

impl Launch {
    pub fn new(program: impl Into<PathBuf>, cwd: impl Into<PathBuf>) -> Self {
        Launch {
            program: program.into(),
            cwd: cwd.into(),
            resume: None,
            model: None,
            permission_mode: None,
            effort: None,
            context_tokens: 0,
            project_settings: true,
            fork_session: false,
            resume_at: None,
            hooks: false,
        }
    }

    /// The command-line arguments.
    pub fn args(&self) -> Vec<String> {
        let mut args: Vec<String> = [
            "-p",
            "--input-format",
            "stream-json",
            "--output-format",
            "stream-json",
            "--verbose",
            "--include-partial-messages",
            "--permission-prompt-tool",
            "stdio",
        ]
        .map(String::from)
        .into();
        let options = [
            ("--resume", &self.resume),
            ("--model", &self.model),
            ("--permission-mode", &self.permission_mode),
            ("--effort", &self.effort),
        ];
        for (flag, value) in options {
            if let Some(value) = value {
                args.extend([flag.to_string(), value.clone()]);
            }
        }
        if self.fork_session && self.resume.is_some() {
            args.push("--fork-session".into());
            if let Some(at) = &self.resume_at {
                args.extend(["--resume-session-at".to_string(), at.clone()]);
            }
        }
        if !self.project_settings {
            args.extend(["--setting-sources", "user", "--strict-mcp-config"].map(String::from));
        }
        // Claude refuses bypassPermissions unless it was launched allowing it.
        if self.permission_mode.as_deref() == Some("bypassPermissions") {
            args.push("--dangerously-skip-permissions".into());
        }
        args
    }
}

/// How many user messages and model or mode changes may wait for `claude`
/// to read them. More means it has stopped reading: it is stopped.
pub const STDIN_QUEUE: usize = 64;

/// Warn on crossing this many pending replies, but keep accepting them.
const REPLY_BACKLOG: usize = 1024;

/// How long a `claude` whose stdin closed gets to exit before it is killed.
const GRACE: Duration = Duration::from_secs(1);

/// How long the writer may spend on one line before the next enqueue
/// to either queue stops `claude`.
pub const STALL: Duration = Duration::from_secs(30);
const STALLED: &str = "claude stopped reading its input and was stopped";

enum Queue {
    Input,
    /// Interrupts go here too so a later approval cannot overtake them.
    Reply,
}

/// One wakeup for either queue. Never hold the lock during pipe I/O.
#[derive(Default)]
struct Stdin {
    queues: Mutex<Queues>,
    ready: Condvar,
    /// Wakes those waiting for a line of input to be written.
    wrote: Condvar,
    /// Either sender can stop a stalled process. Taken once for reaping.
    child: Mutex<Option<(Child, Tree)>>,
}

#[derive(Default)]
struct Queues {
    input: VecDeque<String>,
    replies: VecDeque<String>,
    /// When the writer began its current line, for STALL.
    writing: Option<Instant>,
    /// Lines of input queued so far, taken by the writer so far, and
    /// written so far: input is written in order, so line `n` is written
    /// once `written >= n`.
    queued: u64,
    taken: u64,
    written: u64,
    stall_override: Option<Duration>,
    stopped: Option<Stopped>,
}

/// Why stdin no longer accepts new lines.
#[derive(Clone, Copy, Debug)]
enum Stopped {
    Closed,
    Failed,
    Stalled,
}

impl Stdin {
    fn lock(&self) -> MutexGuard<'_, Queues> {
        self.queues.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn child(&self) -> MutexGuard<'_, Option<(Child, Tree)>> {
        self.child.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The CLI can fill stdout with requests before reading any replies.
    /// Replies bypass the input limit, but a stuck writer stops both queues.
    fn enqueue(&self, queue: Queue, line: String) -> Result<(), Stopped> {
        let mut queues = self.lock();
        if let Some(reason) = queues.stopped {
            return Err(reason);
        }
        let stall = queues.stall_override.unwrap_or(STALL);
        if queues.writing.is_some_and(|since| since.elapsed() >= stall)
            || (matches!(queue, Queue::Input) && queues.input.len() >= STDIN_QUEUE)
        {
            queues.stopped = Some(Stopped::Stalled);
            drop(queues);
            if let Some((child, tree)) = self.child().as_mut() {
                let _ = child.kill();
                tree.kill();
            }
            return Err(Stopped::Stalled);
        }
        let warn = match queue {
            Queue::Input => {
                queues.input.push_back(line);
                queues.queued += 1;
                false
            }
            Queue::Reply => {
                queues.replies.push_back(line);
                queues.replies.len() == REPLY_BACKLOG + 1
            }
        };
        drop(queues);
        self.ready.notify_one();
        if warn {
            crate::log(&format!(
                "claude stdin has over {REPLY_BACKLOG} pending control replies"
            ));
        }
        Ok(())
    }

    /// A close stops new sends, but both queues still drain. The next line,
    /// and whether it is input.
    fn next(&self) -> Option<(String, bool)> {
        let mut queues = self.lock();
        loop {
            let line = match queues.replies.pop_front() {
                Some(reply) => Some((reply, false)),
                None => queues.input.pop_front().map(|line| (line, true)),
            };
            if let Some((_, true)) = line {
                queues.taken += 1;
            }
            if let Some(line) = line {
                queues.writing = Some(Instant::now());
                return Some(line);
            }
            if queues.stopped.is_some() {
                return None;
            }
            queues = self.ready.wait(queues).unwrap_or_else(|e| e.into_inner());
        }
    }

    fn close(&self) {
        self.lock().stopped = Some(Stopped::Closed);
        self.ready.notify_one();
    }

    /// Waits up to `timeout` for input line `n` to be written: false if the
    /// time runs out, or stdin stops without writing it.
    fn wait_written(&self, n: u64, timeout: Duration) -> bool {
        let until = Instant::now() + timeout;
        let mut queues = self.lock();
        loop {
            if queues.written >= n {
                return true;
            }
            // Closed, the queues still drain; else the line is gone.
            if matches!(queues.stopped, Some(Stopped::Failed | Stopped::Stalled)) {
                return false;
            }
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return false;
            }
            queues = (self.wrote.wait_timeout(queues, left))
                .unwrap_or_else(|e| e.into_inner())
                .0;
        }
    }
}

/// A line of input, and whether it is written yet (see
/// [`Claude::last_sent`]).
struct InputLine {
    stdin: Arc<Stdin>,
    n: u64,
}

impl h7_backend::Written for InputLine {
    fn done(&self) -> bool {
        self.stdin.lock().written >= self.n
    }

    fn begun(&self) -> bool {
        self.stdin.lock().taken >= self.n
    }

    fn wait(&self, timeout: Duration) -> bool {
        self.stdin.wait_written(self.n, timeout)
    }
}

/// A running `claude`. Dropping it closes stdin and stops the process, on
/// a thread of its own; [`Claude::stop`] waits for that.
pub struct Claude {
    /// Shared with the stdout reader for automatic replies.
    stdin: Arc<Stdin>,
    next_request: u64,
}

impl Claude {
    /// Starts `claude`. Its events arrive on the receiver, ending with
    /// [`Event::Ended`] when the process exits. With [`Launch::hooks`] the
    /// first line to the CLI is `initialize` with every hook; else, with
    /// `H7_CLAUDE_INITIALIZE=1`, `initialize` with none.
    pub fn spawn(launch: &Launch) -> io::Result<(Claude, Receiver<Event>)> {
        let mut command = Command::new(&launch.program);
        command
            .args(launch.args())
            .current_dir(&launch.cwd)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        hide_console(&mut command);
        tree::own_group(&mut command);
        let mut child = command
            .spawn()
            .map_err(|e| start_error(&launch.program, e))?;
        let tree = Tree::of(&child);
        let pid = child.id();
        let pipe = child
            .stdin
            .take()
            .ok_or_else(|| io::Error::other("no stdin"))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| io::Error::other("no stdout"))?;
        let stderr = child
            .stderr
            .take()
            .ok_or_else(|| io::Error::other("no stderr"))?;
        let stdin = Arc::new(Stdin {
            child: Mutex::new(Some((child, tree))),
            ..Stdin::default()
        });
        let mut parser = Parser::with_context(launch.context_tokens);
        // Queue initialize before either thread starts. Even if the child
        // already exited, the reader must report its stderr in Ended.
        if launch.hooks {
            stdin
                .lock()
                .replies
                .push_back(parser.initialize(crate::wire::HookEvent::ALL));
        } else if std::env::var_os("H7_CLAUDE_INITIALIZE").is_some_and(|v| v == "1") {
            stdin.lock().replies.push_back(parser.initialize(&[]));
        }
        let claude = Claude {
            stdin: Arc::clone(&stdin),
            next_request: 0,
        };
        let (events, receiver) = mpsc::channel();
        let errors = Arc::new(Mutex::new(String::new()));
        let stderr_thread = drain_stderr(stderr, Arc::clone(&errors), pid);
        let lines = Arc::clone(&stdin);
        thread::spawn(move || writer(pipe, &lines, pid));
        thread::spawn(move || {
            read_stdout(stdout, parser, events, &stdin, stderr_thread, errors, pid)
        });
        Ok((claude, receiver))
    }

    /// How long a line may wait for `claude` to read it (see [`STALL`]).
    pub fn set_stall_timeout(&mut self, stall: Duration) {
        self.stdin.lock().stall_override = Some(stall);
    }

    pub fn send(&mut self, text: &str) -> io::Result<()> {
        self.write(wire::user_message(text))
    }

    /// Sends a user message with images, as content blocks.
    pub fn send_with(&mut self, text: &str, images: &[h7_backend::Image]) -> io::Result<()> {
        self.write(wire::user_message_with(text, images))
    }

    /// The line of input queued last (a message [`Claude::send`] took, say),
    /// as its write goes: until it is written, `claude` never had it.
    pub fn last_sent(&self) -> Arc<dyn h7_backend::Written> {
        let n = self.stdin.lock().queued;
        Arc::new(InputLine {
            stdin: Arc::clone(&self.stdin),
            n,
        })
    }

    /// Answers approval `request_id`; `input` is the input Claude asked about.
    pub fn approve(
        &mut self,
        request_id: &str,
        input: &Value,
        approval: Approval,
    ) -> io::Result<()> {
        self.reply(wire::approval(request_id, input, &approval))
    }

    /// Answers approval `request_id` and, if it allows, switches the
    /// session's permission mode to `mode` (see
    /// [`wire::approval_setting_mode`]).
    pub fn approve_setting_mode(
        &mut self,
        request_id: &str,
        input: &Value,
        approval: Approval,
        mode: &str,
    ) -> io::Result<()> {
        self.reply(wire::approval_setting_mode(
            request_id,
            input,
            &approval,
            Some(mode),
        ))
    }

    /// Answers question `request_id` with a label per question text.
    pub fn answer(
        &mut self,
        request_id: &str,
        input: &Value,
        answers: &BTreeMap<String, String>,
    ) -> io::Result<()> {
        self.reply(wire::answer(request_id, input, answers))
    }

    /// Closes stdin: the CLI finishes its turn and exits.
    pub fn close(&mut self) {
        self.stdin.close();
    }

    pub fn interrupt(&mut self) -> io::Result<()> {
        self.request(Queue::Reply, json!({"subtype": "interrupt"}))
    }

    pub fn set_model(&mut self, model: &str) -> io::Result<()> {
        self.request(
            Queue::Input,
            json!({"subtype": "set_model", "model": model}),
        )
    }

    pub fn set_mode(&mut self, mode: &str) -> io::Result<()> {
        self.request(
            Queue::Input,
            json!({"subtype": "set_permission_mode", "mode": mode}),
        )
    }

    fn request(&mut self, queue: Queue, request: Value) -> io::Result<()> {
        self.next_request += 1;
        let id = format!("h7-{}", self.next_request);
        self.enqueue(queue, wire::control_request(&id, request))
    }

    fn write(&self, line: String) -> io::Result<()> {
        self.enqueue(Queue::Input, line)
    }

    fn reply(&self, line: String) -> io::Result<()> {
        self.enqueue(Queue::Reply, line)
    }

    fn check_running(&self) -> io::Result<()> {
        let mut process = self.stdin.child();
        let (child, _) = process.as_mut().ok_or_else(exited)?;
        if matches!(child.try_wait(), Ok(None)) {
            Ok(())
        } else {
            Err(exited())
        }
    }

    fn enqueue(&self, queue: Queue, line: String) -> io::Result<()> {
        self.check_running()?;
        self.stdin
            .enqueue(queue, line)
            .map_err(|reason| match reason {
                Stopped::Stalled => io::Error::new(io::ErrorKind::TimedOut, STALLED),
                Stopped::Closed | Stopped::Failed => exited(),
            })
    }

    /// Closes stdin and waits for the process to exit, stopping it after a
    /// moment if it does not.
    pub fn stop(self) {
        self.stop_within(GRACE);
    }

    /// Closes stdin and waits up to `grace` for the process to exit (to
    /// finish writing its chat), then stops it. True if it had to be
    /// killed.
    pub fn stop_within(self, grace: Duration) -> bool {
        self.stdin.close();
        let child = self.stdin.child().take();
        match child {
            Some((child, tree)) => reap(child, &tree, grace),
            None => false,
        }
    }
}

impl Drop for Claude {
    /// Closes stdin; the process gets a moment to exit on its own, then is
    /// stopped, on a thread of its own so that nobody waits for it.
    fn drop(&mut self) {
        self.stdin.close();
        if let Some((child, tree)) = self.stdin.child().take() {
            thread::spawn(move || reap(child, &tree, GRACE));
        }
    }
}

fn exited() -> io::Error {
    io::Error::new(io::ErrorKind::BrokenPipe, "claude has exited")
}

/// Waits up to `grace` for `child` to exit, then kills it. Either way,
/// what it started and left running (tool commands, background shells,
/// MCP servers) is killed too. True if `child` itself was killed.
fn reap(mut child: Child, tree: &Tree, grace: Duration) -> bool {
    let deadline = Instant::now() + grace;
    let mut killed = false;
    while let Ok(None) = child.try_wait() {
        if Instant::now() > deadline {
            killed = child.kill().is_ok();
            break;
        }
        thread::sleep(Duration::from_millis(10));
    }
    tree.kill();
    let _ = child.wait();
    killed
}

/// Why `program` did not start. On Windows a bare name runs only as an
/// `.exe`: an npm install of Claude Code has only a `claude.cmd`.
pub(crate) fn start_error(program: &Path, e: io::Error) -> io::Error {
    let mut why = format!("could not start {}: {e}", program.display());
    if cfg!(windows) && e.kind() == io::ErrorKind::NotFound && program.extension().is_none() {
        why.push_str(&format!(
            " ({}.exe is not on PATH; for an npm install, which has only {0}.cmd, \
             set `claude` in H7's config.toml to its full path)",
            program.display()
        ));
    }
    io::Error::new(e.kind(), why)
}

/// Which way a line went, for [`crate::set_line_tap`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    /// H7 wrote it to the CLI's stdin.
    In,
    /// The CLI printed it on stdout.
    Out,
    /// The CLI printed it on stderr.
    Err,
}

/// One line to or from a `claude` process, as the line tap sees it.
#[derive(Debug)]
pub struct ClaudeLine<'a> {
    pub direction: Direction,
    /// The process.
    pub pid: u32,
    /// Without its line end.
    pub line: &'a str,
}

/// Writes until both queues drain after close, or a pipe write fails.
fn writer(mut stdin: impl Write, lines: &Stdin, pid: u32) {
    while let Some((mut line, input)) = lines.next() {
        line.push('\n');
        if stdin.write_all(line.as_bytes()).is_err() || stdin.flush().is_err() {
            let mut queues = lines.lock();
            queues.stopped.get_or_insert(Stopped::Failed);
            queues.writing = None;
            queues.input.clear();
            queues.replies.clear();
            drop(queues);
            lines.wrote.notify_all();
            return;
        }
        crate::tap_line(Direction::In, pid, line.trim_end_matches('\n'));
        let mut queues = lines.lock();
        queues.writing = None;
        if input {
            queues.written += 1;
        }
        drop(queues);
        lines.wrote.notify_all();
    }
}

/// Turns stdout into events until it closes. A line that is not valid
/// UTF-8 is read with the bad bytes replaced, so it never stops the
/// reader. Answers the parser has for the CLI go to its stdin.
fn read_stdout(
    stdout: impl Read,
    mut parser: Parser,
    events: Sender<Event>,
    stdin: &Stdin,
    stderr_thread: thread::JoinHandle<()>,
    errors: Arc<Mutex<String>>,
    pid: u32,
) {
    let mut reader = BufReader::new(stdout);
    let mut bytes = Vec::new();
    loop {
        bytes.clear();
        match reader.read_until(b'\n', &mut bytes) {
            Ok(0) | Err(_) => break,
            Ok(_) => {}
        }
        let line = String::from_utf8_lossy(&bytes);
        crate::tap_line(Direction::Out, pid, line.trim_end_matches(['\r', '\n']));
        let line_events = parser.line(&line);
        for reply in parser.take_replies() {
            // After close the CLI can still finish its turn. Keep reading
            // to EOF for the remaining events and the real exit reason.
            let reason = match stdin.enqueue(Queue::Reply, reply) {
                Ok(()) | Err(Stopped::Closed) => continue,
                Err(Stopped::Failed) => "claude stdin closed before a control reply",
                Err(Stopped::Stalled) => STALLED,
            };
            crate::log(reason);
            let _ = events.send(Event::Ended {
                reason: reason.into(),
            });
            return;
        }
        for event in line_events {
            if events.send(event).is_err() {
                return;
            }
        }
    }
    let _ = stderr_thread.join();
    let stderr = errors
        .lock()
        .map(|e| e.trim().to_string())
        .unwrap_or_default();
    let reason = if stderr.is_empty() {
        "claude exited".to_string()
    } else {
        format!("claude exited: {stderr}")
    };
    let _ = events.send(Event::Ended { reason });
}

/// Keeps the last few stderr lines for the exit reason.
fn drain_stderr(
    stderr: impl Read + Send + 'static,
    errors: Arc<Mutex<String>>,
    pid: u32,
) -> thread::JoinHandle<()> {
    thread::spawn(move || {
        let mut tail: Vec<String> = Vec::new();
        for line in BufReader::new(stderr).lines().map_while(Result::ok) {
            crate::tap_line(Direction::Err, pid, &line);
            tail.push(line);
            if tail.len() > 5 {
                tail.remove(0);
            }
        }
        if let Ok(mut errors) = errors.lock() {
            *errors = tail.join("\n");
        }
    })
}

/// Whether `program --help` names `flag` (such as `--resume-session-at`):
/// how H7 learns what this CLI can do. False if it cannot be run, or does
/// not answer in 10 seconds.
pub fn help_has(program: &Path, flag: &str) -> bool {
    let mut command = Command::new(program);
    command
        .arg("--help")
        .current_dir(std::env::temp_dir())
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    hide_console(&mut command);
    tree::own_group(&mut command);
    let Ok(mut child) = command.spawn() else {
        return false;
    };
    // A `.cmd` shim's node, and whatever it starts, go with it.
    let tree = Tree::of(&child);
    let Some(mut stdout) = child.stdout.take() else {
        tree.kill();
        let _ = child.kill();
        let _ = child.wait();
        return false;
    };
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let mut text = String::new();
        let _ = stdout.read_to_string(&mut text);
        let _ = tx.send(text);
    });
    let text = rx.recv_timeout(Duration::from_secs(10)).unwrap_or_default();
    tree.kill();
    let _ = child.kill();
    let _ = child.wait();
    text.split(|c: char| c.is_whitespace() || c == ',')
        .any(|word| word == flag)
}

pub(crate) use h7_backend::proc::hide_console;

#[cfg(test)]
mod tests {
    use super::*;

    fn read_events(stdin: &Stdin, stdout: &[u8], stderr: &'static [u8]) -> Vec<Event> {
        let (events, received) = mpsc::channel();
        let errors = Arc::new(Mutex::new(String::new()));
        let drain = drain_stderr(stderr, Arc::clone(&errors), 0);
        read_stdout(stdout, Parser::new(), events, stdin, drain, errors, 0);
        received.try_iter().collect()
    }

    #[test]
    fn replies_go_ahead_of_a_full_input_queue_and_drain_on_close() {
        let stdin = Stdin::default();
        stdin
            .lock()
            .input
            .extend((0..STDIN_QUEUE).map(|i| i.to_string()));
        let stdout =
            br#"{"type":"control_request","request_id":"r1","request":{"subtype":"elicitation"}}
{"type":"control_request","request_id":"r2","request":{"subtype":"elicitation"}}"#;
        // The reader can reach EOF before the writer even starts.
        let seen = read_events(&stdin, stdout, b"");
        assert!(matches!(
            seen.as_slice(),
            [
                Event::Notice { .. },
                Event::Notice { .. },
                Event::Ended { .. }
            ]
        ));
        stdin.close();
        let mut bytes = Vec::new();
        writer(&mut bytes, &stdin, 0);
        let written = String::from_utf8(bytes).unwrap();
        let mut lines = written.lines();
        for id in ["r1", "r2"] {
            let reply: Value = serde_json::from_str(lines.next().unwrap()).unwrap();
            assert_eq!(reply["response"]["request_id"], id);
        }
        assert!(lines.eq((0..STDIN_QUEUE).map(|i| i.to_string())));
    }

    const LATE_REQUEST: &[u8] =
        br#"{"type":"control_request","request_id":"r1","request":{"subtype":"elicitation"}}
{"type":"assistant","message":{"content":[{"type":"text","text":"after"}]}}"#;

    #[test]
    fn after_close_a_late_request_does_not_hide_output_or_stderr() {
        let stdin = Stdin::default();
        stdin.close();
        let seen = read_events(&stdin, LATE_REQUEST, b"last error\n");
        assert!(matches!(&seen[0], Event::Notice { text } if text.contains("elicitation")));
        assert_eq!(
            seen[1..],
            [
                Event::Text {
                    text: "after".into()
                },
                Event::Ended {
                    reason: "claude exited: last error".into()
                },
            ]
        );
        assert!(stdin.lock().replies.is_empty());
    }

    #[test]
    fn a_reply_after_a_failed_write_ends_the_stream() {
        let stdin = Stdin::default();
        stdin.enqueue(Queue::Reply, "first".into()).unwrap();
        // A zero-length slice fails write_all.
        writer(&mut [][..], &stdin, 0);
        assert_eq!(
            read_events(&stdin, LATE_REQUEST, b""),
            [Event::Ended {
                reason: "claude stdin closed before a control reply".into()
            }]
        );
    }

    #[test]
    fn an_automatic_reply_detects_a_stalled_writer() {
        let stdin = Stdin::default();
        stdin.enqueue(Queue::Input, "first".into()).unwrap();
        // The writer took the line but hasn't finished it.
        assert!(stdin.next().is_some());
        stdin.lock().stall_override = Some(Duration::ZERO);
        assert_eq!(
            read_events(&stdin, LATE_REQUEST, b""),
            [Event::Ended {
                reason: STALLED.into()
            }]
        );
        assert!(stdin.lock().replies.is_empty());
    }

    #[test]
    fn a_fork_resumes_as_a_new_chat_maybe_at_a_message() {
        let mut launch = Launch::new("claude", ".");
        launch.fork_session = true;
        // Nothing to fork without a chat to resume.
        assert!(!launch.args().contains(&"--fork-session".to_string()));
        launch.resume = Some("c1".into());
        let args = launch.args();
        assert!(args.contains(&"--fork-session".to_string()));
        assert!(!args.contains(&"--resume-session-at".to_string()));
        launch.resume_at = Some("m7".into());
        let args = launch.args();
        let at = args
            .iter()
            .position(|a| a == "--resume-session-at")
            .unwrap();
        assert_eq!(args[at + 1], "m7");
    }

    // A line that is not valid UTF-8 used to end the reader: no more
    // events until claude exited.
    #[test]
    fn a_line_that_is_not_utf8_does_not_stop_the_reader() {
        let mut out = Vec::new();
        out.extend_from_slice(b"{\"type\":\"assistant\",\"message\":{\"content\":[{\"type\":\"text\",\"text\":\"bad \xff byte\"}]}}\n");
        out.extend_from_slice(b"{\"type\":\"assistant\",\"message\":{\"content\":[{\"type\":\"text\",\"text\":\"after\"}]}}\n");
        let seen = read_events(&Stdin::default(), &out, b"");
        assert_eq!(
            seen,
            [
                Event::Text {
                    text: "bad \u{fffd} byte".into()
                },
                Event::Text {
                    text: "after".into()
                },
                Event::Ended {
                    reason: "claude exited".into()
                },
            ]
        );
    }
}
