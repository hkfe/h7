//! Crash and restart with receipts: a message sent with a `send_id` is
//! sent at most once, even across a crash, and the reply says what became
//! of it (`accepted`, `queued`, `interrupted`, `unknown`, `withdrawn`). A
//! queued message keeps its id in the queue the server keeps. A thread whose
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

/// A server without the bundled autotitle plugin: its late answer to a
/// turn would rename the chats these tests check.
fn start() -> Server {
    start_with(&[])
}

fn start_with(env: &[(&str, &str)]) -> Server {
    Server::start_configured("[plugins]\ndisabled = [\"autotitle\"]\n", env)
}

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

/// A protocol-7 window: it reads the queue (`SessionInfo.queued`).
async fn window(server: &Server) -> Client {
    let mut client = Client::connect(&server.endpoint).await;
    client
        .hello_v7(json!({"kind":"tui","name":"h7-tui","version":"0.3.0",
                         "caps":[],"instance":"00000000000000b7"}))
        .await
        .unwrap();
    client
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
    let mut server = start();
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
    let chat = sessions(&mut a).await[0]["chat_id"]
        .as_str()
        .unwrap()
        .to_string();
    let queued = send(&mut a, &id, "and test it", "w1-2").await;
    assert_eq!(queued["state"], "queued", "{queued}");
    assert_eq!(users(&dir).len(), 1, "{:?}", users(&dir));
    // An empty id is refused.
    let plain = a
        .request(json!({"type":"session.send","session_id":id,"text":"x","send_id":""}))
        .await;
    assert_eq!(plain.unwrap_err()["code"], "bad_request");

    stored_chat(&server, &dir, &chat);
    // Kept before each reply: no wait before the crash.
    let kept = threads(&server);
    assert!(kept.contains("\"interrupted\": true"), "{kept}");
    assert!(kept.contains("w1-2"), "{kept}");

    // The server dies mid-turn, right after the window heard back.
    server.kill();
    server.restart();
    let mut b = window(&server).await;
    let again = listed(&mut b, &chat).await;
    assert_eq!(again["interrupted"], true, "{again}");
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
    // The queued one waits in the queue kept, its id with it (owner
    // rule: ids survive a restart): still `queued`, not sent twice.
    let waits = send(&mut b, &id, "and test it", "w1-2").await;
    assert_eq!(
        waits,
        json!({"send_id":"w1-2","state":"queued","duplicate":true})
    );
    assert_eq!(again["queued"].as_array().map(Vec::len), Some(1), "{again}");
    assert_eq!(users(&dir).len(), 1, "{:?}", users(&dir));
    assert_eq!(launches(&dir).len(), 1, "{:?}", launches(&dir));

    // A second restart, with no turn in between: it is still interrupted.
    tokio::time::sleep(Duration::from_millis(500)).await;
    server.kill();
    server.restart();
    let mut b = window(&server).await;
    let again = listed(&mut b, &chat).await;
    assert_eq!(again["interrupted"], true, "{again}");
    let attached = b
        .request(json!({"type":"session.open","session_id":again["session_id"],"cwd":""}))
        .await
        .unwrap();
    let last = attached["transcript"].as_array().unwrap().last().unwrap();
    assert!(
        last["text"].as_str().unwrap().contains("interrupted"),
        "{last}"
    );
    let id = again["session_id"].clone();
    let cut = send(&mut b, &id, "write it", "w1-1").await;
    assert_eq!(cut["state"], "interrupted", "{cut}");
    let waits = send(&mut b, &id, "and test it", "w1-2").await;
    assert_eq!(waits["state"], "queued", "{waits}");

    // Owner rule: withdrawn from the queue, its receipt says so, and it
    // is never sent.
    let item = again["queued"][0].clone();
    b.request(
        json!({"type":"session.queue","session_id":id,"item":item["id"],
                     "rev":item["rev"],"op":{"kind":"withdraw"}}),
    )
    .await
    .unwrap();
    let gone = send(&mut b, &id, "and test it", "w1-2").await;
    assert_eq!(
        gone,
        json!({"send_id":"w1-2","state":"withdrawn","duplicate":true})
    );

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
    assert!(!sent.iter().any(|s| s.contains("and test it")), "{sent:?}");
    // A turn ran: no longer interrupted.
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let now = listed(&mut b, &chat).await;
        if now.get("interrupted").is_none() {
            break;
        }
        assert!(Instant::now() < deadline, "{now}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

// A receipt that could not be kept was logged, and the message went all
// the same: after a crash, a retry sent it twice.
#[tokio::test]
async fn a_message_whose_receipt_cannot_be_kept_is_not_sent() {
    let server = start();
    let dir = server.folder("chat", "text.jsonl");
    let mut a = server.client().await;
    let opened = a
        .request(json!({"type":"session.open","cwd":dir}))
        .await
        .unwrap();
    let id = opened["session"]["session_id"].clone();
    // threads.json cannot be written over: a folder is in its place.
    let file = server.home.join("threads.json");
    let _ = fs::remove_file(&file);
    fs::create_dir(&file).unwrap();
    let refused = a
        .request(json!({"type":"session.send","session_id":id,"text":"hi","send_id":"k1"}))
        .await;
    assert!(refused.is_err(), "{refused:?}");
    assert!(users(&dir).is_empty(), "{:?}", users(&dir));
    // Kept again: the same id goes now, once.
    fs::remove_dir(&file).unwrap();
    let went = send(&mut a, &id, "hi", "k1").await;
    assert_eq!(went["state"], "accepted", "{went}");
    a.events_until("turn_ended").await;
    assert_eq!(users(&dir).len(), 1, "{:?}", users(&dir));
    assert!(threads(&server).contains("k1"));
}

// A new thread's first message had no receipt on disk until Claude named
// its chat: a crash before that lost the receipt and the thread.
#[tokio::test]
async fn a_new_thread_keeps_its_first_receipt_before_it_has_a_chat() {
    let mut server = start();
    let dir = server.folder("chat", "text.jsonl");
    // Claude never answers: the thread never gets a chat id.
    fs::write(dir.join("fake-claude.stall"), "").unwrap();
    let mut a = server.client().await;
    let opened = a
        .request(json!({"type":"session.open","cwd":dir}))
        .await
        .unwrap();
    let id = opened["session"]["session_id"].clone();
    let went = send(&mut a, &id, "hi", "n1").await;
    assert_eq!(went["state"], "accepted", "{went}");
    let kept = threads(&server);
    assert!(kept.contains("n1"), "{kept}");
    server.kill();
    server.restart();
    let mut b = server.client().await;
    // It has no chat to go on with: not interrupted, and "continue"
    // would start a blank chat. The window is asked for the message
    // again. Claude's stdin may have had it, so the same id is not sent
    // again (`unknown`): it goes again with a new one.
    let listed = sessions(&mut b).await;
    let thread = listed.iter().find(|s| s["session_id"] == id).unwrap();
    assert!(thread.get("interrupted").is_none(), "{thread}");
    first_message_asked_again(&mut b, &id).await;
    let again = send(&mut b, &id, "hi", "n1").await;
    assert_eq!(
        again,
        json!({"send_id":"n1","state":"unknown","duplicate":true})
    );
    let fresh = send(&mut b, &id, "hi", "n1-again").await;
    assert_eq!(fresh["state"], "accepted", "{fresh}");
}

/// The thread's transcript ends with a notice that asks for its first
/// message again.
async fn first_message_asked_again(client: &mut Client, id: &Value) {
    let attached = client
        .request(json!({"type":"session.open","session_id":id,"cwd":""}))
        .await
        .unwrap();
    let last = attached["transcript"].as_array().unwrap().last().unwrap();
    assert_eq!(last["kind"], "notice", "{attached}");
    assert!(
        last["text"].as_str().unwrap().contains("first message"),
        "{last}"
    );
}

// Claude named a new thread's chat, and the server kept that id before
// Claude wrote the chat: at restart, "Claude no longer has it" dropped the
// thread and its receipts.
#[tokio::test]
async fn a_first_chat_id_claude_never_wrote_keeps_the_thread() {
    let mut server = start();
    let dir = server.folder("chat", "text.jsonl");
    // Claude's chats can be listed: another one is stored.
    stored_chat(&server, &dir, CHAT);
    Client::connect(&server.endpoint).await.hello().await;
    server.kill();
    fs::write(
        server.home.join("threads.json"),
        json!({"epoch": 1, "threads": [
            {"id": "s1-4", "chat_id": "44444444-4444-4444-4444-444444444444",
             "cwd": dir, "interrupted": true,
             "sends": [{"id": "n2", "state": "interrupted"}]},
        ]})
        .to_string(),
    )
    .unwrap();
    server.restart();
    let mut b = server.client().await;
    let id = json!("s1-4");
    let listed = sessions(&mut b).await;
    let thread = listed.iter().find(|s| s["session_id"] == id);
    let thread = thread.unwrap_or_else(|| panic!("{listed:?}"));
    assert!(thread.get("interrupted").is_none(), "{thread}");
    first_message_asked_again(&mut b, &id).await;
    // The agent may have had it: the same id is not sent again.
    let again = send(&mut b, &id, "hi", "n2").await;
    assert_eq!(
        again,
        json!({"send_id":"n2","state":"unknown","duplicate":true})
    );
    let fresh = send(&mut b, &id, "hi", "n3").await;
    assert_eq!(fresh["state"], "accepted", "{fresh}");
    b.events_until("turn_ended").await;
    assert_eq!(users(&dir).len(), 1, "{:?}", users(&dir));
}

// A crash between writing threads.json and chats.json lost a chat's name
// when Claude gave it a new id, and a fork's name and inherited meta.
#[tokio::test]
async fn a_change_a_crash_cut_short_is_finished_at_start() {
    const OLD: &str = "11111111-1111-1111-1111-111111111111";
    const FORK: &str = "22222222-2222-2222-2222-222222222222";
    const RENAMED: &str = "33333333-3333-3333-3333-333333333333";
    const FIRST: &str = "55555555-5555-5555-5555-555555555555";
    const SECOND: &str = "66666666-6666-6666-6666-666666666666";
    const THIRD: &str = "77777777-7777-7777-7777-777777777777";
    let mut server = start();
    let dir = server.folder("chat", "resume.jsonl");
    stored_chat(&server, &dir, CHAT);
    stored_chat(&server, &dir, OLD);
    stored_chat(&server, &dir, FORK);
    stored_chat(&server, &dir, RENAMED);
    stored_chat(&server, &dir, THIRD);
    Client::connect(&server.endpoint).await.hello().await;
    server.kill();
    fs::write(
        server.home.join("chats.json"),
        json!({
            OLD: {"name": "my work", "pinned": true,
                  "plugins": {"tagger": {"group": "work", "seen": 3, "__inherit": ["group"]}}},
            RENAMED: {"name": "renamed since"},
            FIRST: {"name": "moved twice", "pinned": true},
        })
        .to_string(),
    )
    .unwrap();
    // The chat resumed as CHAT and a fork of it (made while it was OLD)
    // got FORK: threads.json says so, chats.json does not follow yet. No
    // thread holds OLD at start: the fork finds its parent by the ids kept
    // threads had. Another fork was renamed since it got its id.
    fs::write(
        server.home.join("threads.json"),
        json!({"epoch": 1, "threads": [
            {"id": "s1-1", "chat_id": CHAT, "cwd": dir, "aliases": [OLD],
             "settle": [{"from": OLD}]},
            {"id": "s1-2", "chat_id": FORK, "cwd": dir,
             "settle": [{"from": OLD, "fork": true, "name": "fork: my work"}]},
            {"id": "s1-3", "chat_id": RENAMED, "cwd": dir,
             "settle": [{"from": OLD, "fork": true, "name": "fork: my work"}]},
            // Resumed under a new id twice before chats.json followed:
            // both steps are done, in order.
            {"id": "s1-4", "chat_id": THIRD, "cwd": dir, "aliases": [FIRST, SECOND],
             "settle": [{"from": FIRST}, {"from": SECOND}]},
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
    let renamed = listed(&mut b, RENAMED).await;
    assert_eq!(renamed["name"], "renamed since", "{renamed}");
    let twice = listed(&mut b, THIRD).await;
    assert_eq!(twice["name"], "moved twice", "{twice}");
    assert_eq!(twice["pinned"], true, "{twice}");
    let extras = chats(&server);
    assert!(extras.get(OLD).is_none(), "{extras}");
    assert!(extras.get(FIRST).is_none(), "{extras}");
    assert!(extras.get(SECOND).is_none(), "{extras}");
    assert_eq!(extras[FORK]["plugins"]["tagger"]["group"], "work");
    assert!(extras[FORK]["plugins"]["tagger"].get("seen").is_none());
    // Done: the next write leaves nothing to finish.
    until("the settle steps are cleared", || {
        let kept = threads(&server);
        kept.contains(FORK) && !kept.contains("settle")
    })
    .await;
}

// A fork not started yet whose folder is on a drive not mounted now was
// opened at start, which needs the folder: it failed, and the next write
// dropped it for good.
#[cfg(windows)]
#[tokio::test]
async fn a_fork_on_a_drive_not_mounted_is_held_again() {
    // Every letter has a drive: nothing to test here.
    let Some(letter) = ('E'..='Z')
        .rev()
        .find(|l| fs::metadata(format!("{l}:\\")).is_err())
    else {
        return;
    };
    let mut server = start();
    let dir = std::path::PathBuf::from(format!("{letter}:\\h7-offline\\work"));
    stored_chat(&server, &dir, CHAT);
    Client::connect(&server.endpoint).await.hello().await;
    server.kill();
    fs::write(
        server.home.join("threads.json"),
        json!({"epoch": 1, "threads": [
            {"id": "s1-7", "cwd": dir, "fork": {"of": CHAT, "name": "later"}},
        ]})
        .to_string(),
    )
    .unwrap();
    for _ in 0..2 {
        server.restart();
        let mut b = server.client().await;
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let all = sessions(&mut b).await;
            if let Some(fork) = all.iter().find(|s| s["session_id"] == "s1-7") {
                assert_eq!(fork["name"], "later", "{fork}");
                break;
            }
            assert!(Instant::now() < deadline, "{all:?}");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        // Written again by this server before it stops.
        tokio::time::sleep(Duration::from_millis(500)).await;
        server.kill();
    }
}

// threads.json was written only a moment after the window heard a turn
// end, or a new chat id: a crash in between restarted it as interrupted,
// or lost what the window had seen.
#[tokio::test]
async fn a_turn_the_window_saw_end_is_kept_as_ended() {
    let server = start();
    let dir = server.folder("chat", "text.jsonl");
    let mut a = server.client().await;
    let opened = a
        .request(json!({"type":"session.open","cwd":dir}))
        .await
        .unwrap();
    let id = opened["session"]["session_id"].clone();
    let went = send(&mut a, &id, "hi", "e1").await;
    assert_eq!(went["state"], "accepted", "{went}");
    // The chat's id was kept before the window heard of it, too.
    let started = a.events_until("started").await;
    let chat = started.last().unwrap()["event"]["session_id"].clone();
    let chat = chat.as_str().unwrap().to_string();
    let kept = threads(&server);
    assert!(kept.contains(&chat), "{chat}: {kept}");
    a.events_until("turn_ended").await;
    // No wait: kept before the window heard it.
    let kept = threads(&server);
    assert!(kept.contains("e1"), "{kept}");
    assert!(!kept.contains("\"interrupted\""), "{kept}");
}

// A restart finished a step to a new chat id before it checked Claude had
// that chat: the name moved to a chat that was not there, and the thread
// was left blank (or dropped) while its old chat was still there.
#[tokio::test]
async fn a_new_id_claude_never_wrote_goes_back_to_the_chat_it_had() {
    const OLD: &str = "11111111-1111-1111-1111-111111111111";
    const UNWRITTEN: &str = "88888888-8888-8888-8888-888888888888";
    const NO_FORK: &str = "99999999-9999-9999-9999-999999999999";
    let mut server = start();
    let dir = server.folder("chat", "resume.jsonl");
    stored_chat(&server, &dir, OLD);
    Client::connect(&server.endpoint).await.hello().await;
    server.kill();
    fs::write(
        server.home.join("chats.json"),
        json!({OLD: {"name": "my work", "pinned": true}}).to_string(),
    )
    .unwrap();
    fs::write(
        server.home.join("threads.json"),
        json!({"epoch": 1, "threads": [
            {"id": "s1-1", "chat_id": UNWRITTEN, "cwd": dir, "aliases": [OLD],
             "interrupted": true, "sends": [{"id": "m1", "state": "accepted"}],
             "settle": [{"from": OLD}]},
            {"id": "s1-2", "chat_id": NO_FORK, "cwd": dir,
             "settle": [{"from": OLD, "fork": true, "name": "fork: my work"}]},
        ]})
        .to_string(),
    )
    .unwrap();
    server.restart();
    let mut b = server.client().await;
    // Back on the chat it had, with its name and pin.
    let back = listed(&mut b, OLD).await;
    assert_eq!(back["session_id"], "s1-1", "{back}");
    assert_eq!(back["name"], "my work", "{back}");
    assert_eq!(back["pinned"], true, "{back}");
    // The fork is a fork not started yet again, with its name.
    let all = sessions(&mut b).await;
    let fork = all.iter().find(|s| s["session_id"] == "s1-2");
    let fork = fork.unwrap_or_else(|| panic!("{all:?}"));
    assert_eq!(fork["name"], "fork: my work", "{fork}");
    assert!(fork.get("chat_id").is_none_or(Value::is_null), "{fork}");
    let extras = chats(&server);
    assert_eq!(extras[OLD]["name"], "my work", "{extras}");
    assert!(extras.get(UNWRITTEN).is_none(), "{extras}");
    assert!(extras.get(NO_FORK).is_none(), "{extras}");
}

// The notice that a crash cut a turn short was a published event: once
// the thread slept, it was gone, though Enter still sent "continue".
#[tokio::test]
async fn an_interrupted_thread_says_so_after_it_sleeps() {
    let mut server = start_with(&[("H7_IDLE_TIMEOUT_MS", "300")]);
    let dir = server.folder("chat", "resume.jsonl");
    stored_chat(&server, &dir, CHAT);
    Client::connect(&server.endpoint).await.hello().await;
    server.kill();
    fs::write(
        server.home.join("threads.json"),
        json!({"epoch": 1, "threads": [
            {"id": "s1-1", "chat_id": CHAT, "cwd": dir, "interrupted": true},
        ]})
        .to_string(),
    )
    .unwrap();
    server.restart();
    let mut b = server.client().await;
    listed(&mut b, CHAT).await;
    let says = |attached: &Value| {
        let last = attached["transcript"].as_array().unwrap().last().unwrap();
        last["kind"] == "notice" && last["text"].as_str().unwrap().contains("interrupted")
    };
    let open = json!({"type":"session.open","session_id":"s1-1","cwd":""});
    let attached = b.request(open.clone()).await.unwrap();
    assert!(says(&attached), "{attached}");
    b.request(json!({"type":"session.detach","session_id":"s1-1"}))
        .await
        .unwrap();
    let log = || fs::read_to_string(server.home.join("server.log")).unwrap_or_default();
    until("the thread sleeps", || {
        log().contains("session s1-1: idle, dormant")
    })
    .await;
    let attached = b.request(open).await.unwrap();
    assert!(says(&attached), "{attached}");
}

/// The texts of the notices in a transcript `session.open` returned.
fn notices(attached: &Value) -> Vec<String> {
    (attached["transcript"].as_array().unwrap().iter())
        .filter(|e| e["kind"] == "notice")
        .filter_map(|e| e["text"].as_str().map(str::to_string))
        .collect()
}

fn open(id: &str) -> Value {
    json!({"type":"session.open","session_id":id,"cwd":""})
}

// `accepted` was the reply once the message was queued for the writer,
// before it reached Claude's input: a crash then said "interrupted" for a
// message Claude never had.
#[tokio::test]
async fn a_message_not_written_yet_is_sending_and_unknown_after_a_crash() {
    let mut server = start();
    let dir = server.folder("chat", "text.jsonl");
    // Claude never reads its input: a message larger than a pipe holds
    // waits in the writer.
    fs::write(dir.join("fake-claude.stall"), "").unwrap();
    let mut a = server.client().await;
    let opened = a
        .request(json!({"type":"session.open","cwd":dir}))
        .await
        .unwrap();
    let id = opened["session"]["session_id"].clone();
    let big = "x".repeat(1024 * 1024);
    let went = send(&mut a, &id, &big, "big1").await;
    assert_eq!(went, json!({"send_id":"big1","state":"sending"}));
    let kept = threads(&server);
    assert!(kept.contains("big1"), "{kept}");
    assert!(!kept.contains("\"interrupted\""), "{kept}");
    server.kill();
    server.restart();
    let mut b = server.client().await;
    let again = send(&mut b, &id, &big, "big1").await;
    assert_eq!(
        again,
        json!({"send_id":"big1","state":"unknown","duplicate":true})
    );
}

// A step to a chat's new id was cleared once chats.json followed, before
// Claude wrote that chat: a crash then left the thread on a chat that is
// not there, and its name and pin with it.
#[tokio::test]
async fn a_move_done_before_claude_wrote_the_chat_is_taken_back_after_a_crash() {
    const OLD: &str = "11111111-1111-1111-1111-111111111111";
    let mut server = start();
    let dir = server.folder("chat", "resume.jsonl");
    // Claude writes no chat for the new id.
    fs::write(dir.join("fake-claude.no-store"), "").unwrap();
    stored_chat(&server, &dir, OLD);
    Client::connect(&server.endpoint).await.hello().await;
    server.kill();
    fs::write(
        server.home.join("chats.json"),
        json!({OLD: {"name": "my work", "pinned": true}}).to_string(),
    )
    .unwrap();
    fs::write(
        server.home.join("threads.json"),
        json!({"epoch": 1, "threads": [{"id": "s1-1", "chat_id": OLD, "cwd": dir}]}).to_string(),
    )
    .unwrap();
    server.restart();
    let mut b = server.client().await;
    listed(&mut b, OLD).await;
    // Claude resumes it as CHAT, and has not written CHAT yet: the name
    // follows it, and the step stays, done, until Claude does.
    let went = send(&mut b, &json!("s1-1"), "go on", "m1").await;
    assert_eq!(went["state"], "accepted", "{went}");
    until("the move is done and kept", || {
        let kept = threads(&server);
        kept.contains(CHAT) && kept.contains("\"done\": true")
    })
    .await;
    assert_eq!(chats(&server)[CHAT]["name"], "my work");
    server.kill();
    server.restart();
    let mut b = server.client().await;
    let back = listed(&mut b, OLD).await;
    assert_eq!(back["session_id"], "s1-1", "{back}");
    assert_eq!(back["name"], "my work", "{back}");
    assert_eq!(back["pinned"], true, "{back}");
    let extras = chats(&server);
    assert!(extras.get(CHAT).is_none(), "{extras}");
    // Once Claude writes the chat, the step is cleared.
    let went = send(&mut b, &json!("s1-1"), "go on", "m2").await;
    assert_eq!(went["state"], "accepted", "{went}");
    until("the move is done again", || {
        threads(&server).contains("\"done\": true")
    })
    .await;
    stored_chat(&server, &dir, CHAT);
    let deadline = Instant::now() + Duration::from_secs(20);
    while threads(&server).contains("settle") {
        assert!(Instant::now() < deadline, "{}", threads(&server));
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(chats(&server)[CHAT]["name"], "my work");
}

// Closing a thread dropped the steps of chats.json it still had to do: one
// that had failed (a file another program held) was never done.
#[tokio::test]
async fn a_closed_thread_still_finishes_its_steps() {
    const OLD: &str = "11111111-1111-1111-1111-111111111111";
    let mut server = start();
    let dir = server.folder("chat", "resume.jsonl");
    stored_chat(&server, &dir, CHAT);
    Client::connect(&server.endpoint).await.hello().await;
    server.kill();
    // chats.json cannot be read: the step fails.
    let file = server.home.join("chats.json");
    let _ = fs::remove_file(&file);
    fs::create_dir(&file).unwrap();
    fs::write(
        server.home.join("threads.json"),
        json!({"epoch": 1, "threads": [
            {"id": "s1-1", "chat_id": CHAT, "cwd": dir, "aliases": [OLD],
             "settle": [{"from": OLD}]},
        ]})
        .to_string(),
    )
    .unwrap();
    server.restart();
    let mut b = server.client().await;
    listed(&mut b, CHAT).await;
    // Each try that fails says so, and the next waits a few seconds. The
    // file is put right only just after one: one made while chats.json
    // is neither (no file, so nothing to move) would count as done.
    let tries = || {
        let log = fs::read_to_string(server.home.join("server.log")).unwrap_or_default();
        log.matches(&format!("{OLD} -> {CHAT}: ")).count()
    };
    // The held thread's own try again, then the closed thread's.
    until("the held thread tries again", || tries() >= 2).await;
    let before = tries();
    b.request(json!({"type":"session.close","session_id":"s1-1"}))
        .await
        .unwrap();
    until("the closed thread tries", || tries() > before).await;
    fs::remove_dir(&file).unwrap();
    fs::write(&file, json!({OLD: {"name": "my work"}}).to_string()).unwrap();
    let deadline = Instant::now() + Duration::from_secs(20);
    while chats(&server)
        .get(CHAT)
        .is_none_or(|c| c["name"] != "my work")
    {
        assert!(Instant::now() < deadline, "{}", chats(&server));
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(chats(&server).get(OLD).is_none(), "{}", chats(&server));
}

// Only threads with receipts were kept as a turn started: a message sent
// without a send_id (a plugin's, say) waited for the next write, and a
// crash in between lost that its turn was cut short. It is kept by the
// news thread, a moment later: its events never wait for a write.
#[tokio::test]
async fn a_turn_without_a_send_id_is_kept_as_it_starts() {
    let server = start();
    let dir = server.folder("chat", "text.jsonl");
    let mut a = server.client().await;
    let opened = a
        .request(json!({"type":"session.open","cwd":dir}))
        .await
        .unwrap();
    let id = opened["session"]["session_id"].clone();
    let plain = |text: &str| json!({"type":"session.send","session_id":id,"text":text});
    a.request(plain("one")).await.unwrap();
    a.events_until("turn_ended").await;
    a.request(plain("two")).await.unwrap();
    a.events_until("user").await;
    until("the turn is kept as it starts", || {
        threads(&server).contains("\"interrupted\": true")
    })
    .await;
}

// A restart's warning (messages that may not have reached Claude) was a
// published event: the next restart, which found those receipts settled,
// said nothing, though no window had seen it. A thread with no chat said
// "send it again" after every restart, though it was seen.
#[tokio::test]
async fn a_restart_warning_stays_until_a_window_sees_it() {
    let mut server = start();
    let dir = server.folder("chat", "resume.jsonl");
    stored_chat(&server, &dir, CHAT);
    Client::connect(&server.endpoint).await.hello().await;
    server.kill();
    fs::write(
        server.home.join("threads.json"),
        json!({"epoch": 1, "threads": [
            {"id": "s1-1", "chat_id": CHAT, "cwd": dir, "interrupted": true,
             "sends": [{"id": "w1", "state": "interrupted"},
                       {"id": "w2", "state": "queued"}]},
            {"id": "s1-2", "cwd": dir, "sends": [{"id": "n1", "state": "sending"}]},
        ]})
        .to_string(),
    )
    .unwrap();
    server.restart();
    let mut b = server.client().await;
    listed(&mut b, CHAT).await;
    // No window opened either thread: both warnings are kept.
    until("the warnings are kept", || {
        threads(&server).matches("\"warning\"").count() == 2
    })
    .await;
    server.kill();
    server.restart();
    let mut b = server.client().await;
    listed(&mut b, CHAT).await;
    let seen = notices(&b.request(open("s1-1")).await.unwrap());
    let unsure = |t: &String| t.contains("may not have reached Claude");
    let cut = |t: &String| t.contains("interrupted");
    assert_eq!(seen.iter().filter(|t| unsure(t)).count(), 1, "{seen:?}");
    assert!(seen.iter().any(cut), "{seen:?}");
    let lost = notices(&b.request(open("s1-2")).await.unwrap());
    let again = |t: &String| t.contains("first message");
    assert_eq!(lost.iter().filter(|t| again(t)).count(), 1, "{lost:?}");
    // Seen: the next server does not say it again. Still interrupted.
    until("the warnings are dropped", || {
        !threads(&server).contains("\"warning\"")
    })
    .await;
    server.kill();
    server.restart();
    let mut b = server.client().await;
    listed(&mut b, CHAT).await;
    let seen = notices(&b.request(open("s1-1")).await.unwrap());
    assert!(!seen.iter().any(unsure), "{seen:?}");
    assert!(seen.iter().any(cut), "{seen:?}");
    let lost = notices(&b.request(open("s1-2")).await.unwrap());
    assert!(!lost.iter().any(again), "{lost:?}");
}

// A thread a restart left with no chat, whose receipts were all settled,
// was never closed as idle: it stayed, and said "send it again" after
// every restart.
#[tokio::test]
async fn a_thread_with_no_chat_and_nothing_on_its_way_is_swept() {
    let mut server = start_with(&[("H7_IDLE_TIMEOUT_MS", "300")]);
    let dir = server.folder("chat", "text.jsonl");
    Client::connect(&server.endpoint).await.hello().await;
    server.kill();
    fs::write(
        server.home.join("threads.json"),
        json!({"epoch": 1, "threads": [
            {"id": "s1-2", "cwd": dir, "sends": [{"id": "n1", "state": "unknown"}]},
        ]})
        .to_string(),
    )
    .unwrap();
    server.restart();
    let _b = server.client().await;
    let log = || fs::read_to_string(server.home.join("server.log")).unwrap_or_default();
    until("the thread is swept", || {
        log().contains("session s1-2: idle and empty, closed")
    })
    .await;
}

// R5 round 5: a move chats.json did, which threads.json did not mark done
// before a crash, was taken back without moving the name back: the name
// and pin stayed on the id Claude never wrote.
#[tokio::test]
async fn a_move_not_marked_done_is_moved_back_when_taken_back() {
    const OLD: &str = "11111111-1111-1111-1111-111111111111";
    let mut server = start();
    let dir = server.folder("chat", "resume.jsonl");
    stored_chat(&server, &dir, OLD);
    Client::connect(&server.endpoint).await.hello().await;
    server.kill();
    fs::write(
        server.home.join("chats.json"),
        json!({CHAT: {"name": "my work", "pinned": true}}).to_string(),
    )
    .unwrap();
    fs::write(
        server.home.join("threads.json"),
        json!({"epoch": 1, "threads": [
            {"id": "s1-1", "chat_id": CHAT, "cwd": dir, "aliases": [OLD],
             "settle": [{"from": OLD}]},
        ]})
        .to_string(),
    )
    .unwrap();
    server.restart();
    let mut b = server.client().await;
    let back = listed(&mut b, OLD).await;
    assert_eq!(back["name"], "my work", "{back}");
    assert_eq!(back["pinned"], true, "{back}");
    assert!(chats(&server).get(CHAT).is_none(), "{}", chats(&server));
}

// R5 round 5: when Claude's chats could not be listed, a step done before
// the crash was dropped all the same: the next start could not take the
// chat back to the id Claude wrote.
#[tokio::test]
async fn a_done_step_stays_while_claudes_chats_cannot_be_listed() {
    const OLD: &str = "11111111-1111-1111-1111-111111111111";
    let mut server = start();
    let dir = server.folder("chat", "resume.jsonl");
    stored_chat(&server, &dir, OLD);
    Client::connect(&server.endpoint).await.hello().await;
    server.kill();
    fs::write(
        server.home.join("chats.json"),
        json!({CHAT: {"name": "my work"}}).to_string(),
    )
    .unwrap();
    fs::write(
        server.home.join("threads.json"),
        json!({"epoch": 1, "threads": [
            {"id": "s1-1", "chat_id": CHAT, "cwd": dir, "aliases": [OLD],
             "settle": [{"from": OLD, "done": true}]},
        ]})
        .to_string(),
    )
    .unwrap();
    let projects = server.claude_dir().join("projects");
    let away = server.claude_dir().join("projects.away");
    fs::rename(&projects, &away).unwrap();
    server.restart();
    let _b = server.client().await;
    // Written by this server (the start's write has no mode).
    until("the threads are written", || {
        threads(&server).contains("\"mode\"")
    })
    .await;
    let kept = threads(&server);
    assert!(kept.contains("\"done\": true"), "{kept}");
    server.kill();
    fs::rename(&away, &projects).unwrap();
    server.restart();
    let mut b = server.client().await;
    let back = listed(&mut b, OLD).await;
    assert_eq!(back["session_id"], "s1-1", "{back}");
    assert_eq!(back["name"], "my work", "{back}");
}

// R5 round 5: the steps of a closed thread were only in memory: a restart
// before they were done lost them, and the name stayed on the old id.
#[tokio::test]
async fn a_closed_threads_steps_are_finished_by_the_next_server() {
    const OLD: &str = "11111111-1111-1111-1111-111111111111";
    let mut server = start();
    let dir = server.folder("chat", "resume.jsonl");
    stored_chat(&server, &dir, CHAT);
    Client::connect(&server.endpoint).await.hello().await;
    server.kill();
    // chats.json cannot be read: the step fails.
    let file = server.home.join("chats.json");
    let _ = fs::remove_file(&file);
    fs::create_dir(&file).unwrap();
    fs::write(
        server.home.join("threads.json"),
        json!({"epoch": 1, "threads": [
            {"id": "s1-1", "chat_id": CHAT, "cwd": dir, "aliases": [OLD],
             "settle": [{"from": OLD}]},
        ]})
        .to_string(),
    )
    .unwrap();
    server.restart();
    let mut b = server.client().await;
    listed(&mut b, CHAT).await;
    b.request(json!({"type":"session.close","session_id":"s1-1"}))
        .await
        .unwrap();
    until("the closed chat's step is kept", || {
        let kept = threads(&server);
        kept.contains("\"closed\"") && !kept.contains("s1-1")
    })
    .await;
    server.kill();
    fs::remove_dir(&file).unwrap();
    fs::write(&file, json!({OLD: {"name": "my work"}}).to_string()).unwrap();
    server.restart();
    let _b = server.client().await;
    until("the step is done at start", || {
        chats(&server)
            .get(CHAT)
            .is_some_and(|c| c["name"] == "my work")
    })
    .await;
    until("and no longer kept", || {
        !threads(&server).contains("\"closed\"")
    })
    .await;
}

// R5 round 5: a message sent to a thread a crash had cut short cleared
// that before Claude had it: a crash before it was written lost the
// one-key "continue".
#[tokio::test]
async fn a_message_not_written_yet_leaves_a_cut_turn_interrupted() {
    let mut server = start();
    let dir = server.folder("chat", "resume.jsonl");
    stored_chat(&server, &dir, CHAT);
    Client::connect(&server.endpoint).await.hello().await;
    server.kill();
    fs::write(
        server.home.join("threads.json"),
        json!({"epoch": 1, "threads": [
            {"id": "s1-1", "chat_id": CHAT, "cwd": dir, "interrupted": true},
        ]})
        .to_string(),
    )
    .unwrap();
    // Claude never reads its input: a message larger than a pipe holds
    // waits in the writer.
    fs::write(dir.join("fake-claude.stall"), "").unwrap();
    server.restart();
    let mut b = server.client().await;
    listed(&mut b, CHAT).await;
    let big = "x".repeat(1024 * 1024);
    let went = send(&mut b, &json!("s1-1"), &big, "big1").await;
    assert_eq!(went["state"], "sending", "{went}");
    until("the receipt is kept", || threads(&server).contains("big1")).await;
    let kept = threads(&server);
    assert!(kept.contains("\"interrupted\": true"), "{kept}");
    server.kill();
    server.restart();
    let mut b = server.client().await;
    let back = listed(&mut b, CHAT).await;
    assert_eq!(back["interrupted"], true, "{back}");
}

// R5 round 5: a qa or debug client that opened a thread took the
// restart's warning as seen, and no window ever showed it.
#[tokio::test]
async fn only_a_window_sees_a_restart_warning() {
    let mut server = start();
    let dir = server.folder("chat", "resume.jsonl");
    stored_chat(&server, &dir, CHAT);
    Client::connect(&server.endpoint).await.hello().await;
    server.kill();
    fs::write(
        server.home.join("threads.json"),
        json!({"epoch": 1, "threads": [
            {"id": "s1-1", "chat_id": CHAT, "cwd": dir,
             "sends": [{"id": "w2", "state": "queued"}]},
        ]})
        .to_string(),
    )
    .unwrap();
    server.restart();
    let mut qa = Client::connect(&server.endpoint).await;
    qa.hello_v7(json!({"kind":"qa","name":"h7-qa","version":"0.3.0",
                       "caps":[],"instance":"0123456789abcdef"}))
        .await
        .unwrap();
    listed(&mut qa, CHAT).await;
    until("the warning is kept", || {
        threads(&server).contains("\"warning\"")
    })
    .await;
    qa.request(open("s1-1")).await.unwrap();
    tokio::time::sleep(Duration::from_millis(500)).await;
    let kept = threads(&server);
    assert!(kept.contains("\"warning\""), "{kept}");
    let mut window = server.client().await;
    window.request(open("s1-1")).await.unwrap();
    until("the warning is dropped", || {
        !threads(&server).contains("\"warning\"")
    })
    .await;
}

// R5 round 6: closing a thread kept only the steps not done yet. A move
// done before Claude wrote the chat it went to was dropped: a crash then
// left the name and pin on an id no chat has.
#[tokio::test]
async fn a_closed_threads_move_done_before_claude_wrote_the_chat_is_taken_back() {
    const OLD: &str = "11111111-1111-1111-1111-111111111111";
    let mut server = start();
    let dir = server.folder("chat", "resume.jsonl");
    // Claude writes no chat for the new id.
    fs::write(dir.join("fake-claude.no-store"), "").unwrap();
    stored_chat(&server, &dir, OLD);
    Client::connect(&server.endpoint).await.hello().await;
    server.kill();
    fs::write(
        server.home.join("chats.json"),
        json!({OLD: {"name": "my work", "pinned": true}}).to_string(),
    )
    .unwrap();
    fs::write(
        server.home.join("threads.json"),
        json!({"epoch": 1, "threads": [{"id": "s1-1", "chat_id": OLD, "cwd": dir}]}).to_string(),
    )
    .unwrap();
    server.restart();
    let mut b = server.client().await;
    listed(&mut b, OLD).await;
    let went = send(&mut b, &json!("s1-1"), "go on", "m1").await;
    assert_eq!(went["state"], "accepted", "{went}");
    until("the move is done and kept", || {
        let kept = threads(&server);
        kept.contains(CHAT) && kept.contains("\"done\": true")
    })
    .await;
    b.request(json!({"type":"session.close","session_id":"s1-1"}))
        .await
        .unwrap();
    until("the closed chat's done step is kept", || {
        let kept = threads(&server);
        kept.contains("\"closed\"") && kept.contains("\"done\": true") && !kept.contains("s1-1")
    })
    .await;
    server.kill();
    server.restart();
    let _b = server.client().await;
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let extras = chats(&server);
        if extras.get(CHAT).is_none() && extras[OLD]["name"] == "my work" {
            break;
        }
        assert!(Instant::now() < deadline, "the name goes back: {extras}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(chats(&server)[OLD]["pinned"], true);
}

// R5 round 6: a closed chat's move kept no alias: a fork of it made while
// it had its old id inherited from that id, which the move had emptied.
#[tokio::test]
async fn a_fork_of_a_closed_chat_that_moved_inherits_from_its_new_id() {
    const OLD: &str = "11111111-1111-1111-1111-111111111111";
    const FORK: &str = "22222222-2222-2222-2222-222222222222";
    let mut server = start();
    let dir = server.folder("chat", "resume.jsonl");
    stored_chat(&server, &dir, CHAT);
    stored_chat(&server, &dir, OLD);
    stored_chat(&server, &dir, FORK);
    Client::connect(&server.endpoint).await.hello().await;
    server.kill();
    fs::write(
        server.home.join("chats.json"),
        json!({OLD: {"name": "my work",
                     "plugins": {"tagger": {"group": "work", "__inherit": ["group"]}}}})
        .to_string(),
    )
    .unwrap();
    fs::write(
        server.home.join("threads.json"),
        json!({"epoch": 1,
               "threads": [
                   {"id": "s1-2", "chat_id": FORK, "cwd": dir,
                    "settle": [{"from": OLD, "fork": true, "name": "fork: my work"}]},
               ],
               "closed": [{"chat_id": CHAT, "settle": [{"from": OLD}]}]})
        .to_string(),
    )
    .unwrap();
    server.restart();
    let mut b = server.client().await;
    let fork = listed(&mut b, FORK).await;
    assert_eq!(fork["name"], "fork: my work", "{fork}");
    let extras = chats(&server);
    assert_eq!(extras[CHAT]["name"], "my work", "{extras}");
    assert_eq!(
        extras[FORK]["plugins"]["tagger"]["group"], "work",
        "{extras}"
    );
}

// R5 round 6: `interrupted` was cleared only when a read of the status saw
// the next turn run with its message written: a turn that started and
// ended between two reads left the thread interrupted for good.
#[tokio::test]
async fn a_turn_that_ends_clears_a_cut_turn() {
    let mut server = start();
    let dir = server.folder("chat", "resume.jsonl");
    stored_chat(&server, &dir, CHAT);
    Client::connect(&server.endpoint).await.hello().await;
    server.kill();
    fs::write(
        server.home.join("threads.json"),
        json!({"epoch": 1, "threads": [
            {"id": "s1-1", "chat_id": CHAT, "cwd": dir, "interrupted": true},
        ]})
        .to_string(),
    )
    .unwrap();
    server.restart();
    let mut b = server.client().await;
    listed(&mut b, CHAT).await;
    b.request(open("s1-1")).await.unwrap();
    b.request(json!({"type":"session.send","session_id":"s1-1","text":"go on"}))
        .await
        .unwrap();
    b.events_until("turn_ended").await;
    until("the cut turn is no longer kept", || {
        !threads(&server).contains("\"interrupted\": true")
    })
    .await;
    let back = listed(&mut b, CHAT).await;
    assert_ne!(back["interrupted"], true, "{back}");
}
