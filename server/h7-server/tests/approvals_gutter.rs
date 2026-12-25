//! The shipped approvals plugin (the plugin API v2) through a running
//! server: a tool row it turned into Ask gets a gutter mark, and Enter on
//! it says which pattern matched.

#![allow(clippy::expect_used, clippy::unwrap_used)]

mod support;

use std::fs;
use std::path::Path;
use std::time::Duration;

use serde_json::{Value, json};
use support::{Client, Server};

/// A window that draws decorations, as in view.rs.
fn window() -> Value {
    json!({"kind":"qa","name":"h7-qa","version":"0.5.0",
           "instance":"0123456789abcdef","caps":["view"],
           "view":{"components":["Text"],"surfaces":["decoration","row"]}})
}

/// Reads messages until one `done` takes. A wait in vain fails with what
/// came instead and the server's and fake-claude's logs.
async fn read_until(
    server: &Server,
    chat: &Path,
    client: &mut Client,
    mut done: impl FnMut(&Value) -> bool,
) -> Value {
    let mut seen = Vec::new();
    let found = tokio::time::timeout(Duration::from_secs(15), async {
        while let Some(message) = client.next_within(Duration::from_secs(30)).await {
            if done(&message) {
                return Some(message);
            }
            let line = message.to_string();
            seen.push(line.chars().take(300).collect::<String>());
        }
        None
    })
    .await;
    if let Ok(Some(message)) = found {
        return message;
    }
    let log = fs::read_to_string(server.home.join("server.log")).unwrap_or_default();
    let fake = fs::read_to_string(chat.join("fake-claude.log")).unwrap_or_default();
    panic!("read {seen:#?}\nserver.log:\n{log}\nfake-claude.log:\n{fake}");
}

#[tokio::test]
async fn approvals_marks_the_row_it_turned_into_ask() {
    let server = Server::start_configured("[plugins.approvals]\nask = [\"Write\"]\n", &[]);
    let chat = server.folder("chat", "approval_allow.jsonl");
    let mut client = Client::connect(&server.endpoint).await;
    let hello = client.hello_v8(window()).await.unwrap();
    let window = hello["conn"].as_u64().unwrap();
    // As a window does first: ui.load waits for the eager plugins (the
    // narrower among them). The gate waits for them only GATE_DEADLINE,
    // less than a loaded CI runner may take to load them all.
    client
        .request(json!({"type":"ui.load","cwd":chat}))
        .await
        .unwrap();
    let opened = client
        .request(json!({"type":"session.open","cwd":chat}))
        .await
        .unwrap();
    let id = opened["session"]["session_id"].clone();
    client
        .request(json!({"type":"session.send","session_id":id,"text":"create a file"}))
        .await
        .unwrap();
    // The narrower marks the row before core shows the card, and a gutter
    // may be drawn on a row with a pending approval (rows.rs), so the mark
    // can come before the card or after it is answered.
    let marks = format!("approvals/matched#w{window}#d:");
    let is_mark = |m: &Value| {
        m["type"] == "view.mount" && m["view"].as_str().is_some_and(|v| v.starts_with(&marks))
    };
    let mut mounted = None;
    let asked = read_until(&server, &chat, &mut client, |m| {
        if is_mark(m) && mounted.is_none() {
            mounted = Some(m.clone());
        }
        m["event"]["kind"] == "approval_needed"
    })
    .await["event"]
        .clone();
    let row = asked["tool_use_id"].as_str().unwrap().to_string();
    client
        .request(json!({"type":"session.approve","session_id":id,
                        "request_id":asked["request_id"],"decision":"allow"}))
        .await
        .unwrap();
    let mounted = match mounted {
        Some(m) => m,
        None => read_until(&server, &chat, &mut client, is_mark).await,
    };
    let view = format!("{marks}{row}");
    assert_eq!(mounted["view"], view.as_str());
    assert_eq!(
        mounted["surface"],
        json!({"kind":"decoration","session_id":id,"row":row,"place":"gutter"})
    );
    assert_eq!(mounted["tree"]["p"]["text"], "!");
    // Enter on it in transcript mode: which pattern matched.
    let event = json!({"type":"view.event","view":view,"node":[],"event":"activate","rev":1});
    assert_eq!(client.request(event).await.unwrap(), json!({}));
    let toast = read_until(&server, &chat, &mut client, |m| {
        m["piece"]["kind"] == "action" && m["piece"]["name"] == "toast"
    })
    .await;
    assert_eq!(
        toast["piece"]["arg"], "approvals: asked, matches Write",
        "{toast}"
    );
}
