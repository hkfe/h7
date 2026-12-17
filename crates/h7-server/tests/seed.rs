//! The default plugins are installed into the home at start, and load from
//! there.

#![allow(clippy::expect_used, clippy::unwrap_used)]

mod support;

use std::fs;
use std::process::Command;

use serde_json::{Value, json};
use support::Server;

#[tokio::test]
async fn the_server_seeds_the_defaults_which_then_load_from_the_home() {
    let server = Server::start();
    let mut client = server.client().await;
    let plugins = server.home.join("scripts");
    for name in [
        "motion",
        "themes",
        "status",
        "agents",
        "thinking",
        "git",
        "chats",
        "models",
        "working",
        "saver",
        "autotitle",
    ] {
        assert!(plugins.join(name).join("init.luau").is_file(), "{name}");
        assert!(plugins.join(name).join("plugin.toml").is_file(), "{name}");
    }
    let lock: Value =
        serde_json::from_str(&fs::read_to_string(plugins.join("lock.json")).unwrap()).unwrap();
    assert_eq!(lock["plugins"]["motion"]["source"], "default");

    // The seeded themes plugin sends the palette; edit it, and the edit
    // is what loads.
    let cwd = server.temp.path();
    let loaded = client
        .request(json!({"type":"ui.load","cwd":cwd}))
        .await
        .unwrap();
    let theme = |loaded: &Value| {
        loaded["pieces"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["piece"]["kind"] == "theme")
            .map(|p| p["piece"]["name"].clone())
    };
    assert_eq!(theme(&loaded), Some(json!("ember")));
    fs::write(
        plugins.join("themes/init.luau"),
        r##"h7.theme("mine", {fg = "#ffffff"})"##,
    )
    .unwrap();
    let other = server.temp.path().join("other");
    fs::create_dir_all(&other).unwrap();
    let loaded = client
        .request(json!({"type":"ui.load","cwd":other}))
        .await
        .unwrap();
    assert_eq!(theme(&loaded), Some(json!("mine")));
}

#[test]
fn seed_reset_brings_a_removed_default_back() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path().join("h7");
    let seed = |args: &[&str]| {
        let out = Command::new(env!("CARGO_BIN_EXE_h7-server"))
            .arg("seed")
            .args(args)
            .env("H7_HOME", &home)
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        String::from_utf8(out.stdout).unwrap()
    };
    assert!(seed(&[]).contains("installed saver"));
    fs::remove_dir_all(home.join("scripts/saver")).unwrap();
    assert!(seed(&[]).contains("saver was removed; it stays removed"));
    assert!(!home.join("scripts/saver").exists());
    assert_eq!(seed(&["--reset", "saver"]).trim(), "restored saver");
    assert!(home.join("scripts/saver/init.luau").is_file());
}
