//! `h7-server --registry-ref`: the branch the binary was built from, the
//! plugin registry's default ref.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::process::Command;

#[test]
fn the_registry_ref_is_the_branch_it_was_built_from() {
    let out = Command::new(env!("CARGO_BIN_EXE_h7-server"))
        .arg("--registry-ref")
        .output()
        .unwrap();
    assert!(out.status.success());
    let printed = String::from_utf8(out.stdout).unwrap().trim().to_string();
    assert!(!printed.is_empty());
    assert!(
        printed
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "-_./".contains(c)),
        "{printed}"
    );
    if let Ok(set) = std::env::var("H7_BUILD_REF") {
        return assert_eq!(printed, set.trim());
    }
    let branch = Command::new("git")
        .args(["rev-parse", "--abbrev-ref", "HEAD"])
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string());
    match branch.as_deref() {
        // Detached (CI) or no git: the CI branch, or master.
        None | Some("HEAD") => {}
        Some(branch) => assert_eq!(printed, branch),
    }
}
