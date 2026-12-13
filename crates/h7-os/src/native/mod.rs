//! The desktop of this OS. Every call blocks (a system call or a short-lived tool, killed after
//! 5 s): callers run it on a blocking thread.

#[cfg(unix)]
mod command;
#[cfg(any(all(unix, not(target_os = "macos")), test))]
mod linux;
#[cfg(any(target_os = "macos", test))]
mod macos;
#[cfg(windows)]
mod windows;

use std::sync::Arc;

use crate::OsBackend;

#[cfg(windows)]
pub(crate) fn backend() -> Arc<dyn OsBackend> {
    Arc::new(windows::WindowsOs)
}

#[cfg(target_os = "macos")]
pub(crate) fn backend() -> Arc<dyn OsBackend> {
    Arc::new(macos::MacOs)
}

#[cfg(all(unix, not(target_os = "macos")))]
pub(crate) fn backend() -> Arc<dyn OsBackend> {
    Arc::new(linux::LinuxOs)
}

#[cfg(not(any(windows, unix)))]
pub(crate) fn backend() -> Arc<dyn OsBackend> {
    Arc::new(crate::UnsupportedOs("no desktop backend for this OS"))
}

/// Real desktop: run by hand on each OS, never in CI.
/// `cargo test -p h7-os -- --ignored --test-threads 1 desktop_`
#[cfg(test)]
mod desktop_tests {
    use crate::{Notification, native};

    #[test]
    #[ignore = "shows a real notification"]
    fn desktop_notification_shows() {
        native()
            .notify(&Notification {
                title: "H7 test".into(),
                body: "If you can read this, it works.".into(),
            })
            .unwrap();
    }

    #[test]
    #[ignore = "replaces the real clipboard"]
    fn desktop_clipboard_round_trips() {
        let os = native();
        os.clipboard_set("h7 clipboard test é").unwrap();
        assert_eq!(os.clipboard_get().unwrap(), "h7 clipboard test é");
    }
}
