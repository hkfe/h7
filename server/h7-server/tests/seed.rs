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
        "approvals",
        "fork",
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
    // One runtime serves every folder: the edit loads when it sees it.
    let other = server.temp.path().join("other");
    fs::create_dir_all(&other).unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        let loaded = client
            .request(json!({"type":"ui.load","cwd":other}))
            .await
            .unwrap();
        if theme(&loaded) == Some(json!("mine")) {
            break;
        }
        assert!(std::time::Instant::now() < deadline, "{loaded}");
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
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

/// `h7-server plugin allow` grants a permission from a shell, written to
/// config.toml like an answer to the plugin's question.
#[test]
fn plugin_allow_from_a_shell_writes_the_config() {
    let temp = tempfile::tempdir().unwrap();
    let run = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_h7-server"))
            .args(args)
            .env("H7_HOME", temp.path())
            .output()
            .unwrap()
    };
    let out = run(&["plugin", "allow", "discord", "manage"]);
    assert!(out.status.success(), "{out:?}");
    let config = fs::read_to_string(temp.path().join("config.toml")).unwrap();
    assert!(
        config.contains("[plugins.allowed]\ndiscord = [\"manage\"]"),
        "{config}"
    );
    assert_eq!(run(&["plugin", "allow", "discord"]).status.code(), Some(2));
    assert_eq!(run(&["plugin", "grant", "a", "b"]).status.code(), Some(2));
    assert_eq!(
        run(&["plugin", "allow", "a b", "model"]).status.code(),
        Some(2)
    );
    // A typo is refused, and the file stays as it was.
    assert_eq!(
        run(&["plugin", "allow", "discord", "modle"]).status.code(),
        Some(2)
    );
    assert!(
        run(&["plugin", "allow", "runner", "run:gh"])
            .status
            .success()
    );
    let after = fs::read_to_string(temp.path().join("config.toml")).unwrap();
    assert!(after.contains("discord = [\"manage\"]"), "{after}");
    assert!(after.contains("runner = [\"run:gh\"]"), "{after}");
}
