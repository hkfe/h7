//! Helpers shared by the backend tests.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use tokio::time::Instant;

/// The `echo_lines` example, built once per test run.
pub(crate) fn echo_lines() -> &'static Path {
    static EXE: OnceLock<PathBuf> = OnceLock::new();
    EXE.get_or_init(|| example("echo_lines"))
}

/// The example binary `name` of this crate, built once per test run.
pub(crate) fn example(name: &'static str) -> PathBuf {
    static BUILT: OnceLock<Mutex<HashMap<&'static str, PathBuf>>> = OnceLock::new();
    let mut built = BUILT
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    built.entry(name).or_insert_with(|| build(name)).clone()
}

fn build(name: &str) -> PathBuf {
    let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".into());
    // Ask cargo where it put the example rather than guessing from the
    // test binary's own path: the layout of the target directory
    // differs between cargo versions.
    let output = std::process::Command::new(cargo)
        .args([
            "build",
            "--quiet",
            "-p",
            "h7-server",
            "--example",
            name,
            "--message-format=json",
        ])
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .stderr(std::process::Stdio::inherit())
        .output()
        .expect("run cargo build");
    assert!(output.status.success(), "building {name} failed");
    let path = String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        .filter(|message| {
            message["reason"] == "compiler-artifact" && message["target"]["name"] == name
        })
        .filter_map(|message| message["executable"].as_str().map(PathBuf::from))
        .next_back()
        .unwrap_or_else(|| panic!("cargo reported no executable for {name}"));
    assert!(path.exists(), "{} missing", path.display());
    path
}

/// A process started by the child, watched by pid. Killed on drop if it
/// is still alive, so a failing test does not leave it behind; never once
/// it has been seen gone, since on Unix its pid may then belong to
/// another process.
pub(crate) struct Grandchild {
    pub(crate) pid: u32,
    #[cfg(windows)]
    handle: std::os::windows::io::OwnedHandle,
    /// Set when `alive` has found it gone.
    gone: std::cell::Cell<bool>,
}

#[cfg(windows)]
impl Grandchild {
    pub(crate) fn watch(pid: u32) -> Self {
        Self::try_watch(pid).unwrap_or_else(|| panic!("cannot open the grandchild {pid}"))
    }

    /// `None` if the process cannot be opened: it has exited and been released.
    pub(crate) fn try_watch(pid: u32) -> Option<Self> {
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
        if raw.is_null() {
            return None;
        }
        // SAFETY: `raw` is a valid process handle owned by nothing else.
        let handle = unsafe { std::os::windows::io::OwnedHandle::from_raw_handle(raw) };
        Some(Self {
            pid,
            handle,
            gone: std::cell::Cell::new(false),
        })
    }

    /// Whether it is still running; `None` if that cannot be told.
    pub(crate) fn probe(&self) -> Option<bool> {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Foundation::STILL_ACTIVE;
        use windows_sys::Win32::System::Threading::GetExitCodeProcess;
        let mut code = 0u32;
        // SAFETY: the handle is open for the life of `self`, and `code`
        // is a valid place for the exit code.
        let ok = unsafe { GetExitCodeProcess(self.handle.as_raw_handle(), &mut code) };
        (ok != 0).then_some(code == STILL_ACTIVE as u32)
    }

    pub(crate) fn kill(&self) {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::System::Threading::TerminateProcess;
        // SAFETY: the handle is open for the life of `self` and grants
        // PROCESS_TERMINATE.
        unsafe { TerminateProcess(self.handle.as_raw_handle(), 1) };
    }
}

#[cfg(unix)]
impl Grandchild {
    pub(crate) fn watch(pid: u32) -> Self {
        Self {
            pid,
            gone: std::cell::Cell::new(false),
        }
    }

    /// Whether it is still running; `None` if that cannot be told.
    pub(crate) fn probe(&self) -> Option<bool> {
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

    pub(crate) fn kill(&self) {
        let Ok(pid) = libc::pid_t::try_from(self.pid) else {
            return;
        };
        // SAFETY: kill takes no pointers. Only called right after
        // `probe` saw the process, and never after it was seen gone.
        unsafe { libc::kill(pid, libc::SIGKILL) };
    }

    /// `None` if the process is already gone.
    pub(crate) fn try_watch(pid: u32) -> Option<Self> {
        let grandchild = Self::watch(pid);
        grandchild.alive().then_some(grandchild)
    }
}

impl Grandchild {
    pub(crate) fn alive(&self) -> bool {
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

/// Fails unless the grandchild is gone within 5 s.
pub(crate) async fn assert_gone(grandchild: &Grandchild) {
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
