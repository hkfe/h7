//! An agent CLI and every process it starts, stopped together.
//!
//! Each CLI runs in a process group (Unix) or a Job Object (Windows) of its
//! own. Stopping it then stops what it started too: the commands its shell
//! tool runs, background shells, stdio MCP servers, language servers.
//! Killing only the CLI process would leave those running; and when the CLI
//! is a `.cmd` shim, the process H7 started is `cmd.exe`, so only `cmd.exe`
//! would die while node kept its pipes open.

use std::process::{Child, Command};

/// Makes the process `command` starts lead a process group of its own
/// (Unix; on Windows the job is made once it runs, see [`Tree::of`]).
pub fn own_group(command: &mut Command) {
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    #[cfg(not(unix))]
    let _ = command;
}

/// The processes of one child started with [`own_group`].
pub struct Tree {
    #[cfg(unix)]
    group: i32,
    /// `None` if Windows refused the job: then only the child is killed.
    #[cfg(windows)]
    job: Option<windows::Job>,
}

impl Tree {
    #[cfg(unix)]
    pub fn of(child: &Child) -> Tree {
        Tree {
            group: child.id() as i32,
        }
    }

    #[cfg(windows)]
    pub fn of(child: &Child) -> Tree {
        Tree {
            job: windows::Job::with(child).ok(),
        }
    }

    #[cfg(not(any(unix, windows)))]
    pub fn of(_child: &Child) -> Tree {
        Tree {}
    }

    /// Kills every process still in the tree. Nothing happens if none is.
    pub fn kill(&self) {
        #[cfg(unix)]
        {
            // SAFETY: a plain libc call; the group is the child's own, made
            // at its start.
            unsafe {
                libc::killpg(self.group, libc::SIGKILL);
            }
        }
        #[cfg(windows)]
        {
            if let Some(job) = &self.job {
                job.terminate();
            }
        }
    }
}

#[cfg(windows)]
mod windows {
    use std::io;
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use std::process::Child;
    use std::ptr;

    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
        SetInformationJobObject, TerminateJobObject,
    };

    /// A Job Object holding one child and what it starts. Closing it (when
    /// it drops) kills whatever is still in it.
    pub struct Job(OwnedHandle);

    impl Job {
        pub fn with(child: &Child) -> io::Result<Job> {
            // SAFETY: plain Win32 calls; the job handle is owned by the
            // returned `OwnedHandle`, which closes it once.
            unsafe {
                let handle = CreateJobObjectW(ptr::null(), ptr::null());
                if handle.is_null() {
                    return Err(io::Error::last_os_error());
                }
                let job = Job(OwnedHandle::from_raw_handle(handle));
                let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
                limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
                let set = SetInformationJobObject(
                    job.0.as_raw_handle(),
                    JobObjectExtendedLimitInformation,
                    (&raw const limits).cast(),
                    size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
                );
                if set == 0
                    || AssignProcessToJobObject(job.0.as_raw_handle(), child.as_raw_handle()) == 0
                {
                    return Err(io::Error::last_os_error());
                }
                Ok(job)
            }
        }

        pub fn terminate(&self) {
            // SAFETY: the handle is open for as long as `self` lives.
            unsafe {
                TerminateJobObject(self.0.as_raw_handle(), 1);
            }
        }
    }
}
