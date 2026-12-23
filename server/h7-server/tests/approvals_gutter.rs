//! The shipped approvals plugin (the plugin API v2) through a running
//! server: a tool row it turned into Ask gets a gutter mark, and Enter on
//! it says which pattern matched.

#![allow(clippy::expect_used, clippy::unwrap_used)]

mod support;

use serde_json::{Value, json};
use support::{Client, Server};

/// A window that draws decorations.
fn window() -> Value {
    json!({"kind":"qa","name":"h7-qa","version":"0.5.0",
           "instance":"0123456789abcdef",
           "caps":["view","ui.keys"],
           "view":{"components":["Text","Row","Column"],
                   "surfaces":["segment","decoration","row"]}})
}

/// Reads messages until one `done` takes.
async fn read_until(client: &mut Client, done: impl Fn(&Value) -> bool) -> Value {
    loop {
        let message = client.next().await.expect("a message");
        if done(&message) {
            return message;
        }
    }
}

#[tokio::test]
async fn approvals_marks_the_row_it_turned_into_ask() {
    let server = Server::start_configured("[plugins.approvals]\nask = [\"Write\"]\n", &[]);
    let chat = server.folder("chat", "approval_allow.jsonl");
    let mut client = Client::connect(&server.endpoint).await;
    let hello = client.hello_v8(window()).await.unwrap();
    let window = hello["conn"].as_u64().unwrap();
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
    let asked =
        read_until(&mut client, |m| m["event"]["kind"] == "approval_needed").await["event"].clone();
    let row = asked["tool_use_id"].as_str().unwrap().to_string();
    // A row with a pending approval is never decorated: the mark comes
    // once the card is answered.
    client
        .request(json!({"type":"session.approve","session_id":id,
                        "request_id":asked["request_id"],"decision":"allow"}))
        .await
        .unwrap();
    let view = format!("approvals/matched#w{window}#d:{row}");
    let mounted = read_until(&mut client, |m| {
        m["type"] == "view.mount" && m["view"] == view.as_str()
    })
    .await;
    assert_eq!(
        mounted["surface"],
        json!({"kind":"decoration","session_id":id,"row":row,"place":"gutter"})
    );
    assert_eq!(mounted["tree"]["p"]["text"], "!");
    // Enter on it in transcript mode: which pattern matched.
    let event = json!({"type":"view.event","view":view,"node":[],"event":"activate","rev":1});
    assert_eq!(client.request(event).await.unwrap(), json!({}));
    let toast = read_until(&mut client, |m| {
        m["piece"]["kind"] == "action" && m["piece"]["name"] == "toast"
    })
    .await;
    assert_eq!(
        toast["piece"]["arg"], "approvals: asked, matches Write",
        "{toast}"
    );
}
