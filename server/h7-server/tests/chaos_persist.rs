//! Persistence under faults (`testkit`): a server killed inside a write,
//! a full disk for `threads.json`, the log and the epoch. The home is
//! never left torn and the server keeps serving when it can.

#![cfg(feature = "testkit")]
#![allow(clippy::expect_used, clippy::unwrap_used)]

mod support;

use std::fs;
use std::path::Path;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use support::chaos::{file_is_whole, home_is_sound, temps};
use support::{Client, Server, project_key};

/// The chat id `resume.jsonl` reports.
const CHAT: &str = "00000000-0000-0000-0000-000000000000";

/// Chat `CHAT`, as Claude stores it for `dir`.
fn stored_chat(server: &Server, dir: &Path) {
    let project = server.claude_dir().join("projects").join(project_key(dir));
    fs::create_dir_all(&project).unwrap();
    let user = json!({"type":"user","message":{"role":"user","content":"earlier question"},
                      "cwd":dir,"sessionId":CHAT});
    fs::write(project.join(format!("{CHAT}.jsonl")), format!("{user}\n")).unwrap();
}

/// Opens the stored chat in a new folder: a thread that is kept.
async fn kept_thread(server: &Server, client: &mut Client) -> Value {
    let dir = server.folder("chat", "resume.jsonl");
    stored_chat(server, &dir);
    let opened = client
        .request(json!({"type":"session.open","chat_id":CHAT,"cwd":dir}))
        .await
        .unwrap();
    opened["session"]["session_id"].clone()
}

fn threads(home: &Path) -> String {
    fs::read_to_string(home.join("threads.json")).unwrap_or_default()
}

fn wait_for(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(15);
    while !done() {
        assert!(Instant::now() < deadline, "{what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

// Case 2: killed inside the write of threads.json, its new text whole
// in a temporary file but not yet renamed. The file is the old one,
// never half of the new; the temporary file is removed at the next
// start, and files that only look like one are not.
#[tokio::test]
async fn a_server_killed_inside_a_write_leaves_the_old_file() {
    let mut server = Server::start_with(&[("H7_CHAOS", "kept.rename=pause:2-2")]);
    let mut client = server.client().await;
    let before = threads(&server.home);
    let id = kept_thread(&server, &mut client).await;
    client
        .request(json!({"type":"session.set_mode","session_id":id,"mode":"plan"}))
        .await
        .unwrap();
    let reached = server.home.join("chaos.kept.rename.reached");
    wait_for("the write never paused", || reached.exists());
    server.kill();
    assert_eq!(threads(&server.home), before);
    file_is_whole(&server.home);
    assert_eq!(temps(&server.home).len(), 1, "{:?}", temps(&server.home));
    let mine = server.home.join("threads.json.backup.tmp");
    fs::write(&mine, "mine").unwrap();
    server.clear_env();
    server.restart();
    let hello = Client::connect(&server.endpoint).await.hello().await;
    assert_eq!(hello["epoch"], 2);
    assert_eq!(fs::read_to_string(&mine).unwrap(), "mine");
    fs::remove_file(&mine).unwrap();
    home_is_sound(&server.home);
}

// Case 9: a full disk for threads.json. The server goes on serving, says
// so once in the log, the file is never torn, and the next write after
// the fault keeps everything.
#[tokio::test]
async fn a_full_disk_for_the_threads_loses_nothing_once_it_clears() {
    let server = Server::start_with(&[("H7_CHAOS", "kept.write=enospc:2-2,kept.rename=pause:2-2")]);
    let mut client = server.client().await;
    let before = threads(&server.home);
    // The first change to keep (the open or the mode): that write fails.
    let id = kept_thread(&server, &mut client).await;
    client
        .request(json!({"type":"session.set_mode","session_id":id,"mode":"plan"}))
        .await
        .unwrap();
    let log = server.home.join("server.log");
    wait_for("the failed write was not logged", || {
        fs::read_to_string(&log)
            .unwrap_or_default()
            .contains("cannot keep the threads")
    });
    assert_eq!(threads(&server.home), before, "the last good file stays");
    file_is_whole(&server.home);
    // The next write that gets as far as its rename (the start's was the
    // first) is held there, then keeps everything.
    client
        .request(json!({"type":"session.set_model","session_id":id,"model":"haiku"}))
        .await
        .unwrap();
    wait_for("the next write never came", || {
        server.home.join("chaos.kept.rename.reached").exists()
    });
    fs::write(server.home.join("chaos.kept.rename.go"), "").unwrap();
    wait_for("the next write did not keep the thread", || {
        let text = threads(&server.home);
        text.contains("\"plan\"") && text.contains("\"haiku\"")
    });
    // Logged just after the rename.
    wait_for("the room was not logged", || {
        fs::read_to_string(&log)
            .unwrap_or_default()
            .contains("The disk has room again")
    });
    let lines = fs::read_to_string(&log).unwrap();
    assert_eq!(
        lines.matches("cannot keep the threads").count(),
        1,
        "{lines}"
    );
    // The full disk is news once, and so is the room after it.
    assert_eq!(lines.matches("The disk is full").count(), 1, "{lines}");
    assert_eq!(
        lines.matches("The disk has room again").count(),
        1,
        "{lines}"
    );
    file_is_whole(&server.home);
}

// Case 9b: a full disk that clears with nothing more to keep. The
// threads are kept on their own, and the window hears of the full disk
// and of the room after it, once each.
#[tokio::test]
async fn a_full_disk_clears_on_its_own_and_the_window_hears_it() {
    let server = Server::start_with(&[("H7_CHAOS", "kept.write=enospc:2-2")]);
    let mut client = server.client().await;
    // Its write fails; nothing else changes after it.
    let id = kept_thread(&server, &mut client).await;
    let id = id.as_str().unwrap();
    wait_for("the thread was not kept once the disk cleared", || {
        threads(&server.home).contains(id)
    });
    let mut heard = Vec::new();
    while heard.len() < 2 {
        let message = client.next().await.expect("connection closed");
        let text = message["piece"]["text"].as_str().unwrap_or_default();
        if message["piece"]["kind"] == "notice" && text.starts_with("The disk") {
            heard.push(text.to_string());
        }
    }
    assert!(heard[0].starts_with("The disk is full"), "{heard:?}");
    assert!(heard[1].starts_with("The disk has room again"), "{heard:?}");
    file_is_whole(&server.home);
}

// Case 10: a full disk for the log. Nothing else fails.
#[tokio::test]
async fn a_full_disk_for_the_log_fails_nothing_else() {
    let server = Server::start_with(&[("H7_CHAOS", "log.write=enospc")]);
    let mut client = server.client().await;
    let id = kept_thread(&server, &mut client).await;
    client
        .request(json!({"type":"session.set_mode","session_id":id,"mode":"plan"}))
        .await
        .unwrap();
    wait_for("the thread was not kept", || {
        threads(&server.home).contains("\"plan\"")
    });
    // The fault was there: not a line reached the log.
    let log = fs::read_to_string(server.home.join("server.log")).unwrap_or_default();
    assert!(log.is_empty(), "{log}");
    file_is_whole(&server.home);
}

// Case 11: a full disk for the epoch at start. The server refuses to
// start, saying why; a later start, the fault gone, gets a fresh epoch.
#[tokio::test]
async fn a_full_disk_for_the_epoch_stops_the_start_until_it_clears() {
    let mut server = Server::start_with(&[("H7_CHAOS", "kept.write=enospc:1")]);
    assert!(!server.wait_exit().success());
    let log = fs::read_to_string(server.home.join("server.log")).unwrap();
    assert!(log.contains("cannot record the server epoch"), "{log}");
    home_is_sound(&server.home);
    server.clear_env();
    server.restart();
    let hello = Client::connect(&server.endpoint).await.hello().await;
    assert_eq!(hello["epoch"], 1);
}
