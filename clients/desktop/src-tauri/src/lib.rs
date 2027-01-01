//! The desktop app's Rust core: finds or starts h7-server and passes
//! messages between it and the page. What the messages mean is the page's
//! business; which of them may be sent is `wire::gate`'s.

pub mod account;
pub mod app;
pub mod commands;
pub mod dialogs;
pub mod drafts;
pub mod error;
pub mod files;
pub mod folders;
mod quote;
mod search_path;
pub mod sign_in;
pub mod start;
pub mod wire;
