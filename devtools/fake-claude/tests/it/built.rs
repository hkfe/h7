//! Having an integration test makes `cargo test --workspace` build the
//! `fake-claude` binary itself, which the other crates' tests run.

#[test]
fn the_binary_is_built() {
    assert!(std::path::Path::new(env!("CARGO_BIN_EXE_fake-claude")).exists());
}
