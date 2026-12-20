//! A plugin that hangs never hangs a window: it is stopped within its
//! budget, the window gets its answer, and one that keeps hanging is
//! turned off with one notice.

#![allow(clippy::expect_used, clippy::unwrap_used)]

mod support;

use std::fs;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use support::{Client, Server};

/// A server whose plugins may run 100 ms, with only the test's plugins.
fn server(scripts: &[(&str, &str)]) -> Server {
    let server = Server::start_with(&[("H7_PLUGIN_BUDGET_MS", "100")]);
    let path = server.home.join("config.toml");
    let config = fs::read_to_string(&path).unwrap();
    let defaults = [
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
        "search",
    ];
    let off = serde_json::to_string(&defaults).unwrap();
    fs::write(&path, format!("{config}[plugins]\ndisabled = {off}\n")).unwrap();
    let dir = server.home.join("scripts");
    fs::create_dir_all(&dir).unwrap();
    for (name, code) in scripts {
        fs::write(dir.join(name), code).unwrap();
    }
    server
}

const HANGS: &str = r#"h7.key("ctrl+g", "hang", function(ctx) while true do end end)
h7.key("ctrl+o", "fine", function(ctx) ctx.notify("fine") end)
h7.on("user", function() while true do end end)"#;

async fn key(client: &mut Client, dir: &std::path::Path, key: &str) -> (Value, Duration) {
    let begun = Instant::now();
    let request = json!({"type":"ui.key","cwd":dir,"key":key,"columns":80,"rows":24});
    let reply = client.request(request).await.unwrap();
    (reply, begun.elapsed())
}

#[tokio::test]
async fn a_hanging_key_never_hangs_the_window() {
    let server = server(&[("hang.luau", HANGS)]);
    let dir = server.folder("chat", "text.jsonl");
    let mut client = server.client().await;
    let (reply, took) = key(&mut client, &dir, "ctrl+g").await;
    assert!(took < Duration::from_secs(3), "{took:?}");
    assert_eq!(reply["handled"], true);
    let commands = client
        .request(json!({"type":"commands.list","cwd":dir}))
        .await
        .unwrap();
    assert!(commands.to_string().contains("help"), "{commands}");
    // Another window still runs commands.
    let mut other = server.client().await;
    let run = json!({"type":"command.run","cwd":dir,"name":"help","args":""});
    let begun = Instant::now();
    let ran = other.request(run).await.unwrap();
    assert_eq!(ran["handled"], true);
    assert!(begun.elapsed() < Duration::from_secs(3));
}

#[tokio::test]
async fn a_hanging_event_handler_does_not_stop_keys() {
    let server = server(&[("hang.luau", HANGS)]);
    let dir = server.folder("chat", "text.jsonl");
    let mut client = server.client().await;
    let opened = client
        .request(json!({"type":"session.open","cwd":dir}))
        .await
        .unwrap();
    let id = opened["session"]["session_id"].clone();
    client
        .request(json!({"type":"session.send","session_id":id,"text":"hi"}))
        .await
        .unwrap();
    let (reply, took) = key(&mut client, &dir, "ctrl+o").await;
    assert!(took < Duration::from_secs(3), "{took:?}");
    assert_eq!(reply["handled"], true);
}

#[tokio::test]
async fn a_turned_off_plugin_notice_reaches_open_windows() {
    let server = server(&[("hang.luau", HANGS)]);
    let dir = server.folder("chat", "text.jsonl");
    let mut client = server.client().await;
    client
        .request(json!({"type":"ui.load","cwd":dir}))
        .await
        .unwrap();
    for _ in 0..3 {
        let (_, took) = key(&mut client, &dir, "ctrl+g").await;
        assert!(took < Duration::from_secs(3), "{took:?}");
    }
    // The key is gone with its plugin.
    let (reply, _) = key(&mut client, &dir, "ctrl+g").await;
    assert_eq!(reply["handled"], false);
    // What the keys showed came before their answers.
    let mut off = Vec::new();
    for message in client.queued() {
        let text = message["piece"]["text"].as_str().unwrap_or_default();
        if message["type"] == "ui" && text.contains("turned off") {
            assert!(text.contains("the hang plugin"), "{text}");
            off.push(message);
        }
    }
    assert_eq!(off.len(), 1, "{off:?}");
}
