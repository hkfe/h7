//! Runs one `claude` process: its arguments, a thread that writes its
//! stdin, and a thread that turns its stdout into events.
//!
//! Nothing here blocks its caller on the process: lines for stdin go
//! through a bounded queue to the writer thread, and dropping a [`Claude`]
//! lets it exit (or stops it) on a thread of its own.

use std::collections::BTreeMap;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver, Sender, SyncSender, TrySendError};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::event::Event;
use crate::parse::Parser;
use crate::tree::{self, Tree};
use crate::wire::{self, Approval};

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

/// How many lines may wait for `claude` to read them. More means it has
/// stopped reading: it is stopped.
pub const STDIN_QUEUE: usize = 64;

/// How long a `claude` whose stdin closed gets to exit before it is killed.
const GRACE: Duration = Duration::from_secs(1);

/// How long one line may wait for `claude` to read it. A `claude` that
/// reads nothing for longer has stopped reading: it is stopped.
pub const STALL: Duration = Duration::from_secs(30);

/// The queue to the stdin writer thread, while stdin is open.
type Stdin = Arc<Mutex<Option<SyncSender<String>>>>;

/// Closes stdin (once the lines queued before are written).
fn close_stdin(stdin: &Stdin) {
    *stdin.lock().unwrap_or_else(|e| e.into_inner()) = None;
}

/// A running `claude`. Dropping it closes stdin and stops the process, on
/// a thread of its own; [`Claude::stop`] waits for that.
pub struct Claude {
    /// Taken when it stops, with what it started.
    child: Option<(Child, Tree)>,
    /// Lines for the writer thread; `None` once stdin is closed. Shared
    /// with the stdout reader, which answers the control requests H7 does
    /// not handle. Setting it to `None` closes stdin after any reply
    /// already waiting for space.
    stdin: Stdin,
    /// When the writer thread began the line it is writing, if it is
    /// writing one: `claude` has not read it yet.
    writing: Arc<Mutex<Option<Instant>>>,
    /// See [`STALL`].
    stall: Duration,
    next_request: u64,
}

impl Claude {
    /// Starts `claude`. Its events arrive on the receiver, ending with
    /// [`Event::Ended`] when the process exits. With `H7_CLAUDE_INITIALIZE=1`
    /// the first line to the CLI is `initialize` with no hooks.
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
        let writing = Arc::new(Mutex::new(None));
        let queue = (child.stdin.take()).map(|stdin| writer(stdin, Arc::clone(&writing)));
        let stdin: Stdin = Arc::new(Mutex::new(queue));
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| io::Error::other("no stdout"))?;
        let stderr = child
            .stderr
            .take()
            .ok_or_else(|| io::Error::other("no stderr"))?;
        let (events, receiver) = mpsc::channel();
        let errors = Arc::new(Mutex::new(String::new()));
        let stderr_thread = drain_stderr(stderr, Arc::clone(&errors));
        let replies = Arc::clone(&stdin);
        let mut parser = Parser::with_context(launch.context_tokens);
        let mut claude = Claude {
            child: Some((child, tree)),
            stdin,
            writing,
            stall: STALL,
            next_request: 0,
        };
        // Queue this before the stdout reader or the caller can send a line.
        if std::env::var_os("H7_CLAUDE_INITIALIZE").is_some_and(|v| v == "1") {
            claude.write(&parser.initialize())?;
        }
        thread::spawn(move || read_stdout(stdout, parser, events, replies, stderr_thread, errors));
        Ok((claude, receiver))
    }

    /// How long a line may wait for `claude` to read it (see [`STALL`]).
    pub fn set_stall_timeout(&mut self, stall: Duration) {
        self.stall = stall;
    }

    pub fn send(&mut self, text: &str) -> io::Result<()> {
        self.write(&wire::user_message(text))
    }

    /// Sends a user message with images, as content blocks.
    pub fn send_with(&mut self, text: &str, images: &[wire::Image]) -> io::Result<()> {
        self.write(&wire::user_message_with(text, images))
    }

    /// Answers approval `request_id`; `input` is the input Claude asked about.
    pub fn approve(
        &mut self,
        request_id: &str,
        input: &Value,
        approval: Approval,
    ) -> io::Result<()> {
        self.write(&wire::approval(request_id, input, &approval))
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
        self.write(&wire::approval_setting_mode(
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
        self.write(&wire::answer(request_id, input, answers))
    }

    /// Closes stdin: the CLI finishes its turn and exits.
    pub fn close(&mut self) {
        close_stdin(&self.stdin);
    }

    pub fn interrupt(&mut self) -> io::Result<()> {
        self.request(json!({"subtype": "interrupt"}))
    }

    pub fn set_model(&mut self, model: &str) -> io::Result<()> {
        self.request(json!({"subtype": "set_model", "model": model}))
    }

    pub fn set_mode(&mut self, mode: &str) -> io::Result<()> {
        self.request(json!({"subtype": "set_permission_mode", "mode": mode}))
    }

    fn request(&mut self, request: Value) -> io::Result<()> {
        self.next_request += 1;
        let id = format!("h7-{}", self.next_request);
        self.write(&wire::control_request(&id, request))
    }

    /// Queues a line for stdin; it never waits for `claude` to read. An
    /// error if it has exited, or if it stopped reading: a line waited
    /// longer than the stall timeout, or the queue is full (then it is
    /// killed: its events end with [`Event::Ended`]).
    fn write(&mut self, line: &str) -> io::Result<()> {
        let exited = || io::Error::new(io::ErrorKind::BrokenPipe, "claude has exited");
        let (child, tree) = self.child.as_mut().ok_or_else(exited)?;
        if !matches!(child.try_wait(), Ok(None)) {
            return Err(exited());
        }
        let stalled = || {
            io::Error::new(
                io::ErrorKind::TimedOut,
                "claude stopped reading its input and was stopped",
            )
        };
        let waiting = *self.writing.lock().unwrap_or_else(|p| p.into_inner());
        if waiting.is_some_and(|since| since.elapsed() > self.stall) {
            let _ = child.kill();
            tree.kill();
            return Err(stalled());
        }
        let sent = {
            let stdin = self.stdin.lock().unwrap_or_else(|e| e.into_inner());
            let stdin = stdin.as_ref().ok_or_else(exited)?;
            stdin.try_send(format!("{line}\n"))
        };
        match sent {
            Ok(()) => Ok(()),
            Err(TrySendError::Disconnected(_)) => Err(exited()),
            Err(TrySendError::Full(_)) => {
                let _ = child.kill();
                tree.kill();
                Err(stalled())
            }
        }
    }

    /// Closes stdin and waits for the process to exit, stopping it after a
    /// moment if it does not.
    pub fn stop(self) {
        self.stop_within(GRACE);
    }

    /// Closes stdin and waits up to `grace` for the process to exit (to
    /// finish writing its chat), then stops it. True if it had to be
    /// killed.
    pub fn stop_within(mut self, grace: Duration) -> bool {
        close_stdin(&self.stdin);
        match self.child.take() {
            Some((child, tree)) => reap(child, &tree, grace),
            None => false,
        }
    }
}

impl Drop for Claude {
    /// Closes stdin; the process gets a moment to exit on its own, then is
    /// stopped, on a thread of its own so that nobody waits for it.
    fn drop(&mut self) {
        close_stdin(&self.stdin);
        if let Some((child, tree)) = self.child.take() {
            thread::spawn(move || reap(child, &tree, GRACE));
        }
    }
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

/// Starts the thread that writes queued lines to `stdin`. Stdin closes
/// when the queue's sender is dropped and the lines before are written,
/// or when a write fails.
/// `writing` holds when the line being written was begun.
fn writer(mut stdin: ChildStdin, writing: Arc<Mutex<Option<Instant>>>) -> SyncSender<String> {
    let (lines, queue) = mpsc::sync_channel::<String>(STDIN_QUEUE);
    thread::spawn(move || {
        let mark = |at: Option<Instant>| *writing.lock().unwrap_or_else(|p| p.into_inner()) = at;
        for line in queue {
            mark(Some(Instant::now()));
            if stdin.write_all(line.as_bytes()).is_err() || stdin.flush().is_err() {
                return;
            }
            mark(None);
        }
    });
    lines
}

/// Turns stdout into events until it closes. A line that is not valid
/// UTF-8 is read with the bad bytes replaced, so it never stops the
/// reader. Answers the parser has for the CLI go to its stdin.
fn read_stdout(
    stdout: impl Read,
    mut parser: Parser,
    events: Sender<Event>,
    stdin: Stdin,
    stderr_thread: thread::JoinHandle<()>,
    errors: Arc<Mutex<String>>,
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
        let line_events = parser.line(&line);
        for reply in parser.take_replies() {
            // The writer drains independently. Leave the lock free for
            // close and stop while this reply waits for a slot.
            let sender = stdin.lock().unwrap_or_else(|e| e.into_inner()).clone();
            if sender.is_none_or(|tx| tx.send(format!("{reply}\n")).is_err()) {
                let reason = "claude stdin closed before a control reply";
                crate::log(reason);
                let _ = events.send(Event::Ended {
                    reason: reason.into(),
                });
                return;
            }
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
) -> thread::JoinHandle<()> {
    thread::spawn(move || {
        let mut tail: Vec<String> = Vec::new();
        for line in BufReader::new(stderr).lines().map_while(Result::ok) {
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

#[cfg(windows)]
pub(crate) fn hide_console(command: &mut Command) {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    command.creation_flags(CREATE_NO_WINDOW);
}

#[cfg(not(windows))]
pub(crate) fn hide_console(_command: &mut Command) {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_control_reply_waits_for_space_in_the_stdin_queue() {
        let (sender, queue) = mpsc::sync_channel(1);
        let stdin = Arc::new(Mutex::new(Some(sender)));
        let (events, received) = mpsc::channel();
        let stdout =
            br#"{"type":"control_request","request_id":"r1","request":{"subtype":"elicitation"}}
{"type":"control_request","request_id":"r2","request":{"subtype":"elicitation"}}"#;
        let reader = thread::spawn(move || {
            read_stdout(
                &stdout[..],
                Parser::new(),
                events,
                stdin,
                thread::spawn(|| {}),
                Arc::new(Mutex::new(String::new())),
            )
        });
        // The first notice follows its reply, so the one slot is full.
        // The second notice must wait until the writer takes that line.
        let wait = Duration::from_secs(5);
        assert!(matches!(
            received.recv_timeout(wait),
            Ok(Event::Notice { .. })
        ));
        assert_eq!(
            received.recv_timeout(Duration::from_millis(100)),
            Err(mpsc::RecvTimeoutError::Timeout)
        );
        for id in ["r1", "r2"] {
            let line = queue.recv_timeout(wait).unwrap();
            let reply: Value = serde_json::from_str(&line).unwrap();
            assert_eq!(reply["response"]["request_id"], id);
        }
        reader.join().unwrap();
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
        let (events, received) = mpsc::channel();
        let stdin: Stdin = Arc::new(Mutex::new(None));
        read_stdout(
            io::Cursor::new(out),
            Parser::new(),
            events,
            stdin,
            thread::spawn(|| {}),
            Arc::new(Mutex::new(String::new())),
        );
        let seen: Vec<Event> = received.try_iter().collect();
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
