//! `/model` on a Claude thread lists the models Claude Code said it offers
//! in its answer to `initialize`.

#![allow(clippy::expect_used, clippy::unwrap_used)]

mod support;

use std::fs;
use std::path::Path;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use support::{Client, Float, Server};

async fn open(client: &mut Client, dir: &Path) -> Value {
    let opened = client
        .request(json!({"type":"session.open","cwd":dir}))
        .await
        .unwrap();
    opened["session"]["session_id"].clone()
}

/// Runs `/model` on thread `id`, once the plugins are loaded: the models
/// plugin's list, in window `window`.
async fn model_list(client: &mut Client, window: u64, id: &Value, dir: &Path) -> Float {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let run = json!({"type":"command.run","session_id":id,"cwd":dir,"name":"model","args":""});
        if client.request(run).await.unwrap()["handled"] == true {
            break;
        }
        assert!(Instant::now() < deadline, "/model was not loaded");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let list = support::float(client, "models", "pick", window).await;
    assert_eq!(list.texts()[0], "model", "{:?}", list.texts());
    list
}

#[tokio::test]
async fn model_lists_what_claude_offers_in_this_chat_and_the_next() {
    lists_what_claude_offers(Server::start()).await;
}

/// As most have it: config.toml names no `claude`, so each launch finds it on
/// the PATH and runs it by its full path.
#[tokio::test]
async fn a_claude_found_on_the_path_lists_its_models_too() {
    let temp = tempfile::tempdir().unwrap();
    let name = format!("claude{}", std::env::consts::EXE_SUFFIX);
    fs::copy(support::fake_claude(), temp.path().join(name)).unwrap();
    let old = std::env::var_os("PATH").unwrap_or_default();
    let dirs = [temp.path().to_path_buf()];
    let path = std::env::join_paths(dirs.into_iter().chain(std::env::split_paths(&old))).unwrap();
    let server = Server::start_prepared(&[("PATH", path.to_str().unwrap())], |home| {
        fs::write(home.join("config.toml"), "").unwrap();
    });
    lists_what_claude_offers(server).await;
}

async fn lists_what_claude_offers(server: Server) {
    let first = server.folder("first", "text.jsonl");
    let second = server.folder("second", "text.jsonl");
    let control = json!({"initialize": {
        "account": {"email": "PRIVATE_SENTINEL"},
        "models": [
            {"value": "default", "displayName": "Default",
             "supportsEffort": true, "supportedEffortLevels": ["low", "max"]},
            {"value": "model-large", "displayName": "Large", "description": "For complex work",
             "supportsEffort": true, "supportedEffortLevels": ["low", "high"]},
            {"value": "model-small", "displayName": "Small"},
        ],
    }});
    fs::write(first.join("fake-claude.control.json"), control.to_string()).unwrap();
    let (mut client, window) = server.float_window().await;

    // No `claude` has run yet: H7's own list.
    let id = open(&mut client, &first).await;
    let list = model_list(&mut client, window, &id, &first).await;
    assert_eq!(list.ids(), ["default", "opus", "sonnet", "haiku", "fable"]);
    list.press(&mut client, "esc").await;

    client
        .request(json!({"type":"session.send","session_id":id,"text":"hi"}))
        .await
        .unwrap();
    let events = client.events_until("turn_ended").await;
    let list = model_list(&mut client, window, &id, &first).await;
    assert_eq!(list.ids(), ["default", "model-large", "model-small"]);
    assert!(
        list.texts().iter().any(|t| t == "For complex work"),
        "{:?}",
        list.texts()
    );
    // Then the efforts: those Claude's models take (the plugin API v2
    // gives a backend one list of efforts, not one per model), `default`'s
    // included though its entry is hidden.
    list.press(&mut client, "2").await;
    let efforts = support::float(&mut client, "models", "pick", window).await;
    assert_eq!(efforts.texts()[0], "effort");
    assert_eq!(efforts.ids(), ["default", "low", "max", "high"]);
    efforts.press(&mut client, "esc").await;

    // Another chat has them before its own `claude` starts.
    let id = open(&mut client, &second).await;
    let list = model_list(&mut client, window, &id, &second).await;
    assert_eq!(list.ids(), ["default", "model-large", "model-small"]);
    list.press(&mut client, "esc").await;
    assert!(!second.join("fake-claude.log").exists());

    // The rest of the answer went nowhere.
    let log = fs::read_to_string(server.home.join("server.log")).unwrap();
    assert!(log.contains("claude initialize: success"), "{log}");
    assert!(!log.contains("PRIVATE_SENTINEL"), "{log}");
    let seen = json!([events, client.queued()]).to_string();
    assert!(!seen.contains("PRIVATE_SENTINEL"), "{seen}");
}
