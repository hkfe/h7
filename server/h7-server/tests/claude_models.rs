//! `/model` on a Claude thread lists the models Claude Code said it offers
//! in its answer to `initialize`.

#![allow(clippy::expect_used, clippy::unwrap_used)]

mod support;

use std::fs;
use std::path::Path;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use support::{Client, Server};

async fn open(client: &mut Client, dir: &Path) -> Value {
    let opened = client
        .request(json!({"type":"session.open","cwd":dir}))
        .await
        .unwrap();
    opened["session"]["session_id"].clone()
}

/// The next `pick` shown: its title, its labels and its `ui_id`.
async fn next_pick(client: &mut Client) -> (String, Vec<String>, Value) {
    loop {
        let message = client.next().await.expect("connection closed");
        let piece = &message["piece"];
        if piece["kind"] == "pick" {
            let labels = (piece["options"].as_array().unwrap().iter())
                .map(|o| o["label"].as_str().unwrap().to_string())
                .collect();
            let title = piece["title"].as_str().unwrap().to_string();
            return (title, labels, message["ui_id"].clone());
        }
    }
}

/// Runs `/model` on thread `id`, once the plugins are loaded.
async fn model_pick(client: &mut Client, id: &Value, dir: &Path) -> (Vec<String>, Value) {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let run = json!({"type":"command.run","session_id":id,"cwd":dir,"name":"model","args":""});
        if client.request(run).await.unwrap()["handled"] == true {
            break;
        }
        assert!(Instant::now() < deadline, "/model was not loaded");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let (title, labels, ui_id) = next_pick(client).await;
    assert_eq!(title, "model");
    (labels, ui_id)
}

#[tokio::test]
async fn model_lists_what_claude_offers_in_this_chat_and_the_next() {
    let server = Server::start();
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
    let mut client = server.client().await;

    // No `claude` has run yet: H7's own list.
    let id = open(&mut client, &first).await;
    let (labels, _) = model_pick(&mut client, &id, &first).await;
    assert_eq!(labels, ["default", "opus", "sonnet", "haiku"]);

    client
        .request(json!({"type":"session.send","session_id":id,"text":"hi"}))
        .await
        .unwrap();
    let events = client.events_until("turn_ended").await;
    let (labels, pick) = model_pick(&mut client, &id, &first).await;
    assert_eq!(labels, ["default", "model-large", "model-small"]);
    // Then the efforts that model takes.
    client
        .request(json!({"type":"ui.reply","ui_id":pick,"value":1}))
        .await
        .unwrap();
    let (title, labels, _) = next_pick(&mut client).await;
    assert_eq!(title, "effort");
    assert_eq!(labels, ["default", "low", "high"]);
    // `default` has the efforts Claude gave it, though its entry is hidden.
    let (_, pick) = model_pick(&mut client, &id, &first).await;
    client
        .request(json!({"type":"ui.reply","ui_id":pick,"value":0}))
        .await
        .unwrap();
    let (_, labels, _) = next_pick(&mut client).await;
    assert_eq!(labels, ["default", "low", "max"]);

    // Another chat has them before its own `claude` starts.
    let id = open(&mut client, &second).await;
    let (labels, _) = model_pick(&mut client, &id, &second).await;
    assert_eq!(labels, ["default", "model-large", "model-small"]);
    assert!(!second.join("fake-claude.log").exists());

    // The rest of the answer went nowhere.
    let log = fs::read_to_string(server.home.join("server.log")).unwrap();
    assert!(log.contains("claude initialize: success"), "{log}");
    assert!(!log.contains("PRIVATE_SENTINEL"), "{log}");
    let seen = json!([events, client.queued()]).to_string();
    assert!(!seen.contains("PRIVATE_SENTINEL"), "{seen}");
}
