//! A `claude` that misbehaves mid-turn (fake-claude's chaos script): it
//! dies, it dies holding an approval, it writes half a line, it writes a
//! line that is not JSON. Every window is told once, nothing hangs, and
//! the next message starts a new process that resumes the chat.

#![allow(clippy::expect_used, clippy::unwrap_used)]

mod support;

use std::fs;
use std::path::Path;

use serde_json::{Value, json};
use support::{Client, Server};

/// The chat launches fake-claude logged in `dir` (not one-off calls).
fn launches(dir: &Path) -> Vec<String> {
    fs::read_to_string(dir.join("fake-claude.log"))
        .unwrap_or_default()
        .lines()
        .filter(|l| l.starts_with('[') && l.contains("stream-json"))
        .map(str::to_string)
        .collect()
}

/// The argument lists of the chat launches.
fn launch_args(dir: &Path) -> Vec<Vec<String>> {
    (launches(dir).iter())
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}

/// The chat id the fixture's `init` line gives.
fn chat_of(dir: &Path) -> String {
    let script = fs::read_to_string(dir.join("fake-claude.jsonl")).unwrap();
    let init: Value = serde_json::from_str(script.lines().next().unwrap()).unwrap();
    init["session_id"].as_str().unwrap().to_string()
}

/// The first launch is new; the second resumes the first's chat.
fn second_launch_resumes(dir: &Path) {
    let launched = launch_args(dir);
    assert_eq!(launched.len(), 2, "{launched:?}");
    assert!(!launched[0].iter().any(|a| a == "--resume"), "{launched:?}");
    let chat = chat_of(dir);
    assert!(
        launched[1]
            .windows(2)
            .any(|w| w[0] == "--resume" && w[1] == chat),
        "{launched:?}"
    );
}

fn chaos(dir: &Path, script: Value) {
    fs::write(dir.join("fake-claude.chaos.json"), script.to_string()).unwrap();
}

fn calm(dir: &Path) {
    fs::remove_file(dir.join("fake-claude.chaos.json")).unwrap();
}

async fn open(client: &mut Client, dir: &Path) -> Value {
    let opened = client
        .request(json!({"type":"session.open","cwd":dir}))
        .await
        .unwrap();
    opened["session"]["session_id"].clone()
}

async fn attach(client: &mut Client, id: &Value) {
    client
        .request(json!({"type":"session.open","session_id":id,"cwd":""}))
        .await
        .unwrap();
}

async fn send(client: &mut Client, id: &Value, text: &str) {
    client
        .request(json!({"type":"session.send","session_id":id,"text":text}))
        .await
        .unwrap();
}

fn kinds(events: &[Value]) -> Vec<&str> {
    (events.iter())
        .filter_map(|e| e["event"]["kind"].as_str())
        .collect()
}

/// The notices among `events` whose text has `part`.
fn notices<'a>(events: &'a [Value], part: &str) -> Vec<&'a str> {
    (events.iter())
        .filter(|e| e["event"]["kind"] == "notice")
        .filter_map(|e| e["event"]["text"].as_str())
        .filter(|t| t.contains(part))
        .collect()
}

/// After a death the next message starts a new `claude`, resuming the
/// chat, and its turn ends.
async fn next_message_resumes(client: &mut Client, id: &Value, dir: &Path) {
    calm(dir);
    send(client, id, "again").await;
    let events = client.events_until("turn_ended").await;
    assert!(!kinds(&events).contains(&"ended"), "{events:?}");
    second_launch_resumes(dir);
}

// Case 3: claude aborts mid-turn. Both windows hear `ended` with the
// reason; the next message starts a new process with --resume.
#[tokio::test]
async fn claude_dying_mid_turn_is_told_to_every_window_and_resumed() {
    let server = Server::start();
    let dir = server.folder("chat", "tool.jsonl");
    chaos(&dir, json!({"abort_after_lines": 2}));
    let mut a = server.client().await;
    let mut b = server.client().await;
    let id = open(&mut a, &dir).await;
    attach(&mut b, &id).await;
    send(&mut a, &id, "go").await;
    for window in [&mut a, &mut b] {
        let events = window.events_until("ended").await;
        let ended = &events.last().unwrap()["event"];
        assert!(
            ended["reason"]
                .as_str()
                .unwrap()
                .starts_with("claude exited"),
            "{ended}"
        );
        assert!(!kinds(&events).contains(&"turn_ended"), "{events:?}");
    }
    next_message_resumes(&mut a, &id, &dir).await;
}

// Case 4: claude dies while its approval card is shown. The card goes
// (the session ended), an answer to it is refused without writing to the
// dead pipe, and the server goes on serving.
#[tokio::test]
async fn claude_dying_with_an_approval_shown_leaves_nothing_to_answer() {
    let server = Server::start();
    let dir = server.folder("chat", "approval_allow.jsonl");
    // Line 3 is the approval request: claude holds there until both
    // windows show the card, then dies.
    chaos(
        &dir,
        json!({"pause_after_lines": 3, "abort_after_lines": 3}),
    );
    let mut a = server.client().await;
    let mut b = server.client().await;
    let id = open(&mut a, &dir).await;
    attach(&mut b, &id).await;
    send(&mut a, &id, "create a file").await;
    let asked = a.events_until("approval_needed").await;
    let request = asked.last().unwrap()["event"]["request_id"].clone();
    let seen = b.events_until("approval_needed").await;
    assert_eq!(seen.last().unwrap()["event"]["request_id"], request);
    fs::write(dir.join("fake-claude.go"), "").unwrap();
    for window in [&mut a, &mut b] {
        let events = window.events_until("ended").await;
        assert!(!kinds(&events).contains(&"turn_ended"), "{events:?}");
    }
    // The card is gone with the session's claude: not open any more.
    let answered = a
        .request(json!({"type":"session.approve","session_id":id,
                        "request_id":request,"decision":"allow"}))
        .await
        .unwrap_err();
    assert_eq!(answered["code"], "not_found", "{answered}");
    let log = fs::read_to_string(dir.join("fake-claude.log")).unwrap();
    assert!(!log.contains("control_response"), "{log}");
    // The next message resumes in a new claude, which asks again: that
    // card is answered as usual.
    calm(&dir);
    send(&mut a, &id, "again").await;
    let asked = a.events_until("approval_needed").await;
    let again = asked.last().unwrap()["event"]["request_id"].clone();
    a.request(json!({"type":"session.approve","session_id":id,
                     "request_id":again,"decision":"allow"}))
        .await
        .unwrap();
    a.events_until("turn_ended").await;
    second_launch_resumes(&dir);
    // Only the new card was answered, allowed.
    let log = fs::read_to_string(dir.join("fake-claude.log")).unwrap();
    let answers: Vec<Value> = (log.lines())
        .filter(|l| l.contains("control_response"))
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(answers.len(), 1, "{log}");
    assert_eq!(answers[0]["response"]["request_id"], again, "{log}");
    assert_eq!(
        answers[0]["response"]["response"]["behavior"], "allow",
        "{log}"
    );
}

// Case 5: half a line, then death. One notice for the half line, the
// session ends, nothing waits for the rest of the line.
#[tokio::test]
async fn half_a_line_then_death_is_one_notice_and_no_hang() {
    let server = Server::start();
    let dir = server.folder("chat", "tool.jsonl");
    chaos(&dir, json!({"truncate_line": 3}));
    let mut a = server.client().await;
    let id = open(&mut a, &dir).await;
    send(&mut a, &id, "go").await;
    let events = a.events_until("ended").await;
    let skipped = notices(&events, "not JSON");
    assert_eq!(skipped.len(), 1, "{events:?}");
    next_message_resumes(&mut a, &id, &dir).await;
}

// Case 6: a line that is not JSON mid-stream. One notice for it, and the
// turn goes on to its end.
#[tokio::test]
async fn a_garbage_line_is_one_notice_and_the_turn_completes() {
    let server = Server::start();
    let dir = server.folder("chat", "tool.jsonl");
    chaos(&dir, json!({"garbage_after_lines": 2}));
    let mut a = server.client().await;
    let id = open(&mut a, &dir).await;
    send(&mut a, &id, "go").await;
    let events = a.events_until("turn_ended").await;
    let skipped = notices(&events, "not JSON");
    assert_eq!(skipped.len(), 1, "{events:?}");
    assert!(!kinds(&events).contains(&"ended"), "{events:?}");
    let launched = launches(&dir);
    assert_eq!(launched.len(), 1, "{launched:?}");
}
