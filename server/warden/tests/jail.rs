#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::fs;
use std::path::Path;

use h7_warden::{Jail, JailError};

fn setup() -> (tempfile::TempDir, Jail) {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir_all(dir.path().join("ws/src")).unwrap();
    fs::write(dir.path().join("ws/src/main.rs"), "fn main() {}").unwrap();
    fs::write(dir.path().join("secret.txt"), "x").unwrap();
    let jail = Jail::new(&dir.path().join("ws")).unwrap();
    (dir, jail)
}

fn outside(jail: &Jail, p: &Path) -> bool {
    matches!(jail.resolve(p), Err(JailError::Outside(_)))
}

#[test]
fn relative_paths_resolve_under_the_root() {
    let (_d, jail) = setup();
    let p = jail.resolve(Path::new("src/main.rs")).unwrap();
    assert!(p.starts_with(jail.root()));
    assert!(p.ends_with("src/main.rs"));
    assert!(jail.contains(Path::new(".")));
}

#[test]
fn absolute_paths_inside_are_allowed() {
    let (d, jail) = setup();
    assert!(jail.resolve(&d.path().join("ws/src/main.rs")).is_ok());
}

#[test]
fn dot_dot_escapes_are_refused() {
    let (_d, jail) = setup();
    for p in ["..", "../secret.txt", "src/../../secret.txt", "src/../.."] {
        assert!(outside(&jail, Path::new(p)), "{p} was allowed");
    }
}

#[test]
fn dot_dot_that_stays_inside_is_fine() {
    let (_d, jail) = setup();
    let p = jail.resolve(Path::new("src/../src/./main.rs")).unwrap();
    assert!(p.ends_with("src/main.rs"));
}

#[test]
fn absolute_paths_outside_are_refused() {
    let (d, jail) = setup();
    assert!(outside(&jail, &d.path().join("secret.txt")));
}

#[test]
fn a_sibling_with_the_same_prefix_is_outside() {
    let (d, jail) = setup();
    fs::create_dir_all(d.path().join("ws2")).unwrap();
    fs::write(d.path().join("ws2/f"), "x").unwrap();
    assert!(outside(&jail, &d.path().join("ws2/f")));
}

#[test]
fn new_files_inside_are_allowed() {
    let (_d, jail) = setup();
    let p = jail.resolve(Path::new("src/new/deeper.rs")).unwrap();
    assert!(p.starts_with(jail.root()));
    assert!(p.ends_with("src/new/deeper.rs"));
}

#[test]
fn a_missing_root_is_refused() {
    let d = tempfile::tempdir().unwrap();
    assert!(matches!(
        Jail::new(&d.path().join("nope")),
        Err(JailError::Root(_))
    ));
}

#[test]
fn nul_bytes_are_refused() {
    let (_d, jail) = setup();
    assert!(matches!(
        jail.resolve(Path::new("src/a\0b")),
        Err(JailError::BadPath(_))
    ));
}

#[cfg(windows)]
#[test]
fn drive_relative_paths_are_refused() {
    let (_d, jail) = setup();
    assert!(matches!(
        jail.resolve(Path::new("C:foo")),
        Err(JailError::BadPath(_))
    ));
    assert!(matches!(
        jail.resolve(Path::new("\\foo")),
        Err(JailError::BadPath(_))
    ));
}

#[cfg(unix)]
mod links {
    use super::*;
    use std::os::unix::fs::symlink;

    #[test]
    fn a_link_to_outside_is_refused() {
        let (d, jail) = setup();
        symlink(d.path().join("secret.txt"), d.path().join("ws/leak")).unwrap();
        assert!(outside(&jail, Path::new("leak")));
    }

    #[test]
    fn a_new_file_under_a_linked_folder_outside_is_refused() {
        let (d, jail) = setup();
        symlink(d.path(), d.path().join("ws/out")).unwrap();
        assert!(outside(&jail, Path::new("out/new.txt")));
    }

    #[test]
    fn a_link_inside_is_allowed() {
        let (d, jail) = setup();
        symlink(d.path().join("ws/src/main.rs"), d.path().join("ws/m")).unwrap();
        let p = jail.resolve(Path::new("m")).unwrap();
        assert!(p.ends_with("src/main.rs"));
    }

    #[test]
    fn a_dangling_link_is_refused() {
        let (d, jail) = setup();
        symlink(d.path().join("ws/gone"), d.path().join("ws/dangle")).unwrap();
        assert!(outside(&jail, Path::new("dangle")));
    }

    #[test]
    fn dot_dot_through_a_link_stays_lexical() {
        let (d, jail) = setup();
        symlink(d.path(), d.path().join("ws/up")).unwrap();
        let p = jail.resolve(Path::new("up/../src/main.rs")).unwrap();
        assert!(p.starts_with(jail.root()) && p.ends_with("src/main.rs"));
    }

    #[test]
    fn a_link_in_an_unreadable_folder_is_refused() {
        use std::os::unix::fs::PermissionsExt;
        let (d, jail) = setup();
        let locked = d.path().join("ws/locked");
        fs::create_dir(&locked).unwrap();
        symlink("/etc", locked.join("esc")).unwrap();
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();
        // Root ignores permissions, so the lookup succeeds and the link is
        // followed and refused anyway; only run the denied branch as a user.
        let denied = fs::symlink_metadata(locked.join("esc")).is_err();
        let refused = outside(&jail, Path::new("locked/esc/passwd"));
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o755)).unwrap();
        assert!(refused, "denied lookup: {denied}");
    }
}

#[cfg(unix)]
#[test]
fn a_lookup_that_fails_for_another_reason_is_refused() {
    // A component longer than NAME_MAX fails with ENAMETOOLONG, not
    // "missing", so it must not be treated as a new file.
    let (_d, jail) = setup();
    let long = "a".repeat(300);
    assert!(outside(&jail, Path::new(&format!("src/{long}/x"))));
}

#[test]
fn messages_escape_control_characters() {
    let msg = JailError::Outside("a\nb\x1b[31m".into()).to_string();
    assert!(!msg.contains('\n') && !msg.contains('\x1b'), "{msg:?}");
}

#[test]
fn a_root_that_is_a_file_is_refused() {
    let (d, _jail) = setup();
    assert!(matches!(
        Jail::new(&d.path().join("secret.txt")),
        Err(JailError::Root(_))
    ));
}

#[cfg(windows)]
#[test]
fn other_volumes_are_refused_without_touching_them() {
    let (_d, jail) = setup();
    for p in [
        r"\\.\NUL",
        r"\\localhost\nope\x",
        r"\\?\UNC\localhost\nope\x",
    ] {
        assert!(outside(&jail, Path::new(p)), "{p} was allowed");
    }
}

#[cfg(windows)]
#[test]
fn slashes_inside_a_verbatim_component_are_refused() {
    let (_d, jail) = setup();
    let p = format!(r"{}\src/../../secret.txt", jail.root().display());
    assert!(matches!(
        jail.resolve(Path::new(&p)),
        Err(JailError::BadPath(_))
    ));
}
