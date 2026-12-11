//! The interactive terminal UI opened by bare `h7`.
//!
//! `app` is the pure state model (driven by `Action`s, answering with
//! `Effect`s), `transcript` turns events into items and wrapped lines,
//! `keys` maps key events to commands, `view` draws the model into a ratatui
//! frame and `theme` holds its colours. Nothing here touches the terminal or
//! the network.

// The runtime (`run()`) that uses the model and the view arrives in the next
// task; until it wires the module in, most of it is unused.
#![allow(dead_code)]

pub mod app;
pub mod keys;
pub mod theme;
pub mod transcript;
pub mod view;
