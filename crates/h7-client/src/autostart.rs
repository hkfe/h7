//! Starts the server when it is not running, guarded by `server.lock`.

use std::fs::OpenOptions;
use std::process::{Command, Stdio};
use std::time::Duration;

use fs4::fs_std::FileExt;
use h7_protocol::{paths, transport};
use tokio::time::Instant;

use crate::ClientError;

/// How long to wait for a freshly spawned server to accept connections.
const START_TIMEOUT: Duration = Duration::from_secs(3);
const RETRY_INTERVAL: Duration = Duration::from_millis(50);

/// Makes sure a server is accepting connections for the current home.
///
/// Takes an exclusive lock on `server.lock` so that concurrent clients start
/// exactly one server: whoever gets the lock first spawns it, the others find
/// it running once they get the lock. The spawned server does not take the lock.
pub async fn ensure_running() -> Result<(), ClientError> {
    let _lock = acquire_lock().await?;
    if transport::connect().await.is_ok() {
        return Ok(());
    }
    let mut child = spawn_server()?;
    let deadline = Instant::now() + START_TIMEOUT;
    loop {
        if transport::connect().await.is_ok() {
            // Not waiting on the child: the server is meant to outlive us.
            return Ok(());
        }
        if let Ok(Some(status)) = child.try_wait() {
            return Err(start_failed(format!("the server exited early ({status})")));
        }
        if Instant::now() >= deadline {
            return Err(start_failed(format!(
                "the server did not accept connections within {} s",
                START_TIMEOUT.as_secs()
            )));
        }
        tokio::time::sleep(RETRY_INTERVAL).await;
    }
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

fn spawn_server() -> Result<std::process::Child, ClientError> {
    let exe = match std::env::var_os("H7_SERVER_EXE") {
        Some(exe) => exe,
        None => std::env::current_exe()?.into_os_string(),
    };
    let mut command = Command::new(exe);
    command
        .args(["server", "run"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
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
