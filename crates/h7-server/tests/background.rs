//! h7.agents.start through a real server: a plugin starts a Claude
//! session (fake-claude) in another folder; it runs with no window
//! attached, and every session list shows it as a background session with
//! what it does.

#![allow(clippy::expect_used, clippy::unwrap_used)]

mod support;

use std::fs;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use support::Server;

const STARTER: &str = r#"--! permissions: agents
h7.command("bg", "Start", function(args, ctx)
  h7.agents.start({ cwd = args, prompt = "fix it", name = "dispatch #7", mode = "acceptEdits" },
    function(result, ctx)
      ctx.notify(result.session_id or ("no: " .. result.error))
    end)
end)"#;

#[tokio::test]
async fn a_plugin_starts_a_background_session_the_lists_show() {
    let server = Server::start();
    let config = server.home.join("config.toml");
    let text = fs::read_to_string(&config).unwrap();
    fs::write(
        &config,
        format!("{text}[plugins.allowed]\nstarter = [\"agents\"]\n"),
    )
    .unwrap();
    let scripts = server.home.join("scripts");
    fs::create_dir_all(&scripts).unwrap();
    fs::write(scripts.join("starter.luau"), STARTER).unwrap();
    let work = server.folder("work", "tool.jsonl");
    let home = server.temp.path().join("here");
    fs::create_dir_all(&home).unwrap();
    let mut client = server.client().await;

    let run = json!({"type":"command.run","cwd":home,"name":"bg","args":work});
    assert_eq!(
        client.request(run).await.unwrap()["handled"],
        Value::Bool(true)
    );
    let id = loop {
        let message = client.next().await.unwrap();
        if message["piece"]["kind"] == "notice" {
            break message["piece"]["text"].as_str().unwrap().to_string();
        }
    };
    assert!(id.starts_with('s'), "{id}");

    // It runs: the first message went to claude, and its tool call shows.
    let deadline = Instant::now() + Duration::from_secs(10);
    let info = loop {
        let list = client
            .request(json!({"type":"sessions.list"}))
            .await
            .unwrap();
        let info = list["sessions"]
            .as_array()
            .unwrap()
            .iter()
            .find(|s| s["session_id"] == id.as_str())
            .cloned()
            .expect("the background session is listed");
        if info["background"]["tools"].as_u64() >= Some(1) && info["busy"] == false {
            break info;
        }
        assert!(Instant::now() < deadline, "{info}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    let background = &info["background"];
    assert_eq!(background["by"], "starter");
    assert_eq!(background["name"], "dispatch #7");
    assert!(background["started_at"].as_u64().unwrap() > 0);
    assert!(background["action"].is_string(), "{background}");
    assert_eq!(info["attached_clients"], 0);
    assert_eq!(
        dunce(&info["cwd"]),
        dunce(&Value::String(work.to_string_lossy().into_owned()))
    );
    let log = fs::read_to_string(work.join("fake-claude.log")).unwrap();
    assert!(log.contains("fix it"), "{log}");
    // Launched in the mode the plugin asked for (the recorded chat then
    // reports its own).
    assert!(
        log.contains(r#""--permission-mode","acceptEdits""#),
        "{log}"
    );

    // A folder that does not exist: an error, no session.
    let run = json!({"type":"command.run","cwd":home,"name":"bg","args":"missing"});
    client.request(run).await.unwrap();
    let text = loop {
        let message = client.next().await.unwrap();
        if message["piece"]["kind"] == "notice" {
            break message["piece"]["text"].as_str().unwrap().to_string();
        }
    };
    assert!(text.starts_with("no: no folder"), "{text}");
}

/// A path without a trailing separator, for comparing.
fn dunce(value: &Value) -> String {
    value
        .as_str()
        .unwrap()
        .trim_end_matches(['\\', '/'])
        .to_lowercase()
}

const WATCHER: &str = r#"--! permissions: agents
h7.command("bg", "Start", function(args, ctx)
  h7.agents.start({ cwd = args, prompt = "fix it", name = "dispatch #8", mode = "acceptEdits" },
    function(result, ctx)
      ctx.notify("started " .. (result.session_id or result.error))
    end)
end)
h7.on("background_ended", function(event, ctx)
  local from = if ctx.session then "chat" else "no chat"
  ctx.notify(string.format("ended %s %s %s by %s, %d tools, in %s, to %s",
    event.session_id, event.reason, event.name, event.by, event.tools,
    if event.duration_ms then "time" else "?", from))
end)"#;

// The chat that started a background session hears when its turn ends.
#[tokio::test]
async fn the_chat_that_started_a_background_session_hears_it_end() {
    let server = Server::start();
    let config = server.home.join("config.toml");
    let text = fs::read_to_string(&config).unwrap();
    fs::write(
        &config,
        format!("{text}[plugins.allowed]\nwatcher = [\"agents\"]\n"),
    )
    .unwrap();
    let scripts = server.home.join("scripts");
    fs::create_dir_all(&scripts).unwrap();
    fs::write(scripts.join("watcher.luau"), WATCHER).unwrap();
    let work = server.folder("work", "tool.jsonl");
    let home = server.temp.path().join("here");
    fs::create_dir_all(&home).unwrap();
    let mut client = server.client().await;
    let opened = client
        .request(json!({"type":"session.open","cwd":home}))
        .await
        .unwrap();
    let chat = opened["session"]["session_id"].clone();

    let run = json!({"type":"command.run","session_id":chat,"cwd":home,"name":"bg","args":work});
    client.request(run).await.unwrap();
    let mut started = None;
    let deadline = Instant::now() + Duration::from_secs(15);
    let ended = loop {
        let message = tokio::time::timeout(Duration::from_secs(15), client.next())
            .await
            .expect("no background_ended")
            .unwrap();
        assert!(Instant::now() < deadline);
        if message["piece"]["kind"] != "notice" {
            continue;
        }
        let text = message["piece"]["text"].as_str().unwrap().to_string();
        if let Some(id) = text.strip_prefix("started ") {
            started = Some(id.to_string());
        } else if text.starts_with("ended ") {
            assert_eq!(message["session_id"], chat, "{message}");
            break text;
        }
    };
    let id = started.expect("started first");
    assert_eq!(
        ended,
        format!("ended {id} turn_ended dispatch #8 by watcher, 1 tools, in time, to chat")
    );
}
