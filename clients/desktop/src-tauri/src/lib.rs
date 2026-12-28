//! The desktop app's Rust core: finds or starts h7-server and passes
//! messages between it and the page. What the messages mean is the page's
//! business; which of them may be sent is `gate`'s (0.5) and
//! `wire::gate`'s (0.6).

pub mod account;
pub mod address;
pub mod app;
pub mod bridge;
pub mod commands;
pub mod dialogs;
pub mod drafts;
pub mod error;
pub mod files;
pub mod gate;
mod search_path;
pub mod start;
pub mod wire;
