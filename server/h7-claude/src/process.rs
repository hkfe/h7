//! Runs one `claude` process: its arguments, a thread that writes its
//! stdin, and a thread that turns its stdout into events.
//!
//! Nothing here blocks its caller on the process. The stdin writer takes
//! control replies and interrupts before bounded user input. Dropping a
//! [`Claude`] lets it exit (or stops it) on a thread of its own.

use std::collections::{BTreeMap, VecDeque};
use std::ffi::OsString;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use h7_backend::tree::{self, Tree};
use h7_backend::{Approval, Event};
use serde_json::{Value, json};

use crate::parse::Parser;
use crate::steer::Steering;
use crate::wire;
use crate::workflow::Workflows;

/// How to start `claude`.
#[derive(Debug, Clone, PartialEq)]
pub struct Launch {
    /// The `claude` executable.
    pub program: PathBuf,
    /// What the backend calls it, when `program` is where that was found on
    /// the PATH (`claude`): the models it offers are looked up by this.
    pub named: Option<PathBuf>,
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
    /// Changes to the server's environment: a value sets a variable,
    /// `None` removes it (the thread's environment).
    pub env: BTreeMap<String, Option<String>>,
    /// Ask for subagents' text in the stream (`--forward-subagent-text`),
    /// when the CLI lists it.
    pub forward_subagent_text: bool,
    /// H7's own MCP server, through its `--mcp-config` file.
    pub mcp: Option<h7_backend::McpServer>,
}

impl Launch {
    pub fn new(program: impl Into<PathBuf>, cwd: impl Into<PathBuf>) -> Self {
        Launch {
            program: program.into(),
            named: None,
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
            env: BTreeMap::new(),
            forward_subagent_text: false,
            mcp: None,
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
        if self.forward_subagent_text {
            args.push("--forward-subagent-text".into());
        }
        args.extend(crate::launch::mcp_args(self.mcp.as_ref()));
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
    /// A reply that does not overtake the input before it: an interrupt
    /// that drops steered messages, which must have come.
    InOrder,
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
    /// Each with whether it is a line of input ([`Queue::InOrder`]).
    replies: VecDeque<(String, bool)>,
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
            Queue::Reply | Queue::InOrder => {
                if matches!(queue, Queue::InOrder) {
                    let Queues { input, replies, .. } = &mut *queues;
                    replies.extend(input.drain(..).map(|line| (line, true)));
                }
                queues.replies.push_back((line, false));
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
                Some(reply) => Some(reply),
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
    /// Shared with the stdout reader, which learns whether this launch
    /// takes a user line mid-turn and what becomes of each.
    steering: Arc<Steering>,
}

impl Claude {
    /// Starts `claude`. Its events arrive on the receiver, ending with
    /// [`Event::Ended`] when the process exits. With [`Launch::hooks`] the
    /// first line to the CLI is `initialize` with every hook; else it is
    /// `initialize` with none, for the models in its answer, unless
    /// `H7_CLAUDE_INITIALIZE=0`. A CLI that refuses it, or never answers,
    /// works as it would without.
    pub fn spawn(launch: &Launch) -> io::Result<(Claude, Receiver<Event>)> {
        let mut command = Command::new(&launch.program);
        command
            .args(launch.args())
            .envs(crate::launch::mcp_env(launch.mcp.as_ref()))
            .current_dir(&launch.cwd)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        h7_backend::proc::no_folder_programs(&mut command, &launch.program);
        h7_backend::proc::set_env(&mut command, &launch.env);
        // After the thread's variables: a parent session's markers go even
        // if the thread's shell had them.
        let keys = std::env::vars_os().map(|(key, _)| key);
        let thread_keys = launch.env.keys().map(OsString::from);
        launch_env(&mut command, launch, keys.chain(thread_keys));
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
        let mut parser = Parser::with_context(launch.context_tokens)
            .learning([Some(&launch.program), launch.named.as_ref()]);
        let steering = parser.steering();
        // Queue initialize before either thread starts. Even if the child
        // already exited, the reader must report its stderr in Ended.
        if launch.hooks {
            stdin
                .lock()
                .replies
                .push_back((parser.initialize(crate::wire::HookEvent::ALL), false));
        } else if std::env::var_os("H7_CLAUDE_INITIALIZE").is_none_or(|v| v != "0") {
            stdin
                .lock()
                .replies
                .push_back((parser.initialize(&[]), false));
        }
        let claude = Claude {
            stdin: Arc::clone(&stdin),
            next_request: 0,
            steering,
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

    /// Whether this launch takes a user line mid-turn (see `steer.rs`):
    /// false until its `init` line, which comes with the first turn.
    pub fn steers(&self) -> bool {
        self.steering.on()
    }

    /// Writes a user line into the running turn, known by `uuid`: what
    /// becomes of it comes as [`Event::Steered`].
    pub fn steer(
        &mut self,
        uuid: &str,
        text: &str,
        images: &[h7_backend::Image],
    ) -> io::Result<()> {
        // First: the answer can come before `write` returns.
        self.steering.wrote(uuid);
        let sent = self.write(wire::steered_message(uuid, text, images));
        if sent.is_err() {
            self.steering.settled(uuid);
        }
        sent
    }

    /// Closes stdin: the CLI finishes its turn and exits.
    pub fn close(&mut self) {
        self.stdin.close();
    }

    pub fn interrupt(&mut self) -> io::Result<()> {
        // Dropped only if it came: with no overtaking.
        let (queue, request) = match self.steering.drops_now() {
            true => (
                Queue::InOrder,
                json!({"subtype": "interrupt", "cancel_queued": true}),
            ),
            false => (Queue::Reply, json!({"subtype": "interrupt"})),
        };
        self.request(queue, request)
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
             set `program` under `[backends.claude]` in H7's config.toml to its full path)",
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

/// What the tap sees in place of the answer to `initialize`.
const HIDDEN: &str = "(hidden by H7: the answer to initialize can hold account details)";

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
    let mut workflows = Workflows::default();
    loop {
        bytes.clear();
        match reader.read_until(b'\n', &mut bytes) {
            Ok(0) | Err(_) => break,
            Ok(_) => {}
        }
        let line = String::from_utf8_lossy(&bytes);
        let seen = line.trim_end_matches(['\r', '\n']);
        // The tap is written to files people share.
        let seen = if parser.may_hold_account(seen) {
            HIDDEN
        } else {
            seen
        };
        crate::tap_line(Direction::Out, pid, seen);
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
            workflows.before(&event);
            if events.send(event.clone()).is_err() {
                return;
            }
            workflows.after(&event, &events);
        }
    }
    workflows.stop();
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
/// how H7 learns what this CLI can do. False if it cannot be run, exits
/// with a failure (even after printing help), or does not answer in 10
/// seconds.
pub fn help_has(program: &Path, flag: &str) -> bool {
    help_text(program).is_some_and(|text| help_lists(&text, flag))
}

/// [`help_has`], with the changes `env` makes to the server's environment
/// (a thread's: its PATH may pick another `claude`), run in folder `cwd`
/// (a shim, asdf's or mise's, picks a `claude` by the folder).
pub fn help_has_in(
    program: &Path,
    flag: &str,
    env: &BTreeMap<String, Option<String>>,
    cwd: &Path,
) -> bool {
    help_text_in(program, env, cwd).is_some_and(|text| help_lists(&text, flag))
}

/// Like [`help_has`], but `None` when `--help` gave no answer: it could
/// not be run, did not answer in 10 seconds, failed, or printed nothing.
/// This waits for `--help`.
pub(crate) fn help_now(program: &Path, flag: &str) -> Option<bool> {
    help_text(program).map(|text| help_lists(&text, flag))
}

/// What `program --help` prints; `None` if it cannot be run, prints
/// nothing, or does not read through and exit with success in 10 seconds.
fn help_text(program: &Path) -> Option<String> {
    help_text_in(program, &BTreeMap::new(), &std::env::temp_dir())
}

/// [`help_text`] in a thread's environment `env` and folder `cwd` (see
/// [`help_has_in`]).
fn help_text_in(
    program: &Path,
    env: &BTreeMap<String, Option<String>>,
    cwd: &Path,
) -> Option<String> {
    cli_text_in(program, "--help", env, cwd)
}

/// What `program <arg>` prints in a thread's environment `env` and folder
/// `cwd`; `None` as for [`help_text`].
fn cli_text_in(
    program: &Path,
    arg: &str,
    env: &BTreeMap<String, Option<String>>,
    cwd: &Path,
) -> Option<String> {
    let mut command = Command::new(program);
    h7_backend::proc::set_env(&mut command, env);
    // A `.cmd` shim's `cmd` never runs a `node` from the folder itself.
    if cfg!(windows) {
        command.env("NoDefaultCurrentDirectoryInExePath", "1");
    }
    command
        .arg(arg)
        .current_dir(cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    scrub_env(&mut command, std::env::vars_os().map(|(key, _)| key));
    hide_console(&mut command);
    tree::own_group(&mut command);
    let mut child = command.spawn().ok()?;
    // A `.cmd` shim's node, and whatever it starts, go with it.
    let tree = Tree::of(&child);
    let deadline = Instant::now() + Duration::from_secs(10);
    let text = child.stdout.take().and_then(|mut stdout| {
        let (tx, rx) = mpsc::channel();
        thread::spawn(move || {
            let mut text = String::new();
            let _ = tx.send(stdout.read_to_string(&mut text).map(|_| text));
        });
        rx.recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .ok()?
            .ok()
    });
    // Only a run that exits with success answers: text from one that
    // failed may be an error, or cut short.
    let mut succeeded = false;
    while text.is_some() && Instant::now() < deadline {
        match child.try_wait() {
            Ok(Some(status)) => {
                succeeded = status.success();
                break;
            }
            Ok(None) => thread::sleep(Duration::from_millis(10)),
            Err(_) => break,
        }
    }
    tree.kill();
    let _ = child.kill();
    let _ = child.wait();
    text.filter(|text| succeeded && !text.trim().is_empty())
}

/// Whether `--help` output `text` declares option `flag`: on a line of
/// its own that starts with options (`  -p, --print <x>  What it does`),
/// before the description. A flag named only in prose does not count,
/// even prose that starts a line with it (`  --x was removed`).
fn help_lists(text: &str, flag: &str) -> bool {
    text.lines().any(|line| {
        let options = line.trim_start();
        // Wrapped descriptions are indented deeper than declarations.
        if line.len() - options.len() > 6 || !options.starts_with('-') {
            return false;
        }
        // Two or more spaces, or a tab, start the description.
        let options = options.split('\t').next().unwrap_or_default();
        let options = options.split("  ").next().unwrap_or_default();
        let mut words = options
            .split(|c: char| c.is_whitespace() || c == ',')
            .filter(|word| !word.is_empty());
        // Before the description only options and their values
        // (`<file>`, `[value]`) come: any other word makes it prose.
        let declared = words
            .clone()
            .all(|word| word.starts_with(['-', '<', '[']) || word.ends_with(['>', ']']));
        declared && words.any(|word| word == flag)
    })
}

/// Variables a `claude` sets for the programs it runs. An H7 server
/// started from a Claude Code shell has them, and a `claude` that sees
/// them acts as if it were nested in that session (or reaches its
/// messaging socket with its token). Only these go: every other
/// `CLAUDE_CODE_*` variable is a user's or operator's setting (sign-in,
/// provider, limits, certificates, ...) and stays; for
/// `CLAUDE_CODE_EFFORT_LEVEL` see [`launch_env`].
const MARKERS: &[&str] = &[
    "CLAUDECODE",
    "CLAUDE_CODE_ENTRYPOINT",
    "CLAUDE_CODE_SSE_PORT",
    "CLAUDE_CODE_SESSION_ID",
    "CLAUDE_CODE_CHILD_SESSION",
    "CLAUDE_CODE_BRIDGE_SESSION_ID",
    "CLAUDE_CODE_REMOTE",
    "CLAUDE_CODE_REMOTE_SESSION_ID",
    "CLAUDE_CODE_MESSAGING_SOCKET",
    "CLAUDE_CODE_MESSAGING_TOKEN",
    "CLAUDE_CODE_CHILD_NOTES_DIR",
    "CLAUDE_CODE_EXECPATH",
    "CLAUDE_CODE_SESSION_ATTENDED",
    "CLAUDE_CODE_STARTER_READS_FOLDER_SETTINGS",
    "CLAUDE_PID",
    "CLAUDE_EFFORT",
    // A parent session's own switch: H7 asks for subagents' text only
    // when `H7_CLAUDE_FORWARD_SUBAGENT_TEXT=1` says so.
    "CLAUDE_CODE_FORWARD_SUBAGENT_TEXT",
];

/// Leaves a parent Claude Code session's [`MARKERS`] out of `command`'s
/// environment. `keys` are the names in H7's own environment.
pub(crate) fn scrub_env(command: &mut Command, keys: impl IntoIterator<Item = OsString>) {
    for key in keys {
        let Some(name) = key.to_str() else { continue };
        // Windows names ignore case.
        if MARKERS.contains(&name.to_ascii_uppercase().as_str()) {
            command.env_remove(&key);
        }
    }
}

/// The user's own default effort. It takes precedence over `--effort`.
const EFFORT_LEVEL: &str = "CLAUDE_CODE_EFFORT_LEVEL";

/// [`scrub_env`] for a chat. A chat with an effort of its own also leaves
/// out [`EFFORT_LEVEL`], which would quietly override it; one at the
/// default effort (no `--effort`) keeps the user's level.
fn launch_env(command: &mut Command, launch: &Launch, keys: impl IntoIterator<Item = OsString>) {
    let keys: Vec<OsString> = keys.into_iter().collect();
    scrub_env(command, keys.iter().cloned());
    if launch.effort.is_none() {
        return;
    }
    for key in keys {
        // Windows names ignore case.
        if key
            .to_str()
            .is_some_and(|name| name.eq_ignore_ascii_case(EFFORT_LEVEL))
        {
            command.env_remove(&key);
        }
    }
}

/// Where a `--help` probe for a program and flag is.
#[derive(Debug, Clone, Copy)]
enum Probe {
    /// Not answered yet.
    Asking,
    /// Read from real `--help` output at that time.
    Known(bool, Instant),
    /// The last ask could not run or did not answer: no answer, even if an
    /// earlier one was known (a `claude` that cannot answer now may have
    /// dropped the flag).
    Failed,
}

/// How often a probe asks `--help` again while it is read, as a `claude`
/// can update itself.
const ASK_EVERY: Duration = Duration::from_secs(5 * 60);

/// How long after a failed `--help` it is asked again.
const RETRY: Duration = Duration::from_secs(60);

/// How long a `--help` answer is trusted. It is asked again well before
/// this, so an answer runs out only while `--help` hangs.
const REFRESH: Duration = Duration::from_secs(10 * 60);

/// How long a probe nobody reads keeps asking. A `claude` found at a new
/// path (an npm shim replaced by a native install, say) gets a probe of
/// its own; the old path's stops a day after its last read.
const IDLE: Duration = Duration::from_secs(24 * 60 * 60);

/// When a probe asks again, and how long its answers hold.
#[derive(Debug, Clone, Copy)]
struct Timing {
    every: Duration,
    retry: Duration,
    valid: Duration,
    idle: Duration,
}

const TIMING: Timing = Timing {
    every: ASK_EVERY,
    retry: RETRY,
    valid: REFRESH,
    idle: IDLE,
};

type Key = (PathBuf, String);

/// Each probe, and when it was last read.
static PROBES: Mutex<BTreeMap<Key, (Probe, Instant)>> = Mutex::new(BTreeMap::new());

/// [`help_has`] without waiting: `None` until a thread of its own has the
/// answer. The first call for a program and flag starts that thread, which
/// asks `--help` again every five minutes (a minute after a failure) until
/// nobody has called for a day; later calls only read its answer. An
/// answer is trusted for ten minutes; one that could not be read is `None`.
pub fn help_has_later(program: &Path, flag: &str) -> Option<bool> {
    keep_asking(program, flag, TIMING, help_text);
    help_answer(program, flag)
}

/// What [`help_has_later`] knows now, without starting a probe.
pub fn help_answer(program: &Path, flag: &str) -> Option<bool> {
    answer(program, flag, TIMING.valid)
}

fn answer(program: &Path, flag: &str, valid: Duration) -> Option<bool> {
    let probes = PROBES.lock().unwrap_or_else(PoisonError::into_inner);
    match probes.get(&(program.to_path_buf(), flag.to_string())) {
        Some((Probe::Known(has, at), _)) if at.elapsed() < valid => Some(*has),
        _ => None,
    }
}

/// Starts the thread that asks `help` about `flag` now and again, unless
/// one already does; either way the probe counts as read now. The thread
/// ends, and forgets its answer, once nobody has read it for `timing.idle`.
fn keep_asking(
    program: &Path,
    flag: &str,
    timing: Timing,
    mut help: impl FnMut(&Path) -> Option<String> + Send + 'static,
) {
    let key = (program.to_path_buf(), flag.to_string());
    {
        let mut probes = PROBES.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some((_, read)) = probes.get_mut(&key) {
            *read = Instant::now();
            return;
        }
        probes.insert(key.clone(), (Probe::Asking, Instant::now()));
    }
    thread::spawn(move || {
        loop {
            let (probe, wait) = match help(&key.0) {
                Some(text) => (
                    Probe::Known(help_lists(&text, &key.1), Instant::now()),
                    timing.every,
                ),
                None => (Probe::Failed, timing.retry),
            };
            {
                let mut probes = PROBES.lock().unwrap_or_else(PoisonError::into_inner);
                if let Some(entry) = probes.get_mut(&key) {
                    entry.0 = probe;
                }
            }
            thread::sleep(wait);
            let mut probes = PROBES.lock().unwrap_or_else(PoisonError::into_inner);
            if probes
                .get(&key)
                .is_some_and(|(_, read)| read.elapsed() >= timing.idle)
            {
                probes.remove(&key);
                return;
            }
        }
    });
}

pub(crate) use h7_backend::proc::hide_console;

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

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
        assert!(matches!(&seen[0], Event::Notice { text, .. } if text.contains("elicitation")));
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

    // A stop right after a steered message: it must not come first, or
    // Claude goes on with the message.
    #[test]
    fn an_interrupt_that_drops_messages_goes_after_them() {
        let stdin = Stdin::default();
        for (queue, line) in [
            (Queue::Input, "steered"),
            (Queue::Reply, "reply"),
            (Queue::InOrder, "interrupt"),
            (Queue::Input, "next"),
            (Queue::Reply, "approval"),
        ] {
            stdin.enqueue(queue, line.into()).unwrap();
        }
        stdin.close();
        let sent: Vec<(String, bool)> = std::iter::from_fn(|| stdin.next()).collect();
        let sent: Vec<(&str, bool)> = sent.iter().map(|(line, i)| (line.as_str(), *i)).collect();
        assert_eq!(
            sent,
            [
                ("reply", false),
                ("steered", true),
                ("interrupt", false),
                ("approval", false),
                ("next", true),
            ]
        );
        assert_eq!(stdin.lock().taken, 2);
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

    const LISTS: &str = "  --forward-subagent-text";
    const DROPS: &str = "  --resume <id>";
    const FLAG: &str = "--forward-subagent-text";

    /// Starts a probe of `program` whose every `--help` waits for the next
    /// value sent: `None` fails, `Some` is its text.
    fn scripted(program: &Path, timing: Timing) -> mpsc::Sender<Option<&'static str>> {
        let (send, asks) = mpsc::channel::<Option<&'static str>>();
        keep_asking(program, FLAG, timing, move |_| match asks.recv() {
            Ok(text) => text.map(String::from),
            // The test is over: the probe never answers again.
            Err(_) => loop {
                thread::park();
            },
        });
        send
    }

    fn state(program: &Path) -> Probe {
        let probes = PROBES.lock().unwrap_or_else(PoisonError::into_inner);
        probes[&(program.to_path_buf(), FLAG.to_string())].0
    }

    /// Waits up to 10 seconds for the probe of `program` to be `want`.
    fn wait_for(program: &Path, want: fn(Probe) -> bool) {
        let start = Instant::now();
        while !want(state(program)) {
            assert!(
                start.elapsed() < Duration::from_secs(10),
                "{:?}",
                state(program)
            );
            thread::sleep(Duration::from_millis(5));
        }
    }

    // A --help that could not be read is not an answer: it is asked again
    // after the retry time, and only a real answer is kept.
    #[test]
    fn a_failed_help_probe_is_asked_again() {
        let program = Path::new("no-such-claude-for-the-retry-test");
        let timing = Timing {
            every: Duration::ZERO,
            retry: Duration::ZERO,
            valid: REFRESH,
            idle: IDLE,
        };
        let asks = scripted(program, timing);
        assert!(matches!(state(program), Probe::Asking));
        asks.send(None).unwrap();
        wait_for(program, |p| matches!(p, Probe::Failed));
        assert_eq!(help_answer(program, FLAG), None);
        asks.send(Some(LISTS)).unwrap();
        wait_for(program, |p| matches!(p, Probe::Known(true, _)));
        assert_eq!(help_answer(program, FLAG), Some(true));
        // The real probe of a program that cannot run fails the same way.
        let missing = Path::new("no-such-claude-for-the-help-test");
        assert_eq!(help_text(missing), None);
        assert!(!help_has(missing, FLAG));
    }

    // Within the retry time a failed --help is not asked again.
    #[test]
    fn a_failed_help_probe_waits_before_it_asks_again() {
        let program = Path::new("no-such-claude-for-the-retry-wait-test");
        let timing = Timing {
            every: Duration::ZERO,
            retry: Duration::from_secs(3600),
            valid: REFRESH,
            idle: IDLE,
        };
        let asks = scripted(program, timing);
        asks.send(None).unwrap();
        wait_for(program, |p| matches!(p, Probe::Failed));
        asks.send(Some(LISTS)).unwrap();
        thread::sleep(Duration::from_millis(200));
        assert!(matches!(state(program), Probe::Failed));
    }

    // A probe nobody reads stops: the old path of a `claude` that moved
    // is not asked for the life of the server. One that is read goes on.
    #[test]
    fn a_probe_nobody_reads_stops() {
        let program = Path::new("no-such-claude-for-the-idle-test");
        let timing = Timing {
            every: Duration::from_millis(5),
            retry: Duration::from_millis(5),
            valid: REFRESH,
            idle: Duration::from_millis(200),
        };
        let key = (program.to_path_buf(), FLAG.to_string());
        let asked = Arc::new(AtomicUsize::new(0));
        fn help(asked: &Arc<AtomicUsize>) -> impl FnMut(&Path) -> Option<String> + Send + 'static {
            let asked = Arc::clone(asked);
            move |_| {
                asked.fetch_add(1, Ordering::SeqCst);
                Some(LISTS.to_string())
            }
        }
        let probing = || {
            PROBES
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .contains_key(&key)
        };
        // Checked right after each read: the probe can only stop once
        // `idle` has passed since one.
        let start = Instant::now();
        while start.elapsed() < Duration::from_millis(500) {
            keep_asking(program, FLAG, timing, help(&asked));
            assert!(probing());
            thread::sleep(Duration::from_millis(10));
        }
        assert!(asked.load(Ordering::SeqCst) > 1);
        let start = Instant::now();
        while probing() {
            assert!(start.elapsed() < Duration::from_secs(10), "still asking");
            thread::sleep(Duration::from_millis(5));
        }
        let stopped = asked.load(Ordering::SeqCst);
        thread::sleep(Duration::from_millis(100));
        assert_eq!(asked.load(Ordering::SeqCst), stopped);
        assert_eq!(answer(program, FLAG, REFRESH), None);
    }

    // A probe already running is not started again: later calls only read.
    #[test]
    fn a_probe_starts_once() {
        let program = Path::new("no-such-claude-for-the-once-test");
        let timing = Timing {
            every: Duration::ZERO,
            retry: Duration::ZERO,
            valid: REFRESH,
            idle: IDLE,
        };
        let asks = scripted(program, timing);
        keep_asking(program, FLAG, timing, |_| Some(DROPS.into()));
        asks.send(Some(LISTS)).unwrap();
        wait_for(program, |p| matches!(p, Probe::Known(..)));
        thread::sleep(Duration::from_millis(100));
        assert!(matches!(state(program), Probe::Known(true, _)));
    }

    // The probe asks again by itself: a new answer replaces the old one,
    // and a refresh that fails drops it until it is read again.
    #[test]
    fn a_known_help_answer_is_asked_again() {
        let program = Path::new("no-such-claude-for-the-refresh-test");
        let timing = Timing {
            every: Duration::ZERO,
            retry: Duration::ZERO,
            valid: REFRESH,
            idle: IDLE,
        };
        let asks = scripted(program, timing);
        asks.send(Some(LISTS)).unwrap();
        wait_for(program, |p| matches!(p, Probe::Known(true, _)));
        asks.send(Some(DROPS)).unwrap();
        wait_for(program, |p| matches!(p, Probe::Known(false, _)));
        assert_eq!(help_answer(program, FLAG), Some(false));
        asks.send(None).unwrap();
        wait_for(program, |p| matches!(p, Probe::Failed));
        assert_eq!(help_answer(program, FLAG), None);
        asks.send(Some(LISTS)).unwrap();
        wait_for(program, |p| matches!(p, Probe::Known(true, _)));
        assert_eq!(help_answer(program, FLAG), Some(true));
    }

    // An answer past its time is withheld while the next --help has not
    // answered; a launch after the refresh time has it again as soon as a
    // background refresh succeeds, with no launch to start it.
    #[test]
    fn a_launch_after_the_refresh_time_gets_the_refreshed_answer() {
        let program = Path::new("no-such-claude-for-the-withheld-test");
        let valid = Duration::from_millis(100);
        let timing = Timing {
            every: Duration::ZERO,
            retry: Duration::ZERO,
            valid,
            idle: IDLE,
        };
        let asks = scripted(program, timing);
        asks.send(Some(LISTS)).unwrap();
        wait_for(program, |p| matches!(p, Probe::Known(true, _)));
        // The next --help waits for the test: the answer only ages.
        thread::sleep(valid * 2);
        assert_eq!(answer(program, FLAG, valid), None);
        let sent = Instant::now();
        asks.send(Some(LISTS)).unwrap();
        // Waits for the refresh by its time, not by `answer`: a slow test
        // thread could let a 100 ms answer age out before it looks.
        loop {
            match state(program) {
                Probe::Known(true, at) if at >= sent => break,
                probe => assert!(sent.elapsed() < Duration::from_secs(10), "{probe:?}"),
            }
            thread::sleep(Duration::from_millis(5));
        }
        // The refreshed answer is younger than `sent`, the old one far
        // older: this window holds the first and not the second.
        assert_eq!(answer(program, FLAG, sent.elapsed() + valid), Some(true));
    }

    /// The names `scrub_env` removes when H7's environment has `vars`.
    fn scrubbed(vars: &[&str]) -> Vec<String> {
        let mut command = Command::new("claude");
        scrub_env(&mut command, vars.iter().map(OsString::from));
        removed(&command)
    }

    fn removed(command: &Command) -> Vec<String> {
        let mut removed: Vec<String> = command
            .get_envs()
            .filter(|(_, value)| value.is_none())
            .map(|(key, _)| key.to_string_lossy().into_owned())
            .collect();
        removed.sort();
        removed
    }

    #[test]
    fn a_launch_leaves_out_the_parent_claude_codes_variables() {
        let vars = [
            "CLAUDECODE",
            "CLAUDE_CODE_ENTRYPOINT",
            "CLAUDE_CODE_SSE_PORT",
            "CLAUDE_CODE_SESSION_ID",
            "CLAUDE_CODE_CHILD_SESSION",
            "CLAUDE_CODE_MESSAGING_SOCKET",
            "Claude_Code_Messaging_Token",
            "CLAUDE_CODE_BRIDGE_SESSION_ID",
            "CLAUDE_CODE_REMOTE",
            "CLAUDE_CODE_REMOTE_SESSION_ID",
            "CLAUDE_CODE_CHILD_NOTES_DIR",
            "CLAUDE_CODE_EXECPATH",
            "CLAUDE_CODE_SESSION_ATTENDED",
            "CLAUDE_CODE_STARTER_READS_FOLDER_SETTINGS",
            "CLAUDE_CODE_FORWARD_SUBAGENT_TEXT",
            "CLAUDE_PID",
            "claude_effort",
            "CLAUDE_CONFIG_DIR",
            "ANTHROPIC_API_KEY",
            "H7_CLAUDE_INITIALIZE",
            "PATH",
        ];
        assert_eq!(
            scrubbed(&vars),
            [
                "CLAUDECODE",
                "CLAUDE_CODE_BRIDGE_SESSION_ID",
                "CLAUDE_CODE_CHILD_NOTES_DIR",
                "CLAUDE_CODE_CHILD_SESSION",
                "CLAUDE_CODE_ENTRYPOINT",
                "CLAUDE_CODE_EXECPATH",
                "CLAUDE_CODE_FORWARD_SUBAGENT_TEXT",
                "CLAUDE_CODE_MESSAGING_SOCKET",
                "CLAUDE_CODE_REMOTE",
                "CLAUDE_CODE_REMOTE_SESSION_ID",
                "CLAUDE_CODE_SESSION_ATTENDED",
                "CLAUDE_CODE_SESSION_ID",
                "CLAUDE_CODE_SSE_PORT",
                "CLAUDE_CODE_STARTER_READS_FOLDER_SETTINGS",
                "CLAUDE_PID",
                "Claude_Code_Messaging_Token",
                "claude_effort",
            ]
        );
    }

    // In a Claude Code session or not, the user's and the operator's
    // CLAUDE_CODE_* settings stay, and markers match whole names only.
    #[test]
    fn claude_code_settings_stay() {
        let settings = [
            "CLAUDE_CODE_OAUTH_TOKEN",
            "CLAUDE_CODE_OAUTH_TOKEN_FILE_DESCRIPTOR",
            "CLAUDE_CODE_USE_BEDROCK",
            "CLAUDE_CODE_GIT_BASH_PATH",
            "CLAUDE_CODE_STOP_HOOK_BLOCK_CAP",
            "CLAUDE_CODE_MAX_OUTPUT_TOKENS",
            "CLAUDE_CODE_CLIENT_CERT",
            "CLAUDE_CODE_CLIENT_KEY",
            "CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC",
            "CLAUDE_CODE_SUBPROCESS_ENV_SCRUB",
            "CLAUDE_CODE_POWERSHELL_RESPECT_EXECUTION_POLICY",
            "CLAUDE_CODE_EFFORT_LEVEL",
            "CLAUDE_CODE_ENTRYPOINTS",
            "CLAUDE_PIDS",
        ];
        assert!(scrubbed(&settings).is_empty());
        let mut nested = settings.to_vec();
        nested.push("CLAUDECODE");
        assert_eq!(scrubbed(&nested), ["CLAUDECODE"]);
    }

    // The user's own default effort outranks --effort: it stays for a chat
    // at the default effort, and goes only when H7 passes one.
    #[test]
    fn the_users_effort_level_goes_only_when_a_chat_sets_its_own() {
        let vars = ["Claude_Code_Effort_Level", "CLAUDECODE", "PATH"];
        let mut launch = Launch::new("claude", ".");
        let mut command = Command::new("claude");
        launch_env(&mut command, &launch, vars.iter().map(OsString::from));
        assert_eq!(removed(&command), ["CLAUDECODE"]);
        launch.effort = Some("high".into());
        let mut command = Command::new("claude");
        launch_env(&mut command, &launch, vars.iter().map(OsString::from));
        assert_eq!(
            removed(&command),
            ["CLAUDECODE", "Claude_Code_Effort_Level"]
        );
    }

    #[test]
    fn help_text_names_whole_flags_only() {
        let help = include_str!("../tests/fixtures/claude-help.txt");
        assert!(help_lists(help, "--forward-subagent-text"));
        assert!(help_lists(help, "--resume-session-at"));
        assert!(help_lists(help, "--print"));
        assert!(!help_lists(help, "--forward-subagent"));
        assert!(!help_lists("  --resume <id>", "--forward-subagent-text"));
        // Named only in another option's description, or in a wrapped
        // description line, it is not listed.
        let prose = include_str!("../tests/fixtures/claude-help-prose.txt");
        assert!(help_lists(prose, "--print"));
        assert!(!help_lists(prose, "--forward-subagent-text"));
        assert!(!help_lists(prose, "--resume-session-at"));
        assert!(help_lists(prose, "--legacy"));
    }

    #[test]
    fn forwarding_subagent_text_is_a_launch_flag() {
        let mut launch = Launch::new("claude", ".");
        assert!(
            !launch
                .args()
                .contains(&"--forward-subagent-text".to_string())
        );
        launch.forward_subagent_text = true;
        assert!(
            launch
                .args()
                .contains(&"--forward-subagent-text".to_string())
        );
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
