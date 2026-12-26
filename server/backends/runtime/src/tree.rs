//! A CLI and every process it starts, stopped together (port of 0.5
//! `h7-backend/src/tree.rs` to tokio). Each CLI runs in its own process
//! group (Unix) or Job Object (Windows): stopping it stops its shells,
//! background commands and stdio MCP servers too.

/// Own process group (Unix); no console window (Windows: a background CLI
/// must never open one, it steals focus).
pub fn prepare(command: &mut tokio::process::Command) {
    #[cfg(unix)]
    {
        command.process_group(0);
    }
    #[cfg(windows)]
    {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    #[cfg(not(any(unix, windows)))]
    let _ = command;
}

/// The processes of one child started after [`prepare`].
pub struct ProcessTree {
    #[cfg(unix)]
    group: Option<i32>,
    /// `None` if Windows refused the job: then only the child is killed.
    #[cfg(windows)]
    job: Option<windows::Job>,
}

impl ProcessTree {
    /// The tree of `child`. Take it right after the spawn.
    #[cfg(unix)]
    pub fn of(child: &tokio::process::Child) -> ProcessTree {
        ProcessTree {
            group: child.id().and_then(|pid| i32::try_from(pid).ok()),
        }
    }

    /// The tree of `child`. Take it right after the spawn: the Job Object
    /// holds only what the child starts after this.
    #[cfg(windows)]
    pub fn of(child: &tokio::process::Child) -> ProcessTree {
        ProcessTree {
            job: child
                .raw_handle()
                .and_then(|handle| windows::Job::with(handle).ok()),
        }
    }

    #[cfg(not(any(unix, windows)))]
    pub fn of(_child: &tokio::process::Child) -> ProcessTree {
        ProcessTree {}
    }

    /// Kills every process still in the tree. Nothing happens if none is.
    pub fn kill(&self) {
        #[cfg(unix)]
        if let Some(group) = self.group {
            // SAFETY: a plain libc call on the group made at the child's
            // start; a group with no member left is an ignored ESRCH.
            unsafe {
                libc::killpg(group, libc::SIGKILL);
            }
        }
        #[cfg(windows)]
        if let Some(job) = &self.job {
            job.terminate();
        }
    }
}

#[cfg(windows)]
mod windows {
    use std::io;
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle, RawHandle};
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
        pub fn with(process: RawHandle) -> io::Result<Job> {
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
                if set == 0 || AssignProcessToJobObject(job.0.as_raw_handle(), process) == 0 {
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
