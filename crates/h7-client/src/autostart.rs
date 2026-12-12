//! Starts the server when it is not running, guarded by `server.lock`.

use std::fs::OpenOptions;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::thread::JoinHandle;
use std::time::Duration;

use fs4::fs_std::FileExt;
use h7_protocol::{paths, transport};
use tokio::time::Instant;

use crate::ClientError;

/// How long to wait for a freshly spawned server to accept connections. A
/// server that misses it is killed, so it is generous: a cold start on a
/// loaded machine (antivirus scanning a new binary, a slow disk) can be slow.
const START_TIMEOUT: Duration = Duration::from_secs(10);
const RETRY_INTERVAL: Duration = Duration::from_millis(50);

/// Makes sure a server is accepting connections for the current home.
///
/// Takes an exclusive lock on `server.lock` so that concurrent clients start
/// exactly one server: whoever gets the lock first spawns it, the others find
/// it running once they get the lock. The spawned server is told not to take
/// the lock (`--lock-held`); a server started by hand takes it while it binds,
/// so it cannot bind in the middle of an auto-start either.
///
/// If the server does not accept connections within `START_TIMEOUT`, it is
/// killed and the start fails (see `release`).
pub async fn ensure_running() -> Result<(), ClientError> {
    let _lock = acquire_lock().await?;
    if transport::connect().await.is_ok() {
        return Ok(());
    }
    let mut child = spawn_server()?;
    let ready = wait_ready(&mut child, START_TIMEOUT).await;
    // The reaper thread is detached: the server is meant to outlive us.
    let _reaper = release(child, &ready);
    match ready {
        Ready::Up => Ok(()),
        Ready::Exited(status) => Err(start_failed(format!("the server exited early ({status})"))),
        Ready::TimedOut => Err(start_failed(format!(
            "the server did not accept connections within {} s and was stopped",
            START_TIMEOUT.as_secs()
        ))),
    }
}

/// How the start of a freshly spawned server went.
#[derive(Debug)]
enum Ready {
    /// A server accepts connections: ours, or one that won the bind race.
    Up,
    /// Our child exited and no server accepts connections.
    Exited(ExitStatus),
    /// Neither happened within the timeout.
    TimedOut,
}

async fn wait_ready(child: &mut Child, timeout: Duration) -> Ready {
    let deadline = Instant::now() + timeout;
    loop {
        // Looked at before connecting: a child that exited because another
        // server won the bind race leaves that server reachable, and that is
        // success, not a failed start.
        let exited = child.try_wait().ok().flatten();
        if transport::connect().await.is_ok() {
            return Ready::Up;
        }
        if let Some(status) = exited {
            return Ready::Exited(status);
        }
        if Instant::now() >= deadline {
            return Ready::TimedOut;
        }
        tokio::time::sleep(RETRY_INTERVAL).await;
    }
}

/// Hands the child to a detached thread that waits for it, so it is reaped
/// whenever it exits and never lingers as a zombie on Unix (on Windows the
/// wait just releases the process handle). Returns that thread, or `None` if
/// it could not be started (the child is then dropped unreaped).
///
/// A child that missed its start deadline is killed first: the caller reports
/// the start as failed, and a server coming up later behind its back would
/// contradict that and hold the socket against the next attempt.
fn release(mut child: Child, ready: &Ready) -> Option<JoinHandle<std::io::Result<ExitStatus>>> {
    if matches!(ready, Ready::TimedOut) {
        // An error means it has already exited; the wait below reaps it.
        let _ = child.kill();
    }
    std::thread::Builder::new()
        .name("h7-server-reaper".into())
        .spawn(move || child.wait())
        .ok()
}

fn start_failed(reason: String) -> ClientError {
    let log = paths::logs_dir().join("server.log");
    ClientError::StartFailed(format!("{reason}; see {}", log.display()))
}

/// Blocks (on a worker thread) until the exclusive lock is held. The lock is
/// released when the returned file is dropped.
async fn acquire_lock() -> Result<std::fs::File, ClientError> {
    tokio::task::spawn_blocking(|| {
        std::fs::create_dir_all(paths::home_dir())?;
        let file = OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(paths::lock_file())?;
        file.lock_exclusive()?;
        Ok::<_, std::io::Error>(file)
    })
    .await
    .map_err(|e| ClientError::Io(std::io::Error::other(e)))?
    .map_err(ClientError::Io)
}

/// Spawns `h7 server run --lock-held`: this executable, or the one
/// `H7_SERVER_EXE` names (for tests and development; it must accept that
/// flag).
fn spawn_server() -> Result<std::process::Child, ClientError> {
    let exe = match std::env::var_os("H7_SERVER_EXE") {
        Some(exe) => exe,
        None => std::env::current_exe()?.into_os_string(),
    };
    let mut command = Command::new(exe);
    command
        // We hold `server.lock` until the server accepts connections; a
        // server started by hand takes it itself while it binds.
        .args(["server", "run", "--lock-held"])
        // The server outlives the client that starts it: it must not hold
        // that client's working directory (on Windows that would stop it from
        // being deleted). The home exists by now; the lock file lives in it.
        .current_dir(paths::home_dir())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    // The server resolves a relative `H7_HOME` against its own working
    // directory, which the line above just changed: hand it the absolute one.
    if let Some(home) = paths::explicit_home() {
        command.env("H7_HOME", home);
    }
    detach(&mut command);
    #[cfg(windows)]
    let _inherit = windows_inherit::StdHandlesNotInherited::new();
    command
        .spawn()
        .map_err(|e| start_failed(format!("could not start the server: {e}")))
}

/// On Windows, `CreateProcess` as called by std passes *every* inheritable
/// handle of the parent to the child, even when stdio is redirected to null.
/// If our stdout is a pipe (a script or test capturing `h7 server start`), the
/// long-lived server would inherit it and keep the reader waiting for EOF
/// forever. So the std handles are made non-inheritable around the spawn.
///
/// The flags are process-wide: a process spawned by another thread meanwhile
/// would not inherit its std handles either. Only `ensure_running` spawns
/// here, while it holds `server.lock`, so two auto-starts in one process do
/// not overlap; other spawns in the same process are not guarded. Handles
/// other than the three std ones are not covered.
#[cfg(windows)]
mod windows_inherit {
    use std::ffi::c_void;
    use std::os::windows::io::{AsRawHandle, RawHandle};

    const HANDLE_FLAG_INHERIT: u32 = 1;

    unsafe extern "system" {
        fn GetHandleInformation(handle: *mut c_void, flags: *mut u32) -> i32;
        fn SetHandleInformation(handle: *mut c_void, mask: u32, flags: u32) -> i32;
    }

    pub struct StdHandlesNotInherited(Vec<(RawHandle, u32)>);

    impl StdHandlesNotInherited {
        pub fn new() -> Self {
            let handles = [
                std::io::stdin().as_raw_handle(),
                std::io::stdout().as_raw_handle(),
                std::io::stderr().as_raw_handle(),
            ];
            let mut saved = Vec::new();
            for handle in handles {
                let mut flags = 0u32;
                // SAFETY: plain Win32 calls on handles owned by this process; a
                // null or invalid handle (no console) just makes the call fail,
                // which is ignored.
                unsafe {
                    if !handle.is_null()
                        && GetHandleInformation(handle, &mut flags) != 0
                        && flags & HANDLE_FLAG_INHERIT != 0
                        && SetHandleInformation(handle, HANDLE_FLAG_INHERIT, 0) != 0
                    {
                        saved.push((handle, flags));
                    }
                }
            }
            Self(saved)
        }
    }

    impl Drop for StdHandlesNotInherited {
        fn drop(&mut self) {
            for &(handle, flags) in &self.0 {
                // SAFETY: as in `new`; restores the flag we cleared.
                unsafe {
                    SetHandleInformation(handle, HANDLE_FLAG_INHERIT, flags & HANDLE_FLAG_INHERIT)
                };
            }
        }
    }
}

#[cfg(windows)]
fn detach(command: &mut Command) {
    use std::os::windows::process::CommandExt;
    const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    command.creation_flags(CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP);
}

#[cfg(unix)]
fn detach(command: &mut Command) {
    use std::os::unix::process::CommandExt;
    // Own process group: Ctrl+C in the client's terminal must not reach the server.
    command.process_group(0);
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use h7_protocol::test_support::TempHome;

    use super::*;

    fn quiet(mut command: Command) -> Child {
        command
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap()
    }

    #[cfg(windows)]
    fn exits_with_3() -> Child {
        let mut command = Command::new("cmd");
        command.args(["/C", "exit 3"]);
        quiet(command)
    }

    #[cfg(unix)]
    fn exits_with_3() -> Child {
        let mut command = Command::new("sh");
        command.args(["-c", "exit 3"]);
        quiet(command)
    }

    /// Runs about a minute unless killed. Started directly, not through a
    /// shell, so killing it leaves nothing behind.
    #[cfg(windows)]
    fn runs_for_a_minute() -> Child {
        let mut command = Command::new("ping");
        command.args(["-n", "60", "127.0.0.1"]);
        quiet(command)
    }

    #[cfg(unix)]
    fn runs_for_a_minute() -> Child {
        let mut command = Command::new("sleep");
        command.arg("60");
        quiet(command)
    }

    fn join(reaper: JoinHandle<std::io::Result<ExitStatus>>) -> ExitStatus {
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while !reaper.is_finished() {
            assert!(
                std::time::Instant::now() < deadline,
                "the reaper is still waiting: the child was not stopped"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
        reaper.join().unwrap().unwrap()
    }

    #[test]
    fn a_child_that_never_became_ready_is_killed_and_reaped() {
        let child = runs_for_a_minute();
        let reaper = release(child, &Ready::TimedOut).expect("no reaper thread");
        let status = join(reaper);
        assert!(!status.success(), "{status}");
    }

    #[test]
    fn a_ready_child_is_reaped_but_not_killed() {
        let reaper = release(exits_with_3(), &Ready::Up).expect("no reaper thread");
        assert_eq!(join(reaper).code(), Some(3));
    }

    /// A child that exits because another server won the bind race is no
    /// failure: a server is reachable.
    #[tokio::test]
    async fn an_exited_child_is_fine_when_a_server_is_reachable() {
        let _home = TempHome::new();
        let _winner = transport::bind().unwrap();
        let mut child = exits_with_3();
        while child.try_wait().unwrap().is_none() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let ready = wait_ready(&mut child, Duration::from_secs(2)).await;
        assert!(matches!(ready, Ready::Up), "{ready:?}");
    }

    #[tokio::test]
    async fn an_exited_child_without_a_server_is_a_failure() {
        let _home = TempHome::new();
        let mut child = exits_with_3();
        let ready = wait_ready(&mut child, Duration::from_secs(5)).await;
        assert!(
            matches!(ready, Ready::Exited(status) if status.code() == Some(3)),
            "{ready:?}"
        );
    }
}
