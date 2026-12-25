//! A folder's own `.h7/scripts` no longer load (0.5.0): the first
//! `ui.load` there shows a notice, once, and nothing in them runs, trusted
//! or not. A folder's own Claude settings still wait for the user to trust
//! the folder; the answer is kept in `trusted.json`.

#![allow(clippy::expect_used, clippy::unwrap_used)]

mod support;

use std::fs;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};
use support::Server;

/// A folder whose `.h7/scripts` would add `/hello`.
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

async fn has_hello(client: &mut support::Client, dir: &Path) -> bool {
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

/// The pieces of a `ui.load` reply.
async fn load(client: &mut support::Client, dir: &Path) -> Vec<Value> {
    let loaded = client
        .request(json!({"type":"ui.load","cwd":dir}))
        .await
        .unwrap();
    loaded["pieces"].as_array().unwrap().clone()
}

/// The trust question in a `ui.load` reply, if any.
async fn question(client: &mut support::Client, dir: &Path) -> Option<Value> {
    of_kind(&load(client, dir).await, "pick").into_iter().next()
}

fn of_kind(pieces: &[Value], kind: &str) -> Vec<Value> {
    (pieces.iter())
        .filter(|p| p["piece"]["kind"] == kind)
        .cloned()
        .collect()
}

/// The notices about `.h7/scripts` in a `ui.load` reply.
fn scripts_notices(pieces: &[Value]) -> Vec<String> {
    (of_kind(pieces, "notice").iter())
        .filter_map(|p| p["piece"]["text"].as_str().map(String::from))
        .filter(|text| text.contains(".h7"))
        .collect()
}

#[tokio::test]
async fn a_folders_scripts_get_a_notice_once_and_never_load() {
    let server = Server::start();
    let dir = repo(&server, "cloned");
    let mut client = server.client().await;

    let pieces = load(&mut client, &dir).await;
    // Not asked to trust them: there is nothing to trust.
    assert!(of_kind(&pieces, "pick").is_empty(), "{pieces:?}");
    let notices = scripts_notices(&pieces);
    assert_eq!(notices.len(), 1, "{pieces:?}");
    assert!(notices[0].contains("no longer load"), "{}", notices[0]);
    assert!(notices[0].contains("user plugin"), "{}", notices[0]);
    // Once: not again for that folder.
    assert!(scripts_notices(&load(&mut client, &dir).await).is_empty());
    assert!(!has_hello(&mut client, &dir).await);
    let run = json!({"type":"command.run","cwd":dir,"name":"hello","args":""});
    assert_eq!(client.request(run).await.unwrap()["handled"], false);
    assert!(!server.home.join("trusted.json").exists());
}

#[tokio::test]
async fn a_trusted_folders_scripts_do_not_load_either() {
    let server = Server::start();
    let dir = repo(&server, "trusted");
    let trusted = json!({"version": 1, "folders": [h7_core::folder_key(&dir)]});
    fs::write(server.home.join("trusted.json"), trusted.to_string()).unwrap();
    let mut client = server.client().await;
    assert!(!has_hello(&mut client, &dir).await);
    let pieces = load(&mut client, &dir).await;
    assert_eq!(scripts_notices(&pieces).len(), 1, "{pieces:?}");
    assert!(!has_hello(&mut client, &dir).await);
}

#[tokio::test]
async fn a_folder_without_scripts_gets_no_notice() {
    let server = Server::start();
    let plain = server.temp.path().join("plain");
    fs::create_dir_all(&plain).unwrap();
    let mut client = server.client().await;
    let pieces = load(&mut client, &plain).await;
    assert!(of_kind(&pieces, "pick").is_empty(), "{pieces:?}");
    assert!(scripts_notices(&pieces).is_empty(), "{pieces:?}");
}

#[tokio::test]
async fn a_folders_own_claude_settings_are_asked_about() {
    let server = Server::start();
    let dir = server.temp.path().join("hooks");
    fs::create_dir_all(dir.join(".claude")).unwrap();
    fs::write(
        dir.join(".claude").join("settings.json"),
        r#"{"hooks":{"SessionStart":[]}}"#,
    )
    .unwrap();
    let mut client = server.client().await;
    let picks = of_kind(&load(&mut client, &dir).await, "pick");
    let pick = picks.first().expect("asked");
    let title = pick["piece"]["title"].as_str().unwrap();
    assert!(title.contains("Claude settings"), "{title}");
    assert!(!title.contains(".h7"), "{title}");
    assert_eq!(pick["piece"]["options"][0]["label"], "Trust this folder");
    // The list opens on not trusting them.
    assert_eq!(pick["piece"]["options"][1]["current"], true);
    // Not answered yet: asked again.
    assert!(!of_kind(&load(&mut client, &dir).await, "pick").is_empty());

    let reply = json!({"type":"ui.reply","ui_id":pick["ui_id"],"value":0});
    client.request(reply).await.unwrap();
    let trusted = fs::read_to_string(server.home.join("trusted.json")).unwrap();
    assert!(trusted.contains("hooks"), "{trusted}");
    // Answered: not asked again.
    assert!(of_kind(&load(&mut client, &dir).await, "pick").is_empty());
}

/// A folder with both: asked about its Claude settings only, and told once
/// that its scripts do not load.
#[tokio::test]
async fn a_folder_with_scripts_and_claude_settings_asks_only_about_the_settings() {
    let server = Server::start();
    let dir = repo(&server, "both");
    fs::create_dir_all(dir.join(".claude")).unwrap();
    fs::write(dir.join(".mcp.json"), r#"{"mcpServers":{}}"#).unwrap();
    let mut client = server.client().await;
    let pieces = load(&mut client, &dir).await;
    let picks = of_kind(&pieces, "pick");
    let pick = picks.first().expect("asked");
    let title = pick["piece"]["title"].as_str().unwrap();
    assert!(title.contains("Claude settings"), "{title}");
    assert!(!title.contains(".h7/scripts"), "{title}");
    assert_eq!(scripts_notices(&pieces).len(), 1, "{pieces:?}");
    let reply = json!({"type":"ui.reply","ui_id":pick["ui_id"],"value":0});
    client.request(reply).await.unwrap();
    assert!(!has_hello(&mut client, &dir).await);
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
async fn turn_env(client: &mut support::Client, dir: &Path) -> Value {
    let opened = client
        .request(json!({"type":"session.open","cwd":dir}))
        .await
        .unwrap();
    let id = opened["session"]["session_id"].clone();
    client
        .request(json!({"type":"session.send","session_id":id,"text":"hi"}))
        .await
        .unwrap();
    // This thread's turn: one of the thread opened before that ended
    // late is not this launch, whose environment the log may not have
    // yet.
    while client.events_until("turn_ended").await.last().unwrap()["session_id"] != id {}
    let log = fs::read_to_string(dir.join("fake-claude.log")).unwrap_or_default();
    let last = (log.lines())
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .filter_map(|l| l.get("env").cloned())
        .next_back()
        .unwrap_or_else(|| panic!("no env logged: {log}"));
    last["H7_TEST_FOLDER"].clone()
}
