//! Every window hears of every thread: `sessions_changed` goes to all
//! clients, attached or not, and an empty thread another window is on
//! stays when one window leaves it.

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
async fn an_empty_thread_another_window_is_on_is_kept() {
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
    b.request(json!({"type":"session.open","session_id":id,"cwd":""}))
        .await
        .unwrap();

    // A leaves its fresh thread for another, but B is on it: it stays.
    let other = a
        .request(json!({"type":"session.open","cwd":dir}))
        .await
        .unwrap();
    let other_id = other["session"]["session_id"].clone();
    let listed = a.request(json!({"type":"sessions.list"})).await.unwrap();
    let on = |id: &Value| {
        (listed["sessions"].as_array().unwrap().iter())
            .find(|s| &s["session_id"] == id)
            .map(|s| s["attached_clients"].clone())
    };
    assert_eq!(on(&id), Some(json!(1)));
    assert_eq!(on(&other_id), Some(json!(1)));

    // B writes in it, then leaves: written in, it stays.
    b.request(json!({"type":"session.send","session_id":id,"text":"hi"}))
        .await
        .unwrap();
    b.events_until("turn_ended").await;
    b.request(json!({"type":"session.detach","session_id":id}))
        .await
        .unwrap();
    // A leaves its own fresh one: nobody else on it, nothing in it, it ends.
    a.request(json!({"type":"session.detach","session_id":other_id}))
        .await
        .unwrap();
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
    let deltas = 20_000;
    chatty(&dir, deltas);
    // Claude holds the rest of its answer after the last delta (the init
    // line is the first) until B is on the thread: on a fast machine the
    // turn could end before B opened it, and B would hear no turn_ended.
    fs::write(
        dir.join("fake-claude.chaos.json"),
        json!({"pause_after_lines": 1 + deltas}).to_string(),
    )
    .unwrap();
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
        .request(json!({"type":"session.open","session_id":id,"cwd":""}))
        .await
        .unwrap();
    let seq = attached["seq"].as_u64().unwrap();
    assert!(seq > 0);
    fs::write(dir.join("fake-claude.go"), "").unwrap();
    // The events after the reply go on from its seq, none missing.
    let later = b.events_until("turn_ended").await;
    let seqs: Vec<u64> = (later.iter())
        .filter(|e| e["event"]["kind"] != "session_updated")
        .map(|e| e["seq"].as_u64().unwrap())
        .collect();
    assert_eq!(seqs[0], seq + 1, "{seqs:?}");
    assert!(seqs.windows(2).all(|w| w[1] == w[0] + 1), "{seqs:?}");
}

/// Sends `text` in a new thread of `dir` from `a`; the thread's id.
async fn started(a: &mut support::Client, dir: &Path) -> Value {
    let opened = a
        .request(json!({"type":"session.open","cwd":dir}))
        .await
        .unwrap();
    let id = opened["session"]["session_id"].clone();
    a.request(json!({"type":"session.send","session_id":id,"text":"go"}))
        .await
        .unwrap();
    id
}

async fn approve(a: &mut support::Client, id: &Value, request_id: &str) {
    a.request(json!({"type":"session.approve","session_id":id,
                     "request_id":request_id,"decision":"allow"}))
        .await
        .unwrap();
}

// The threads list says what a waiting thread asks before you go there.
#[tokio::test]
async fn a_waiting_thread_says_what_it_asks_and_clears_when_answered() {
    let server = Server::start();
    let dir = server.folder("chat", "approval_allow.jsonl");
    let mut a = server.client().await;
    let mut b = server.client().await;
    let id = started(&mut a, &dir).await;
    let (asking, _) = b
        .news_until(|s| s["session_id"] == id && s["waiting"] == true)
        .await;
    // As its action says it (the fixture's path is redacted).
    assert_eq!(asking["asks"], asking["action"], "{asking}");
    assert!(asking["asks"].as_str().unwrap().starts_with("Write "));
    let asked = a.events_until("approval_needed").await;
    let request_id = asked.last().unwrap()["event"]["request_id"].clone();
    approve(&mut a, &id, request_id.as_str().unwrap()).await;
    let (answered, _) = b
        .news_until(|s| s["session_id"] == id && s["waiting"] == false)
        .await;
    assert!(answered.get("asks").is_none(), "{answered}");
}

#[tokio::test]
async fn a_subagents_ask_shows_on_its_thread() {
    let server = Server::start();
    let dir = server.folder("chat", "subagents.jsonl");
    let mut a = server.client().await;
    let mut b = server.client().await;
    let id = started(&mut a, &dir).await;
    let (asking, _) = b
        .news_until(|s| s["session_id"] == id && s["waiting"] == true)
        .await;
    assert_eq!(asking["asks"], "Run cargo test auth", "{asking}");
}

#[tokio::test]
async fn two_asks_show_the_oldest_until_it_is_answered() {
    let server = Server::start();
    let dir = server.folder("chat", "approval_parallel.jsonl");
    let mut a = server.client().await;
    let mut b = server.client().await;
    let id = started(&mut a, &dir).await;
    let (first, _) = b
        .news_until(|s| s["session_id"] == id && s["asks"].is_string())
        .await;
    assert_eq!(first["asks"], "Run cargo test a");
    // Both are open once the second has come.
    loop {
        let events = a.events_until("approval_needed").await;
        if events.last().unwrap()["event"]["request_id"] == "req-par-1" {
            break;
        }
    }
    approve(&mut a, &id, "req-par-0").await;
    let (second, _) = b
        .news_until(|s| s["session_id"] == id && s["asks"] == "Run cargo test b")
        .await;
    assert_eq!(second["waiting"], true);
    approve(&mut a, &id, "req-par-1").await;
    b.news_until(|s| s["session_id"] == id && s.get("asks").is_none())
        .await;
}

// An ask sent again with its id replaces the one before: the list says
// what it asks now.
#[tokio::test]
async fn an_ask_sent_again_with_its_id_says_what_it_asks_now() {
    let server = Server::start();
    let dir = server.folder("chat", "ask_user_question.jsonl");
    let script = fs::read_to_string(dir.join("fake-claude.jsonl")).unwrap();
    let lines: Vec<String> = (script.lines())
        .flat_map(|line| {
            let mut value: Value = serde_json::from_str(line).unwrap();
            if value["type"] != "control_request" {
                return vec![line.to_string()];
            }
            value["request"]["input"]["questions"][0]["question"] = json!("First?");
            let first = value.to_string();
            value["request"]["input"]["questions"][0]["question"] = json!("Second?");
            vec![first, value.to_string()]
        })
        .collect();
    fs::write(dir.join("fake-claude.jsonl"), lines.join("\n")).unwrap();
    let mut a = server.client().await;
    let mut b = server.client().await;
    let id = started(&mut a, &dir).await;
    a.events_until("question").await;
    a.events_until("question").await;
    // The first is gone: it is not what the list says while the second waits.
    let (asking, _) = b
        .news_until(|s| s["session_id"] == id && s["asks"] == "Second?")
        .await;
    assert_eq!(asking["waiting"], true, "{asking}");
}
