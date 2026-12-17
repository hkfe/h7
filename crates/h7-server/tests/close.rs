//! `session.close` ends a thread for good, for every window on it.

#![allow(clippy::expect_used, clippy::unwrap_used)]

mod support;

use std::fs;

use serde_json::json;
use support::Server;

#[tokio::test]
async fn closing_a_session_ends_it_for_every_window() {
    let server = Server::start();
    let dir = server.folder("chat", "text.jsonl");
    let mut a = server.client().await;
    let opened = a
        .request(json!({"type":"session.open","cwd":dir}))
        .await
        .unwrap();
    let id = opened["session"]["session_id"].clone();
    a.request(json!({"type":"session.send","session_id":id,"text":"hi"}))
        .await
        .unwrap();
    a.events_until("turn_ended").await;
    let mut b = server.client().await;
    b.request(json!({"type":"session.attach","session_id":id}))
        .await
        .unwrap();

    a.request(json!({"type":"session.close","session_id":id}))
        .await
        .unwrap();
    let ended = b.events_until("ended").await;
    assert_eq!(ended.last().unwrap()["session_id"], id);
    let listed = b.request(json!({"type":"sessions.list"})).await.unwrap();
    assert_eq!(listed["sessions"], json!([]));
    let gone = a
        .request(json!({"type":"session.send","session_id":id,"text":"more"}))
        .await
        .unwrap_err();
    assert_eq!(gone["code"], "not_found");
    let again = a
        .request(json!({"type":"session.close","session_id":id}))
        .await
        .unwrap_err();
    assert_eq!(again["code"], "not_found");
    let log = fs::read_to_string(server.home.join("server.log")).unwrap();
    assert!(log.contains("closed"), "{log}");
}

// T4a-4: a new model or mode in a fresh chat logs a `status`, and the
// server then took the chat as used: it lingered after the window left.
#[tokio::test]
async fn a_fresh_chat_whose_mode_changed_is_still_unused() {
    let server = Server::start();
    let dir = server.folder("chat", "text.jsonl");
    let mut client = server.client().await;
    let opened = client
        .request(json!({"type":"session.open","cwd":dir}))
        .await
        .unwrap();
    let id = opened["session"]["session_id"].clone();
    client
        .request(json!({"type":"session.set_mode","session_id":id,"mode":"plan"}))
        .await
        .unwrap();
    client
        .request(json!({"type":"session.set_model","session_id":id,"model":"haiku"}))
        .await
        .unwrap();
    client.events_until("status").await;
    let closed = client
        .request(json!({"type":"session.close","session_id":id,"if_unused":true}))
        .await
        .unwrap();
    assert_eq!(closed["closed"], true);
}
