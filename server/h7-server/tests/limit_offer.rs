//! At a usage limit the bundled `backend` plugin offers to change the
//! thread to the other agent, from what the agent's CLI says to the next
//! turn. The limits are fake-claude's: no real one was recorded.

#![allow(clippy::expect_used, clippy::unwrap_used)]

mod support;

use std::fs;
use std::path::Path;

use serde_json::{Value, json};
use support::{Client, Float, Server, float};

/// A server with Codex on, whose new threads are on `backend`; autotitle
/// is off, as it says so when it has no answer at a limit.
fn server(backend: &str) -> Server {
    let server = Server::start();
    let path = server.home.join("config.toml");
    let existing = fs::read_to_string(&path).unwrap();
    let claude = (existing.lines())
        .find(|line| line.starts_with("claude ="))
        .unwrap();
    let program = claude.trim_start_matches("claude =").trim();
    let config = format!(
        "default_backend = \"{backend}\"\n{claude}\n[plugins]\ndisabled = [\"autotitle\"]\n\
         [backends.codex]\nenabled = true\nprogram = {program}\n"
    );
    fs::write(path, config).unwrap();
    server
}

fn control(dir: &Path, agent: &str, value: &Value) {
    let file = dir.join(format!("fake-{agent}.control.json"));
    fs::write(file, value.to_string()).unwrap();
}

async fn open(client: &mut Client, dir: &Path) -> Value {
    let open = json!({"type":"session.open","cwd":dir});
    client.request(open).await.unwrap()["session"]["session_id"].clone()
}

async fn send(client: &mut Client, id: &Value, text: &str) {
    let send = json!({"type":"session.send","session_id":id,"text":text});
    client.request(send).await.unwrap();
}

fn says(offer: &Float, text: &str) {
    let all = offer.texts().join("\n");
    assert!(all.contains(text), "no {text:?} in {all}");
}

#[tokio::test]
async fn a_limit_on_claude_offers_codex_and_a_yes_carries_on_there() {
    let server = server("claude");
    let dir = server.trusted_folder("app", "text.jsonl");
    let near = json!({"status":"allowed_warning", "utilization":0.91,
                      "rateLimitType":"five_hour", "resetsAt":4_102_444_800_u64});
    control(&dir, "claude", &json!({"rate_limit":near}));
    let (mut client, window) = server.float_window().await;
    let id = open(&mut client, &dir).await;

    send(&mut client, &id, "hello").await;
    let offer = float(&mut client, "backend", "offer", window).await;
    says(&offer, "Claude Code has used 91% of its 5-hour limit");
    says(&offer, "sends this conversation to OpenAI");
    // The first choice: stay.
    offer.press(&mut client, "enter").await;

    control(&dir, "claude", &json!({"limit_turns":1}));
    send(&mut client, &id, "fix the bug").await;
    let offer = float(&mut client, "backend", "offer", window).await;
    says(&offer, "Claude Code has reached its 5-hour limit");
    // The window's list moves the selection.
    let select = json!({"type":"view.event","view":offer.view,"node":[2],"event":"select",
                        "value":"switch","rev":offer.rev});
    client.request(select).await.unwrap();
    offer.press(&mut client, "enter").await;
    let told = client.events_until("notice").await;
    let on_codex = |m: &Value| {
        let text = m["event"]["text"].as_str().unwrap_or_default();
        text.starts_with("This thread is on Codex")
    };
    if !told.iter().any(on_codex) {
        // Another notice came first: that of the wait for the reset.
        while !client.events_until("notice").await.iter().any(on_codex) {}
    }

    send(&mut client, &id, "go on").await;
    let events = client.events_until("turn_ended").await;
    assert!(
        (events.iter()).any(|m| m["event"]["text"] == "Codex echo: go on"),
        "{events:?}"
    );
    let log = fs::read_to_string(dir.join("fake-codex.log")).unwrap();
    assert!(log.contains("> hello"), "{log}");
}

#[tokio::test]
async fn a_limit_on_codex_offers_claude() {
    let server = server("codex");
    let dir = server.trusted_folder("app", "text.jsonl");
    let near = json!({"limitId":"codex", "primary":
        {"usedPercent":93, "windowDurationMins":300, "resetsAt":4_102_444_800_u64}});
    control(&dir, "codex", &json!({"tell_limits":near}));
    let (mut client, window) = server.float_window().await;
    let id = open(&mut client, &dir).await;
    send(&mut client, &id, "hello").await;
    let offer = float(&mut client, "backend", "offer", window).await;
    says(&offer, "has used 93% of its 5-hour limit");
    says(&offer, "Switch to Claude Code");
    says(&offer, "sends this conversation to Anthropic");
}
