//! A folder's own `.h7/scripts` load only once the user trusts the folder:
//! the first `ui.load` there asks, once; the answer is kept in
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
    // Asked once.
    assert!(question(&mut client, &dir).await.is_none());

    let reply = json!({"type":"ui.reply","ui_id":pick["ui_id"],"value":0});
    client.request(reply).await.unwrap();
    assert!(has_hello(&mut client, &dir).await);
    let trusted = fs::read_to_string(server.home.join("trusted.json")).unwrap();
    assert!(trusted.contains("cloned"), "{trusted}");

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
    assert!(question(&mut client, &dir).await.is_none());

    let reply = json!({"type":"ui.reply","ui_id":pick["ui_id"],"value":0});
    client.request(reply).await.unwrap();
    let trusted = fs::read_to_string(server.home.join("trusted.json")).unwrap();
    assert!(trusted.contains("hooks"), "{trusted}");
}
