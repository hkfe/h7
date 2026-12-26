//! Declares the `loom` cfg the model tests in `src/history/cache.rs` use,
//! so a normal build does not warn about an unknown cfg.

fn main() {
    println!("cargo::rustc-check-cfg=cfg(loom)");
}
