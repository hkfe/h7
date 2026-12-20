//! A window that stops reading is disconnected; the others go on. One
//! that only pauses for some seconds during a burst is not.

#![allow(clippy::expect_used, clippy::unwrap_used)]

mod support;

use std::fs;
use std::path::Path;
use std::time::{Duration, Instant};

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
                       "delta":{"type":"text_delta","text":"z".repeat(400)}}});
    for _ in 0..deltas {
        lines.insert(1, delta.to_string());
    }
    fs::write(dir.join("fake-claude.jsonl"), lines.join("\n") + "\n").unwrap();
}

#[tokio::test]
async fn a_window_that_stops_reading_is_disconnected_and_others_go_on() {
    // The grace is 30 s; a second here.
    let server = Server::start_with(&[("H7_OUTBOX_STALL_MS", "1000")]);
    let dir = server.folder("chatty", "text.jsonl");
    chatty(&dir, 12_000);

    let mut b = server.client().await;
    let opened = b
        .request(json!({"type":"session.open","cwd":dir}))
        .await
        .unwrap();
    let id = opened["session"]["session_id"].clone();
    // A attaches, then reads nothing more.
    let mut a = server.client().await;
    a.request(json!({"type":"session.open","session_id":id,"cwd":""}))
        .await
        .unwrap();

    b.request(json!({"type":"session.send","session_id":id,"text":"talk"}))
        .await
        .unwrap();
    b.events_until("turn_ended").await;

    // The server let A go.
    let log = server.home.join("server.log");
    let deadline = Instant::now() + Duration::from_secs(10);
    while !fs::read_to_string(&log)
        .unwrap_or_default()
        .contains("stopped reading")
    {
        assert!(Instant::now() < deadline, "A was not disconnected");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    // What A gets is what was written before; then the connection ends.
    let mut read = 0;
    while let Some(message) = a.next().await {
        let _: Value = message;
        read += 1;
    }
    assert!(read < 12_000, "{read}");
    // B goes on. A leaves its session just after its pipe closes (the
    // log line and the pipe come first): wait for it.
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let listed = b.request(json!({"type":"sessions.list"})).await.unwrap();
        if listed["sessions"][0]["attached_clients"] == 1 {
            break;
        }
        assert!(Instant::now() < deadline, "A still attached: {listed}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[tokio::test]
async fn a_window_that_pauses_during_a_burst_is_not_disconnected() {
    let server = Server::start();
    let dir = server.folder("chatty", "text.jsonl");
    // About 6 MB of deltas, more than the outbox lets wait for long.
    chatty(&dir, 12_000);

    let mut b = server.client().await;
    let opened = b
        .request(json!({"type":"session.open","cwd":dir}))
        .await
        .unwrap();
    let id = opened["session"]["session_id"].clone();
    let mut a = server.client().await;
    a.request(json!({"type":"session.open","session_id":id,"cwd":""}))
        .await
        .unwrap();

    // A pauses (a console held by a text selection) longer than the old
    // five seconds, while the burst comes.
    let paused = Instant::now();
    b.request(json!({"type":"session.send","session_id":id,"text":"talk"}))
        .await
        .unwrap();
    b.events_until("turn_ended").await;
    let rest = Duration::from_secs(7).saturating_sub(paused.elapsed());
    tokio::time::sleep(rest).await;

    // Then it reads on: everything came.
    let events = a.events_until("turn_ended").await;
    let deltas = (events.iter())
        .filter(|e| e["event"]["kind"] == "text_delta")
        .count();
    assert!(deltas >= 12_000, "{deltas}");
    let log = fs::read_to_string(server.home.join("server.log")).unwrap();
    assert!(!log.contains("stopped reading"), "{log}");
}
