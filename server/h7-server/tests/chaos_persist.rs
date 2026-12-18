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
use support::chaos::home_is_sound;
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

// Case 2: killed inside the write of threads.json. The file is the old
// one, never half of the new; a temporary file a dead server left is
// removed at the next start.
#[tokio::test]
async fn a_server_killed_inside_a_write_leaves_the_old_file() {
    let mut server = Server::start_with(&[("H7_CHAOS", "kept.write=pause:2-2")]);
    let mut client = server.client().await;
    let before = threads(&server.home);
    let id = kept_thread(&server, &mut client).await;
    client
        .request(json!({"type":"session.set_mode","session_id":id,"mode":"plan"}))
        .await
        .unwrap();
    let reached = server.home.join("chaos.kept.write.reached");
    wait_for("the write never paused", || reached.exists());
    server.kill();
    assert_eq!(threads(&server.home), before);
    home_is_sound(&server.home);
    // As a server killed between its write and its rename leaves it.
    fs::write(server.home.join("threads.json.99999-0.tmp"), "{\"epo").unwrap();
    server.clear_env();
    server.restart();
    let hello = Client::connect(&server.endpoint).await.hello().await;
    assert_eq!(hello["epoch"], 2);
    home_is_sound(&server.home);
}

// Case 9: a full disk for threads.json. The server goes on serving, says
// so once in the log, the file is never torn, and the next write after
// the fault keeps everything.
#[tokio::test]
async fn a_full_disk_for_the_threads_loses_nothing_once_it_clears() {
    let server = Server::start_with(&[("H7_CHAOS", "kept.write=enospc:2-2")]);
    let mut client = server.client().await;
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
    home_is_sound(&server.home);
    client
        .request(json!({"type":"session.set_model","session_id":id,"model":"haiku"}))
        .await
        .unwrap();
    wait_for("the next write did not keep the thread", || {
        let text = threads(&server.home);
        text.contains("\"plan\"") && text.contains("\"haiku\"")
    });
    let lines = fs::read_to_string(&log).unwrap();
    assert_eq!(
        lines.matches("cannot keep the threads").count(),
        1,
        "{lines}"
    );
    home_is_sound(&server.home);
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
    home_is_sound(&server.home);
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
