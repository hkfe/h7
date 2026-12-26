//! Declares the `shuttle` cfg the model tests in `tests/syncer_model.rs`
//! use, so a normal build does not warn about an unknown cfg.

fn main() {
    println!("cargo::rerun-if-changed=build.rs");
    println!("cargo::rustc-check-cfg=cfg(shuttle)");
}
