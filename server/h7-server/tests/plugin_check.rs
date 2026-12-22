//! `h7-server plugin-check` (`h7 plugin check`): a plugin folder's
//! manifest checked without running its code.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::fs;
use std::path::Path;
use std::process::{Command, Output};

fn check(cwd: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_h7-server"))
        .arg("plugin-check")
        .args(args)
        .current_dir(cwd)
        .env("H7_HOME", cwd.join("home"))
        .output()
        .unwrap()
}

fn plugin(dir: &Path, folder: &str, name: &str) {
    let dir = dir.join(folder);
    fs::create_dir_all(&dir).unwrap();
    fs::write(
        dir.join("plugin.toml"),
        format!(
            "schema = 2\nname = \"{name}\"\nversion = \"0.1.0\"\n\
             description = \"a test plugin\"\nauthors = [\"test\"]\n[h7]\napi = \"^1\"\n"
        ),
    )
    .unwrap();
    // Never run: a check only reads.
    fs::write(dir.join("init.luau"), "error('ran')").unwrap();
}

#[test]
fn a_good_plugin_is_ok_and_the_current_folder_is_the_default() {
    let dir = tempfile::tempdir().unwrap();
    plugin(dir.path(), "hello", "hello");
    let done = check(&dir.path().join("hello"), &[]);
    let out = String::from_utf8_lossy(&done.stdout);
    assert!(done.status.success(), "{out}");
    assert!(
        out.starts_with("ok ") && out.trim_end().ends_with("hello"),
        "{out}"
    );
    assert!(!dir.path().join("home").exists(), "a check touches no home");
}

#[test]
fn every_folder_is_checked_and_an_error_fails() {
    let dir = tempfile::tempdir().unwrap();
    plugin(dir.path(), "good", "good");
    plugin(dir.path(), "named", "other");
    fs::create_dir_all(dir.path().join("empty")).unwrap();
    let done = check(dir.path(), &["good", "named", "empty"]);
    let out = String::from_utf8_lossy(&done.stdout);
    assert_eq!(done.status.code(), Some(1), "{out}");
    assert!(out.contains("ok ") && out.contains("good"), "{out}");
    assert!(out.contains("the folder is \"named\""), "{out}");
    assert!(out.contains("neither plugin.toml nor init.luau"), "{out}");
}

#[test]
fn an_option_is_a_usage_error() {
    let dir = tempfile::tempdir().unwrap();
    let done = check(dir.path(), &["--fix"]);
    assert_eq!(done.status.code(), Some(2));
}

/// A schema 3 plugin (the plugin API v2's) in the fixed layout.
fn plugin_v3(dir: &Path, name: &str, services: &str) {
    let dir = dir.join(name);
    fs::create_dir_all(dir.join("src")).unwrap();
    fs::write(
        dir.join("plugin.toml"),
        format!(
            "schema = 3\nname = \"{name}\"\nversion = \"0.5.0\"\n\
             description = \"a v2 plugin\"\nauthors = [\"test\"]\n[h7]\nmin = \"0.5.0\"\n\
             [services]\n{services}\n[commands.hi]\ndescription = \"Say hi\"\n"
        ),
    )
    .unwrap();
    fs::write(dir.join("src").join("init.luau"), "error('ran')").unwrap();
}

#[test]
fn a_schema_3_plugin_is_checked_not_refused() {
    let dir = tempfile::tempdir().unwrap();
    plugin_v3(dir.path(), "good", "ui = \"^2.0\"\ninput = \"^2.0\"");
    plugin_v3(
        dir.path(),
        "scoped",
        "sessions = { version = \"^2.0\", scopes = [\"steal\"] }",
    );
    plugin_v3(dir.path(), "rooted", "ui = \"^2.0\"");
    fs::rename(
        dir.path().join("rooted/src/init.luau"),
        dir.path().join("rooted/init.luau"),
    )
    .unwrap();
    let done = check(dir.path(), &["good", "scoped", "rooted"]);
    let out = String::from_utf8_lossy(&done.stdout);
    assert_eq!(done.status.code(), Some(1), "{out}");
    assert!(!out.contains("is not one this H7 reads"), "{out}");
    assert!(out.contains("ok ") && out.contains("good"), "{out}");
    assert!(out.contains("steal is not a scope of sessions"), "{out}");
    assert!(out.contains("move init.luau to src/init.luau"), "{out}");
}
