//! A `claude` that stops reading its input holds up nobody: not the window
//! that writes to it, nor other sessions and windows.

#![allow(clippy::expect_used, clippy::unwrap_used)]

mod support;

use std::fs;

use serde_json::json;
use support::Server;

#[tokio::test]
async fn a_claude_that_stops_reading_stalls_no_other_session_or_window() {
    let server = Server::start();
    let stuck = server.folder("stuck", "text.jsonl");
    fs::write(stuck.join("fake-claude.stall"), "").unwrap();
    let fine = server.folder("fine", "text.jsonl");

    let mut a = server.client().await;
    let opened = a
        .request(json!({"type":"session.open","cwd":stuck}))
        .await
        .unwrap();
    let stuck_id = opened["session"]["session_id"].clone();
    // Far more than a pipe holds; each reply still comes at once (the
    // client fails the test if one takes 10 s).
    let big = "x".repeat(2 * 1024 * 1024);
    for _ in 0..3 {
        a.request(json!({"type":"session.send","session_id":stuck_id,"text":big}))
            .await
            .unwrap();
    }

    // Another window, another session: all of it works.
    let mut b = server.client().await;
    let listed = b.request(json!({"type":"sessions.list"})).await.unwrap();
    assert_eq!(listed["sessions"].as_array().unwrap().len(), 1);
    let opened = b
        .request(json!({"type":"session.open","cwd":fine}))
        .await
        .unwrap();
    let fine_id = opened["session"]["session_id"].clone();
    b.request(json!({"type":"session.send","session_id":fine_id,"text":"hi"}))
        .await
        .unwrap();
    b.events_until("turn_ended").await;

    // The first window too.
    a.request(json!({"type":"sessions.list"})).await.unwrap();
    a.request(json!({"type":"session.interrupt","session_id":stuck_id}))
        .await
        .unwrap();
}
