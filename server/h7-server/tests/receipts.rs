//! Crash and restart with receipts: a message sent with a `send_id` is
//! sent at most once, even across a crash, and the reply says what became
//! of it (`accepted`, `queued`, `interrupted`, `unknown`). A thread whose
//! turn a crash cut short says so, and a message goes on with it. A change
//! across `threads.json` and `chats.json` that a crash cut short is
//! finished by the next server.

#![allow(clippy::expect_used, clippy::unwrap_used)]

mod support;

use std::fs;
use std::path::Path;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use support::{Client, Server, project_key};

/// The chat id `resume.jsonl` reports.
const CHAT: &str = "00000000-0000-0000-0000-000000000000";

/// Chat `id`, as Claude stores it for `dir`.
fn stored_chat(server: &Server, dir: &Path, id: &str) {
    let project = server.claude_dir().join("projects").join(project_key(dir));
    fs::create_dir_all(&project).unwrap();
    let user = json!({"type":"user","message":{"role":"user","content":"earlier question"},
                      "cwd":dir,"sessionId":id});
    let reply = json!({"type":"assistant","message":{"role":"assistant",
                       "content":[{"type":"text","text":"earlier answer"}]}});
    fs::write(
        project.join(format!("{id}.jsonl")),
        format!("{user}\n{reply}\n"),
    )
    .unwrap();
}

fn threads(server: &Server) -> String {
    fs::read_to_string(server.home.join("threads.json")).unwrap_or_default()
}

fn chats(server: &Server) -> Value {
    let text = fs::read_to_string(server.home.join("chats.json")).unwrap_or_default();
    serde_json::from_str(&text).unwrap_or(Value::Null)
}

/// The user messages fake-claude was given in `dir`, by every `claude`.
fn users(dir: &Path) -> Vec<String> {
    fs::read_to_string(dir.join("fake-claude.log"))
        .unwrap_or_default()
        .lines()
        .filter(|l| l.starts_with('{'))
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .filter(|v| v["type"] == "user")
        .map(|v| v["message"]["content"].to_string())
        .collect()
}

/// The chat launches fake-claude logged in `dir`.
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

async fn until(what: &str, done: impl Fn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !done() {
        assert!(Instant::now() < deadline, "{what}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

async fn send(client: &mut Client, session: &Value, text: &str, send_id: &str) -> Value {
    client
        .request(
            json!({"type":"session.send","session_id":session,"text":text,
                        "send_id":send_id}),
        )
        .await
        .unwrap()
}

#[tokio::test]
async fn a_send_id_is_sent_once_and_a_crash_mid_turn_says_interrupted() {
    let mut server = Server::start();
    let dir = server.folder("chat", "approval_allow.jsonl");
    let mut a = server.client().await;
    let opened = a
        .request(json!({"type":"session.open","cwd":dir}))
        .await
        .unwrap();
    let id = opened["session"]["session_id"].clone();
    let first = send(&mut a, &id, "write it", "w1-1").await;
    assert_eq!(first, json!({"send_id":"w1-1","state":"accepted"}));
    a.events_until("approval_needed").await;
    // The window sends it again (it did not see the reply, say): it is
    // not sent twice, and a message sent mid-turn waits in the queue.
    let again = send(&mut a, &id, "write it", "w1-1").await;
    assert_eq!(
        again,
        json!({"send_id":"w1-1","state":"accepted","duplicate":true})
    );
    let queued = send(&mut a, &id, "and test it", "w1-2").await;
    assert_eq!(queued["state"], "queued", "{queued}");
    assert_eq!(users(&dir).len(), 1, "{:?}", users(&dir));
    // An empty id is refused.
    let plain = a
        .request(json!({"type":"session.send","session_id":id,"text":"x","send_id":""}))
        .await;
    assert_eq!(plain.unwrap_err()["code"], "bad_request");

    let chat = sessions(&mut a).await[0]["chat_id"]
        .as_str()
        .unwrap()
        .to_string();
    stored_chat(&server, &dir, &chat);
    until("the receipts are kept", || {
        let kept = threads(&server);
        kept.contains("\"interrupted\": true") && kept.contains("w1-2")
    })
    .await;

    // The server dies mid-turn.
    server.kill();
    server.restart();
    let mut b = server.client().await;
    let again = listed(&mut b, &chat).await;
    let attached = b
        .request(json!({"type":"session.open","session_id":again["session_id"],"cwd":""}))
        .await
        .unwrap();
    let last = attached["transcript"].as_array().unwrap().last().unwrap();
    assert_eq!(last["kind"], "notice", "{attached}");
    assert!(
        last["text"].as_str().unwrap().contains("interrupted"),
        "{last}"
    );

    // Sent again to the next server: still not sent twice.
    let id = again["session_id"].clone();
    let cut = send(&mut b, &id, "write it", "w1-1").await;
    assert_eq!(
        cut,
        json!({"send_id":"w1-1","state":"interrupted","duplicate":true})
    );
    // The queued one never reached Claude, but the server cannot tell.
    let unsure = send(&mut b, &id, "and test it", "w1-2").await;
    assert_eq!(unsure["state"], "unknown", "{unsure}");
    assert_eq!(users(&dir).len(), 1, "{:?}", users(&dir));
    assert_eq!(launches(&dir).len(), 1, "{:?}", launches(&dir));

    // One message goes on with the chat.
    let went = send(&mut b, &id, "continue", "w2-1").await;
    assert_eq!(went["state"], "accepted", "{went}");
    b.events_until("user").await;
    until("claude gets the message", || users(&dir).len() >= 2).await;
    let launched = launches(&dir);
    assert_eq!(launched.len(), 2, "{launched:?}");
    assert!(launched[1].contains("--resume"), "{launched:?}");
    assert!(launched[1].contains(&chat), "{launched:?}");
    let sent = users(&dir);
    assert_eq!(sent.len(), 2, "{sent:?}");
    assert!(sent[1].contains("continue"), "{sent:?}");
}

// A crash between writing threads.json and chats.json lost a chat's name
// when Claude gave it a new id, and a fork's name and inherited meta.
#[tokio::test]
async fn a_change_a_crash_cut_short_is_finished_at_start() {
    const OLD: &str = "11111111-1111-1111-1111-111111111111";
    const FORK: &str = "22222222-2222-2222-2222-222222222222";
    let mut server = Server::start();
    let dir = server.folder("chat", "resume.jsonl");
    stored_chat(&server, &dir, CHAT);
    stored_chat(&server, &dir, OLD);
    stored_chat(&server, &dir, FORK);
    Client::connect(&server.endpoint).await.hello().await;
    server.kill();
    fs::write(
        server.home.join("chats.json"),
        json!({
            OLD: {"name": "my work", "pinned": true},
            CHAT: {"plugins": {"tagger": {"group": "work", "seen": 3, "__inherit": ["group"]}}},
        })
        .to_string(),
    )
    .unwrap();
    // The chat resumed as CHAT and a fork of it got FORK: threads.json
    // says so, chats.json does not follow yet.
    fs::write(
        server.home.join("threads.json"),
        json!({"epoch": 1, "threads": [
            {"id": "s1-1", "chat_id": CHAT, "cwd": dir, "aliases": [OLD],
             "settle": {"from": OLD}},
            {"id": "s1-2", "chat_id": FORK, "cwd": dir,
             "settle": {"from": CHAT, "fork": true, "name": "fork: my work"}},
        ]})
        .to_string(),
    )
    .unwrap();
    server.restart();
    let mut b = server.client().await;
    let moved = listed(&mut b, CHAT).await;
    assert_eq!(moved["name"], "my work", "{moved}");
    assert_eq!(moved["pinned"], true, "{moved}");
    let fork = listed(&mut b, FORK).await;
    assert_eq!(fork["name"], "fork: my work", "{fork}");
    let extras = chats(&server);
    assert!(extras.get(OLD).is_none(), "{extras}");
    assert_eq!(extras[FORK]["plugins"]["tagger"]["group"], "work");
    assert!(extras[FORK]["plugins"]["tagger"].get("seen").is_none());
    // Done: the next write leaves nothing to finish.
    until("the settle steps are cleared", || {
        let kept = threads(&server);
        kept.contains(FORK) && !kept.contains("settle")
    })
    .await;
}
