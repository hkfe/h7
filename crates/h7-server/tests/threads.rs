//! Every window hears of every thread: `sessions_changed` goes to all
//! clients, attached or not, and `session.close` with `if_unused` leaves a
//! thread another window uses.

#![allow(clippy::expect_used, clippy::unwrap_used)]

mod support;

use std::fs;
use std::path::Path;

use serde_json::{Value, json};
use support::Server;

/// fake-claude's script: `text.jsonl` with `deltas` text deltas after its
/// first line.
fn chatty(dir: &Path, deltas: usize) {
    let fixture =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../h7-claude/tests/fixtures/text.jsonl");
    let text = fs::read_to_string(fixture).unwrap();
    let mut lines: Vec<String> = text.lines().map(str::to_string).collect();
    let delta = json!({"type":"stream_event","event":{"type":"content_block_delta","index":0,
                       "delta":{"type":"text_delta","text":"z"}}});
    for _ in 0..deltas {
        lines.insert(1, delta.to_string());
    }
    fs::write(dir.join("fake-claude.jsonl"), lines.join("\n") + "\n").unwrap();
}

#[tokio::test]
async fn a_window_on_no_thread_hears_of_every_thread() {
    let server = Server::start();
    let dir = server.folder("chat", "approval_allow.jsonl");
    let mut a = server.client().await;
    // B is on no thread; it gets the whole list (empty) after hello.
    let mut b = server.client().await;
    let first = b.news().await.unwrap();
    assert_eq!(first["full"], true);
    assert_eq!(first["sessions"], json!([]));

    let opened = a
        .request(json!({"type":"session.open","cwd":dir}))
        .await
        .unwrap();
    let id = opened["session"]["session_id"].clone();
    let (added, _) = b
        .news_until(|s| s["session_id"] == id && s["attached_clients"] == 1)
        .await;
    assert_eq!(added["busy"], false);

    // It waits for an approval: B knows, without being on it.
    a.request(json!({"type":"session.send","session_id":id,"text":"write it"}))
        .await
        .unwrap();
    let asked = a.events_until("approval_needed").await;
    let (waiting, _) = b
        .news_until(|s| s["session_id"] == id && s["waiting"] == true)
        .await;
    assert!(waiting["rev"].as_u64().unwrap() > added["rev"].as_u64().unwrap());
    let request_id = asked.last().unwrap()["event"]["request_id"].clone();
    a.request(json!({"type":"session.approve","session_id":id,
                     "request_id":request_id,"decision":"allow"}))
        .await
        .unwrap();
    a.events_until("turn_ended").await;
    b.news_until(|s| s["session_id"] == id && s["waiting"] == false && s["busy"] == false)
        .await;

    // A window that says hello later gets the list as it is.
    let mut c = server.client().await;
    let list = c.news().await.unwrap();
    assert_eq!(list["full"], true);
    assert_eq!(list["sessions"][0]["session_id"], id);
    assert_eq!(list["sessions"][0]["waiting"], false);

    // Closed, it is gone for both.
    a.request(json!({"type":"session.close","session_id":id}))
        .await
        .unwrap();
    for client in [&mut b, &mut c] {
        loop {
            let news = client.news().await.unwrap();
            if news["removed"] == json!([id]) {
                break;
            }
        }
    }
    // B was never on the thread: it got no event of it.
    assert!(
        b.queued().iter().all(|m| m["type"] != "event"),
        "{:?}",
        b.queued()
    );
}

#[tokio::test]
async fn streamed_text_sends_no_news_and_changes_come_together() {
    let server = Server::start();
    let dir = server.folder("chatty", "text.jsonl");
    chatty(&dir, 2_000);
    let mut a = server.client().await;
    let mut b = server.client().await;
    b.news().await.unwrap();
    let opened = a
        .request(json!({"type":"session.open","cwd":dir}))
        .await
        .unwrap();
    let id = opened["session"]["session_id"].clone();
    a.request(json!({"type":"session.send","session_id":id,"text":"talk"}))
        .await
        .unwrap();
    a.events_until("turn_ended").await;
    // Two thousand deltas, and only a handful of messages.
    let mut count = 0;
    loop {
        let news = b.news().await.unwrap();
        count += 1;
        let done = (news["sessions"].as_array().unwrap().iter())
            .any(|s| s["session_id"] == id && s["busy"] == false && s["chat_id"].is_string());
        if done {
            break;
        }
    }
    assert!(count < 20, "{count} messages for one turn");
}

#[tokio::test]
async fn closing_if_unused_leaves_a_thread_another_window_is_on() {
    let server = Server::start();
    let dir = server.folder("chat", "text.jsonl");
    let mut a = server.client().await;
    let mut b = server.client().await;
    let opened = a
        .request(json!({"type":"session.open","cwd":dir}))
        .await
        .unwrap();
    let id = opened["session"]["session_id"].clone();
    assert_eq!(opened["seq"], 0);
    b.request(json!({"type":"session.attach","session_id":id}))
        .await
        .unwrap();

    // A leaves its fresh thread, but B is on it: it stays, A is off it.
    let kept = a
        .request(json!({"type":"session.close","session_id":id,"if_unused":true}))
        .await
        .unwrap();
    assert_eq!(kept["closed"], false);
    let listed = a.request(json!({"type":"sessions.list"})).await.unwrap();
    assert_eq!(listed["sessions"][0]["attached_clients"], 1);

    // Once B wrote in it, it is used.
    b.request(json!({"type":"session.send","session_id":id,"text":"hi"}))
        .await
        .unwrap();
    let kept = b
        .request(json!({"type":"session.close","session_id":id,"if_unused":true}))
        .await
        .unwrap();
    assert_eq!(kept["closed"], false);
    let listed = a.request(json!({"type":"sessions.list"})).await.unwrap();
    assert_eq!(listed["sessions"].as_array().unwrap().len(), 1);

    // A fresh thread only one window is on goes.
    let fresh = a
        .request(json!({"type":"session.open","cwd":dir}))
        .await
        .unwrap();
    let fresh_id = fresh["session"]["session_id"].clone();
    let closed = a
        .request(json!({"type":"session.close","session_id":fresh_id,"if_unused":true}))
        .await
        .unwrap();
    assert_eq!(closed["closed"], true);
    let listed = a.request(json!({"type":"sessions.list"})).await.unwrap();
    let ids: Vec<&Value> = (listed["sessions"].as_array().unwrap().iter())
        .map(|s| &s["session_id"])
        .collect();
    assert_eq!(ids, vec![&id]);
}

#[tokio::test]
async fn a_reply_carries_the_seq_live_events_follow() {
    let server = Server::start();
    let dir = server.folder("chatty", "text.jsonl");
    chatty(&dir, 20_000);
    let mut a = server.client().await;
    let opened = a
        .request(json!({"type":"session.open","cwd":dir}))
        .await
        .unwrap();
    let id = opened["session"]["session_id"].clone();
    a.request(json!({"type":"session.send","session_id":id,"text":"hi"}))
        .await
        .unwrap();
    // B attaches while the answer streams.
    a.events_until("text_delta").await;
    let mut b = server.client().await;
    let attached = b
        .request(json!({"type":"session.attach","session_id":id}))
        .await
        .unwrap();
    let seq = attached["seq"].as_u64().unwrap();
    assert!(seq > 0);
    // The events after the reply go on from its seq, none missing.
    let later = b.events_until("turn_ended").await;
    let seqs: Vec<u64> = (later.iter())
        .filter(|e| e["event"]["kind"] != "session_updated")
        .map(|e| e["seq"].as_u64().unwrap())
        .collect();
    assert_eq!(seqs[0], seq + 1, "{seqs:?}");
    assert!(seqs.windows(2).all(|w| w[1] == w[0] + 1), "{seqs:?}");
}
