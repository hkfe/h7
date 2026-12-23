//! Context chips end to end (design spec 10.4): a plugin attaches one, it
//! shows in every window on the thread, the next message takes it as a
//! `<context>` block, and then it goes.
//!
//! Plugins attach through `session:test_attach_chip`, a testkit build's
//! stand-in for `Prompt:Attach` until the v2 runtime hosts the service.

#![cfg(feature = "testkit")]
#![allow(clippy::expect_used, clippy::unwrap_used)]

mod support;

use std::fs;
use std::path::Path;

use serde_json::{Value, json};
use support::{Client, Server};

const PLUGIN: &str = r#"h7.command("chip", "Attach a chip", function(args, ctx)
  local sticky = args == "sticky"
  local id = ctx.session:test_attach_chip("PR #212 · 2 failing checks", "error: tail", sticky)
  ctx.notify("chip " .. tostring(id))
end)"#;

fn plugin(server: &Server) {
    let dir = server.home.join("scripts");
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("git.luau"), PLUGIN).unwrap();
}

/// A window that shows chips.
async fn window(server: &Server, instance: &str) -> Client {
    let mut client = Client::connect(&server.endpoint).await;
    let hello = client
        .hello_v7(json!({"kind":"tui","name":"h7-tui","version":"0.5.0",
                         "caps":["chips"],"instance":instance}))
        .await
        .unwrap();
    assert_eq!(hello["caps"], json!(["chips"]), "{hello}");
    client
}

/// The next `chips` message's chips.
async fn chips(client: &mut Client) -> Vec<Value> {
    loop {
        let message = client.next().await.expect("connection closed");
        if message["type"] == "chips" {
            return message["chips"].as_array().unwrap().clone();
        }
    }
}

async fn attach(client: &mut Client, id: &Value, dir: &Path, args: &str) {
    let run = json!({"type":"command.run","session_id":id,"cwd":dir,"name":"chip","args":args});
    let result = client.request(run).await.unwrap();
    assert_eq!(result["handled"], true, "{result}");
}

#[tokio::test]
async fn a_chip_shows_in_two_windows_goes_with_the_message_and_then_goes() {
    let server = Server::start();
    plugin(&server);
    let dir = server.folder("chips", "text.jsonl");
    let mut a = window(&server, "0123456789abcdef").await;
    let mut b = window(&server, "fedcba9876543210").await;
    let opened = a
        .request(json!({"type":"session.open","cwd":dir}))
        .await
        .unwrap();
    let id = opened["session"]["session_id"].clone();
    b.request(json!({"type":"session.open","session_id":id,"cwd":""}))
        .await
        .unwrap();
    // Each window hears the thread has none yet.
    for window in [&mut a, &mut b] {
        assert_eq!(chips(window).await, Vec::<Value>::new());
    }

    attach(&mut a, &id, &dir, "").await;
    let mut chip = Value::Null;
    for window in [&mut a, &mut b] {
        let shown = chips(window).await;
        assert_eq!(shown.len(), 1, "{shown:?}");
        assert_eq!(shown[0]["plugin"], "git");
        assert_eq!(shown[0]["title"], "PR #212 · 2 failing checks");
        assert_eq!(shown[0]["body"], "error: tail");
        assert_eq!(shown[0]["sticky"], false);
        chip = shown[0]["id"].clone();
    }

    a.request(json!({"type":"session.send","session_id":id,"text":"fix them"}))
        .await
        .unwrap();
    // Every message up to the turn's end: the user's message, and the
    // chips that are left (none).
    let mut seen = Vec::new();
    loop {
        let message = a.next().await.expect("connection closed");
        let done = message["event"]["kind"] == "turn_ended";
        seen.push(message);
        if done {
            break;
        }
    }
    let left = (seen.iter()).find(|m| m["type"] == "chips").unwrap();
    assert_eq!(left["chips"], json!([]));
    assert_eq!(chips(&mut b).await, Vec::<Value>::new());
    let user = (seen.iter())
        .find(|m| m["event"]["kind"] == "user")
        .unwrap();
    assert_eq!(
        user["event"]["context"],
        json!(["git: PR #212 · 2 failing checks"])
    );
    let text = user["event"]["text"].as_str().unwrap();
    assert!(text.ends_with("\n</context>\n\nfix them"), "{text}");
    // Claude got it.
    let log = fs::read_to_string(dir.join("fake-claude.log")).unwrap();
    assert!(log.contains("error: tail"), "{log}");

    // Gone: the other window cannot remove it any more.
    let gone = b
        .request(json!({"type":"session.chip_remove","session_id":id,"chip":chip}))
        .await
        .unwrap_err();
    assert_eq!(gone["code"], "not_found", "{gone}");
}

#[tokio::test]
async fn a_window_that_comes_later_sees_the_chips_and_can_remove_one() {
    let server = Server::start();
    plugin(&server);
    let dir = server.folder("late", "text.jsonl");
    let mut a = window(&server, "0123456789abcdef").await;
    let opened = a
        .request(json!({"type":"session.open","cwd":dir}))
        .await
        .unwrap();
    let id = opened["session"]["session_id"].clone();
    assert_eq!(chips(&mut a).await, Vec::<Value>::new());
    attach(&mut a, &id, &dir, "sticky").await;
    let shown = chips(&mut a).await;
    assert_eq!(shown[0]["sticky"], true);

    let mut late = window(&server, "00112233445566aa").await;
    late.request(json!({"type":"session.open","session_id":id,"cwd":""}))
        .await
        .unwrap();
    let seen = chips(&mut late).await;
    assert_eq!(seen, shown);

    let chip = seen[0]["id"].clone();
    late.request(json!({"type":"session.chip_remove","session_id":id,"chip":chip}))
        .await
        .unwrap();
    for window in [&mut a, &mut late] {
        assert_eq!(chips(window).await, Vec::<Value>::new());
    }
}

#[tokio::test]
async fn a_window_without_chips_cannot_remove_one() {
    let server = Server::start();
    let dir = server.folder("old", "text.jsonl");
    let mut old = server.client().await;
    let opened = old
        .request(json!({"type":"session.open","cwd":dir}))
        .await
        .unwrap();
    let id = opened["session"]["session_id"].clone();
    let refused = old
        .request(json!({"type":"session.chip_remove","session_id":id,"chip":1}))
        .await
        .unwrap_err();
    assert_eq!(refused["code"], "bad_request", "{refused}");
}

#[tokio::test]
async fn a_window_without_chips_sends_without_them() {
    let server = Server::start();
    plugin(&server);
    let dir = server.folder("unseen", "text.jsonl");
    let mut a = window(&server, "0123456789abcdef").await;
    let opened = a
        .request(json!({"type":"session.open","cwd":dir}))
        .await
        .unwrap();
    let id = opened["session"]["session_id"].clone();
    assert_eq!(chips(&mut a).await, Vec::<Value>::new());
    attach(&mut a, &id, &dir, "").await;
    let chip = chips(&mut a).await[0]["id"].clone();

    let mut old = server.client().await;
    old.request(json!({"type":"session.open","session_id":id,"cwd":""}))
        .await
        .unwrap();
    old.request(json!({"type":"session.send","session_id":id,"text":"fix them"}))
        .await
        .unwrap();
    let events = old.events_until("turn_ended").await;
    let user = (events.iter())
        .find(|m| m["event"]["kind"] == "user")
        .unwrap();
    assert_eq!(user["event"]["text"], "fix them", "{user}");
    let log = fs::read_to_string(dir.join("fake-claude.log")).unwrap();
    assert!(!log.contains("error: tail"), "{log}");
    // The chip waits for a message from a window that showed it.
    a.request(json!({"type":"session.chip_remove","session_id":id,"chip":chip}))
        .await
        .unwrap();
}
