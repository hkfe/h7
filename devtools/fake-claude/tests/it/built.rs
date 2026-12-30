//! Having an integration test makes `cargo test --workspace` build the
//! `fake-claude` binary itself, which the other crates' tests run.

#![allow(clippy::unwrap_used)]

#[test]
fn the_binary_is_built() {
    assert!(std::path::Path::new(env!("CARGO_BIN_EXE_fake-claude")).exists());
}

/// H7 starts no CLI that tells no version, or one older than its
/// `min_version`: raise `VERSION` in `main.rs` with that.
#[test]
fn it_tells_a_version_h7_supports() {
    let dir = tempfile::tempdir().unwrap();
    let mut command = std::process::Command::new(env!("CARGO_BIN_EXE_fake-claude"));
    command.arg("--version").current_dir(dir.path());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    let out = String::from_utf8(command.output().unwrap().stdout).unwrap();
    let version = out.split(' ').next().unwrap();
    let manifest = include_str!("../../../../server/backends/claude/backend.toml");
    assert!(
        manifest.contains(&format!("min_version = \"{version}\"")),
        "{out}"
    );
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
}
