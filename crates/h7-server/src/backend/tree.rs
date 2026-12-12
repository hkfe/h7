//! A backend's process tree: the child and every process it starts, so a
//! hard kill reaches a script shim's real process and the CLI's own
//! subprocesses, not just the direct child.
//!
//! - Windows: the child is assigned, right after it is spawned, to a job
//!   object with `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`. Its descendants join
//!   the job when they start. A kill terminates the job; closing the job's
//!   handle (dropping the tree, or the server dying) kills whatever is left
//!   in it. A process the child starts in the moment between its spawn and
//!   its assignment is not in the job.
//! - Unix: the child leads its own process group (`process_group(0)`), which
//!   its descendants inherit. A kill sends `SIGKILL` to the group, and so
//!   does dropping the tree before the child was reaped, and so does the
//!   child being reaped: whatever it left running (a dev server it started,
//!   say) goes with it. A descendant that moves to another group or session
//!   (`setsid`, `setpgid`) escapes.
//!
//! If the tree cannot be set up, a warning is logged and a kill reaches only
//! the direct child, which the caller always kills as well.

use tokio::process::{Child, Command};

pub(super) struct ProcessTree {
    backend: &'static str,
    inner: Option<imp::Tree>,
}

impl ProcessTree {
    /// Readies `command` so the child it spawns can lead a tree.
    pub(super) fn prepare(command: &mut Command) {
        imp::prepare(command);
    }

    /// Puts the freshly spawned `child` and its future descendants in one
    /// tree. On failure, logs a warning and returns a tree that kills nothing.
    pub(super) fn attach(child: &Child, backend: &'static str) -> Self {
        let inner = match imp::Tree::attach(child) {
            Ok(tree) => Some(tree),
            Err(error) => {
                tracing::warn!(
                    backend,
                    %error,
                    "cannot group the backend's processes; a kill reaches only the backend process itself"
                );
                None
            }
        };
        Self { backend, inner }
    }

    /// Kills every process in the tree. Must not be called once the child
    /// has been reaped (see [`ProcessTree::child_reaped`]).
    pub(super) fn kill(&self) {
        if let Some(tree) = &self.inner
            && let Err(error) = tree.kill()
        {
            tracing::warn!(
                backend = self.backend,
                %error,
                "cannot kill the backend's process tree"
            );
        }
    }

    /// The child has been reaped: kills the descendants it left running.
    /// On Unix the group is killed once, now; after that its id may be
    /// reused once the group is empty, so it is never killed again, not even
    /// on drop. On Windows the job stays: dropping it kills any descendant
    /// left running. Call it right after the reap, and only once.
    pub(super) fn child_reaped(&mut self) {
        if let Some(tree) = &mut self.inner
            && let Err(error) = tree.child_reaped()
        {
            tracing::warn!(
                backend = self.backend,
                %error,
                "cannot kill what the backend left running"
            );
        }
    }
}

#[cfg(windows)]
mod imp {
    use std::io;
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};

    use tokio::process::{Child, Command};
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
        SetInformationJobObject, TerminateJobObject,
    };

    /// The exit code of processes killed with the job, as a direct
    /// `TerminateProcess` kill by std would give.
    const KILLED_EXIT_CODE: u32 = 1;

    pub(super) fn prepare(_command: &mut Command) {}

    /// The job. Closing its handle (on drop) kills every process still in it.
    pub(super) struct Tree {
        job: OwnedHandle,
    }

    impl Tree {
        pub(super) fn attach(child: &Child) -> io::Result<Self> {
            let process = child
                .raw_handle()
                .ok_or_else(|| io::Error::other("the backend process has already exited"))?;
            // SAFETY: both arguments may be null (default security, no
            // name); the call returns a new handle or null.
            let job = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
            if job.is_null() {
                return Err(io::Error::last_os_error());
            }
            // SAFETY: `job` is a valid handle just returned to us and owned
            // by nothing else; `OwnedHandle` closes it exactly once.
            let job = unsafe { OwnedHandle::from_raw_handle(job) };
            let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
            limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            let size = u32::try_from(size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>())
                .map_err(io::Error::other)?;
            // SAFETY: `job` is open; the pointer and size describe `limits`,
            // which matches the information class and outlives the call.
            let ok = unsafe {
                SetInformationJobObject(
                    job.as_raw_handle(),
                    JobObjectExtendedLimitInformation,
                    (&raw const limits).cast(),
                    size,
                )
            };
            if ok == 0 {
                return Err(io::Error::last_os_error());
            }
            // SAFETY: `job` is open, and `process` is the child's handle,
            // which `child` keeps open while it is borrowed here. A process
            // already in another job is nested in this one (Windows 8 and
            // later); if that is not allowed the call fails and we fall back.
            let ok = unsafe { AssignProcessToJobObject(job.as_raw_handle(), process) };
            if ok == 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(Self { job })
        }

        pub(super) fn kill(&self) -> io::Result<()> {
            // SAFETY: `self.job` is an open job handle for the life of `self`.
            let ok = unsafe { TerminateJobObject(self.job.as_raw_handle(), KILLED_EXIT_CODE) };
            if ok == 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        }

        /// The job handle stays open: on drop it kills any leftover
        /// descendant, and its id cannot be reused while it is open.
        pub(super) fn child_reaped(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
}

#[cfg(unix)]
mod imp {
    use std::io;

    use tokio::process::{Child, Command};

    pub(super) fn prepare(command: &mut Command) {
        // The child leads a new process group whose id is its pid.
        command.process_group(0);
    }

    pub(super) struct Tree {
        /// `None` once the child has been reaped.
        pgid: Option<libc::pid_t>,
    }

    impl Tree {
        pub(super) fn attach(child: &Child) -> io::Result<Self> {
            let pid = child
                .id()
                .ok_or_else(|| io::Error::other("the backend process has already exited"))?;
            let pgid = libc::pid_t::try_from(pid).map_err(io::Error::other)?;
            Ok(Self { pgid: Some(pgid) })
        }

        pub(super) fn kill(&self) -> io::Result<()> {
            let Some(pgid) = self.pgid else {
                return Ok(());
            };
            // SAFETY: killpg takes no pointers, so it cannot break memory
            // safety. `pgid` is the group the child leads: before the child
            // is reaped its id cannot have been reused; right after the reap
            // see `child_reaped`.
            if unsafe { libc::killpg(pgid, libc::SIGKILL) } != 0 {
                let error = io::Error::last_os_error();
                // No process left in the group (some systems say so for a
                // group whose only member is an unreaped zombie): nothing
                // to kill, which is what was asked.
                if error.raw_os_error() == Some(libc::ESRCH) {
                    return Ok(());
                }
                return Err(error);
            }
            Ok(())
        }

        /// Kills what is left in the group, once, and forgets the group.
        /// The child has just been reaped, so its group id stays valid only
        /// while descendants are still in the group; a group id cannot be
        /// reused while the group has members. If none are left, the kill
        /// finds nothing (`ESRCH`, which `kill` takes as success) unless, in
        /// the moment since the reap, the pid space has wrapped around and
        /// a new process has taken that id and made itself a group leader.
        pub(super) fn child_reaped(&mut self) -> io::Result<()> {
            let killed = self.kill();
            self.pgid = None;
            killed
        }
    }

    impl Drop for Tree {
        /// Covers the driver being dropped mid-run (e.g. the runtime shutting
        /// down): `kill_on_drop` reaches only the child.
        fn drop(&mut self) {
            // An error means the group is already gone.
            let _ = self.kill();
        }
    }
}
