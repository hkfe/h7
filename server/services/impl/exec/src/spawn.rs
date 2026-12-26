//! The running half of `run`: starts a program found with
//! [`find_program`](crate::find_program) with a cleared environment and
//! no window or prompt, and waits for it under its time limit.
//!
//! The time limit covers the whole run, reading the output included: a
//! program that exits but leaves a process behind holding its stdout (a
//! build server, `sh -c 'sleep 30 &'`) does not keep the run open. When
//! the limit passes, or the run is dropped (the call was cancelled or
//! timed out), the program and every process it started are stopped. A
//! process the program leaves behind does not outlive the run either: it
//! is stopped once the output is read (0.5 left it running). On Windows
//! the job is also set to stop everything in it when it closes, so even
//! a server that dies takes the run's processes with it.

use std::path::PathBuf;
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::process::{Child, Command};
use tokio::task::JoinHandle;
use tokio::time::Instant;

use crate::MAX_OUTPUT;

/// How long output is still read after the program exits, for what a
/// process it left behind keeps writing; then the run ends with what came.
const AFTER_EXIT: Duration = Duration::from_secs(2);

/// Variables copied from the server's environment; nothing else of it
/// reaches the program (a secret reaches a child only when injected).
pub const KEPT_ENV: &[&str] = &[
    "PATH",
    "HOME",
    "USERPROFILE",
    "SYSTEMROOT",
    "TEMP",
    "TMP",
    "LANG",
];

/// Set after the caller's variables, so they win: nothing may wait for a
/// person (there is no terminal to ask in, and a credential window would
/// steal the user's focus), and nothing pages or colours.
pub const NO_PROMPT_ENV: &[(&str, &str)] = &[
    ("GIT_TERMINAL_PROMPT", "0"),
    ("GCM_INTERACTIVE", "never"),
    // An empty GIT_ASKPASS also stops git using core.askPass or SSH_ASKPASS.
    ("GIT_ASKPASS", ""),
    ("SSH_ASKPASS", ""),
    ("SSH_ASKPASS_REQUIRE", "never"),
    ("GH_PROMPT_DISABLED", "1"),
    ("GIT_PAGER", "cat"),
    ("PAGER", "cat"),
    ("NO_COLOR", "1"),
];

/// One program to run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Job {
    /// The executable, found on `PATH`.
    pub program: PathBuf,
    pub args: Vec<String>,
    /// A folder that exists.
    pub cwd: PathBuf,
    /// Written to its stdin, which is then closed; without it stdin is empty.
    pub stdin: Option<Vec<u8>>,
    /// The caller's variables, over the kept ones.
    pub env: Vec<(String, String)>,
    /// The time limit, in milliseconds.
    pub timeout_ms: u32,
}

/// How a run that ended went. A non-zero exit is a result, not a failure.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ran {
    /// The exit code; `None` when it has none (killed by a signal).
    pub code: Option<i32>,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    /// Whether stdout or stderr had more than [`MAX_OUTPUT`](crate::MAX_OUTPUT), cut.
    pub truncated: bool,
}

/// Why a run has no result.
#[derive(Debug, thiserror::Error)]
pub enum Failure {
    /// It never started.
    #[error("could not start: {0}")]
    Start(#[source] std::io::Error),
    /// It ran past its limit and was stopped, with what it started.
    #[error("ran past its time limit and was stopped")]
    TimedOut,
    /// Waiting for it failed.
    #[error("waiting for it failed: {0}")]
    Wait(#[source] std::io::Error),
}

/// Runs `job` to its end or its limit.
pub async fn spawn_run(job: Job) -> Result<Ran, Failure> {
    let deadline = Instant::now() + Duration::from_millis(u64::from(job.timeout_ms));
    let mut command = Command::new(&job.program);
    command
        .args(&job.args)
        .current_dir(&job.cwd)
        .env_clear()
        .stdin(if job.stdin.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        // A backstop: `Running` stops the whole tree first.
        .kill_on_drop(true);
    for key in KEPT_ENV {
        if let Some(value) = std::env::var_os(key) {
            command.env(key, value);
        }
    }
    command.envs(job.env.iter().map(|(k, v)| (k, v)));
    command.envs(NO_PROMPT_ENV.iter().copied());
    hide_console(&mut command);
    tree::prepare(&mut command);
    let child = command.spawn().map_err(Failure::Start)?;
    let tree = tree::Tree::new(&child);
    let mut running = Running {
        child,
        tree,
        writer: None,
    };
    if let (Some(input), Some(mut stdin)) = (job.stdin, running.child.stdin.take()) {
        // On its own task: a program that does not read its input must
        // not block the time limit. Dropping stdin closes it. Aborted when
        // the run ends, so a process left behind that holds stdin and
        // never reads cannot keep the task and its buffer.
        running.writer = Some(tokio::spawn(async move {
            let _ = stdin.write_all(&input).await;
        }));
    }
    let stdout = Capped::read(running.child.stdout.take());
    let stderr = Capped::read(running.child.stderr.take());
    let status = match tokio::time::timeout_at(deadline, running.child.wait()).await {
        Ok(Ok(status)) => status,
        Ok(Err(e)) => return Err(Failure::Wait(e)),
        Err(_) => {
            running.stop();
            return Err(Failure::TimedOut);
        }
    };
    // The pipes end when every process holding them is gone, which a
    // process the program left behind can put off for good.
    let until = deadline.min(Instant::now() + AFTER_EXIT);
    let (stdout, cut_out) = stdout.take(until).await;
    let (stderr, cut_err) = stderr.take(until).await;
    running.stop_left_behind();
    Ok(Ran {
        code: status.code(),
        stdout,
        stderr,
        truncated: cut_out || cut_err,
    })
}

/// A started program, stopped with everything it started when it is
/// dropped before it exits: past its limit, or when the call is dropped.
struct Running {
    child: Child,
    tree: tree::Tree,
    /// The task writing the caller's stdin, if any.
    writer: Option<JoinHandle<()>>,
}

impl Running {
    /// Stops the program and its tree, if it has not exited. Never
    /// blocks: tokio reaps a child dropped before it is waited for.
    fn stop(&mut self) {
        if let Ok(None) = self.child.try_wait() {
            self.tree.kill();
            let _ = self.child.start_kill();
        }
    }

    /// After the program exited and its output was read: stops what it
    /// left behind, so no process outlives the run.
    fn stop_left_behind(&mut self) {
        self.tree.kill_left_behind();
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        self.stop();
        if let Some(writer) = &self.writer {
            writer.abort();
        }
    }
}

/// A pipe read to its end on a task, keeping the first [`MAX_OUTPUT`]
/// bytes and whether there were more. The rest is read and dropped, so
/// the program never blocks on a full pipe.
struct Capped {
    kept: Arc<Mutex<(Vec<u8>, bool)>>,
    reader: Option<JoinHandle<()>>,
}

impl Capped {
    fn read<R: AsyncRead + Unpin + Send + 'static>(pipe: Option<R>) -> Capped {
        let kept = Arc::new(Mutex::new((Vec::new(), false)));
        let shared = Arc::clone(&kept);
        let reader = pipe.map(|mut pipe| {
            tokio::spawn(async move {
                let mut buf = vec![0u8; 16 * 1024];
                while let Ok(n) = pipe.read(&mut buf).await {
                    if n == 0 {
                        break;
                    }
                    let Ok(mut kept) = shared.lock() else {
                        break;
                    };
                    let room = MAX_OUTPUT.saturating_sub(kept.0.len());
                    kept.0.extend_from_slice(&buf[..n.min(room)]);
                    kept.1 |= n > room;
                }
            })
        });
        Capped { kept, reader }
    }

    /// What was read once the pipe ended or `until` passed, and whether
    /// some was cut.
    async fn take(mut self, until: Instant) -> (Vec<u8>, bool) {
        if let Some(reader) = self.reader.as_mut() {
            let _ = tokio::time::timeout_at(until, reader).await;
        }
        match self.kept.lock() {
            Ok(mut kept) => (std::mem::take(&mut kept.0), kept.1),
            Err(_) => (Vec::new(), false),
        }
    }
}

impl Drop for Capped {
    fn drop(&mut self) {
        // A process left behind may hold the pipe for good.
        if let Some(reader) = &self.reader {
            reader.abort();
        }
    }
}

/// The program and the processes it starts, to stop them together: a Job
/// Object on Windows, a process group elsewhere.
#[cfg(windows)]
mod tree {
    use std::ptr;

    use tokio::process::{Child, Command};
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
        SetInformationJobObject, TerminateJobObject,
    };

    pub fn prepare(_command: &mut Command) {}

    /// The job the child is in, set to stop everything in it when it
    /// closes; null when the child could not be put in one, and then only
    /// the child itself is stopped (logged).
    pub struct Tree(HANDLE);

    // SAFETY: a job object handle may be used and closed from any thread;
    // this value owns it and only `kill` and `drop` use it.
    unsafe impl Send for Tree {}

    impl Tree {
        pub fn new(child: &Child) -> Tree {
            let Some(process) = child.raw_handle() else {
                return Tree(ptr::null_mut());
            };
            // SAFETY: plain Win32 calls; the job handle is owned here and
            // closed in drop (or here on failure), the child's handle is
            // valid while `child` is, and `limits` outlives the call that
            // reads it.
            unsafe {
                let job = CreateJobObjectW(ptr::null(), ptr::null());
                if job.is_null() {
                    tracing::warn!(
                        error = %std::io::Error::last_os_error(),
                        "exec: no job object for a run; only the program itself can be stopped"
                    );
                    return Tree(ptr::null_mut());
                }
                let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
                limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
                let set = SetInformationJobObject(
                    job,
                    JobObjectExtendedLimitInformation,
                    (&raw const limits).cast(),
                    size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
                );
                if set == 0 || AssignProcessToJobObject(job, process) == 0 {
                    tracing::warn!(
                        error = %std::io::Error::last_os_error(),
                        "exec: a run could not be put in a job object; \
                         only the program itself can be stopped"
                    );
                    CloseHandle(job);
                    return Tree(ptr::null_mut());
                }
                Tree(job)
            }
        }

        pub fn kill(&self) {
            if !self.0.is_null() {
                // SAFETY: the handle is a job this value owns.
                unsafe {
                    TerminateJobObject(self.0, 1);
                }
            }
        }

        /// Stops what is still in the job once the program exited. The
        /// job cannot be reused, so this is always the run's own.
        pub fn kill_left_behind(&self) {
            self.kill();
        }
    }

    impl Drop for Tree {
        fn drop(&mut self) {
            if !self.0.is_null() {
                // SAFETY: the handle is a job this value owns. Closing it
                // stops whatever is still in it (KILL_ON_JOB_CLOSE).
                unsafe {
                    CloseHandle(self.0);
                }
            }
        }
    }
}

#[cfg(unix)]
mod tree {
    use tokio::process::{Child, Command};

    unsafe extern "C" {
        fn kill(pid: i32, sig: i32) -> i32;
    }

    const SIGKILL: i32 = 9;

    /// Starts the child as the leader of its own process group.
    pub fn prepare(command: &mut Command) {
        command.process_group(0);
    }

    /// The child's process group, which its children join.
    pub struct Tree(i32);

    impl Tree {
        pub fn new(child: &Child) -> Tree {
            Tree(
                child
                    .id()
                    .and_then(|id| i32::try_from(id).ok())
                    .unwrap_or(0),
            )
        }

        /// Called only while the leader is not reaped, so the group id is
        /// still this program's.
        pub fn kill(&self) {
            if self.0 > 0 {
                // SAFETY: kill(2) with a negative pid signals that process
                // group; it touches no memory.
                unsafe {
                    kill(-self.0, SIGKILL);
                }
            }
        }

        /// Stops what the program left in its group after it exited and
        /// was reaped. While any member is alive the group id cannot be
        /// given to another process, so the signal reaches only the run's
        /// own; with none alive it fails with `ESRCH`, ignored. The one
        /// gap: every member gone and the id reused as a new group's
        /// within the moments since the program exited, which a pid space
        /// that hands out ids in turn makes all but impossible.
        pub fn kill_left_behind(&self) {
            self.kill();
        }
    }
}

#[cfg(windows)]
fn hide_console(command: &mut Command) {
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    command.creation_flags(CREATE_NO_WINDOW);
}

#[cfg(not(windows))]
fn hide_console(_command: &mut Command) {}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use std::io::Read;
    use std::path::Path;
    use std::time::{Duration, Instant};

    use super::*;

    /// What the child run of this test binary does, by `H7_RUN_CHILD`.
    #[test]
    fn child() {
        match std::env::var("H7_RUN_CHILD").as_deref() {
            Ok("env") => print!(
                "[{}][{}][{}]",
                std::env::var("H7_RUN_VALUE").unwrap_or_default(),
                std::env::var("GIT_TERMINAL_PROMPT").unwrap_or_default(),
                std::env::var_os("CARGO_MANIFEST_DIR").is_some(),
            ),
            Ok("big") => print!("{}", "x".repeat(MAX_OUTPUT + 10)),
            Ok("sleep") => std::thread::sleep(Duration::from_secs(30)),
            // Past the test's 10 s bound, short enough not to hold the
            // test process (on Windows it inherits the harness's pipes).
            Ok("left-behind") => std::thread::sleep(Duration::from_secs(12)),
            Ok("echo") => {
                let mut input = String::new();
                std::io::stdin().read_to_string(&mut input).unwrap();
                print!("[{input}]");
            }
            // Starts a process that holds none of the run's pipes, writes
            // its pid to H7_PID_FILE, then sleeps or exits.
            Ok(what @ ("tree-sleep" | "tree-exit")) => {
                // Never waited for, on purpose: the run must stop it.
                #[allow(clippy::zombie_processes)]
                let orphan = std::process::Command::new(std::env::current_exe().unwrap())
                    .args(child_args())
                    .env("H7_RUN_CHILD", "orphan")
                    .stdin(std::process::Stdio::null())
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null())
                    .spawn()
                    .unwrap();
                let file = std::env::var("H7_PID_FILE").unwrap();
                std::fs::write(format!("{file}.tmp"), orphan.id().to_string()).unwrap();
                std::fs::rename(format!("{file}.tmp"), &file).unwrap();
                std::mem::forget(orphan);
                if what == "tree-sleep" {
                    std::thread::sleep(Duration::from_secs(30));
                }
                print!("[started]");
            }
            Ok("orphan") => std::thread::sleep(Duration::from_secs(60)),
            Ok("linger") => {
                // Leaves a process behind that holds stdout; never waited
                // for, on purpose.
                #[allow(clippy::zombie_processes)]
                let _left_behind = std::process::Command::new(std::env::current_exe().unwrap())
                    .args(child_args())
                    .env("H7_RUN_CHILD", "left-behind")
                    .stdin(std::process::Stdio::null())
                    .spawn()
                    .unwrap();
                print!("[done]");
            }
            _ => {}
        }
    }

    fn child_args() -> Vec<String> {
        ["spawn::tests::child", "--exact", "--nocapture", "--quiet"]
            .map(str::to_owned)
            .to_vec()
    }

    /// A job running this test binary's [`child`] as `what`.
    fn job(what: &str, env: &[(&str, &str)], timeout_ms: u32) -> Job {
        let mut env: Vec<(String, String)> = env
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect();
        env.push(("H7_RUN_CHILD".into(), what.into()));
        Job {
            program: std::env::current_exe().unwrap(),
            args: child_args(),
            cwd: std::env::temp_dir(),
            stdin: None,
            env,
            timeout_ms,
        }
    }

    fn text(bytes: &[u8]) -> String {
        String::from_utf8_lossy(bytes).into_owned()
    }

    #[tokio::test]
    async fn the_caller_variables_reach_the_program_but_not_over_the_no_prompt_ones() {
        let ran = spawn_run(job("env", &[("H7_RUN_VALUE", "caller")], 60_000))
            .await
            .unwrap();
        assert_eq!(ran.code, Some(0));
        assert!(text(&ran.stdout).contains("[caller][0]"), "{ran:?}");
        assert!(!ran.truncated);
        let ran = spawn_run(job("env", &[("GIT_TERMINAL_PROMPT", "1")], 60_000))
            .await
            .unwrap();
        assert!(text(&ran.stdout).contains("[][0]"), "{ran:?}");
    }

    #[tokio::test]
    async fn the_server_environment_does_not_reach_the_program() {
        // cargo sets it for this test process.
        assert!(std::env::var_os("CARGO_MANIFEST_DIR").is_some());
        let ran = spawn_run(job("env", &[], 60_000)).await.unwrap();
        assert!(text(&ran.stdout).contains("[false]"), "{ran:?}");
    }

    #[tokio::test]
    async fn output_past_the_cap_is_cut_and_says_so() {
        let ran = spawn_run(job("big", &[], 60_000)).await.unwrap();
        assert_eq!(ran.stdout.len(), MAX_OUTPUT);
        assert!(ran.truncated);
    }

    #[tokio::test]
    async fn stdin_is_given_then_closed() {
        let mut echo = job("echo", &[], 60_000);
        echo.stdin = Some(b"hello".to_vec());
        let ran = spawn_run(echo).await.unwrap();
        assert!(text(&ran.stdout).contains("[hello]"), "{ran:?}");
        // No input: stdin is empty, not left open.
        let ran = spawn_run(job("echo", &[], 60_000)).await.unwrap();
        assert!(text(&ran.stdout).contains("[]"), "{ran:?}");
    }

    #[tokio::test]
    async fn a_run_past_its_limit_is_stopped() {
        let started = Instant::now();
        let failed = spawn_run(job("sleep", &[], 500)).await.unwrap_err();
        assert!(matches!(failed, Failure::TimedOut), "{failed}");
        assert!(started.elapsed() < Duration::from_secs(10));
    }

    #[tokio::test]
    async fn a_process_left_behind_does_not_hold_the_run() {
        let started = Instant::now();
        let ran = spawn_run(job("linger", &[], 60_000)).await.unwrap();
        assert_eq!(ran.code, Some(0));
        assert!(text(&ran.stdout).contains("[done]"), "{ran:?}");
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "{:?}",
            started.elapsed()
        );
    }

    /// A `tree-*` job and the file its orphan's pid is written to.
    fn tree_job(what: &str, timeout_ms: u32) -> (Job, tempfile::TempDir, PathBuf) {
        let temp = tempfile::tempdir().unwrap();
        let file = temp.path().join("pid");
        let job = job(what, &[("H7_PID_FILE", file.to_str().unwrap())], timeout_ms);
        (job, temp, file)
    }

    /// The pid in `file`, once the child wrote it.
    async fn written_pid(file: &Path) -> u32 {
        for _ in 0..400 {
            if let Ok(text) = std::fs::read_to_string(file) {
                return text.trim().parse().unwrap();
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        panic!("no pid written to {}", file.display());
    }

    /// Whether process `pid` still runs (a zombie waiting for its parent
    /// to reap it does not).
    #[cfg(target_os = "linux")]
    fn alive(pid: u32) -> bool {
        match std::fs::read_to_string(format!("/proc/{pid}/stat")) {
            // "pid (comm) S ...": the state follows the last ')'.
            Ok(stat) => stat
                .rsplit_once(')')
                .and_then(|(_, rest)| rest.split_whitespace().next())
                .is_some_and(|state| state != "Z" && state != "X"),
            Err(_) => false,
        }
    }

    #[cfg(windows)]
    fn alive(pid: u32) -> bool {
        use windows_sys::Win32::Foundation::{CloseHandle, WAIT_TIMEOUT};
        use windows_sys::Win32::System::Threading::{
            OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject,
        };
        // SAFETY: plain Win32 calls on a handle opened and closed here.
        unsafe {
            let handle = OpenProcess(PROCESS_SYNCHRONIZE, 0, pid);
            if handle.is_null() {
                return false;
            }
            let running = WaitForSingleObject(handle, 0) == WAIT_TIMEOUT;
            CloseHandle(handle);
            running
        }
    }

    #[cfg(not(any(target_os = "linux", windows)))]
    fn alive(_pid: u32) -> bool {
        false
    }

    /// Whether process `pid` is gone within a few seconds. The orphan
    /// sleeps 60 s, so gone this soon means it was stopped.
    async fn gone_soon(pid: u32) -> bool {
        for _ in 0..100 {
            if !alive(pid) {
                return true;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        false
    }

    #[tokio::test]
    async fn a_run_past_its_limit_stops_what_the_program_started() {
        let (job, _temp, file) = tree_job("tree-sleep", 5_000);
        let run = tokio::spawn(spawn_run(job));
        let pid = written_pid(&file).await;
        if cfg!(any(target_os = "linux", windows)) {
            assert!(alive(pid), "the orphan should run until the limit");
        }
        let failed = run.await.unwrap().unwrap_err();
        assert!(matches!(failed, Failure::TimedOut), "{failed}");
        assert!(gone_soon(pid).await, "orphan {pid} outlived the time limit");
    }

    #[tokio::test]
    async fn a_dropped_run_stops_what_the_program_started() {
        let (job, _temp, file) = tree_job("tree-sleep", 60_000);
        let run = tokio::spawn(async move {
            tokio::time::timeout(Duration::from_secs(5), spawn_run(job)).await
        });
        let pid = written_pid(&file).await;
        if cfg!(any(target_os = "linux", windows)) {
            assert!(alive(pid), "the orphan should run until the drop");
        }
        // The call timed out, so the run was dropped mid-way.
        assert!(run.await.unwrap().is_err());
        assert!(
            gone_soon(pid).await,
            "orphan {pid} outlived the dropped run"
        );
    }

    #[tokio::test]
    async fn a_process_left_behind_does_not_outlive_the_run() {
        let (job, _temp, file) = tree_job("tree-exit", 60_000);
        let ran = spawn_run(job).await.unwrap();
        assert_eq!(ran.code, Some(0));
        assert!(text(&ran.stdout).contains("[started]"), "{ran:?}");
        let pid = written_pid(&file).await;
        assert!(gone_soon(pid).await, "orphan {pid} outlived the run");
    }

    #[tokio::test]
    async fn unread_stdin_does_not_hold_the_run() {
        // The program never reads, and input bigger than any pipe buffer
        // keeps the writer blocked until the run ends.
        let mut job = job("env", &[], 60_000);
        job.stdin = Some(vec![b'x'; 8 * 1024 * 1024]);
        let started = Instant::now();
        let ran = spawn_run(job).await.unwrap();
        assert_eq!(ran.code, Some(0));
        assert!(started.elapsed() < Duration::from_secs(10));
    }

    #[test]
    fn failures_are_errors_with_their_cause() {
        let failed = Failure::Start(std::io::Error::other("nope"));
        let source = std::error::Error::source(&failed).map(ToString::to_string);
        assert_eq!(source.as_deref(), Some("nope"));
        assert_eq!(failed.to_string(), "could not start: nope");
        assert!(std::error::Error::source(&Failure::TimedOut).is_none());
    }

    #[tokio::test]
    async fn a_program_that_cannot_start_is_a_start_failure() {
        let mut missing = job("env", &[], 60_000);
        missing.program = std::env::temp_dir().join("h7-no-such-program");
        let failed = spawn_run(missing).await.unwrap_err();
        assert!(matches!(failed, Failure::Start(_)), "{failed}");
    }

    #[test]
    fn a_run_can_move_between_threads() {
        fn send<T: Send>(_: &T) {}
        let run = spawn_run(job("env", &[], 1));
        send(&run);
    }
}
