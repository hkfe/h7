//! Temporary repositories for the tests of git and its services.

#![allow(clippy::unwrap_used)]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use super::layout::plain;

/// Runs git in `dir` for the test's own setup.
pub fn sh(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
        .args(["-c", "commit.gpgsign=false", "-c", "core.hooksPath="])
        .args(args)
        .current_dir(dir)
        .env("LC_ALL", "C")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

/// A repository on `main` with one commit.
pub fn repo(parent: &Path, name: &str) -> PathBuf {
    let dir = parent.join(name);
    fs::create_dir_all(&dir).unwrap();
    sh(&dir, &["init", "-q", "-b", "main"]);
    fs::write(dir.join("a.txt"), "a\n").unwrap();
    sh(&dir, &["add", "a.txt"]);
    sh(&dir, &["commit", "-q", "-m", "one"]);
    plain(&dir)
}

/// Sets `dir`'s `core.fsmonitor` to a command that writes a file, and
/// gives that file's path once a plain `git status` showed it runs.
pub fn fsmonitor_marker(dir: &Path) -> PathBuf {
    let marker = dir.with_extension("fsmonitor-ran");
    let text = marker.to_string_lossy().replace('\\', "/");
    sh(
        dir,
        &["config", "core.fsmonitor", &format!("echo x > '{text}'")],
    );
    sh(dir, &["status", "--porcelain"]);
    assert!(marker.exists(), "core.fsmonitor did not run");
    fs::remove_file(&marker).unwrap();
    marker
}

pub fn commit(dir: &Path, file: &str, text: &str) {
    fs::write(dir.join(file), text).unwrap();
    sh(dir, &["add", file]);
    sh(dir, &["commit", "-q", "-m", file]);
}
