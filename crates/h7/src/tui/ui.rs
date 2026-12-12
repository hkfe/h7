//! What this window shows of the plugins' UI (Task 8 fills it in).
#![allow(dead_code)] // Used by the window state of the next tasks.

use std::time::Instant;

use h7_protocol::event::NoticeLevel;

/// A toast on screen until `until`.
#[derive(Debug, Clone, PartialEq)]
pub struct ShownToast {
    pub plugin: String,
    pub text: String,
    pub level: NoticeLevel,
    pub until: Instant,
}
