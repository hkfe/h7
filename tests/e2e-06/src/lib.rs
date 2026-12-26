//! The harness the H7 0.6 release scenarios share.
//!
//! These scenarios run in the release layer only. Every test in this crate
//! is `#[ignore = "nightly"]`, so the PR gate never runs it. This crate is
//! the one exception to "the nightly job runs the ignored tests": the
//! nightly suite runs with `--exclude h7-e2e`, and the release job runs
//! `cargo test -p h7-e2e -- --ignored` after it builds `fake-claude`. A test makes a throwaway [`Home`] (never the owner's
//! `~/.h7`), finds the fake CLI with [`fake_claude`], copies a recorded
//! [`scenario`] into a chat folder and drives processes through [`Proc`].
//!
//! Nothing here skips: a missing `fake-claude` build fails the test with
//! the command that builds it. Nothing here times out either: the release
//! job's time slice bounds a hang.

use std::io;
use std::path::{Path, PathBuf};
use std::process::{ExitStatus, Stdio};
use std::sync::{Arc, Mutex};

use h7_kernel::{Address, AddressError};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader, Lines};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio::task::JoinHandle;

/// The command that builds the fake CLI the scenarios drive.
pub const BUILD_FAKE: &str = "cargo build -p fake-claude";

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

fn exe(name: &str) -> String {
    if cfg!(windows) {
        format!("{name}.exe")
    } else {
        name.to_owned()
    }
}

/// The `fake-claude` binary: `H7_E2E_FAKE` if set, else the debug or the
/// release build in [`target_dir`].
///
/// # Panics
///
/// When there is no such file: the message says how to build it.
pub fn fake_claude() -> PathBuf {
    if let Some(path) = std::env::var_os("H7_E2E_FAKE").filter(|p| !p.is_empty()) {
        let path = PathBuf::from(path);
        assert!(
            path.is_file(),
            "H7_E2E_FAKE is {}, which is not a file; unset it or run `{BUILD_FAKE}`",
            path.display()
        );
        return path;
    }
    let target = target_dir();
    let found = ["debug", "release"]
        .iter()
        .map(|profile| target.join(profile).join(exe("fake-claude")))
        .find(|path| path.is_file());
    match found {
        Some(path) => path,
        None => panic!(
            "fake-claude is not built in {}: run `{BUILD_FAKE}` first",
            target.display()
        ),
    }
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
/// [`Proc::stderr`]. [`Proc::wait`] reads the rest of stdout while it
/// waits; see [`Proc::rest`].
pub struct Proc {
    name: String,
    child: Child,
    stdin: Option<ChildStdin>,
    stdout: Lines<BufReader<ChildStdout>>,
    /// The stdout bytes [`Proc::wait`] read after the last line the test took.
    rest: Vec<u8>,
    stderr: Arc<Mutex<Vec<u8>>>,
    /// The stderr reader; it ends when the child closes stderr.
    stderr_done: Option<JoinHandle<()>>,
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
        let stderr_done = runtime.spawn(async move {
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
            rest: Vec::new(),
            stderr,
            stderr_done: Some(stderr_done),
        })
    }

    /// The next stdout line, `None` at the end of stdout.
    pub async fn next_line(&mut self) -> io::Result<Option<String>> {
        self.stdout.next_line().await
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

    /// Kills the child, waits for it to exit and for its stderr to be read
    /// to the end, so [`Proc::stderr`] then holds all of it.
    pub async fn kill(&mut self) -> io::Result<()> {
        self.child.kill().await?;
        self.join_stderr().await
    }

    /// Closes stdin and waits for the child to exit. While it waits it reads
    /// the rest of stdout (see [`Proc::rest`]), so a child that writes more
    /// than one pipe buffer after the test stopped reading cannot block on
    /// the write. Then it waits for stderr to be read to the end, so
    /// [`Proc::stderr`] holds all of it.
    pub async fn wait(&mut self) -> io::Result<ExitStatus> {
        self.close_stdin();
        let mut rest = Vec::new();
        let (status, read) = tokio::join!(
            self.child.wait(),
            self.stdout.get_mut().read_to_end(&mut rest)
        );
        self.rest.extend_from_slice(&rest);
        let status = status?;
        read?;
        self.join_stderr().await?;
        Ok(status)
    }

    async fn join_stderr(&mut self) -> io::Result<()> {
        if let Some(reader) = self.stderr_done.take() {
            reader.await.map_err(io::Error::other)?;
        }
        Ok(())
    }

    /// The stdout that [`Proc::wait`] read after the last line taken with
    /// [`Proc::next_line`].
    pub fn rest(&self) -> String {
        String::from_utf8_lossy(&self.rest).into_owned()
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
