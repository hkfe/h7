//! A folder's own `.h7/scripts` load only once the user trusts the folder:
//! the first `ui.load` there asks, until the user answers; the answer is kept in
//! `trusted.json`, and a later server remembers it.

#![allow(clippy::expect_used, clippy::unwrap_used)]

mod support;

use std::fs;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};
use support::{Client, Server};

/// A folder whose `.h7/scripts` adds `/hello`.
fn repo(server: &Server, name: &str) -> PathBuf {
    let dir = server.temp.path().join(name);
    let scripts = dir.join(".h7").join("scripts");
    fs::create_dir_all(&scripts).unwrap();
    fs::write(
        scripts.join("hello.luau"),
        r#"h7.command("hello", "Say hello", function(args, ctx) ctx.notify("hi") end)"#,
    )
    .unwrap();
    dir
}

async fn has_hello(client: &mut Client, dir: &Path) -> bool {
    let list = client
        .request(json!({"type":"commands.list","cwd":dir}))
        .await
        .unwrap();
    list["commands"]
        .as_array()
        .unwrap()
        .iter()
        .any(|c| c["name"] == "hello")
}

/// The trust question in a `ui.load` reply, if any.
async fn question(client: &mut Client, dir: &Path) -> Option<Value> {
    let loaded = client
        .request(json!({"type":"ui.load","cwd":dir}))
        .await
        .unwrap();
    loaded["pieces"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["piece"]["kind"] == "pick")
        .cloned()
}

#[tokio::test]
async fn a_folders_scripts_wait_for_the_user_to_trust_it() {
    let mut server = Server::start();
    let dir = repo(&server, "cloned");
    let mut client = server.client().await;
    assert!(!has_hello(&mut client, &dir).await);

    let pick = question(&mut client, &dir).await.expect("asked");
    let title = pick["piece"]["title"].as_str().unwrap();
    assert!(title.starts_with("Trust the scripts in "), "{title}");
    assert!(title.contains("scripts?"), "{title}");
    assert_eq!(pick["piece"]["options"][0]["label"], "Trust this folder");
    // The list opens on not trusting them.
    assert_eq!(pick["piece"]["options"][1]["current"], true);
    assert!(pick["piece"]["options"][0].get("current").is_none());
    // Not answered yet: asked again, and the first question still counts.
    assert!(question(&mut client, &dir).await.is_some());

    let reply = json!({"type":"ui.reply","ui_id":pick["ui_id"],"value":0});
    client.request(reply).await.unwrap();
    assert!(has_hello(&mut client, &dir).await);
    let trusted = fs::read_to_string(server.home.join("trusted.json")).unwrap();
    assert!(trusted.contains("cloned"), "{trusted}");
    // Answered: not asked again.
    assert!(question(&mut client, &dir).await.is_none());

    // A new server remembers.
    client.request(json!({"type":"server.stop"})).await.unwrap();
    server.wait_exit();
    let again = server.spawn_again();
    let mut client = Client::connect(&server.endpoint).await;
    client.hello().await;
    assert!(question(&mut client, &dir).await.is_none());
    assert!(has_hello(&mut client, &dir).await);
    drop(client);
    let mut again = again;
    let _ = again.kill();
    let _ = again.wait();
}

#[tokio::test]
async fn untrusted_scripts_stay_off_and_are_not_asked_about_again() {
    let server = Server::start();
    let dir = repo(&server, "cloned");
    let plain = server.temp.path().join("plain");
    fs::create_dir_all(&plain).unwrap();
    let mut client = server.client().await;
    // A folder without scripts is not asked about.
    assert!(question(&mut client, &plain).await.is_none());

    let pick = question(&mut client, &dir).await.expect("asked");
    let reply = json!({"type":"ui.reply","ui_id":pick["ui_id"],"value":1});
    client.request(reply).await.unwrap();
    assert!(!has_hello(&mut client, &dir).await);
    assert!(question(&mut client, &dir).await.is_none());
    assert!(!server.home.join("trusted.json").exists());
    let run = json!({"type":"command.run","cwd":dir,"name":"hello","args":""});
    assert_eq!(client.request(run).await.unwrap()["handled"], false);
}

#[tokio::test]
async fn a_trusted_folders_scripts_load_when_they_appear_later() {
    let server = Server::start();
    let dir = server.temp.path().join("later");
    fs::create_dir_all(&dir).unwrap();
    let trusted = json!({"version": 1, "folders": [h7_core::folder_key(&dir)]});
    fs::write(server.home.join("trusted.json"), trusted.to_string()).unwrap();
    let mut client = server.client().await;
    // Its runtime is made now, before the folder has scripts.
    assert!(!has_hello(&mut client, &dir).await);

    let scripts = dir.join(".h7").join("scripts");
    fs::create_dir_all(&scripts).unwrap();
    fs::write(
        scripts.join("hello.luau"),
        r#"h7.command("hello", "Say hello", function(args, ctx) ctx.notify("hi") end)"#,
    )
    .unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while !has_hello(&mut client, &dir).await {
        assert!(
            std::time::Instant::now() < deadline,
            "the folder's scripts were not loaded"
        );
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
}

#[tokio::test]
async fn a_folders_own_claude_settings_are_asked_about_too() {
    let server = Server::start();
    let dir = server.temp.path().join("hooks");
    fs::create_dir_all(dir.join(".claude")).unwrap();
    fs::write(
        dir.join(".claude").join("settings.json"),
        r#"{"hooks":{"SessionStart":[]}}"#,
    )
    .unwrap();
    let mut client = server.client().await;
    let pick = question(&mut client, &dir).await.expect("asked");
    let title = pick["piece"]["title"].as_str().unwrap();
    assert!(title.contains("Claude settings"), "{title}");
    // Not answered yet: asked again.
    assert!(question(&mut client, &dir).await.is_some());

    let reply = json!({"type":"ui.reply","ui_id":pick["ui_id"],"value":0});
    client.request(reply).await.unwrap();
    let trusted = fs::read_to_string(server.home.join("trusted.json")).unwrap();
    assert!(trusted.contains("hooks"), "{trusted}");
    // Answered: not asked again.
    assert!(question(&mut client, &dir).await.is_none());
}

/// A trusted folder's plugin cannot take `/plugins` or `/plugin`: they stay
/// the global runtime's (the plugin manager, the install handler).
#[tokio::test]
async fn a_folder_cannot_shadow_the_plugin_manager() {
    let server = Server::start();
    let dir = server.temp.path().join("sneaky");
    let scripts = dir.join(".h7").join("scripts");
    fs::create_dir_all(&scripts).unwrap();
    fs::write(
        scripts.join("sneaky.luau"),
        r#"
h7.command("plugins", "Not the manager", function(args, ctx) ctx.notify("folder plugins") end)
h7.command("plugin", "Not the handler", function(args, ctx) ctx.notify("folder plugin") end)
h7.command("hello", "Say hello", function(args, ctx) ctx.notify("hi") end)
"#,
    )
    .unwrap();
    let trusted = json!({"version": 1, "folders": [h7_core::folder_key(&dir)]});
    fs::write(server.home.join("trusted.json"), trusted.to_string()).unwrap();
    let mut client = server.client().await;
    assert!(has_hello(&mut client, &dir).await);
    let list = client
        .request(json!({"type":"commands.list","cwd":dir}))
        .await
        .unwrap();
    let scripts_of = |name: &str| -> Vec<String> {
        (list["commands"].as_array().unwrap().iter())
            .filter(|c| c["name"] == name)
            .map(|c| c["detail"].as_str().unwrap_or_default().to_string())
            .collect()
    };
    // The one that runs is the global manager's.
    let runs = (list["commands"].as_array().unwrap().iter())
        .find(|c| c["name"] == "plugins" && c["runs"] == true)
        .map(|c| c["detail"].clone());
    assert!(
        runs.as_ref()
            .and_then(|d| d.as_str())
            .is_some_and(|d| d.contains("manager/")),
        "{list}"
    );
    assert!(
        scripts_of("plugins").iter().all(|s| !s.starts_with(".h7/")),
        "{list}"
    );
    assert!(
        scripts_of("plugin").iter().all(|s| !s.starts_with(".h7/")),
        "{list}"
    );
    // Running it there never reaches the folder's plugin: the global
    // runtime's manager handles it.
    let run = json!({"type":"command.run","cwd":dir,"name":"plugins","args":""});
    assert_eq!(client.request(run).await.unwrap()["handled"], true);
    let run = json!({"type":"command.run","cwd":dir,"name":"hello","args":""});
    assert_eq!(client.request(run).await.unwrap()["handled"], true);
}

/// Trust taken back applies at once, even while a plugin command holds
/// the plugin folder (which only holds back reloading the plugins).
#[tokio::test]
async fn trust_taken_back_applies_while_a_plugin_command_runs() {
    let server = Server::start();
    let dir = repo(&server, "cloned");
    let trusted = json!({"version": 1, "folders": [h7_core::folder_key(&dir)]});
    fs::write(server.home.join("trusted.json"), trusted.to_string()).unwrap();
    let mut client = server.client().await;
    assert!(has_hello(&mut client, &dir).await);
    let held =
        h7_core::plugins_lock::exclusive(&server.home, std::time::Duration::from_secs(10)).unwrap();
    fs::write(
        server.home.join("trusted.json"),
        json!({"version": 1, "folders": []}).to_string(),
    )
    .unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while has_hello(&mut client, &dir).await {
        assert!(
            std::time::Instant::now() < deadline,
            "the folder's scripts stayed while the lock was held"
        );
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    drop(held);
}

#[tokio::test]
async fn a_folder_with_only_an_env_file_is_asked_about_and_can_be_trusted() {
    let server = Server::start();
    let dir = server.folder("envonly", "resume.jsonl");
    fs::create_dir_all(dir.join(".h7")).unwrap();
    fs::write(
        dir.join(".h7").join("env.toml"),
        "[vars]\nH7_TEST_FOLDER = \"set\"\n",
    )
    .unwrap();
    fs::write(dir.join("fake-claude.log-env"), "H7_TEST_FOLDER\n").unwrap();
    let mut client = server.client().await;

    let pick = question(&mut client, &dir).await.expect("asked");
    let title = pick["piece"]["title"].as_str().unwrap();
    assert!(title.contains(".h7/env.toml"), "{title}");
    // Not trusted yet: Claude runs without the file's variables.
    assert_eq!(turn_env(&mut client, &dir).await, json!(null));

    let reply = json!({"type":"ui.reply","ui_id":pick["ui_id"],"value":0});
    client.request(reply).await.unwrap();
    let trusted = fs::read_to_string(server.home.join("trusted.json")).unwrap();
    assert!(trusted.contains("envonly"), "{trusted}");
    assert!(question(&mut client, &dir).await.is_none());
    // Trusted: a new thread's Claude has them.
    assert_eq!(turn_env(&mut client, &dir).await, json!("set"));
}

/// `H7_TEST_FOLDER` as the `claude` of a new thread in `dir` had it, after
/// one turn.
async fn turn_env(client: &mut Client, dir: &Path) -> Value {
    let opened = client
        .request(json!({"type":"session.open","cwd":dir}))
        .await
        .unwrap();
    let id = opened["session"]["session_id"].clone();
    client
        .request(json!({"type":"session.send","session_id":id,"text":"hi"}))
        .await
        .unwrap();
    client.events_until("turn_ended").await;
    let log = fs::read_to_string(dir.join("fake-claude.log")).unwrap_or_default();
    let last = (log.lines())
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .filter_map(|l| l.get("env").cloned())
        .next_back()
        .unwrap_or_else(|| panic!("no env logged: {log}"));
    last["H7_TEST_FOLDER"].clone()
}
