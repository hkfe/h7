//! Having an integration test makes `cargo test --workspace` build the
//! `fake-claude` binary itself, which the other crates' tests run.

#![allow(clippy::unwrap_used)]

#[test]
fn the_binary_is_built() {
    assert!(std::path::Path::new(env!("CARGO_BIN_EXE_fake-claude")).exists());
}

/// The program, in `dir`, with no window of its own.
fn fake(dir: &std::path::Path, args: &[&str]) -> std::process::Command {
    let mut command = std::process::Command::new(env!("CARGO_BIN_EXE_fake-claude"));
    command.args(args).current_dir(dir);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    command
}

/// Each login folder answers for itself.
#[test]
fn it_is_signed_in_where_the_login_folder_says_so() {
    let dir = tempfile::tempdir().unwrap();
    let (yes, no) = (dir.path().join("yes"), dir.path().join("no"));
    std::fs::create_dir(&yes).unwrap();
    std::fs::create_dir(&no).unwrap();
    std::fs::write(yes.join("fake-claude.signed-in"), "").unwrap();
    let says = |login: &std::path::Path| {
        let mut command = fake(dir.path(), &["auth", "status"]);
        let out = command.env("CLAUDE_CONFIG_DIR", login).output().unwrap();
        String::from_utf8(out.stdout).unwrap()
    };
    assert!(says(&yes).contains(r#""loggedIn": true"#));
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 2);
    assert!(!says(&no).contains("loggedIn"));
}

/// H7 starts no CLI that tells no version, or one older than its
/// `min_version`: raise `VERSION` in `main.rs` with that.
#[test]
fn it_tells_a_version_h7_supports() {
    let dir = tempfile::tempdir().unwrap();
    let mut command = fake(dir.path(), &["--version"]);
    let out = String::from_utf8(command.output().unwrap().stdout).unwrap();
    let version = out.split(' ').next().unwrap();
    let manifest = include_str!("../../../../server/backends/claude/backend.toml");
    assert!(
        manifest.contains(&format!("min_version = \"{version}\"")),
        "{out}"
    );
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
}
