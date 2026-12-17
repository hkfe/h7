//! Sessions nobody uses are dropped; the chat reopens with `--resume`.

#![allow(clippy::expect_used, clippy::unwrap_used)]

mod support;

use std::fs;
use std::path::Path;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use support::{Client, Server, project_key};

/// The idle time the test server uses instead of 30 minutes.
const IDLE_MS: u64 = 300;
/// The chat id `resume.jsonl` reports.
const CHAT: &str = "00000000-0000-0000-0000-000000000000";

fn idle_server() -> Server {
    Server::start_with(&[("H7_IDLE_TIMEOUT_MS", &IDLE_MS.to_string())])
}

async fn session_ids(client: &mut Client) -> Vec<Value> {
    let listed = client
        .request(json!({"type":"sessions.list"}))
        .await
        .unwrap();
    listed["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["session_id"].clone())
        .collect()
}

async fn wait_gone(client: &mut Client, id: &Value) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while session_ids(client).await.contains(id) {
        assert!(Instant::now() < deadline, "session {id} was not dropped");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// Waits for the session to go idle after a turn.
async fn finish_turn(client: &mut Client) {
    client.events_until("turn_ended").await;
    let status = client.events_until("status").await;
    assert_eq!(status.last().unwrap()["event"]["busy"], false);
}

/// A chat Claude has stored for `dir`, with the id `resume.jsonl` reports.
fn stored_chat(server: &Server, dir: &Path) {
    let project = server.claude_dir().join("projects").join(project_key(dir));
    fs::create_dir_all(&project).unwrap();
    let user = json!({"type":"user","message":{"role":"user","content":"earlier question"},
                      "cwd":dir,"sessionId":CHAT});
    let reply = json!({"type":"assistant","message":{"role":"assistant",
                       "content":[{"type":"text","text":"earlier answer"}]}});
    fs::write(
        project.join(format!("{CHAT}.jsonl")),
        format!("{user}\n{reply}\n"),
    )
    .unwrap();
}

#[tokio::test]
async fn a_session_nobody_uses_is_dropped_and_its_chat_reopens_with_resume() {
    let server = idle_server();
    let dir = server.folder("chat", "resume.jsonl");
    stored_chat(&server, &dir);
    let mut a = server.client().await;
    let opened = a
        .request(json!({"type":"session.open","chat_id":CHAT,"cwd":dir}))
        .await
        .unwrap();
    let id = opened["session"]["session_id"].clone();
    a.request(json!({"type":"session.send","session_id":id,"text":"hi"}))
        .await
        .unwrap();
    finish_turn(&mut a).await;

    // Kept while a client is attached.
    tokio::time::sleep(Duration::from_millis(IDLE_MS * 3)).await;
    assert!(session_ids(&mut a).await.contains(&id));

    a.request(json!({"type":"session.detach","session_id":id}))
        .await
        .unwrap();
    wait_gone(&mut a, &id).await;
    let log = fs::read_to_string(server.home.join("server.log")).unwrap();
    assert!(log.contains("idle, dropped"), "{log}");

    // The chat opens again in a new session, which resumes it in claude.
    let reopened = a
        .request(json!({"type":"session.open","chat_id":CHAT,"cwd":dir}))
        .await
        .unwrap();
    let again = reopened["session"]["session_id"].clone();
    assert_ne!(again, id);
    assert_eq!(reopened["transcript"][0]["text"], "earlier question");
    a.request(json!({"type":"session.send","session_id":again,"text":"more"}))
        .await
        .unwrap();
    a.events_until("turn_ended").await;
    let launches: Vec<String> = fs::read_to_string(dir.join("fake-claude.log"))
        .unwrap()
        .lines()
        .filter(|l| l.starts_with('['))
        // Chats, not the autotitle plugin's one-off calls.
        .filter(|l| l.contains("stream-json"))
        .map(str::to_string)
        .collect();
    assert_eq!(launches.len(), 2, "{launches:?}");
    assert!(launches[1].contains("--resume") && launches[1].contains(CHAT));
}

#[tokio::test]
async fn a_session_waiting_for_an_approval_is_kept_without_clients() {
    let server = idle_server();
    let dir = server.folder("chat", "approval_allow.jsonl");
    let mut a = server.client().await;
    let opened = a
        .request(json!({"type":"session.open","cwd":dir}))
        .await
        .unwrap();
    let id = opened["session"]["session_id"].clone();
    a.request(json!({"type":"session.send","session_id":id,"text":"write it"}))
        .await
        .unwrap();
    let events = a.events_until("approval_needed").await;
    let request_id = events.last().unwrap()["event"]["request_id"].clone();
    drop(a);

    tokio::time::sleep(Duration::from_millis(IDLE_MS * 4)).await;
    let mut b = server.client().await;
    assert!(session_ids(&mut b).await.contains(&id));

    // Once answered and finished, it goes like any other.
    b.request(json!({"type":"session.attach","session_id":id}))
        .await
        .unwrap();
    b.request(json!({"type":"session.approve","session_id":id,
                     "request_id":request_id,"decision":"allow"}))
        .await
        .unwrap();
    finish_turn(&mut b).await;
    b.request(json!({"type":"session.detach","session_id":id}))
        .await
        .unwrap();
    wait_gone(&mut b, &id).await;
}

// Idle sessions dropped together stop side by side: one slow `claude`
// after another held the opening lock (and Ctrl+R in every window) for
// the sum of their exits.
#[tokio::test]
async fn idle_sessions_dropped_together_stop_side_by_side() {
    const LINGER_MS: u64 = 800;
    let server = idle_server();
    let mut a = server.client().await;
    let mut dirs = Vec::new();
    for i in 0..4 {
        let dir = server.folder(&format!("chat{i}"), "text.jsonl");
        fs::write(dir.join("fake-claude.linger"), LINGER_MS.to_string()).unwrap();
        let opened = a
            .request(json!({"type":"session.open","cwd":dir}))
            .await
            .unwrap();
        let id = opened["session"]["session_id"].clone();
        a.request(json!({"type":"session.send","session_id":id,"text":"hi"}))
            .await
            .unwrap();
        finish_turn(&mut a).await;
        dirs.push(dir);
    }
    // All four go idle at once when the window goes.
    drop(a);
    let mut b = server.client().await;
    let deadline = Instant::now() + Duration::from_secs(10);
    while !session_ids(&mut b).await.is_empty() {
        assert!(Instant::now() < deadline, "the sessions were not dropped");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let gone = Instant::now();
    let exited = |dir: &Path| {
        fs::read_to_string(dir.join("fake-claude.log"))
            .unwrap_or_default()
            .contains("\"exit\"")
    };
    while !dirs.iter().all(|d| exited(d)) {
        assert!(Instant::now() < deadline, "a claude did not exit");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    // One after another would take four lingers.
    let took = gone.elapsed();
    assert!(
        took < Duration::from_millis(LINGER_MS * 3),
        "they stopped one after another: {took:?}"
    );
}
