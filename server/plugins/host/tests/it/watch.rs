#![allow(clippy::unwrap_used, clippy::expect_used)]

//! Dev folders reload on change (plugin API v3 spec 16.1).

use crate::support;

use std::path::Path;
use std::time::{Duration, Instant};

use h7_kernel::Presence;
use h7_kernel::budget::RestartPolicy;
use h7_plugins_host::watch::{self, POLL, fingerprint};
use support::{addr, fixture, start_host_dirs, until};

/// Copies `from` into `to`, folders and files.
fn copy(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let at = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy(&entry.path(), &at);
        } else {
            std::fs::copy(entry.path(), at).unwrap();
        }
    }
}

fn starts(h: &support::Host, name: &str) -> usize {
    h.store
        .kinds(&addr(name))
        .iter()
        .filter(|k| *k == "plugins.started")
        .count()
}

/// A host over a copy of the `hello` fixture, watched, once it started.
async fn watched() -> (
    support::Host,
    tempfile::TempDir,
    tokio::task::JoinHandle<()>,
) {
    let dev = tempfile::tempdir().unwrap();
    let dir = dev.path().join("hello");
    copy(&fixture("hello"), &dir);
    let h = start_host_dirs(
        tempfile::tempdir().unwrap(),
        vec![dir.clone()],
        RestartPolicy::plugin(),
    )
    .await;
    let watcher = watch::spawn(&h.host, vec![dir]);
    until("started", || (starts(&h, "hello") == 1).then_some(())).await;
    // The watcher has taken its first look.
    tokio::time::sleep(POLL * 2).await;
    (h, dev, watcher)
}

fn append(file: &Path, text: &str) {
    let mut now = std::fs::read_to_string(file).unwrap();
    now.push_str(text);
    std::fs::write(file, now).unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_file_change_reloads_within_two_seconds() {
    let (h, dev, watcher) = watched().await;
    let init = dev.path().join("hello").join("src").join("init.luau");
    let changed = Instant::now();
    append(&init, "\n-- changed\n");
    until("a second start", || {
        (starts(&h, "hello") == 2).then_some(())
    })
    .await;
    assert!(
        changed.elapsed() < Duration::from_secs(2),
        "{:?}",
        changed.elapsed()
    );
    // One change, one reload.
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(starts(&h, "hello"), 2);
    watcher.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_broken_manifest_logs_its_code_and_keeps_the_old_build_stopped() {
    let (h, dev, watcher) = watched().await;
    let manifest = dev.path().join("hello").join("plugin.toml");
    let good = std::fs::read_to_string(&manifest).unwrap();
    std::fs::write(&manifest, "schema = 3\nname = \"hello\"\nversion = \n").unwrap();
    let broken = until("broken", || {
        h.host.list().into_iter().find(|p| p.status == "broken")
    })
    .await;
    assert_eq!(
        (broken.name.as_str(), broken.code.as_str()),
        ("hello", "h7/manifest_invalid")
    );
    assert!(
        (h.notices.0.lock().unwrap().iter()).any(|n| n.code == "h7/manifest_invalid"),
        "the check error is a coded notice"
    );
    until("the old build stopped", || {
        (!matches!(h.kernel.presence(&addr("hello")), Presence::Live)).then_some(())
    })
    .await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(starts(&h, "hello"), 1, "the old build is not started again");
    // Fixing the file starts it again.
    std::fs::write(&manifest, format!("{good}\n")).unwrap();
    until("a second start", || {
        (starts(&h, "hello") == 2).then_some(())
    })
    .await;
    watcher.abort();
}

#[test]
fn the_fingerprint_sees_changes_and_skips_hidden_names() {
    let dev = tempfile::tempdir().unwrap();
    let dir = dev.path().join("p");
    let missing = fingerprint(&dir);
    std::fs::create_dir_all(dir.join(".git")).unwrap();
    let empty = fingerprint(&dir);
    assert_ne!(missing, empty, "creating the folder is a change");
    std::fs::write(dir.join(".git").join("HEAD"), "x").unwrap();
    std::fs::write(dir.join(".swap"), "x").unwrap();
    assert_eq!(fingerprint(&dir), empty, "hidden names are skipped");
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::write(dir.join("src").join("init.luau"), "x").unwrap();
    let one = fingerprint(&dir);
    assert_ne!(one, empty);
    std::fs::write(dir.join("src").join("init.luau"), "xy").unwrap();
    assert_ne!(fingerprint(&dir), one, "a new size is a change");
}
