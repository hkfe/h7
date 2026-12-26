//! The harness the H7 0.6 end-to-end tests share.
//!
//! A test makes a throwaway [`Home`] (never the owner's `~/.h7`), finds the
//! fake CLI with [`fake_claude`], copies a recorded [`scenario`] into a
//! chat folder and drives processes through [`Proc`], whose reads time out
//! instead of hanging. A scenario that cannot run yet is [`skip`]ped with a
//! reason, and every skip is logged to `<target>/e2e-skips.log`, so a green
//! run still says what it did not cover. [`PENDING`] lists the scenarios
//! that wait for a crate which is not merged yet.

use std::fmt;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::{ExitStatus, Stdio};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use h7_kernel::{Address, AddressError};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader, Lines};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};

/// How long [`Proc::next_line`] and [`Proc::wait`] wait before they fail.
pub const TIMEOUT: Duration = Duration::from_secs(30);

/// Why a scenario cannot run here, such as a binary that is not built.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Skip(pub String);

impl fmt::Display for Skip {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Skip {}

/// Skips a test: on `Err(Skip)` it logs the skip (see [`skip`]) and
/// returns from the test; on `Ok(value)` it gives the value.
#[macro_export]
macro_rules! require {
    ($scenario:expr, $result:expr) => {
        match $result {
            ::core::result::Result::Ok(value) => value,
            ::core::result::Result::Err(skipped) => {
                let skipped: $crate::Skip = skipped;
                $crate::skip($scenario, &skipped.0);
                return;
            }
        }
    };
}

/// The workspace root: this crate lives at `tests/e2e-06`.
pub fn workspace() -> PathBuf {
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
    manifest
        .parent()
        .and_then(Path::parent)
        .map_or_else(|| manifest.to_path_buf(), Path::to_path_buf)
}

/// Cargo's target folder: `CARGO_TARGET_DIR` if set, else `<workspace>/target`.
pub fn target_dir() -> PathBuf {
    match std::env::var_os("CARGO_TARGET_DIR") {
        Some(dir) if !dir.is_empty() => {
            let dir = PathBuf::from(dir);
            if dir.is_absolute() {
                dir
            } else {
                workspace().join(dir)
            }
        }
        _ => workspace().join("target"),
    }
}

/// The file every skip is appended to.
pub fn skip_log() -> PathBuf {
    target_dir().join("e2e-skips.log")
}

/// Logs that `scenario` did not run: `E2E-SKIP <scenario>: <reason>` on
/// stderr and as a line of [`skip_log`].
pub fn skip(scenario: &str, reason: &str) {
    let line = format!("E2E-SKIP {scenario}: {reason}");
    eprintln!("{line}");
    let log = skip_log();
    let written = log
        .parent()
        .map_or(Ok(()), std::fs::create_dir_all)
        .and_then(|()| {
            std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(&log)
        })
        // One write per line, so lines from tests running at once do not mix.
        .and_then(|mut file| file.write_all(format!("{line}\n").as_bytes()));
    if let Err(error) = written {
        eprintln!("E2E-SKIP could not be logged to {}: {error}", log.display());
    }
}

fn exe(name: &str) -> String {
    if cfg!(windows) {
        format!("{name}.exe")
    } else {
        name.to_owned()
    }
}

/// The `fake-claude` binary: `H7_E2E_FAKE` if set, else the debug or the
/// release build in [`target_dir`].
pub fn fake_claude() -> Result<PathBuf, Skip> {
    if let Some(path) = std::env::var_os("H7_E2E_FAKE").filter(|p| !p.is_empty()) {
        let path = PathBuf::from(path);
        return if path.is_file() {
            Ok(path)
        } else {
            Err(Skip(format!(
                "H7_E2E_FAKE is {}, which is not a file",
                path.display()
            )))
        };
    }
    let target = target_dir();
    ["debug", "release"]
        .iter()
        .map(|profile| target.join(profile).join(exe("fake-claude")))
        .find(|path| path.is_file())
        .ok_or_else(|| Skip("fake-claude not built: cargo build -p fake-claude".to_owned()))
}

/// The recorded scenarios `fake-claude` replays.
pub fn scenarios() -> PathBuf {
    workspace().join("devtools/fake-claude/scenarios")
}

/// Copies the files of the scenario `name` (`tools`, `approval`, ...) into
/// the chat folder `into`, where `fake-claude` reads them.
pub fn scenario(name: &str, into: &Path) -> io::Result<()> {
    let from = scenarios().join(name);
    let entries = std::fs::read_dir(&from).map_err(|error| {
        io::Error::new(
            error.kind(),
            format!("no scenario {name:?} at {}: {error}", from.display()),
        )
    })?;
    std::fs::create_dir_all(into)?;
    for entry in entries {
        let entry = entry?;
        if entry.file_type()?.is_file() {
            std::fs::copy(entry.path(), into.join(entry.file_name()))?;
        }
    }
    Ok(())
}

/// A throwaway `H7_HOME`, removed when dropped.
pub struct Home {
    dir: tempfile::TempDir,
}

impl Home {
    pub fn new() -> io::Result<Home> {
        let dir = tempfile::Builder::new().prefix("h7-e2e-").tempdir()?;
        Ok(Home { dir })
    }

    pub fn path(&self) -> &Path {
        self.dir.path()
    }

    /// `H7_HOME` for a process's environment.
    pub fn env(&self) -> (&'static str, &Path) {
        ("H7_HOME", self.path())
    }

    /// Creates the folder of the chat `name` (`<home>/chats/<name>`) and
    /// gives its path.
    pub fn chat(&self, name: &str) -> io::Result<PathBuf> {
        let dir = self.path().join("chats").join(name);
        std::fs::create_dir_all(&dir)?;
        Ok(dir)
    }
}

/// The node every e2e address lives on.
pub fn node() -> Result<Address, AddressError> {
    Address::new("e2e", "box")
}

/// `h7://e2e/box/thread/<n>`.
pub fn thread(n: u64) -> Result<Address, AddressError> {
    node()?.child("thread", &n.to_string())
}

/// `<parent>/agent/<id>`: a subagent of a thread or of another agent.
pub fn agent(parent: &Address, id: &str) -> Result<Address, AddressError> {
    parent.child("agent", id)
}

/// A child process with piped stdin, stdout and stderr, never in a console
/// window of its own, killed when dropped. Its stderr is read in the
/// background (so a chatty child cannot block on a full pipe); see
/// [`Proc::stderr`].
pub struct Proc {
    name: String,
    child: Child,
    stdin: Option<ChildStdin>,
    stdout: Lines<BufReader<ChildStdout>>,
    stderr: Arc<Mutex<Vec<u8>>>,
}

impl Proc {
    /// Starts `bin` with `args` in the folder `cwd`, with `env` added to
    /// the environment. Call it inside a Tokio runtime.
    pub fn spawn<I, S>(bin: &Path, args: I, cwd: &Path, env: &[(&str, &Path)]) -> io::Result<Proc>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<std::ffi::OsStr>,
    {
        let runtime = tokio::runtime::Handle::try_current().map_err(|error| {
            io::Error::other(format!("Proc::spawn needs a Tokio runtime: {error}"))
        })?;
        let mut command = Command::new(bin);
        command
            .args(args)
            .current_dir(cwd)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        for (key, value) in env {
            command.env(key, value);
        }
        #[cfg(windows)]
        {
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            command.creation_flags(CREATE_NO_WINDOW);
        }
        let mut child = command.spawn().map_err(|error| {
            io::Error::new(
                error.kind(),
                format!("cannot start {}: {error}", bin.display()),
            )
        })?;
        let name = bin.file_name().map_or_else(
            || bin.display().to_string(),
            |n| n.to_string_lossy().into_owned(),
        );
        let missing = |pipe: &str| io::Error::other(format!("{name} has no {pipe} pipe"));
        let stdin = child.stdin.take().ok_or_else(|| missing("stdin"))?;
        let stdout = child.stdout.take().ok_or_else(|| missing("stdout"))?;
        let mut stderr_pipe = child.stderr.take().ok_or_else(|| missing("stderr"))?;
        let stderr = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::clone(&stderr);
        runtime.spawn(async move {
            let mut chunk = [0u8; 4096];
            while let Ok(n) = stderr_pipe.read(&mut chunk).await {
                if n == 0 {
                    break;
                }
                lock(&sink).extend_from_slice(&chunk[..n]);
            }
        });
        Ok(Proc {
            name,
            child,
            stdin: Some(stdin),
            stdout: BufReader::new(stdout).lines(),
            stderr,
        })
    }

    /// The next stdout line, `None` at the end of stdout. Fails with
    /// `TimedOut` after [`TIMEOUT`] instead of hanging the test.
    pub async fn next_line(&mut self) -> io::Result<Option<String>> {
        self.next_line_within(TIMEOUT).await
    }

    /// [`Proc::next_line`] with another limit.
    pub async fn next_line_within(&mut self, limit: Duration) -> io::Result<Option<String>> {
        match tokio::time::timeout(limit, self.stdout.next_line()).await {
            Ok(line) => line,
            Err(_) => Err(io::Error::new(
                io::ErrorKind::TimedOut,
                format!("no line from {} in {limit:?}", self.name),
            )),
        }
    }

    /// Writes `line` and a newline to stdin and flushes it.
    pub async fn write_line(&mut self, line: &str) -> io::Result<()> {
        let stdin = self.stdin.as_mut().ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::BrokenPipe,
                format!("{} stdin is closed", self.name),
            )
        })?;
        stdin.write_all(format!("{line}\n").as_bytes()).await?;
        stdin.flush().await
    }

    /// Closes stdin, which ends the input of a child that reads it.
    pub fn close_stdin(&mut self) {
        self.stdin = None;
    }

    /// Kills the child and waits for it to exit.
    pub async fn kill(&mut self) -> io::Result<()> {
        self.child.kill().await
    }

    /// Closes stdin and waits for the child to exit. After [`TIMEOUT`] it
    /// kills the child and fails with `TimedOut`.
    pub async fn wait(&mut self) -> io::Result<ExitStatus> {
        self.close_stdin();
        match tokio::time::timeout(TIMEOUT, self.child.wait()).await {
            Ok(status) => status,
            Err(_) => {
                self.child.kill().await?;
                Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    format!("{} did not exit in {TIMEOUT:?}", self.name),
                ))
            }
        }
    }

    /// What the child has written to stderr so far.
    pub fn stderr(&self) -> String {
        String::from_utf8_lossy(&lock(&self.stderr)).into_owned()
    }
}

/// A poisoned lock still holds bytes worth showing.
fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Scenarios not buildable yet, each with what it waits for: the crate,
/// its plan and task, and the PR if there is one. `tests/matrix.rs` skips
/// each, so every run logs them. A scenario leaves this list in the PR
/// that adds its test.
pub const PENDING: &[(&str, &str)] = &[
    (
        "claude-end-to-end",
        "needs the h7-backend-claude stream-json parser (Plan 6A Task 10, no PR yet)",
    ),
    (
        "approval-warden-gate",
        "needs WardenGate in h7-warden (Plan 4 Task 12) and the kernel gate (Plan 1B Task 10, \
         scaffold #1025), and the statetree PromptBook (Plan 8 Task 6)",
    ),
    (
        "subagents-as-threads",
        "needs mirrored subagents: Claude and Codex mirroring (Plan 6A Task 11 #1123, Task 15), \
         the backend runtime mirror (Plan 6B Task 5) and child threads (Plan 9 Task 15)",
    ),
    (
        "actor-park-wake",
        "needs the kernel runtime park and lazy wake (Plan 1B Task 5 and Task 6, #1096)",
    ),
    (
        "gateway-reconnect",
        "needs h7-wire link and handshake (Plan 3) and the gateway (Plan 8 Task 18, scaffold #1036)",
    ),
    ("thread-system", "needs the thread system (Plan 9 Task 18)"),
    ("serve", "needs h7-server-06 serve (Plan 11b Task 12)"),
];
