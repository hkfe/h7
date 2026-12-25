//! Spec section 15: `kernel` imports nothing above it.

#[test]
fn kernel_depends_on_no_other_h7_crate() {
    let manifest = include_str!("../Cargo.toml");
    for line in manifest.lines().map(str::trim_start) {
        assert!(
            !line.starts_with("h7-") && !line.contains("path ="),
            "h7-kernel must not depend on another h7 crate: {line}"
        );
    }
}
