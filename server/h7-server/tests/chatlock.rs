//! Different H7 homes sharing Claude's chats must take turns running them.

#![allow(clippy::unwrap_used)]

mod support;

use std::fs::{self, TryLockError};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use support::{Client, Server, project_key};

/// The id fake-claude gives both new and resumed chats in `resume.jsonl`.
const CHAT: &str = "00000000-0000-0000-0000-000000000000";

fn with_locks(locks: &Path) -> Server {
    Server::start_with(&[("H7_LOCK_DIR", locks.to_str().unwrap())])
}

async fn send(client: &mut Client, id: &Value) -> Result<Value, Value> {
    client
        .request(json!({"type":"session.send","session_id":id,"text":"hi"}))
        .await
}

/// A new chat, locked once the CLI reports its id, idle after a turn.
async fn running(server: &Server) -> (Client, Value, PathBuf) {
    let dir = server.folder("chat", "resume.jsonl");
    let mut client = server.client().await;
    let opened = client
        .request(json!({"type":"session.open","cwd":dir}))
        .await
        .unwrap();
    let id = opened["session"]["session_id"].clone();
    send(&mut client, &id).await.unwrap();
    client.events_until("turn_ended").await;
    (client, id, dir)
}

/// Opens the stored chat in another home. Its CLI will report `CHAT`,
/// even if this chat was stored under a different id.
async fn stored(server: &Server, chat: &str) -> (Client, Value, PathBuf) {
    let dir = server.folder("chat", "resume.jsonl");
    let project = server.claude_dir().join("projects").join(project_key(&dir));
    fs::create_dir_all(&project).unwrap();
    let user = json!({"type":"user","message":{"role":"user","content":"earlier question"},
                      "cwd":dir,"sessionId":chat});
    fs::write(project.join(format!("{chat}.jsonl")), format!("{user}\n")).unwrap();
    let mut client = server.client().await;
    let opened = client
        .request(json!({"type":"session.open","chat_id":chat,"cwd":dir}))
        .await
        .unwrap();
    (client, opened, dir)
}

#[tokio::test]
async fn two_homes_cannot_run_one_chat_at_once() {
    let locks = tempfile::tempdir().unwrap();
    let first = with_locks(locks.path());
    let second = with_locks(locks.path());
    let (mut a, id, _) = running(&first).await;
    let (mut b, opened, dir) = stored(&second, CHAT).await;
    let other = &opened["session"]["session_id"];
    let error = send(&mut b, other).await.unwrap_err();
    assert_eq!(error["code"], "busy");
    let home = first.home.display();
    let pid = first.pid();
    assert_eq!(
        error["message"],
        format!("this chat is open in another H7 (home {home}, pid {pid}); close it there first")
    );
    assert!(!dir.join("fake-claude.log").exists());
    a.request(json!({"type":"session.close","session_id":id}))
        .await
        .unwrap();
    send(&mut b, other).await.unwrap();
    b.events_until("turn_ended").await;
}

#[tokio::test]
async fn opening_a_held_chat_warns_but_reads() {
    let locks = tempfile::tempdir().unwrap();
    let first = with_locks(locks.path());
    let second = with_locks(locks.path());
    let _running = running(&first).await;
    let (mut b, opened, _) = stored(&second, CHAT).await;
    assert_eq!(opened["transcript"][0]["text"], "earlier question");
    // Nothing warned before the reply.
    assert!(b.queued().iter().all(|m| m["piece"]["kind"] != "notice"));
    let notice = loop {
        let next = b.next().await.unwrap();
        if next["piece"]["kind"] == "notice" {
            break next;
        }
    };
    assert_eq!(notice["session_id"], opened["session"]["session_id"]);
    assert_eq!(notice["piece"]["level"], "warn");
    let home = first.home.display();
    assert_eq!(
        notice["piece"]["text"],
        format!(
            "open in another H7 (home {home}): you can read it; sending waits until it is closed there"
        )
    );
}

#[tokio::test]
async fn the_lock_is_held_until_claude_is_reaped() {
    let locks = tempfile::tempdir().unwrap();
    let server = with_locks(locks.path());
    let (mut client, id, dir) = running(&server).await;
    fs::write(dir.join("fake-claude.linger"), "600").unwrap();
    let file = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(locks.path().join(format!("{CHAT}.lock")))
        .unwrap();
    assert!(matches!(file.try_lock(), Err(TryLockError::WouldBlock)));
    // The thread disappears before session.close waits for the CLI.
    let close = json!({"id":99,"type":"session.close","session_id":id});
    client.send_line(&format!("{close}\n")).await;
    client.events_until("ended").await;
    let deadline = Instant::now() + Duration::from_secs(10);
    while let Err(e) = file.try_lock() {
        assert!(matches!(e, TryLockError::WouldBlock), "{e}");
        assert!(Instant::now() < deadline, "the lock stayed held");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let log = fs::read_to_string(dir.join("fake-claude.log")).unwrap();
    assert!(log.contains("\"exit\""), "lock released before exit: {log}");
}

#[tokio::test]
async fn a_relaunch_keeps_both_ids_of_a_resumed_chat() {
    let locks = tempfile::tempdir().unwrap();
    let server = with_locks(locks.path());
    let (mut client, opened, dir) = stored(&server, "old-id").await;
    let id = &opened["session"]["session_id"];
    send(&mut client, id).await.unwrap();
    client.events_until("turn_ended").await;
    let owners = || {
        ["old-id", CHAT].map(|chat| {
            let file = fs::File::open(locks.path().join(format!("{chat}.lock"))).unwrap();
            assert!(matches!(
                file.try_lock_shared(),
                Err(TryLockError::WouldBlock)
            ));
            fs::read(locks.path().join(format!("{chat}.owner"))).unwrap()
        })
    };
    let before = owners();
    // A restart for a new effort must keep even the earlier id. A fresh
    // take after the old CLI exits would have a new since_ms.
    fs::write(dir.join("fake-claude.linger"), "100").unwrap();
    let model = json!({"type":"command.run","session_id":id,"cwd":dir,
                       "name":"model","args":"haiku high"});
    assert_eq!(client.request(model).await.unwrap()["handled"], true);
    send(&mut client, id).await.unwrap();
    client.events_until("turn_ended").await;
    assert_eq!(owners(), before);
}

#[tokio::test]
async fn a_new_chat_cannot_take_an_id_held_elsewhere() {
    let locks = tempfile::tempdir().unwrap();
    let first = with_locks(locks.path());
    let second = with_locks(locks.path());
    let _running = running(&first).await;
    let dir = second.folder("new", "resume.jsonl");
    let mut client = second.client().await;
    let opened = client
        .request(json!({"type":"session.open","cwd":dir}))
        .await
        .unwrap();
    let error = send(&mut client, &opened["session"]["session_id"])
        .await
        .unwrap_err();
    assert_eq!(error["code"], "busy");
    let events = client.events_until("notice").await;
    assert_eq!(events.last().unwrap()["event"]["level"], "warn");
    let listed = client
        .request(json!({"type":"sessions.list"}))
        .await
        .unwrap();
    assert!(listed["sessions"][0]["chat_id"].is_null());
    assert_eq!(listed["sessions"][0]["busy"], false);
}

#[tokio::test]
async fn an_alias_held_elsewhere_stops_the_turn() {
    let locks = tempfile::tempdir().unwrap();
    let first = with_locks(locks.path());
    let second = with_locks(locks.path());
    let _running = running(&first).await;
    let (mut b, opened, _) = stored(&second, "old-id").await;
    let error = send(&mut b, &opened["session"]["session_id"])
        .await
        .unwrap_err();
    assert_eq!(error["code"], "busy");
    let events = b.events_until("notice").await;
    assert!(events.iter().any(|m| m["event"]["kind"] == "ended"));
    assert!(events.iter().all(|m| m["event"]["kind"] != "started"));
    let notice = &events.last().unwrap()["event"];
    assert_eq!(notice["level"], "warn");
    let home = first.home.display();
    let pid = first.pid();
    assert_eq!(
        notice["text"],
        format!("this chat is open in another H7 (home {home}, pid {pid})")
    );
    let listed = b.request(json!({"type":"sessions.list"})).await.unwrap();
    assert_eq!(listed["sessions"][0]["busy"], false);
    assert_eq!(listed["sessions"][0]["chat_id"], "old-id");
}

#[tokio::test]
async fn a_lock_dir_that_cannot_be_made_refuses_with_its_reason() {
    let temp = tempfile::tempdir().unwrap();
    let file = temp.path().join("not-a-directory");
    fs::write(&file, "").unwrap();
    let cause = fs::create_dir_all(&file).unwrap_err().to_string();
    let mut server = with_locks(&file);
    let (mut client, opened, dir) = stored(&server, CHAT).await;
    let error = send(&mut client, &opened["session"]["session_id"])
        .await
        .unwrap_err();
    assert_eq!(error["code"], "busy");
    let message = error["message"].as_str().unwrap();
    assert!(message.contains(&cause), "{message}");
    assert!(message.contains("chat_locks = false"), "{message}");
    assert!(!dir.join("fake-claude.log").exists());

    // The documented opt-out lets the same chat run on this filesystem.
    server.kill();
    let config = server.home.join("config.toml");
    let settings = fs::read_to_string(&config).unwrap();
    fs::write(config, format!("chat_locks = false\n{settings}")).unwrap();
    server.restart();
    let (mut client, opened, _) = stored(&server, CHAT).await;
    send(&mut client, &opened["session"]["session_id"])
        .await
        .unwrap();
    client.events_until("turn_ended").await;
}
