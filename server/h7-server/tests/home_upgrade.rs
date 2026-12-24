//! The first start of 0.5.0 on a 0.4 home (design spec 20.1), end to
//! end: a real server on a fixture home moves 0.4's plugins to
//! `scripts.v1/`, seeds its own defaults, tells the first window what it
//! kept aside, and leaves v1 data where each plugin's `Storage:Migrate`
//! takes it in. A restart changes nothing more.

#![allow(clippy::expect_used, clippy::unwrap_used)]

mod support;

use std::fs;
use std::path::Path;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use support::{Client, Server};

fn write(path: &Path, text: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

/// A plugin folder's hash as `lock.json` records it (seed.rs
/// `hash_files`; these files have no CR and no subfolder).
fn hash_dir(dir: &Path) -> String {
    let mut files: Vec<(String, Vec<u8>)> = fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap())
        .map(|e| {
            (
                e.file_name().to_string_lossy().into_owned(),
                fs::read(e.path()).unwrap(),
            )
        })
        .collect();
    files.sort();
    let mut all = Sha256::new();
    for (path, bytes) in files {
        all.update(path.as_bytes());
        all.update(b"\0");
        all.update(format!("{:x}", Sha256::digest(&bytes)).as_bytes());
        all.update(b"\n");
    }
    format!("{:x}", all.finalize())
}

/// What a 0.4 home has: the default git as the user edited it, status
/// as seeded, saver removed, a v1 plugin of the user's own, folder plugin
/// permissions in `trusted.json`, a v1 store and per-chat meta.
fn home_04(home: &Path) {
    let scripts = home.join("scripts");
    write(
        &scripts.join("status/init.luau"),
        "-- status, as 0.4 seeded it\n",
    );
    write(
        &scripts.join("git/init.luau"),
        "-- git, as the user edited it\n",
    );
    write(
        &scripts.join("mine/init.luau"),
        "h7.command(\"hi\", \"Say hi\", function(args, ctx) ctx.notify(\"hi\") end)\n",
    );
    let lock = json!({
        "version": 2,
        "plugins": {
            "status": {"version": "0.4.0", "hash": hash_dir(&scripts.join("status")), "source": "default"},
            "git": {"version": "0.4.0", "hash": "0000", "source": "default"},
        },
        "removed": ["saver"],
    });
    write(&scripts.join("lock.json"), &lock.to_string());
    let trusted = json!({
        "version": 1,
        "folders": ["/work/api"],
        "allowed": {"/work/api": {"hello": ["http"]}},
    });
    write(&home.join("trusted.json"), &trusted.to_string());
    write(
        &home.join("plugin-data/groups/store.json"),
        &json!({"version": 0, "data": {"by": "tag"}}).to_string(),
    );
    let chats = json!({"c1": {"name": "Fix login", "pinned": false,
        "plugins": {"groups": {"tag": "work"}}}});
    write(&home.join("chats.json"), &chats.to_string());
}

/// The notices the client hears until one `last` holds for.
async fn notices_until(client: &mut Client, last: impl Fn(&str) -> bool) -> Vec<String> {
    let mut texts = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        let message = client.next_within(left).await.expect("connection closed");
        if message["type"] != "ui" || message["piece"]["kind"] != "notice" {
            continue;
        }
        let text = message["piece"]["text"].as_str().unwrap().to_string();
        let done = last(&text);
        texts.push(text);
        if done {
            return texts;
        }
    }
}

/// Opens a thread on a new client, after checking that saying hello
/// told it nothing of the upgrade: the TUI's first thread replaces what
/// it shows, so the notices come once it is on one. The home keeps them
/// until then.
async fn window_on_a_thread(server: &Server) -> Client {
    let mut client = server.client().await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(server.home.join("upgrade-notices.json").is_file());
    let dir = server.folder("work", "resume.jsonl");
    client
        .request(json!({"type":"session.open","cwd":dir}))
        .await
        .unwrap();
    let heard = client.queued();
    assert!(
        !heard.iter().any(|m| m["piece"]["text"]
            .as_str()
            .is_some_and(|t| t.contains("scripts.v1"))),
        "{heard:?}"
    );
    client
}

/// Waits up to 10 seconds for `done`.
fn wait_for(done: impl Fn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !done() {
        assert!(Instant::now() < deadline, "timed out");
        std::thread::sleep(Duration::from_millis(50));
    }
}

async fn has_hi(client: &mut Client, dir: &Path) -> bool {
    let list = client
        .request(json!({"type":"commands.list","cwd":dir}))
        .await
        .unwrap();
    (list["commands"].as_array().unwrap().iter()).any(|c| c["name"] == "hi")
}

#[tokio::test]
async fn a_04_home_is_upgraded_on_the_first_start_and_only_then() {
    let mut server = Server::start_prepared(&[], home_04);
    let home = server.home.clone();
    let store = fs::read(home.join("plugin-data/groups/store.json")).unwrap();
    let chats = fs::read(home.join("chats.json")).unwrap();
    let mut client = window_on_a_thread(&server).await;
    let notices = notices_until(&mut client, |t| t.contains("your plugin mine")).await;
    assert!(
        notices.contains(&"your edits to git are kept in scripts.v1/git; v2 replaced it".into()),
        "{notices:?}"
    );
    assert!(
        notices.iter().any(|t| t.contains("h7 plugin migrate")),
        "{notices:?}"
    );
    assert!(!notices.iter().any(|t| t.contains("status")), "{notices:?}");

    // 0.4's plugins are kept as they were, and do not load.
    let v1 = home.join("scripts.v1");
    assert_eq!(
        fs::read_to_string(v1.join("git/init.luau")).unwrap(),
        "-- git, as the user edited it\n"
    );
    assert!(v1.join("mine/init.luau").is_file());
    assert!(v1.join("lock.json").is_file());
    assert!(!has_hi(&mut client, server.temp.path()).await);
    // This H7's defaults are seeded in their place; saver stays removed.
    let scripts = home.join("scripts");
    assert!(scripts.join("git/plugin.toml").is_file());
    assert!(!scripts.join("saver").exists());
    assert!(!scripts.join("mine").exists());
    let lock: Value =
        serde_json::from_str(&fs::read_to_string(scripts.join("lock.json")).unwrap()).unwrap();
    assert_eq!(lock["removed"], json!(["saver"]));
    assert_eq!(lock["plugins"]["git"]["source"], "default");
    // Folder trust for Claude settings stays; folder code trust goes.
    let trusted: Value =
        serde_json::from_str(&fs::read_to_string(home.join("trusted.json")).unwrap()).unwrap();
    assert_eq!(trusted, json!({"version": 1, "folders": ["/work/api"]}));
    // v1 data waits where it was for each plugin's migration from 0.
    assert_eq!(
        fs::read(home.join("plugin-data/groups/store.json")).unwrap(),
        store
    );
    assert_eq!(fs::read(home.join("chats.json")).unwrap(), chats);
    assert!(home.join("v2-home").is_file());
    // The window has the notices: the home no longer keeps them.
    wait_for(|| !home.join("upgrade-notices.json").exists());
    drop(client);

    // A restart: nothing moves again, and nothing more is said.
    let edited = fs::read(v1.join("git/init.luau")).unwrap();
    server.restart();
    let mut client = server.client().await;
    assert!(!has_hi(&mut client, server.temp.path()).await);
    let heard: Vec<Value> = client.queued();
    assert!(
        !heard.iter().any(|m| m["piece"]["text"]
            .as_str()
            .is_some_and(|t| t.contains("scripts.v1"))),
        "{heard:?}"
    );
    assert!(!home.join("scripts.v1-2").exists());
    assert_eq!(fs::read(v1.join("git/init.luau")).unwrap(), edited);
}

#[tokio::test]
async fn the_notices_wait_for_a_window_across_restarts() {
    let mut server = Server::start_prepared(&[], home_04);
    let home = server.home.clone();
    // The server stops before any window connects.
    wait_for(|| home.join("v2-home").is_file());
    assert!(home.join("upgrade-notices.json").is_file());
    server.restart();
    let mut client = window_on_a_thread(&server).await;
    let notices = notices_until(&mut client, |t| t.contains("your plugin mine")).await;
    assert!(
        notices.contains(&"your edits to git are kept in scripts.v1/git; v2 replaced it".into()),
        "{notices:?}"
    );
    wait_for(|| !home.join("upgrade-notices.json").exists());
}

/// `h7-server seed` on `home`, as h7up runs it right after switching to
/// the new version (before its first start) and `h7 plugin` before each
/// command. What it printed.
fn seed(home: &Path) -> String {
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_h7-server"))
        .arg("seed")
        .env("H7_HOME", home)
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    String::from_utf8(out.stdout).unwrap()
}

/// An update seeds the 0.4 home before the new server first starts: the
/// seed upgrades it first, so `scripts.v1/` holds 0.4's plugins as they
/// were (not this H7's defaults over the unedited ones), and the first
/// window hears the notices.
#[tokio::test]
async fn a_04_home_seeded_by_an_update_before_its_first_start_is_upgraded() {
    let printed = std::cell::RefCell::new(String::new());
    let server = Server::start_prepared(&[], |home| {
        home_04(home);
        *printed.borrow_mut() = seed(home);
    });
    let printed = printed.into_inner();
    assert!(
        printed.contains("its plugins moved from scripts/ to scripts.v1/"),
        "{printed}"
    );
    let home = server.home.clone();
    let v1 = home.join("scripts.v1");
    assert_eq!(
        fs::read_to_string(v1.join("status/init.luau")).unwrap(),
        "-- status, as 0.4 seeded it\n"
    );
    assert!(!v1.join("status/plugin.toml").exists());
    assert_eq!(
        fs::read_to_string(v1.join("git/init.luau")).unwrap(),
        "-- git, as the user edited it\n"
    );
    assert!(v1.join("mine/init.luau").is_file());
    let mut client = window_on_a_thread(&server).await;
    let notices = notices_until(&mut client, |t| t.contains("your plugin mine")).await;
    assert!(
        notices.contains(&"your edits to git are kept in scripts.v1/git; v2 replaced it".into()),
        "{notices:?}"
    );
    assert!(!has_hi(&mut client, server.temp.path()).await);
    let scripts = home.join("scripts");
    assert!(scripts.join("status/plugin.toml").is_file());
    assert!(!scripts.join("saver").exists());
    assert!(!home.join("scripts.v1-2").exists());
}

/// A 0.4 home where the user edited no default and kept no cut one: the
/// seed before the first start must not take it for a 0.5 home (its
/// unedited defaults replaced by this H7's would then look intact).
#[tokio::test]
async fn a_04_home_with_only_unedited_defaults_is_upgraded_by_the_seed() {
    let server = Server::start_prepared(&[], |home| {
        home_04(home);
        let scripts = home.join("scripts");
        fs::remove_dir_all(scripts.join("git")).unwrap();
        let path = scripts.join("lock.json");
        let mut lock: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        lock["plugins"].as_object_mut().unwrap().remove("git");
        fs::write(&path, lock.to_string()).unwrap();
        seed(home);
    });
    let home = server.home.clone();
    let v1 = home.join("scripts.v1");
    assert_eq!(
        fs::read_to_string(v1.join("status/init.luau")).unwrap(),
        "-- status, as 0.4 seeded it\n"
    );
    assert!(v1.join("mine/init.luau").is_file());
    assert!(!home.join("scripts/mine").exists());
    let mut client = window_on_a_thread(&server).await;
    let notices = notices_until(&mut client, |t| t.contains("your plugin mine")).await;
    assert!(
        notices.iter().any(|t| t.contains("h7 plugin migrate")),
        "{notices:?}"
    );
    assert!(!has_hi(&mut client, server.temp.path()).await);
}
