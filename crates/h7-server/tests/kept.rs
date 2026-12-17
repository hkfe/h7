//! Threads outlive the server: the next one holds every thread that had a
//! chat again, dormant, as it was (rules too), and starts its `claude`
//! with `--resume` only when a message needs it. Closed threads are
//! forgotten.

#![allow(clippy::expect_used, clippy::unwrap_used)]

mod support;

use std::fs;
use std::path::Path;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use support::{Client, Server, project_key};

/// The chat id `resume.jsonl` reports.
const CHAT: &str = "00000000-0000-0000-0000-000000000000";

/// A chat Claude has stored for `dir`.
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

/// The chat launches fake-claude logged in `dir` (not one-off calls).
fn launches(dir: &Path) -> Vec<String> {
    fs::read_to_string(dir.join("fake-claude.log"))
        .unwrap_or_default()
        .lines()
        .filter(|l| l.starts_with('[') && l.contains("stream-json"))
        .map(str::to_string)
        .collect()
}

async fn sessions(client: &mut Client) -> Vec<Value> {
    let listed = client
        .request(json!({"type":"sessions.list"}))
        .await
        .unwrap();
    listed["sessions"].as_array().unwrap().clone()
}

/// Waits for the server to list a session for chat `chat`.
async fn listed(client: &mut Client, chat: &str) -> Value {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if let Some(found) = (sessions(client).await.into_iter()).find(|s| s["chat_id"] == chat) {
            return found;
        }
        assert!(Instant::now() < deadline, "chat {chat} is not held again");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// Stops the server as `h7 stop` does, and starts it again.
async fn stop_and_start(server: &mut Server, client: &mut Client) {
    client.request(json!({"type":"server.stop"})).await.unwrap();
    server.wait_exit();
    server.restart();
}

#[tokio::test]
async fn a_thread_is_held_again_after_a_restart_and_resumes() {
    let mut server = Server::start();
    let dir = server.folder("chat", "resume.jsonl");
    stored_chat(&server, &dir);
    let mut a = server.client().await;
    let opened = a
        .request(json!({"type":"session.open","chat_id":CHAT,"cwd":dir}))
        .await
        .unwrap();
    let id = opened["session"]["session_id"].clone();
    a.request(json!({"type":"session.set_model","session_id":id,"model":"haiku"}))
        .await
        .unwrap();
    a.request(json!({"type":"session.set_mode","session_id":id,"mode":"plan"}))
        .await
        .unwrap();
    // A thread nobody wrote in has no chat: it is not kept.
    a.request(json!({"type":"session.open","cwd":dir}))
        .await
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    while !fs::read_to_string(server.home.join("threads.json"))
        .unwrap_or_default()
        .contains("\"plan\"")
    {
        assert!(Instant::now() < deadline, "the thread was not kept");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    stop_and_start(&mut server, &mut a).await;
    let mut b = server.client().await;
    let again = listed(&mut b, CHAT).await;
    assert_eq!(again["dormant"], true);
    assert_eq!(again["model"], "haiku");
    assert_eq!(again["mode"], "plan");
    assert_eq!(again["title"], "earlier question");
    assert_eq!(sessions(&mut b).await.len(), 1, "only the chat is held");
    // Held, not started: no `claude` until a message.
    assert!(launches(&dir).is_empty(), "{:?}", launches(&dir));

    let attached = b
        .request(json!({"type":"session.attach","session_id":again["session_id"]}))
        .await
        .unwrap();
    assert_eq!(attached["transcript"][0]["text"], "earlier question");
    assert_ne!(attached["session"]["dormant"], true);
    b.request(json!({"type":"session.send","session_id":again["session_id"],"text":"more"}))
        .await
        .unwrap();
    b.events_until("turn_ended").await;
    let launched = launches(&dir);
    assert_eq!(launched.len(), 1, "{launched:?}");
    for arg in [
        "--resume",
        CHAT,
        "--model",
        "haiku",
        "--permission-mode",
        "plan",
    ] {
        assert!(launched[0].contains(arg), "{arg}: {launched:?}");
    }

    // After a crash too.
    drop(b);
    server.restart();
    let mut c = server.client().await;
    listed(&mut c, CHAT).await;
}

#[tokio::test]
async fn a_closed_thread_is_forgotten() {
    let mut server = Server::start();
    let dir = server.folder("chat", "resume.jsonl");
    stored_chat(&server, &dir);
    let mut a = server.client().await;
    let opened = a
        .request(json!({"type":"session.open","chat_id":CHAT,"cwd":dir}))
        .await
        .unwrap();
    let id = opened["session"]["session_id"].clone();
    let deadline = Instant::now() + Duration::from_secs(10);
    while !fs::read_to_string(server.home.join("threads.json"))
        .unwrap_or_default()
        .contains(CHAT)
    {
        assert!(Instant::now() < deadline, "the thread was not kept");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let closed = a
        .request(json!({"type":"session.close","session_id":id}))
        .await
        .unwrap();
    assert_eq!(closed["closed"], true);
    assert!(
        !fs::read_to_string(server.home.join("threads.json"))
            .unwrap()
            .contains(CHAT)
    );

    stop_and_start(&mut server, &mut a).await;
    let mut b = server.client().await;
    // Give a reopening server time to list it, were it kept.
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(sessions(&mut b).await.is_empty());
}

#[tokio::test]
async fn rules_survive_a_restart() {
    let mut server = Server::start();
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
    // Yes, and don't ask again.
    a.request(json!({"type":"session.approve","session_id":id,
                     "request_id":request_id,"decision":"always"}))
        .await
        .unwrap();
    a.events_until("turn_ended").await;
    let chat = a.request(json!({"type":"sessions.list"})).await.unwrap()["sessions"][0]["chat_id"]
        .as_str()
        .unwrap()
        .to_string();
    let deadline = Instant::now() + Duration::from_secs(10);
    while !fs::read_to_string(server.home.join("threads.json"))
        .unwrap_or_default()
        .contains("Write")
    {
        assert!(Instant::now() < deadline, "the rule was not kept");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    stop_and_start(&mut server, &mut a).await;
    let mut b = server.client().await;
    let again = listed(&mut b, &chat).await;
    let id = again["session_id"].clone();
    b.request(json!({"type":"session.attach","session_id":id}))
        .await
        .unwrap();
    b.request(json!({"type":"session.send","session_id":id,"text":"write it again"}))
        .await
        .unwrap();
    // The same Write is allowed by the rule: nobody is asked.
    let events = b.events_until("turn_ended").await;
    assert!(
        !events
            .iter()
            .any(|e| e["event"]["kind"] == "approval_needed"),
        "{events:?}"
    );
    let log = fs::read_to_string(dir.join("fake-claude.log")).unwrap();
    assert_eq!(log.matches("\"behavior\":\"allow\"").count(), 2, "{log}");
}
