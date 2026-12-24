//! The default plugins are installed into the home at start, and load from
//! there.

#![allow(clippy::expect_used, clippy::unwrap_used)]

mod support;

use std::fs;
use std::process::Command;
use std::time::Duration;

use serde_json::{Value, json};
use support::Server;

#[tokio::test]
async fn the_server_seeds_the_defaults_which_then_load_from_the_home() {
    let mut server = Server::start();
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
        "groups",
        "notifications",
        "backend",
    ] {
        // A v2 plugin (schema 3) keeps its entry in src/.
        let dir = plugins.join(name);
        assert!(
            dir.join("init.luau").is_file() || dir.join("src/init.luau").is_file(),
            "{name}"
        );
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
    // themes is on the plugin API v2: an edit loads when the server
    // starts again, and, being the user's now, holds only what the user
    // agreed to (consent.toml, as the install prompt records it).
    let init = plugins.join("themes/src/init.luau");
    let code = fs::read_to_string(&init).unwrap().replace("\r\n", "\n");
    let edited = (code.replace("Theme:Register(\"ember\"", "Theme:Register(\"mine\""))
        .replace("{ ember = true,", "{ mine = true,")
        .replace("else \"ember\")", "else \"mine\")");
    assert_ne!(edited, code);
    fs::write(&init, edited).unwrap();
    fs::write(
        server.home.join("consent.toml"),
        "[plugins.themes]\nitems = [\"theme\", \"theme:define\"]\n",
    )
    .unwrap();
    client.request(json!({"type":"server.stop"})).await.unwrap();
    drop(client);
    assert!(server.wait_exit().success());
    server.restart();
    let mut client = server.client().await;
    let other = server.temp.path().join("other");
    fs::create_dir_all(&other).unwrap();
    let loaded = client
        .request(json!({"type":"ui.load","cwd":other}))
        .await
        .unwrap();
    assert_eq!(theme(&loaded), Some(json!("mine")), "{loaded}");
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
    assert!(home.join("scripts/saver/src/init.luau").is_file());
}

/// A Python able to run the install handler, if this machine has one.
fn python() -> Option<Command> {
    for (program, args) in [
        ("python3", &[][..]),
        ("python", &[][..]),
        ("py", &["-3"][..]),
    ] {
        let mut probe = Command::new(program);
        probe.args(args).args([
            "-c",
            "import sys; sys.exit(0 if sys.version_info >= (3, 9) else 1)",
        ]);
        if probe.output().is_ok_and(|o| o.status.success()) {
            let mut command = Command::new(program);
            command.args(args);
            return Some(command);
        }
    }
    None
}

/// The install handler and H7 share one lock on the plugin folder: seeding
/// waits while a plugin command runs, and goes on once it ends.
#[test]
fn seeding_waits_for_a_plugin_command_holding_the_folder() {
    use std::io::{BufRead, BufReader, Write};
    use std::process::Stdio;
    let Some(mut python) = python() else {
        eprintln!("skipped: no Python here");
        return;
    };
    let temp = tempfile::tempdir().unwrap();
    let tools = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tools");
    let hold = "import sys; from pathlib import Path; from h7pkg import core\n\
                with core.exclusive(Path(sys.argv[1])):\n    print('held', flush=True)\n    sys.stdin.read()\n";
    let mut holder = python
        .args(["-c", hold])
        .arg(temp.path())
        .env("PYTHONPATH", &tools)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut line = String::new();
    BufReader::new(holder.stdout.take().unwrap())
        .read_line(&mut line)
        .unwrap();
    assert_eq!(line.trim(), "held");

    let mut seed = Command::new(env!("CARGO_BIN_EXE_h7-server"))
        .arg("seed")
        .env("H7_HOME", temp.path())
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    std::thread::sleep(std::time::Duration::from_millis(800));
    assert!(seed.try_wait().unwrap().is_none(), "seeding did not wait");
    assert!(!temp.path().join("scripts/lock.json").exists());

    // Inside the holder's own command (`h7pkg` runs `seed --reset`), it
    // does not wait for its parent.
    let reset = Command::new(env!("CARGO_BIN_EXE_h7-server"))
        .args(["seed", "--reset"])
        .env("H7_HOME", temp.path())
        .env("H7_PLUGINS_LOCKED", temp.path())
        .output()
        .unwrap();
    assert!(reset.status.success(), "{reset:?}");

    holder.stdin.take().unwrap().write_all(b"").unwrap();
    holder.wait().unwrap();
    let status = seed.wait().unwrap();
    assert!(status.success());
    assert!(temp.path().join("scripts/lock.json").exists());
}

/// `h7 plugin install` of a plugin that needs a default the user removed:
/// the handler, holding the plugin folder, has h7-server bring the default
/// back, which does not wait for the handler's own lock; both end up in
/// lock.json.
#[test]
fn an_install_that_restores_a_removed_default_does_not_wait_for_itself() {
    let Some(mut python) = python() else {
        eprintln!("skipped: no Python here");
        return;
    };
    let temp = tempfile::tempdir().unwrap();
    let server = env!("CARGO_BIN_EXE_h7-server");
    let seed = || {
        let out = Command::new(server)
            .arg("seed")
            .env("H7_HOME", temp.path())
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
    };
    seed();
    fs::remove_dir_all(temp.path().join("scripts/motion")).unwrap();
    seed();
    let repo = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let started = std::time::Instant::now();
    let out = python
        .args(["-I", "-B"])
        .arg(repo.join("tools/h7pkg"))
        .args(["install", "celebrate", "--registry"])
        .arg(support::v1_registry(temp.path()))
        .env("H7_HOME", temp.path())
        .env("H7_SERVER", server)
        .env_remove("H7_PLUGINS_LOCKED")
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    assert!(
        started.elapsed() < std::time::Duration::from_secs(25),
        "it waited for itself"
    );
    let lock: Value =
        serde_json::from_str(&fs::read_to_string(temp.path().join("scripts/lock.json")).unwrap())
            .unwrap();
    assert_eq!(lock["plugins"]["motion"]["source"], "default", "{lock}");
    assert_eq!(lock["plugins"]["celebrate"]["source"], "registry", "{lock}");
    assert!(temp.path().join("scripts/motion/src/init.luau").is_file());
}

/// A plugin command holding the plugin folder when the server starts does
/// not hold the server up: it answers at once, and seeds the defaults
/// once the command is done.
#[tokio::test]
async fn a_plugin_command_at_start_does_not_hold_the_server_up() {
    let mut server = Server::start();
    server.client().await;
    server.kill();
    // A fresh plugin folder: everything is to seed.
    fs::remove_dir_all(server.home.join("scripts")).unwrap();
    let motion = server.home.join("scripts").join("motion");
    let held = h7_core::plugins_lock::exclusive(&server.home, Duration::from_secs(10)).unwrap();
    let started = std::time::Instant::now();
    server.restart();
    server.client().await;
    assert!(
        started.elapsed() < Duration::from_secs(10),
        "the server waited for the lock"
    );
    assert!(!motion.exists(), "seeded while the lock was held");
    drop(held);
    let deadline = std::time::Instant::now() + Duration::from_secs(15);
    while !motion.join("src/init.luau").is_file() {
        assert!(std::time::Instant::now() < deadline, "never seeded");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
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
    // The removed hook permissions are refused the same way.
    for gone in ["context", "prompt", "alter", "steer"] {
        assert_eq!(
            run(&["plugin", "allow", "discord", gone]).status.code(),
            Some(2),
            "{gone}"
        );
        let now = fs::read_to_string(temp.path().join("config.toml")).unwrap();
        assert_eq!(now, config, "{gone}");
    }
    assert!(
        run(&["plugin", "allow", "runner", "run:gh"])
            .status
            .success()
    );
    // guard stays a permission.
    let out = run(&["plugin", "allow", "discord", "guard"]);
    assert!(out.status.success(), "{out:?}");
    let after = fs::read_to_string(temp.path().join("config.toml")).unwrap();
    assert!(
        after.contains("discord = [\"manage\", \"guard\"]"),
        "{after}"
    );
    assert!(after.contains("runner = [\"run:gh\"]"), "{after}");
}
