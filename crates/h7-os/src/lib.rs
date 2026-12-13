//! One API for the desktop: notifications and the clipboard, mapped onto each OS, plus the
//! terminal escapes that reach the user's own machine over SSH. No Luau and no protocol: the
//! server (when no window is attached) and the client window both use it.
//!
//! Every `OsBackend` call blocks (a system call or a short-lived system tool): call it from a
//! blocking thread (`tokio::task::spawn_blocking`), never from an async task. The other helpers
//! (escapes, session detection, the rate limiter) do not block.

use std::sync::Arc;

mod desktop;
mod fake;
mod rate;
mod terminal;

pub use desktop::{Session, session, session_from};
pub use fake::{FakeCall, FakeOs};
pub use rate::RateLimiter;
pub use terminal::{Multiplexer, OSC52_MAX_BYTES, TerminalOs, osc9_notify, osc52_set};

/// The longest notification title, in characters (equals `h7_plugin::limits::NOTIFY_TITLE_CHARS`).
pub const TITLE_MAX_CHARS: usize = 100;
/// The longest notification body, in characters (equals `h7_plugin::limits::NOTIFY_BODY_CHARS`).
pub const BODY_MAX_CHARS: usize = 500;
/// The most clipboard text, in bytes (equals `h7_plugin::limits::CLIPBOARD_MAX_BYTES`).
pub const CLIPBOARD_MAX_BYTES: usize = 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notification {
    pub title: String,
    pub body: String,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum OsError {
    /// This OS, session or terminal cannot do it (no tool, no desktop, a terminal clipboard read).
    #[error("unsupported: {0}")]
    Unsupported(String),
    /// It should work here but did not.
    #[error("failed: {0}")]
    Failed(String),
}

impl OsError {
    /// The `reason` a plugin sees: `"unsupported"` or `"failed"`.
    pub fn reason(&self) -> &'static str {
        match self {
            OsError::Unsupported(_) => "unsupported",
            OsError::Failed(_) => "failed",
        }
    }
}

/// One way to reach the desktop. Implementations: the native backend of each OS,
/// `TerminalOs`, `FakeOs`, `UnsupportedOs`.
pub trait OsBackend: Send + Sync {
    fn notify(&self, notification: &Notification) -> Result<(), OsError>;
    fn clipboard_get(&self) -> Result<String, OsError>;
    fn clipboard_set(&self, text: &str) -> Result<(), OsError>;
}

/// Answers every call with `Unsupported`, naming why.
pub struct UnsupportedOs(pub &'static str);

impl OsBackend for UnsupportedOs {
    fn notify(&self, _: &Notification) -> Result<(), OsError> {
        Err(OsError::Unsupported(self.0.into()))
    }
    fn clipboard_get(&self) -> Result<String, OsError> {
        Err(OsError::Unsupported(self.0.into()))
    }
    fn clipboard_set(&self, _: &str) -> Result<(), OsError> {
        Err(OsError::Unsupported(self.0.into()))
    }
}

/// This OS's own backend. Until the native backends land, every call is unsupported.
pub fn native() -> Arc<dyn OsBackend> {
    Arc::new(UnsupportedOs("this build has no native desktop backend"))
}
