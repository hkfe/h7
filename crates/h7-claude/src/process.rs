//! Runs one `claude` process: its arguments, its stdin, and a thread that
//! turns its stdout into events.

use std::collections::BTreeMap;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::event::Event;
use crate::parse::Parser;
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
        // Claude refuses bypassPermissions unless it was launched allowing it.
        if self.permission_mode.as_deref() == Some("bypassPermissions") {
            args.push("--dangerously-skip-permissions".into());
        }
        args
    }
}

/// A running `claude`. Dropping it closes stdin and stops the process.
pub struct Claude {
    child: Child,
    stdin: Option<ChildStdin>,
    next_request: u64,
}

impl Claude {
    /// Starts `claude`. Its events arrive on the receiver, ending with
    /// [`Event::Ended`] when the process exits.
    pub fn spawn(launch: &Launch) -> io::Result<(Claude, Receiver<Event>)> {
        let mut command = Command::new(&launch.program);
        command
            .args(launch.args())
            .current_dir(&launch.cwd)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        hide_console(&mut command);
        let mut child = command.spawn().map_err(|e| {
            io::Error::new(
                e.kind(),
                format!("could not start {}: {e}", launch.program.display()),
            )
        })?;
        let stdin = child.stdin.take();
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
        thread::spawn(move || read_stdout(stdout, events, stderr_thread, errors));
        Ok((
            Claude {
                child,
                stdin,
                next_request: 0,
            },
            receiver,
        ))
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
        self.stdin = None;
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

    fn write(&mut self, line: &str) -> io::Result<()> {
        let stdin = self
            .stdin
            .as_mut()
            .ok_or_else(|| io::Error::new(io::ErrorKind::BrokenPipe, "claude has exited"))?;
        stdin.write_all(line.as_bytes())?;
        stdin.write_all(b"\n")?;
        stdin.flush()
    }
}

impl Drop for Claude {
    /// Closes stdin, gives the process a moment to exit on its own, then
    /// stops it.
    fn drop(&mut self) {
        self.stdin = None;
        let deadline = Instant::now() + Duration::from_secs(1);
        while let Ok(None) = self.child.try_wait() {
            if Instant::now() > deadline {
                let _ = self.child.kill();
                break;
            }
            thread::sleep(Duration::from_millis(10));
        }
        let _ = self.child.wait();
    }
}

fn read_stdout(
    stdout: impl Read,
    events: Sender<Event>,
    stderr_thread: thread::JoinHandle<()>,
    errors: Arc<Mutex<String>>,
) {
    let mut parser = Parser::new();
    for line in BufReader::new(stdout).lines() {
        let Ok(line) = line else { break };
        for event in parser.line(&line) {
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

#[cfg(windows)]
pub(crate) fn hide_console(command: &mut Command) {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    command.creation_flags(CREATE_NO_WINDOW);
}

#[cfg(not(windows))]
pub(crate) fn hide_console(_command: &mut Command) {}
