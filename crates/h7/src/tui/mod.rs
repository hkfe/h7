//! The interactive terminal UI opened by bare `h7`.
//!
//! `app` is the pure state model (driven by `Action`s, answering with
//! `Effect`s), `transcript` turns events into items and wrapped lines, and
//! `keys` maps key events to commands. Nothing here touches the terminal or
//! the network.

// The view (`view.rs`) and the runtime (`run()`) that use this model arrive in
// the next two tasks; until they wire the module in, most of it is unused.
#![allow(dead_code)]

pub mod app;
pub mod keys;
pub mod transcript;
