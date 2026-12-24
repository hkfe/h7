//! Persistence under faults (`testkit`): a server killed inside a write,
//! a full disk for `threads.json`, chats.json, config.toml, plugin
//! stores, the log and the epoch. The home is never left torn and the
//! server keeps serving when it can.

#![cfg(feature = "testkit")]
#![allow(clippy::expect_used, clippy::unwrap_used)]

mod support;

use std::fs;
use std::path::Path;
use std::time::{Duration, Instant};

use h7_protocol::framing::encode;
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

fn wait_for_exit(server: &mut Server, limit: Duration) {
    let deadline = Instant::now() + limit;
    while !server.exited() {
        assert!(Instant::now() < deadline, "the server did not exit");
        std::thread::sleep(Duration::from_millis(50));
    }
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

/// The text of the next disk notice `client` gets.
async fn disk_notice(client: &mut Client) -> String {
    loop {
        let message = client.next().await.expect("connection closed");
        let text = message["piece"]["text"].as_str().unwrap_or_default();
        if message["piece"]["kind"] == "notice" && text.starts_with("The disk") {
            return text.to_string();
        }
    }
}

/// The text of the next health segment of the status line `client`
/// gets: empty when all is well.
async fn health_status(client: &mut Client) -> String {
    loop {
        let message = client.next().await.expect("connection closed");
        let piece = &message["piece"];
        if piece["kind"] == "status" && piece["key"] == "~h7.health" {
            return piece["text"].as_str().unwrap_or_default().to_string();
        }
    }
}

/// Disk notices `client` gets within `limit`.
async fn more_disk_notices(client: &mut Client, limit: Duration) -> Vec<String> {
    let mut heard = Vec::new();
    let _ = tokio::time::timeout(limit, async {
        while let Some(message) = client.next().await {
            let text = message["piece"]["text"].as_str().unwrap_or_default();
            if message["piece"]["kind"] == "notice" && text.starts_with("The disk") {
                heard.push(text.to_string());
            }
        }
    })
    .await;
    heard
}

// Case 9b: a full disk that clears with nothing more to keep. The write
// fails twice running, so the threads are kept by the retry timer on
// its own; the window hears of the full disk and of the room after it,
// once each, and its status line says so meanwhile.
#[tokio::test]
async fn a_full_disk_clears_on_its_own_and_the_window_hears_it() {
    let server = Server::start_with(&[
        ("H7_CHAOS", "kept.write=enospc:2-3"),
        ("H7_TEST_MEMORY", "normal"),
    ]);
    let mut client = server.client().await;
    // Its write fails; nothing else changes after it.
    let id = kept_thread(&server, &mut client).await;
    let id = id.as_str().unwrap();
    assert!(
        disk_notice(&mut client)
            .await
            .starts_with("The disk is full")
    );
    assert!(health_status(&mut client).await.contains("disk full"));
    wait_for("the thread was not kept once the disk cleared", || {
        threads(&server.home).contains(id)
    });
    assert!(
        disk_notice(&mut client)
            .await
            .starts_with("The disk has room again")
    );
    assert_eq!(health_status(&mut client).await, "");
    let more = more_disk_notices(&mut client, Duration::from_millis(500)).await;
    assert!(more.is_empty(), "{more:?}");
    let log = fs::read_to_string(server.home.join("server.log")).unwrap();
    assert_eq!(log.matches("cannot keep the threads").count(), 1, "{log}");
    assert_eq!(log.matches("The disk is full").count(), 1, "{log}");
    file_is_whole(&server.home);
}

// Case 9c: one write of chats.json fails for lack of room, off the news
// thread (a chat Claude resumed under a new id), and the retry gets it
// through at once. The window hears both, in order, and nothing is lost.
#[tokio::test]
async fn a_chats_write_that_fails_once_is_news_and_so_is_the_room_after_it() {
    let server = Server::start_with(&[
        ("H7_CHAOS", "chats.write=enospc:1-1"),
        ("H7_TEST_MEMORY", "normal"),
    ]);
    let dir = server.folder("chat", "text.jsonl");
    let project = server.claude_dir().join("projects").join(project_key(&dir));
    fs::create_dir_all(&project).unwrap();
    let user = json!({"type":"user","message":{"role":"user","content":"earlier question"},
                      "cwd":dir,"sessionId":"chat-1"});
    fs::write(project.join("chat-1.jsonl"), format!("{user}\n")).unwrap();
    let chats = server.home.join("chats.json");
    fs::write(&chats, r#"{"chat-1": {"name": "Release prep"}}"#).unwrap();
    let mut client = server.client().await;
    let opened = client
        .request(json!({"type":"session.open","chat_id":"chat-1","cwd":dir}))
        .await
        .unwrap();
    let id = opened["session"]["session_id"].clone();
    client
        .request(json!({"type":"session.send","session_id":id,"text":"hi"}))
        .await
        .unwrap();
    // The fixture's Claude answers under another id: the name follows it.
    let new_id = "4dc73d39-8383-4de2-9a29-ae27cf1d62c5";
    assert!(
        disk_notice(&mut client)
            .await
            .starts_with("The disk is full")
    );
    assert!(
        disk_notice(&mut client)
            .await
            .starts_with("The disk has room again")
    );
    wait_for("the moved name was not kept", || {
        let text = fs::read_to_string(&chats).unwrap_or_default();
        text.contains(new_id) && text.contains("Release prep")
    });
    file_is_whole(&server.home);
}

// Case 9d: the status line says the disk is full while it is, to every
// window: one that comes later, and one that moves to another thread
// (the window clears its status line then).
#[tokio::test]
async fn the_status_line_says_the_disk_is_full_on_every_window() {
    let server = Server::start_with(&[
        ("H7_CHAOS", "kept.write=enospc:2-100000"),
        ("H7_TEST_MEMORY", "normal"),
    ]);
    let mut first = server.client().await;
    let id = kept_thread(&server, &mut first).await;
    assert!(health_status(&mut first).await.contains("disk full"));
    // A window that comes later, as after a reconnect.
    let mut later = server.client().await;
    assert!(health_status(&mut later).await.contains("disk full"));
    // It moves to a thread, then to another. The disk notice comes after
    // its first thread's transcript, which replaces what it showed.
    later
        .request(json!({"type":"session.open","session_id":id,"cwd":""}))
        .await
        .unwrap();
    assert!(
        disk_notice(&mut later)
            .await
            .starts_with("The disk is full")
    );
    assert!(health_status(&mut later).await.contains("disk full"));
    let other = server.folder("other", "text.jsonl");
    let opened = later
        .request(json!({"type":"session.open","cwd":other}))
        .await
        .unwrap();
    assert!(health_status(&mut later).await.contains("disk full"));
    // It leaves its thread and comes back: the notice was heard this
    // outage, so it is not said again.
    let on = opened["session"]["session_id"].clone();
    later
        .request(json!({"type":"session.detach","session_id":on}))
        .await
        .unwrap();
    later
        .request(json!({"type":"session.open","session_id":id,"cwd":""}))
        .await
        .unwrap();
    let again = more_disk_notices(&mut later, Duration::from_millis(500)).await;
    assert!(again.is_empty(), "{again:?}");
    file_is_whole(&server.home);
}

// Case 9e: a pin kept in memory for lack of room is dropped, chats.json
// having changed by hand meanwhile. The window is told, and the session
// no longer says the chat is pinned. A window not yet on a thread hears
// it on its first thread, after the transcript that replaces what it
// shows.
#[tokio::test]
async fn a_dropped_pin_leaves_the_session_too() {
    let server = Server::start_with(&[
        ("H7_CHAOS", "chats.write=enospc:1-100000"),
        ("H7_TEST_MEMORY", "normal"),
    ]);
    let scripts = server.home.join("scripts");
    fs::create_dir_all(&scripts).unwrap();
    fs::write(
        scripts.join("pin.luau"),
        r#"h7.command("pinchat", "Pin", function(_, ctx)
    h7.pin_chat(ctx.session:status().session_id, true)
end)"#,
    )
    .unwrap();
    let mut client = server.client().await;
    let mut idle = server.client().await;
    let id = kept_thread(&server, &mut client).await;
    let dir = server.temp.path().join("chat");
    let pinned = |list: &Value| {
        list["sessions"]
            .as_array()
            .unwrap()
            .iter()
            .any(|s| s["session_id"] == id && s["pinned"] == true)
    };
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        let run =
            json!({"type":"command.run","session_id":id,"cwd":dir,"name":"pinchat","args":""});
        let _ = client.request(run).await;
        let list = client
            .request(json!({"type":"sessions.list"}))
            .await
            .unwrap();
        if pinned(&list) {
            break;
        }
        assert!(Instant::now() < deadline, "never pinned: {list}");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    // Kept in memory only; then chats.json is changed by hand.
    fs::write(
        server.home.join("chats.json"),
        r#"{"other": {"name": "x"}}"#,
    )
    .unwrap();
    loop {
        let message = client.next().await.expect("connection closed");
        let text = message["piece"]["text"].as_str().unwrap_or_default();
        if text.starts_with("chats.json changed on disk") {
            break;
        }
    }
    let list = client
        .request(json!({"type":"sessions.list"}))
        .await
        .unwrap();
    assert!(!pinned(&list), "{list}");
    // Sent to both at once: after a round trip, anything sent to the
    // idle window then is queued.
    idle.request(json!({"type":"sessions.list"})).await.unwrap();
    let dropped = |message: &Value| {
        (message["piece"]["text"].as_str()).is_some_and(|t| t.starts_with("chats.json changed"))
    };
    let heard = idle.queued();
    assert!(!heard.iter().any(dropped), "heard off a thread: {heard:?}");
    idle.request(json!({"type":"session.open","session_id":id,"cwd":""}))
        .await
        .unwrap();
    loop {
        let message = idle.next().await.expect("never told of the drop");
        if dropped(&message) {
            break;
        }
    }
}

// Case 9e': the same for a stored chat no thread has open: the windows'
// lists hear it is no longer pinned.
#[tokio::test]
async fn a_dropped_pin_of_a_chat_not_open_is_news_to_the_lists() {
    let server = Server::start_with(&[
        ("H7_CHAOS", "chats.write=enospc:1-100000"),
        ("H7_TEST_MEMORY", "normal"),
    ]);
    let dir = server.temp.path().join("chat");
    fs::create_dir_all(&dir).unwrap();
    stored_chat(&server, &dir);
    let scripts = server.home.join("scripts");
    fs::create_dir_all(&scripts).unwrap();
    fs::write(
        scripts.join("pin.luau"),
        format!(r#"h7.command("pinchat", "", function() h7.pin_chat("{CHAT}", true) end)"#),
    )
    .unwrap();
    let mut client = server.client().await;
    let run = json!({"type":"command.run","cwd":dir,"name":"pinchat","args":""});
    assert_eq!(client.request(run).await.unwrap()["handled"], true);
    let pinned = |message: &Value, pinned: bool| {
        message["type"] == "chats_changed"
            && message["chat"]["id"] == CHAT
            && message["chat"]["pinned"] == pinned
    };
    loop {
        let message = client.next().await.expect("never pinned");
        if pinned(&message, true) {
            break;
        }
    }
    // Kept in memory only; then chats.json is changed by hand.
    fs::write(
        server.home.join("chats.json"),
        r#"{"other": {"name": "x"}}"#,
    )
    .unwrap();
    loop {
        let message = client.next().await.expect("never told of the drop");
        if pinned(&message, false) {
            break;
        }
    }
}

/// The text of the one plugin store in `home`, if written.
fn store_text(home: &Path) -> Option<String> {
    let mut dirs = vec![home.join("plugin-data")];
    while let Some(dir) = dirs.pop() {
        for entry in fs::read_dir(&dir).into_iter().flatten().flatten() {
            let path = entry.path();
            if path.is_dir() {
                dirs.push(path);
            } else if path.file_name().is_some_and(|n| n == "store.json") {
                return fs::read_to_string(path).ok();
            }
        }
    }
    None
}

// Case 9f: a plugin store the disk has no room for, through the real
// store writer. The store file on disk stays whole as it was, the status
// line says the disk is full, and with no change or flush to prompt it
// the store is written again on its own, with the bytes of the last
// change; then the status line clears.
#[tokio::test]
async fn a_full_disk_for_a_plugin_store_keeps_the_old_file_and_writes_it_later() {
    let server = Server::start_with(&[
        ("H7_CHAOS", "store.write=enospc:2-2"),
        ("H7_TEST_MEMORY", "normal"),
    ]);
    let scripts = server.home.join("scripts");
    fs::create_dir_all(&scripts).unwrap();
    fs::write(
        scripts.join("p.luau"),
        r#"h7.command("put", "", function(arg) assert(h7.store.set("k", arg)) end)"#,
    )
    .unwrap();
    let here = server.temp.path().join("here");
    fs::create_dir_all(&here).unwrap();
    let mut client = server.client().await;
    let put = |value: &str| json!({"type":"command.run","cwd":here,"name":"put","args":value});
    assert_eq!(client.request(put("one")).await.unwrap()["handled"], true);
    wait_for("the first store write never came", || {
        store_text(&server.home).is_some_and(|t| t.contains("\"one\""))
    });
    // The second write finds the disk full: the old file stays.
    assert_eq!(client.request(put("two")).await.unwrap()["handled"], true);
    // (A status line that says all is well may come first.)
    while !health_status(&mut client).await.contains("disk full") {}
    let text = store_text(&server.home).unwrap();
    assert!(
        text.contains("\"one\"") && !text.contains("\"two\""),
        "{text}"
    );
    serde_json::from_str::<Value>(&text).unwrap();
    // Tried again on its own: the last change's bytes, and room again.
    wait_for("the store was not written again", || {
        store_text(&server.home).is_some_and(|t| t.contains("\"two\""))
    });
    while !health_status(&mut client).await.is_empty() {}
    let text = store_text(&server.home).unwrap();
    assert!(!text.contains("\"one\""), "{text}");
    serde_json::from_str::<Value>(&text).unwrap();
    file_is_whole(&server.home);
}

// Case 9g: a plugin's write of chats.json still at work when the server
// stops: it may be lost, so the stop says it failed.
#[tokio::test]
async fn a_plugin_write_still_at_work_at_stop_fails_the_stop() {
    let mut server = Server::start_with(&[
        ("H7_CHAOS", "chats.write=pause:1-1"),
        ("H7_TEST_MEMORY", "normal"),
    ]);
    let scripts = server.home.join("scripts");
    fs::create_dir_all(&scripts).unwrap();
    fs::write(
        scripts.join("pin.luau"),
        r#"h7.command("pinchat", "", function() h7.pin_chat("chat-1", true) end)"#,
    )
    .unwrap();
    let here = server.temp.path().join("here");
    fs::create_dir_all(&here).unwrap();
    let mut client = server.client().await;
    let run = json!({"id":900,"type":"command.run","cwd":here,"name":"pinchat","args":""});
    client.send_line(&encode(&run)).await;
    let reached = server.home.join("chaos.chats.write.reached");
    wait_for("the write never paused", || reached.exists());
    let mut other = server.client().await;
    other.request(json!({"type":"server.stop"})).await.unwrap();
    // The plugin thread gets its 2 s, the stuck request its 5 s.
    wait_for_exit(&mut server, Duration::from_secs(30));
    assert!(!server.wait_exit().success());
    let log = fs::read_to_string(server.home.join("server.log")).unwrap();
    assert!(log.contains("could not finish the last jobs"), "{log}");
}

// Case 9h: a chat move (Claude resumed it under a new id) still at work
// on its forward thread when the server stops, which then finds the
// disk full. The stop waits for it, keeps the change and succeeds.
#[tokio::test]
async fn a_chat_move_that_finds_the_disk_full_during_stop_is_kept() {
    let mut server = Server::start_with(&[
        ("H7_CHAOS", "chats.write=pause:1-1,chats.write=enospc:1-1"),
        ("H7_TEST_MEMORY", "normal"),
    ]);
    let dir = server.folder("chat", "text.jsonl");
    let project = server.claude_dir().join("projects").join(project_key(&dir));
    fs::create_dir_all(&project).unwrap();
    let user = json!({"type":"user","message":{"role":"user","content":"earlier question"},
                      "cwd":dir,"sessionId":"chat-1"});
    fs::write(project.join("chat-1.jsonl"), format!("{user}\n")).unwrap();
    let chats = server.home.join("chats.json");
    fs::write(&chats, r#"{"chat-1": {"name": "Release prep"}}"#).unwrap();
    let mut client = server.client().await;
    let opened = client
        .request(json!({"type":"session.open","chat_id":"chat-1","cwd":dir}))
        .await
        .unwrap();
    let id = opened["session"]["session_id"].clone();
    client
        .request(json!({"type":"session.send","session_id":id,"text":"hi"}))
        .await
        .unwrap();
    let reached = server.home.join("chaos.chats.write.reached");
    wait_for("the move never paused", || reached.exists());
    let mut other = server.client().await;
    other.request(json!({"type":"server.stop"})).await.unwrap();
    // The stop is at its last write of chats.json by now; the move goes
    // on and finds the disk full.
    std::thread::sleep(Duration::from_millis(500));
    fs::write(server.home.join("chaos.chats.write.go"), b"").unwrap();
    wait_for_exit(&mut server, Duration::from_secs(30));
    assert!(server.wait_exit().success());
    let new_id = "4dc73d39-8383-4de2-9a29-ae27cf1d62c5";
    let text = fs::read_to_string(&chats).unwrap();
    assert!(
        text.contains(new_id) && text.contains("Release prep"),
        "{text}"
    );
    file_is_whole(&server.home);
}

/// The next form `client` gets: its ui id and piece.
async fn next_form(client: &mut Client) -> (String, Value) {
    loop {
        let message = client.next().await.expect("connection closed");
        if message["type"] == "ui" && message["piece"]["kind"] == "form" {
            return (
                message["ui_id"].as_str().unwrap().to_string(),
                message["piece"].clone(),
            );
        }
    }
}

/// The value field `id` of form `piece` shows.
fn field(piece: &Value, id: &str) -> Value {
    let fields = piece["fields"].as_array().unwrap();
    fields.iter().find(|f| f["id"] == id).unwrap()["value"].clone()
}

// Case 9i: a save from a plugin's settings form finds the disk full, and
// so does the first retry. The form says saved and shows the new value
// (kept in memory, and read from there); the window hears of the full
// disk once and of the room once, and its status line says so
// meanwhile; the retry writes config.toml on its own.
#[tokio::test]
async fn a_settings_save_that_finds_the_disk_full_is_kept_and_written_later() {
    // The first writes of the home are the type bundles, at start
    // (types/h7.d.luau and types/h7-test.d.luau); the third is the save,
    // the fourth its first retry.
    let server = Server::start_with(&[
        ("H7_CHAOS", "home.write=enospc:3-4"),
        ("H7_TEST_MEMORY", "normal"),
    ]);
    let plugin = server.home.join("scripts").join("greeter");
    fs::create_dir_all(&plugin).unwrap();
    fs::write(
        plugin.join("plugin.toml"),
        "schema = 2\nname = \"greeter\"\nversion = \"1.0.0\"\ndescription = \"Greets\"\n\n\
         [h7]\napi = \"^1\"\n\n[settings.greeting]\ntype = \"string\"\ndefault = \"hi\"\ntitle = \"Greeting\"\n",
    )
    .unwrap();
    fs::write(
        plugin.join("init.luau"),
        r#"h7.command("greet", "Greet", function(args, ctx) ctx.notify(h7.settings.greeting) end)"#,
    )
    .unwrap();
    let here = server.folder("here", "text.jsonl");
    let mut client = Client::connect(&server.endpoint).await;
    client
        .hello_v7(json!({"kind":"tui","name":"h7-tui","version":"0.3.0",
                         "platform":{"os":"linux","arch":"x86_64","runtime":"bun"},
                         "caps":["ui.form"],"instance":"0123456789abcdef"}))
        .await
        .unwrap();
    // On a thread: a window on none hears the disk notice on its first.
    client
        .request(json!({"type":"session.open","cwd":here}))
        .await
        .unwrap();
    wait_for_greeter(&mut client, &here).await;
    let open = json!({"type":"command.run","cwd":here,"name":"plugin","args":"settings greeter"});
    client.request(open).await.unwrap();
    let (ui_id, form) = next_form(&mut client).await;
    assert_eq!(field(&form, "greeting"), "hi");
    let save = json!({"type":"ui.form.reply","ui_id":ui_id,"rev":form["rev"],
                      "op":{"kind":"save"},"values":{"greeting":"yo"}});
    client.request(save).await.unwrap();
    // The form again and the disk notice, in either order.
    let (mut again, mut full) = (None, false);
    while again.is_none() || !full {
        let message = client.next().await.expect("connection closed");
        let piece = &message["piece"];
        let text = piece["text"].as_str().unwrap_or_default();
        if message["type"] == "ui" && piece["kind"] == "form" {
            again = Some(piece.clone());
        } else if piece["kind"] == "notice" && text.starts_with("The disk") {
            assert!(text.starts_with("The disk is full"), "{text}");
            full = true;
        }
    }
    let again = again.unwrap();
    assert_eq!(again["note"], "saved");
    assert_eq!(field(&again, "greeting"), "yo");
    let config = server.home.join("config.toml");
    wait_for(
        "the settings change was not written once there was room",
        || fs::read_to_string(&config).is_ok_and(|t| t.contains("\"yo\"")),
    );
    assert!(
        disk_notice(&mut client)
            .await
            .starts_with("The disk has room again")
    );
    while !health_status(&mut client).await.is_empty() {}
    let more = more_disk_notices(&mut client, Duration::from_millis(500)).await;
    assert!(more.is_empty(), "{more:?}");
    let log = fs::read_to_string(server.home.join("server.log")).unwrap();
    assert_eq!(log.matches("The disk is full").count(), 1, "{log}");
    assert_eq!(
        log.matches("cannot keep a settings change").count(),
        1,
        "{log}"
    );
    // The form opened again reads the file.
    let open = json!({"type":"command.run","cwd":here,"name":"plugin","args":"settings greeter"});
    client.request(open).await.unwrap();
    assert_eq!(field(&next_form(&mut client).await.1, "greeting"), "yo");
    file_is_whole(&server.home);
}

/// Waits until the greeter plugin's command is there.
async fn wait_for_greeter(client: &mut Client, cwd: &Path) {
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        let listed = client
            .request(json!({"type":"commands.list","cwd":cwd}))
            .await
            .unwrap();
        if (listed["commands"].as_array().unwrap().iter()).any(|c| c["name"] == "greet") {
            return;
        }
        assert!(Instant::now() < deadline, "greeter never loaded");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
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

// R5 round 5: a write of the threads that failed was tried again only on
// the next change: a thread that changed no more kept a stale file (a
// receipt, a turn still running) on disk.
#[tokio::test]
async fn a_failed_write_is_tried_again_though_nothing_changes() {
    let server = Server::start_with(&[("H7_CHAOS", "kept.write=enospc:2-3")]);
    let mut client = server.client().await;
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
    // Nothing else happens: the news thread tries again.
    let deadline = Instant::now() + Duration::from_secs(20);
    while !threads(&server.home).contains("\"plan\"") {
        assert!(Instant::now() < deadline, "{}", threads(&server.home));
        std::thread::sleep(Duration::from_millis(50));
    }
    file_is_whole(&server.home);
}

// A queue change was answered as kept while threads.json could not be
// written, and nothing said otherwise: the change stands and is
// answered, and the log says it was not kept.
#[tokio::test]
async fn a_queue_change_that_cannot_be_kept_stands_and_is_logged() {
    // The first write is the epoch's: the server starts.
    let server = Server::start_with(&[("H7_CHAOS", "kept.write=enospc:2-1000000")]);
    // Protocol 7: it reads the queue.
    let mut client = Client::connect(&server.endpoint).await;
    client
        .hello_v7(
            json!({"kind":"tui","name":"h7-tui","version":"0.3.0","caps":[],
                         "instance":"000000000000000a"}),
        )
        .await
        .unwrap();
    let dir = server.folder("chat", "approval_allow.jsonl");
    let opened = client
        .request(json!({"type":"session.open","cwd":dir}))
        .await
        .unwrap();
    let id = opened["session"]["session_id"].clone();
    client
        .request(json!({"type":"session.send","session_id":id,"text":"write it"}))
        .await
        .unwrap();
    client.events_until("approval_needed").await;
    client
        .request(json!({"type":"session.send","session_id":id,"text":"then the docs"}))
        .await
        .unwrap();
    let listed = client
        .request(json!({"type":"sessions.list"}))
        .await
        .unwrap();
    assert_eq!(
        listed["sessions"][0]["queued"][0]["text"], "then the docs",
        "{listed}"
    );
    let log = fs::read_to_string(server.home.join("server.log")).unwrap_or_default();
    assert!(log.contains("cannot keep the threads"), "{log}");
}

// Case 12: memory runs low (as the OS would say). Every window's status
// line says so, and the log once. Low from the start, it says so at once
// (the idle timeout left at its default: the sweeper waits a minute).
#[tokio::test]
async fn low_memory_shows_in_the_status_line() {
    let server = Server::start_with(&[("H7_TEST_MEMORY", "low")]);
    let mut client = server.client().await;
    let first = tokio::time::timeout(Duration::from_secs(10), health_status(&mut client));
    assert_eq!(first.await.expect("not said at once"), "! memory low");
    let log = server.home.join("server.log");
    wait_for("low memory was not logged", || {
        fs::read_to_string(&log)
            .unwrap_or_default()
            .contains("Memory is low")
    });
    // A window that comes later hears it at once.
    let mut later = server.client().await;
    assert_eq!(health_status(&mut later).await, "! memory low");
}
