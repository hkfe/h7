//! Declares the `h7_loom` cfg the model tests in `src/history/cache.rs`
//! use, so a normal build does not warn about an unknown cfg. Not plain
//! `loom`: tokio reads that cfg too and then has no `tokio::process`,
//! which h7-backend-runtime needs, so the crate would not build.

fn main() {
    println!("cargo::rustc-check-cfg=cfg(h7_loom)");
}
