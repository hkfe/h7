//! What a failed test leaves for CI to upload (support::keep_evidence).

#![allow(clippy::expect_used, clippy::unwrap_used)]

mod support;

use std::fs;

#[test]
fn a_failed_test_keeps_the_logs_and_never_the_key() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path().join("h7");
    fs::create_dir_all(home.join("crashes")).unwrap();
    fs::write(home.join("server.log"), "started\n").unwrap();
    fs::write(home.join("server.log.1"), "before\n").unwrap();
    fs::write(home.join("threads.json"), "[]").unwrap();
    fs::write(home.join("server-key"), "secret").unwrap();
    fs::write(home.join("crashes").join("server-1.json"), "{}").unwrap();
    let chat = temp.path().join("chat");
    fs::create_dir_all(&chat).unwrap();
    fs::write(chat.join("fake-claude.log"), "args\n").unwrap();
    fs::create_dir_all(temp.path().join("traces")).unwrap();
    fs::write(temp.path().join("traces").join("server-9.jsonl"), "{}\n").unwrap();
    let artifacts = tempfile::tempdir().unwrap();

    support::keep_evidence(temp.path(), &home, artifacts.path());

    let rust = artifacts.path().join("rust");
    let folders: Vec<_> = fs::read_dir(&rust).unwrap().flatten().collect();
    assert_eq!(folders.len(), 1);
    let kept = folders[0].path();
    let name = folders[0].file_name().to_string_lossy().into_owned();
    // Named after the test's thread (libtest and nextest name it after the
    // test), and the process.
    assert!(
        name.ends_with(&format!("-{}", std::process::id())),
        "{name}"
    );
    let mut files: Vec<String> = fs::read_dir(&kept)
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    files.sort();
    assert_eq!(
        files,
        [
            "crash-server-1.json",
            "fake-claude-chat.log",
            "server.log",
            "server.log.1",
            "threads.json",
            "trace-server-9.jsonl"
        ]
    );
    assert_eq!(
        fs::read_to_string(kept.join("server.log")).unwrap(),
        "started\n"
    );
}
