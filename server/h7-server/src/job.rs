//! Every process the server starts ends with it.
//!
//! On Windows the server puts itself in a Job Object that kills its
//! processes when its last handle closes. Children (each `claude`, the
//! headless calls of `h7.complete`, the plugin handler) are in the job
//! from their start, and so are theirs. The server holds the only handle
//! for as long as it runs, so however it ends (`server.stop`, a crash, a
//! kill) Windows closes the handle and ends every one of them: nothing is
//! left behind holding files or pipes.
//!
//! A program that asks to leave the job (`CREATE_BREAKAWAY_FROM_JOB`, as
//! some launchers do for a browser or an editor they open for the user)
//! may: it then outlives the server.
//!
//! Elsewhere a child sees its stdin close when the server goes, and
//! `claude` exits on that.

/// Puts the server in its job. Failing is logged, not fatal.
pub fn contain_children() {
    #[cfg(windows)]
    if let Err(e) = windows::contain() {
        crate::log::write(format!(
            "cannot tie child processes to the server's life: {e}"
        ));
    }
}

#[cfg(windows)]
mod windows {
    use std::io;
    use std::ptr;

    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_BREAKAWAY_OK,
        JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
        JobObjectExtendedLimitInformation, SetInformationJobObject,
    };
    use windows_sys::Win32::System::Threading::GetCurrentProcess;

    pub fn contain() -> io::Result<()> {
        // SAFETY: plain Win32 calls on handles this function owns; the
        // job handle is kept open (never closed) until the process ends.
        unsafe {
            let job = CreateJobObjectW(ptr::null(), ptr::null());
            if job.is_null() {
                return Err(io::Error::last_os_error());
            }
            let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
            // Without BREAKAWAY_OK, a process that asks to leave fails to
            // start at all (access denied).
            limits.BasicLimitInformation.LimitFlags =
                JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE | JOB_OBJECT_LIMIT_BREAKAWAY_OK;
            let set = SetInformationJobObject(
                job,
                JobObjectExtendedLimitInformation,
                (&raw const limits).cast(),
                size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            );
            if set == 0 || AssignProcessToJobObject(job, GetCurrentProcess()) == 0 {
                let error = io::Error::last_os_error();
                CloseHandle(job);
                return Err(error);
            }
            // The handle stays open for the server's life: closing it is
            // what ends the children.
        }
        Ok(())
    }
}
