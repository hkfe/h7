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
    stored_chat_as(server, dir, CHAT);
}

/// Chat `id`, as Claude stores it for `dir`.
fn stored_chat_as(server: &Server, dir: &Path, id: &str) {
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

/// Starts the server again with `threads` as the threads it keeps.
fn restart_with(server: &mut Server, threads: Value) {
    server.kill();
    fs::write(
        server.home.join("threads.json"),
        json!({ "threads": threads }).to_string(),
    )
    .unwrap();
    server.restart();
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
        .request(json!({"type":"session.open","session_id":again["session_id"],"cwd":""}))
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
    a.request(json!({"type":"session.close","session_id":id}))
        .await
        .unwrap();
    // Forgotten before the reply, not only at stop: a crash right after
    // it keeps it closed.
    let kept = fs::read_to_string(server.home.join("threads.json")).unwrap();
    assert!(!kept.contains(CHAT), "{kept}");
    server.kill();
    server.restart();
    let mut b = server.client().await;
    // Give a reopening server time to list it, were it kept.
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(sessions(&mut b).await.is_empty());

    stop_and_start(&mut server, &mut b).await;
    let mut c = server.client().await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(sessions(&mut c).await.is_empty());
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
    // Claude has stored the chat (fake-claude writes none).
    stored_chat_as(&server, &dir, &chat);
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
    b.request(json!({"type":"session.open","session_id":id,"cwd":""}))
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

// A thread whose chat file or folder was gone came back listed, and every
// send to it failed; it came back after each restart.
#[tokio::test]
async fn a_thread_whose_chat_or_folder_is_gone_is_not_held_again() {
    let mut server = Server::start();
    let here = server.folder("here", "resume.jsonl");
    let moved = server.folder("moved", "resume.jsonl");
    stored_chat_as(&server, &here, "c-kept");
    stored_chat_as(&server, &moved, "c-moved");
    let deleted = server.temp.path().join("deleted");
    fs::remove_dir_all(&moved).unwrap();
    restart_with(
        &mut server,
        json!([
            {"chat_id":"c-kept","cwd":here},
            // A turn of it ended (`accepted`): Claude wrote the chat, and
            // removed it since. Not held again as a new thread.
            {"chat_id":"c-no-file","cwd":here,"sends":[{"id":"x","state":"accepted"}]},
            {"chat_id":"c-moved","cwd":moved},
            {"chat_id":"c-deleted","cwd":deleted},
        ]),
    );
    let mut client = server.client().await;
    let held: Vec<Value> = sessions(&mut client).await;
    let chats: Vec<&str> = held
        .iter()
        .map(|s| s["chat_id"].as_str().unwrap())
        .collect();
    assert_eq!(chats, ["c-kept"]);
    let log = fs::read_to_string(server.home.join("server.log")).unwrap();
    assert!(log.contains("c-no-file: Claude no longer has it"), "{log}");
    assert!(log.contains("c-moved: its folder"), "{log}");
}

// When Claude's chats could not be listed (no projects folder: another
// Claude folder, say), every kept thread was taken for deleted, and
// threads.json was written over with none of them.
#[tokio::test]
async fn kept_threads_are_held_when_claude_s_chats_cannot_be_listed() {
    let mut server = Server::start();
    let here = server.folder("here", "resume.jsonl");
    let _ = fs::remove_dir_all(server.claude_dir().join("projects"));
    restart_with(&mut server, json!([{"chat_id":"c-unlisted","cwd":here}]));
    let mut client = server.client().await;
    listed(&mut client, "c-unlisted").await;
    let log = fs::read_to_string(server.home.join("server.log")).unwrap();
    assert!(log.contains("cannot list Claude's chats"), "{log}");
}

// Every kept thread's chat was read on start just for its title. Now the
// title kept is listed as it is, and nothing is read until it is used.
#[tokio::test]
async fn a_held_thread_is_listed_with_its_kept_title_without_reading_its_chat() {
    let mut server = Server::start();
    let dir = server.folder("chat", "resume.jsonl");
    stored_chat(&server, &dir);
    restart_with(
        &mut server,
        json!([{"chat_id":CHAT,"cwd":dir,"title":"the kept title"}]),
    );
    let mut client = server.client().await;
    let held = listed(&mut client, CHAT).await;
    assert_eq!(held["title"], "the kept title");
    assert_eq!(held["dormant"], true);
}

// The last server's threads came back on a thread of their own while
// windows reconnected: a window that opened its chat first got a fresh
// session with the config's settings, and that was then kept over the
// thread's own. Now they are back before any window is served.
#[tokio::test]
async fn a_window_that_reopens_its_chat_at_once_gets_its_kept_settings() {
    let mut server = Server::start();
    let dir = server.folder("chat", "resume.jsonl");
    let mut threads = Vec::new();
    // Many threads before it: the last to come back.
    for n in 0..300 {
        let id = format!("c-{n:03}");
        stored_chat_as(&server, &dir, &id);
        threads.push(json!({"chat_id":id,"cwd":dir,"title":"x"}));
    }
    stored_chat(&server, &dir);
    threads.push(
        json!({"chat_id":CHAT,"cwd":dir,"model":"haiku","mode":"plan",
        "effort":"high","rules":[{"tool":"Write"}]}),
    );
    restart_with(&mut server, json!(threads));
    let mut client = server.client().await;
    let opened = client
        .request(json!({"type":"session.open","chat_id":CHAT,"cwd":dir}))
        .await
        .unwrap();
    assert_eq!(opened["session"]["mode"], "plan");
    assert_eq!(opened["session"]["model"], "haiku");
    assert_eq!(opened["session"]["effort"], "high");
    assert_eq!(sessions(&mut client).await.len(), 301);
}

// A thread in `bypassPermissions` woke in it after a restart, whatever the
// config said. Now only a thread a plugin started so keeps it, and only
// while that plugin may still turn approvals off.
#[tokio::test]
async fn bypass_survives_a_restart_only_for_a_plugin_that_may_still_use_it() {
    let mut server = Server::start();
    let config = server.home.join("config.toml");
    let mut text = fs::read_to_string(&config).unwrap();
    text.push_str("permission_mode = \"acceptEdits\"\n[plugins.allowed]\nfriend = [\"bypass\"]\n");
    fs::write(&config, text).unwrap();
    let dir = server.folder("chat", "resume.jsonl");
    for id in ["c-user", "c-friend", "c-stranger"] {
        stored_chat_as(&server, &dir, id);
    }
    let job = |by: &str| json!({"by":by,"name":"job","started_at":1});
    restart_with(
        &mut server,
        json!([
            {"chat_id":"c-user","cwd":dir,"mode":"bypassPermissions"},
            {"chat_id":"c-friend","cwd":dir,"mode":"bypassPermissions",
             "plugin_bypass":true,"background":job("friend")},
            {"chat_id":"c-stranger","cwd":dir,"mode":"bypassPermissions",
             "plugin_bypass":true,"background":job("stranger")},
        ]),
    );
    let mut client = server.client().await;
    let mode = |held: &[Value], chat: &str| {
        (held.iter().find(|s| s["chat_id"] == chat))
            .map(|s| s["mode"].as_str().unwrap().to_string())
            .unwrap()
    };
    let held = sessions(&mut client).await;
    assert_eq!(mode(&held, "c-user"), "acceptEdits");
    assert_eq!(mode(&held, "c-friend"), "bypassPermissions");
    assert_eq!(mode(&held, "c-stranger"), "acceptEdits");

    // And a window's bypass is not written down.
    let user = (held.iter().find(|s| s["chat_id"] == "c-user")).unwrap()["session_id"].clone();
    client
        .request(json!({"type":"session.set_mode","session_id":user,"mode":"bypassPermissions"}))
        .await
        .unwrap();
    client
        .request(json!({"type":"session.set_model","session_id":user,"model":"opus"}))
        .await
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    let kept = loop {
        let kept: Value =
            serde_json::from_str(&fs::read_to_string(server.home.join("threads.json")).unwrap())
                .unwrap();
        let user = (kept["threads"].as_array().unwrap().iter())
            .find(|t| t["chat_id"] == "c-user")
            .cloned()
            .unwrap();
        if user["model"] == "opus" {
            break user;
        }
        assert!(Instant::now() < deadline, "the thread was not kept");
        tokio::time::sleep(Duration::from_millis(20)).await;
    };
    assert_ne!(kept["mode"], "bypassPermissions", "{kept}");
}

// A thread that waited for an answer (or ran a turn) when the server
// stopped came back with the turn simply gone: nothing said why.
#[tokio::test]
async fn a_turn_cut_short_by_a_restart_says_so() {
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
    a.events_until("approval_needed").await;
    let chat = a.request(json!({"type":"sessions.list"})).await.unwrap()["sessions"][0]["chat_id"]
        .as_str()
        .unwrap()
        .to_string();
    stored_chat_as(&server, &dir, &chat);

    stop_and_start(&mut server, &mut a).await;
    let mut b = server.client().await;
    let again = listed(&mut b, &chat).await;
    let attached = b
        .request(json!({"type":"session.open","session_id":again["session_id"],"cwd":""}))
        .await
        .unwrap();
    let last = attached["transcript"]
        .as_array()
        .unwrap()
        .last()
        .unwrap()
        .clone();
    assert_eq!(last["kind"], "notice", "{attached}");
    assert!(last["text"].as_str().unwrap().contains("cut short"));
}

// threads.json was written as threads changed, but a change made just
// before `h7 stop` could miss it: the list is written once more at stop,
// each thread as it is then.
#[tokio::test]
async fn a_thread_closed_just_before_stop_stays_closed() {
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
    a.request(json!({"type":"session.close","session_id":id}))
        .await
        .unwrap();
    stop_and_start(&mut server, &mut a).await;
    let mut b = server.client().await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(sessions(&mut b).await.is_empty());
}

#[tokio::test]
async fn a_rule_given_just_before_stop_is_kept() {
    // The chat id approval_allow.jsonl reports.
    const ALLOW_CHAT: &str = "14ff1a9f-3ad8-4db9-ba46-b7bc9b5e7bdd";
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
    a.request(json!({"type":"session.approve","session_id":id,
                     "request_id":request_id,"decision":"always"}))
        .await
        .unwrap();
    // At once: no event of the answer has reached the hub's record yet.
    a.request(json!({"type":"server.stop"})).await.unwrap();
    server.wait_exit();
    let kept = fs::read_to_string(server.home.join("threads.json")).unwrap();
    assert!(
        kept.contains(ALLOW_CHAT) && kept.contains("Write"),
        "{kept}"
    );
}

// Ids started over at `s1` with each server: a window that came back
// after a restart and attached by id could land on another window's
// thread. Now each start is a new epoch, new ids carry it, and a kept
// thread keeps its id.
#[tokio::test]
async fn the_epoch_goes_up_at_every_start_and_ids_are_kept() {
    let mut server = Server::start();
    let dir = server.folder("chat", "resume.jsonl");
    stored_chat(&server, &dir);
    let mut a = server.client().await;
    let opened = a
        .request(json!({"type":"session.open","chat_id":CHAT,"cwd":dir}))
        .await
        .unwrap();
    let id = opened["session"]["session_id"].clone();
    assert_eq!(id, "s1-1");
    let deadline = Instant::now() + Duration::from_secs(10);
    let file = loop {
        let text = fs::read_to_string(server.home.join("threads.json")).unwrap_or_default();
        if text.contains(CHAT) {
            break serde_json::from_str::<Value>(&text).unwrap();
        }
        assert!(Instant::now() < deadline, "the thread was not kept");
        tokio::time::sleep(Duration::from_millis(20)).await;
    };
    assert_eq!(file["epoch"], 1);
    assert_eq!(file["threads"][0]["id"], id);

    server.restart();
    let mut b = server.client().await;
    let again = listed(&mut b, CHAT).await;
    assert_eq!(again["session_id"], id);
    let new = b
        .request(json!({"type":"session.open","cwd":dir}))
        .await
        .unwrap();
    assert_eq!(new["session"]["session_id"], "s2-1");
    let file: Value =
        serde_json::from_str(&fs::read_to_string(server.home.join("threads.json")).unwrap())
            .unwrap();
    assert_eq!(file["epoch"], 2);
}

// A server that could not write its epoch logged it and served anyway:
// the next start read the old epoch and gave the same thread ids again.
// Now it refuses to start, and a later start, the file fixed, is one
// past the last epoch kept.
#[tokio::test]
async fn a_server_that_cannot_keep_its_epoch_does_not_start() {
    let mut server = Server::start();
    let hello = Client::connect(&server.endpoint).await.hello().await;
    assert_eq!(hello["epoch"], 1);
    server.kill();
    let file = server.home.join("threads.json");
    let aside = server.home.join("threads.aside");
    fs::rename(&file, &aside).unwrap();
    // A folder where the file goes: neither read nor written, on any OS.
    fs::create_dir(&file).unwrap();
    server.restart();
    let status = server.wait_exit();
    assert!(!status.success(), "{status:?}");
    let log = fs::read_to_string(server.home.join("server.log")).unwrap();
    assert!(log.contains("cannot read threads.json"), "{log}");

    fs::remove_dir(&file).unwrap();
    fs::rename(&aside, &file).unwrap();
    server.restart();
    let hello = Client::connect(&server.endpoint).await.hello().await;
    assert_eq!(hello["epoch"], 2);
}

// A dormant thread was listed as idle since the server started (0 s), and
// one from before the time was kept as idle since then too.
#[tokio::test]
async fn a_dormant_thread_keeps_its_last_activity_across_a_restart() {
    let mut server = Server::start();
    let here = server.folder("here", "resume.jsonl");
    stored_chat_as(&server, &here, "c-kept");
    stored_chat_as(&server, &here, "c-old");
    let mtime = fs::metadata(
        server
            .claude_dir()
            .join("projects")
            .join(project_key(&here))
            .join("c-old.jsonl"),
    )
    .unwrap()
    .modified()
    .unwrap()
    .duration_since(std::time::UNIX_EPOCH)
    .unwrap()
    .as_millis() as u64;
    restart_with(
        &mut server,
        json!([
            {"id":"s1-1","chat_id":"c-kept","cwd":here,"since_ms":1_700_000_000_000u64},
            {"id":"s1-2","chat_id":"c-old","cwd":here},
        ]),
    );
    let mut client = server.client().await;
    let held = sessions(&mut client).await;
    let since = |chat: &str| {
        (held.iter())
            .find(|s| s["chat_id"] == chat)
            .and_then(|s| s["since_ms"].as_u64())
    };
    assert_eq!(since("c-kept"), Some(1_700_000_000_000));
    assert_eq!(since("c-old"), Some(mtime));
    // Kept so by this server, the old one's too.
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let kept = fs::read_to_string(server.home.join("threads.json")).unwrap_or_default();
        if kept.contains(&mtime.to_string()) && kept.contains("1700000000000") {
            break;
        }
        assert!(Instant::now() < deadline, "{kept}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

// A chat used in the user's own `claude` kept the title autotitle gave it
// over the name the user gave it there, and the time H7 last ran it.
#[tokio::test]
async fn a_dormant_thread_takes_the_name_and_time_its_chat_got_in_claude() {
    let mut server = Server::start();
    let here = server.folder("here", "resume.jsonl");
    let chats = ["c-auto", "c-mine", "c-plain"];
    for chat in chats {
        stored_chat_as(&server, &here, chat);
    }
    let project = (server.claude_dir().join("projects")).join(project_key(&here));
    for chat in ["c-auto", "c-mine"] {
        let file = project.join(format!("{chat}.jsonl"));
        let mut text = fs::read_to_string(&file).unwrap();
        text.push_str("{\"type\":\"custom-title\",\"customTitle\":\"Given in Claude\"}\n");
        fs::write(&file, text).unwrap();
    }
    fs::write(
        server.home.join("chats.json"),
        json!({
            "c-auto": {"name":"I can't open those","named_by":"autotitle","pinned":true},
            "c-mine": {"name":"Given in H7","named_by":"chats"},
            "c-plain": {"name":"A fine title","named_by":"autotitle"},
        })
        .to_string(),
    )
    .unwrap();
    let kept: Vec<_> = (chats.iter())
        .map(|c| json!({"id":format!("s1-{c}"),"chat_id":c,"cwd":here,"since_ms":1_700_000_000_000u64}))
        .collect();
    restart_with(&mut server, json!(kept));
    let mut client = server.client().await;
    let listed = client
        .request(json!({"type":"chats.list","cwd":here,"scope":"here"}))
        .await
        .unwrap();
    let names = |list: &[Value], id: &str| -> Vec<String> {
        (chats.iter())
            .map(|c| {
                let one = list.iter().find(|s| s[id] == **c).unwrap();
                (one["name"].as_str().or(one["title"].as_str()))
                    .unwrap()
                    .into()
            })
            .collect()
    };
    let wanted = ["Given in Claude", "Given in H7", "A fine title"];
    assert_eq!(names(listed["chats"].as_array().unwrap(), "id"), wanted);
    let held = sessions(&mut client).await;
    assert_eq!(names(&held, "chat_id"), wanted);
    for thread in &held {
        assert!(
            thread["since_ms"].as_u64() > Some(1_700_000_000_000),
            "{thread}"
        );
        assert_eq!(thread["dormant"], true);
    }
    // Only the automatic name went, not the pin.
    let text = fs::read_to_string(server.home.join("chats.json")).unwrap();
    let extras: Value = serde_json::from_str(&text).unwrap();
    assert!(extras["c-auto"]["name"].is_null(), "{text}");
    assert_eq!(extras["c-auto"]["pinned"], true);
    // While the file cannot be read, the threads keep the names they have.
    fs::write(server.home.join("chats.json"), "{,}").unwrap();
    client
        .request(json!({"type":"chats.list","cwd":here,"scope":"here"}))
        .await
        .unwrap();
    assert_eq!(names(&sessions(&mut client).await, "chat_id"), wanted);
}

/// A protocol-7 window, `instance` its own: it reads the queue (a
/// protocol-6 client gets none).
async fn window(server: &Server, instance: &str) -> Client {
    let mut client = Client::connect(&server.endpoint).await;
    client
        .hello_v7(json!({"kind":"tui","name":"h7-tui","version":"0.3.0",
                         "caps":[],"instance":instance}))
        .await
        .unwrap();
    client
}

/// The chat id `approval_allow.jsonl` reports.
const ASKING_CHAT: &str = "14ff1a9f-3ad8-4db9-ba46-b7bc9b5e7bdd";

/// A folder whose fake `claude` answers `turns` turns, each asking for
/// an approval first.
fn asking_folder(server: &Server, name: &str, turns: usize) -> std::path::PathBuf {
    let dir = server.folder(name, "approval_allow.jsonl");
    let turn = fs::read_to_string(dir.join("fake-claude.jsonl")).unwrap();
    fs::write(dir.join("fake-claude.jsonl"), vec![turn; turns].join("\n")).unwrap();
    dir
}

/// Opens a thread in `dir` and sends `text`: its id, once `claude` asks
/// for an approval (the turn runs until it is answered).
async fn asking(client: &mut Client, dir: &Path, text: &str) -> (Value, Value) {
    let opened = client
        .request(json!({"type":"session.open","cwd":dir}))
        .await
        .unwrap();
    let id = opened["session"]["session_id"].clone();
    client
        .request(json!({"type":"session.send","session_id":id,"text":text}))
        .await
        .unwrap();
    let asked = client.events_until("approval_needed").await;
    (id, asked.last().unwrap()["event"]["request_id"].clone())
}

/// Allows request `request_id` of thread `id`.
async fn allow(client: &mut Client, id: &Value, request_id: &Value) {
    client
        .request(json!({"type":"session.approve","session_id":id,
                        "request_id":request_id,"decision":"allow"}))
        .await
        .unwrap();
}

#[tokio::test]
async fn queued_messages_survive_a_restart_with_their_ids_and_edits() {
    let mut server = Server::start();
    let dir = server.folder("chat", "approval_allow.jsonl");
    let mut a = window(&server, "000000000000000a").await;
    let (id, _) = asking(&mut a, &dir, "write it").await;
    for text in ["then the docs", "and the tests"] {
        a.request(json!({"type":"session.send","session_id":id,"text":text}))
            .await
            .unwrap();
    }
    // Listed as soon as the send is answered, with the ids it was given.
    let queued = sessions(&mut a).await[0]["queued"].clone();
    let (first, second) = (queued[0]["id"].clone(), queued[1]["id"].clone());
    assert_ne!(first, second, "{queued}");
    let change = |item: &Value, rev: u64, op: Value| json!({"type":"session.queue","session_id":id,"item":item,"rev":rev,"op":op});
    a.request(change(
        &first,
        1,
        json!({"kind":"edit","text":"then the README"}),
    ))
    .await
    .unwrap();
    // Made against the rev before that edit: refused, nothing changes.
    let stale = a
        .request(change(&first, 1, json!({"kind":"withdraw"})))
        .await
        .unwrap_err();
    assert_eq!(stale["code"], "bad_request", "{stale}");
    let gone = a
        .request(change(&json!("q9"), 1, json!({"kind":"withdraw"})))
        .await
        .unwrap_err();
    assert_eq!(gone["code"], "not_found", "{gone}");
    let expected = json!([
        {"id":first,"rev":2,"text":"then the README"},
        {"id":second,"rev":1,"text":"and the tests"}
    ]);
    // Every window's list shows the queue.
    let listed_now = sessions(&mut a).await;
    assert_eq!(listed_now[0]["queued"], expected, "{listed_now:?}");
    let chat = listed_now[0]["chat_id"].as_str().unwrap().to_string();
    stored_chat_as(&server, &dir, &chat);

    stop_and_start(&mut server, &mut a).await;
    let mut b = window(&server, "000000000000000b").await;
    let again = listed(&mut b, &chat).await;
    // Back after a restart, they wait for a "send now".
    let expected = json!([
        {"id":first,"rev":2,"text":"then the README","waits":true},
        {"id":second,"rev":1,"text":"and the tests","waits":true}
    ]);
    assert_eq!(again["queued"], expected, "{again}");
    // Still editable, by the ids it had.
    b.request(
        json!({"type":"session.queue","session_id":again["session_id"],
                     "item":second,"rev":1,"op":{"kind":"withdraw"}}),
    )
    .await
    .unwrap();
    let after = listed(&mut b, &chat).await;
    assert_eq!(after["queued"], json!([expected[0]]), "{after}");
}

// A queue emptied before a restart started again at q1: an id a window
// still held named another message.
#[tokio::test]
async fn ids_given_before_a_restart_are_not_given_again() {
    let mut server = Server::start();
    let dir = asking_folder(&server, "chat", 3);
    let mut a = window(&server, "000000000000000a").await;
    let (id, request) = asking(&mut a, &dir, "write it").await;
    a.request(json!({"type":"session.send","session_id":id,"text":"then the docs"}))
        .await
        .unwrap();
    let given = sessions(&mut a).await[0]["queued"][0]["id"].clone();
    allow(&mut a, &id, &request).await;
    // The queued message's turn: the queue is empty again.
    let asked = a.events_until("approval_needed").await;
    allow(&mut a, &id, &asked.last().unwrap()["event"]["request_id"]).await;
    a.events_until("turn_ended").await;
    stored_chat_as(&server, &dir, ASKING_CHAT);
    let idle = Instant::now() + Duration::from_secs(10);
    while listed(&mut a, ASKING_CHAT).await["busy"] != false {
        assert!(Instant::now() < idle, "the queued turn did not end");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(listed(&mut a, ASKING_CHAT).await["queued"], Value::Null);

    stop_and_start(&mut server, &mut a).await;
    let mut b = window(&server, "000000000000000b").await;
    let again = listed(&mut b, ASKING_CHAT).await;
    let id = again["session_id"].clone();
    // A turn runs once it is sent: the next message waits.
    b.request(json!({"type":"session.send","session_id":id,"text":"once more"}))
        .await
        .unwrap();
    b.request(json!({"type":"session.send","session_id":id,"text":"after the restart"}))
        .await
        .unwrap();
    let queued = listed(&mut b, ASKING_CHAT).await["queued"].clone();
    assert_eq!(queued[0]["text"], "after the restart", "{queued}");
    assert_ne!(queued[0]["id"], given, "{queued}");
}

// "Send now" with no `claude` to start was told "not found", as if the
// message were gone, while it waited in the queue again.
#[tokio::test]
async fn send_now_that_cannot_start_claude_fails_as_claude_and_keeps_the_message() {
    let mut server = Server::start();
    let dir = server.folder("chat", "resume.jsonl");
    stored_chat(&server, &dir);
    let missing = server.temp.path().join("no-such-claude.exe");
    // A TOML string with escapes: a path may hold a quote (O'Neil).
    let path = missing.display().to_string().replace('\\', "/");
    fs::write(
        server.home.join("config.toml"),
        format!("claude = \"{}\"\n", path.replace('"', "\\\"")),
    )
    .unwrap();
    restart_with(
        &mut server,
        json!([{"chat_id":CHAT,"cwd":dir,
                "queued":[{"id":"q4","rev":1,"text":"kept"}],"queue_next":5}]),
    );
    let mut client = window(&server, "000000000000000a").await;
    let held = listed(&mut client, CHAT).await;
    let failed = client
        .request(
            json!({"type":"session.queue","session_id":held["session_id"],
                        "item":"q4","rev":1,"op":{"kind":"send_now"}}),
        )
        .await
        .unwrap_err();
    assert_eq!(failed["code"], "claude_failed", "{failed}");
    let after = listed(&mut client, CHAT).await;
    assert_eq!(
        after["queued"],
        json!([{"id":"q4","rev":1,"text":"kept","waits":true}]),
        "{after}"
    );
}

// A queue change was answered before it was kept: a crash right after
// the reply brought a withdrawn message back.
#[tokio::test]
async fn a_queue_change_answered_survives_a_crash_right_after() {
    let mut server = Server::start();
    let dir = server.folder("chat", "resume.jsonl");
    stored_chat(&server, &dir);
    restart_with(
        &mut server,
        json!([{"chat_id":CHAT,"cwd":dir,
                "queued":[{"id":"q4","rev":1,"text":"withdrawn"},
                          {"id":"q5","rev":1,"text":"edited"}],
                "queue_next":6}]),
    );
    let mut client = window(&server, "000000000000000a").await;
    let id = listed(&mut client, CHAT).await["session_id"].clone();
    for (item, op) in [
        ("q4", json!({"kind":"withdraw"})),
        ("q5", json!({"kind":"edit","text":"edited again"})),
    ] {
        client
            .request(json!({"type":"session.queue","session_id":id,
                            "item":item,"rev":1,"op":op}))
            .await
            .unwrap();
    }
    server.kill();
    server.restart();
    let mut again = window(&server, "000000000000000b").await;
    let held = listed(&mut again, CHAT).await;
    assert_eq!(
        held["queued"],
        json!([{"id":"q5","rev":2,"text":"edited again","waits":true}]),
        "{held}"
    );
}

// A message queued behind a first turn whose chat id had not come yet
// was dropped by a restart, with its thread.
#[tokio::test]
async fn a_queue_behind_a_first_turn_is_kept_when_the_chat_id_comes_late() {
    let mut server = Server::start();
    let dir = server.folder("chat", "approval_allow.jsonl");
    fs::write(
        dir.join("fake-claude.chaos.json"),
        json!({"line_delay_ms": 1000}).to_string(),
    )
    .unwrap();
    let mut a = window(&server, "000000000000000a").await;
    let opened = a
        .request(json!({"type":"session.open","cwd":dir}))
        .await
        .unwrap();
    let id = opened["session"]["session_id"].clone();
    for text in ["write it", "then the docs"] {
        a.request(json!({"type":"session.send","session_id":id,"text":text}))
            .await
            .unwrap();
    }
    let first = sessions(&mut a).await;
    assert_eq!(first[0]["queued"][0]["text"], "then the docs", "{first:?}");
    stored_chat_as(&server, &dir, ASKING_CHAT);

    stop_and_start(&mut server, &mut a).await;
    let mut b = window(&server, "000000000000000b").await;
    let again = listed(&mut b, ASKING_CHAT).await;
    assert_eq!(
        again["queued"],
        json!([{"id":"q1","rev":1,"text":"then the docs","waits":true}]),
        "{again}"
    );
}

// The chat id came, but Claude had not written the chat when the server
// stopped: the next server dropped the thread with its queue, as if
// Claude no longer had the chat.
#[tokio::test]
async fn a_queue_is_kept_when_its_chat_was_never_written() {
    let mut server = Server::start();
    let dir = server.folder("chat", "approval_allow.jsonl");
    // Claude writes no chat for it.
    fs::write(dir.join("fake-claude.no-store"), "").unwrap();
    let mut a = window(&server, "000000000000000a").await;
    let (id, _) = asking(&mut a, &dir, "write it").await;
    a.request(json!({"type":"session.send","session_id":id,"text":"then the docs"}))
        .await
        .unwrap();
    // Its first turn said its chat's id; Claude wrote no chat yet (it
    // has others, so its chats can be listed).
    listed(&mut a, ASKING_CHAT).await;
    stored_chat_as(&server, &dir, "c-other");

    stop_and_start(&mut server, &mut a).await;
    let mut b = window(&server, "000000000000000b").await;
    let deadline = Instant::now() + Duration::from_secs(10);
    let again = loop {
        let listed = sessions(&mut b).await;
        if let Some(found) = listed.into_iter().find(|s| !s["queued"].is_null()) {
            break found;
        }
        assert!(Instant::now() < deadline, "the queue was not kept");
        tokio::time::sleep(Duration::from_millis(20)).await;
    };
    assert_eq!(
        again["queued"],
        json!([{"id":"q1","rev":1,"text":"then the docs","waits":true}]),
        "{again}"
    );
    // It goes in a new chat: there is none to resume.
    assert_eq!(again["chat_id"], Value::Null, "{again}");
    assert_eq!(again["session_id"], id, "{again}");
    // Kept again by this server too.
    stop_and_start(&mut server, &mut b).await;
    let mut c = window(&server, "000000000000000c").await;
    let listed = sessions(&mut c).await;
    let found = listed.iter().find(|s| s["session_id"] == id);
    assert_eq!(
        found.map(|s| s["queued"].clone()),
        Some(json!([{"id":"q1","rev":1,"text":"then the docs","waits":true}])),
        "{listed:?}"
    );
}

// The whole text of every queued message went in each record: past the
// line limit, updates were dropped and sessions.list failed. A protocol-6
// client got the new field too.
#[tokio::test]
async fn a_long_queued_message_is_listed_by_its_start_and_old_clients_get_no_queue() {
    let server = Server::start();
    let dir = server.folder("chat", "approval_allow.jsonl");
    let mut a = window(&server, "000000000000000a").await;
    let mut old = server.client().await;
    let (id, _) = asking(&mut a, &dir, "write it").await;
    let long = "é".repeat(5000);
    a.request(json!({"type":"session.send","session_id":id,"text":long}))
        .await
        .unwrap();
    let listed = sessions(&mut a).await;
    let item = &listed[0]["queued"][0];
    assert_eq!(item["cut"], true, "{item}");
    let start = item["text"].as_str().unwrap();
    assert!(
        start.len() <= 4096 && long.starts_with(start),
        "{}",
        start.len()
    );
    // A window that saw only its start reads it whole, and edits it.
    let change = |rev: u64, op: Value| json!({"type":"session.queue","session_id":id,"item":item["id"],"rev":rev,"op":op});
    let whole = a.request(change(1, json!({"kind":"get"}))).await.unwrap();
    assert_eq!(whole["text"], long);
    assert_eq!(whole["rev"], 1);
    let longer = format!("{long} and more");
    a.request(change(1, json!({"kind":"edit","text":longer})))
        .await
        .unwrap();
    // Still cut, still editable: an edit that grew it past the start
    // listed did not lock it.
    let whole = a.request(change(2, json!({"kind":"get"}))).await.unwrap();
    assert_eq!(whole["text"], longer);
    a.request(change(2, json!({"kind":"edit","text":"short"})))
        .await
        .unwrap();
    let item = sessions(&mut a).await[0]["queued"][0].clone();
    assert_eq!(item["text"], "short", "{item}");
    assert_eq!(item["cut"], Value::Null, "{item}");

    let seen = sessions(&mut old).await;
    assert_eq!(seen[0]["queued"], Value::Null, "{seen:?}");
    assert_eq!(seen[0]["session_id"], id);
    a.request(change(3, json!({"kind":"withdraw"})))
        .await
        .unwrap();
    assert_eq!(sessions(&mut a).await[0]["queued"], Value::Null);
}

// Past the 3 seconds a stopping server waits for a first turn's chat id,
// the thread was not kept, and the messages queued behind that turn
// were lost.
#[tokio::test]
async fn a_queue_behind_a_first_turn_is_kept_when_the_chat_id_never_comes() {
    let mut server = Server::start();
    let dir = server.folder("chat", "approval_allow.jsonl");
    fs::write(
        dir.join("fake-claude.chaos.json"),
        json!({"line_delay_ms": 10_000}).to_string(),
    )
    .unwrap();
    let mut a = window(&server, "000000000000000a").await;
    let opened = a
        .request(json!({"type":"session.open","cwd":dir}))
        .await
        .unwrap();
    let id = opened["session"]["session_id"].clone();
    for text in ["write it", "then the docs"] {
        a.request(json!({"type":"session.send","session_id":id,"text":text}))
            .await
            .unwrap();
    }
    assert_eq!(
        sessions(&mut a).await[0]["queued"][0]["text"],
        "then the docs"
    );

    stop_and_start(&mut server, &mut a).await;
    fs::remove_file(dir.join("fake-claude.chaos.json")).unwrap();
    let mut b = window(&server, "000000000000000b").await;
    let deadline = Instant::now() + Duration::from_secs(10);
    let again = loop {
        let listed = sessions(&mut b).await;
        if let Some(found) = listed.into_iter().find(|s| !s["queued"].is_null()) {
            break found;
        }
        assert!(Instant::now() < deadline, "the queue was not kept");
        tokio::time::sleep(Duration::from_millis(20)).await;
    };
    assert_eq!(
        again["queued"],
        json!([{"id":"q1","rev":1,"text":"then the docs","waits":true}]),
        "{again}"
    );
    assert_eq!(again["chat_id"], Value::Null, "{again}");
    // It goes when asked, in a new chat.
    b.request(json!({"type":"session.open","session_id":again["session_id"],"cwd":dir}))
        .await
        .unwrap();
    b.request(
        json!({"type":"session.queue","session_id":again["session_id"],
                     "item":"q1","rev":1,"op":{"kind":"send_now"}}),
    )
    .await
    .unwrap();
    b.events_until("approval_needed").await;
}

// Nothing showed that an edited item kept its images across a restart,
// nor that they went to Claude with the edited text.
#[tokio::test]
async fn an_edited_item_with_images_is_sent_whole_after_a_restart() {
    let mut server = Server::start();
    let dir = asking_folder(&server, "chat", 2);
    let mut a = window(&server, "000000000000000a").await;
    let (id, _) = asking(&mut a, &dir, "write it").await;
    let image = json!({"kind":"image","media_type":"image/png","data":"iVBORw0K"});
    a.request(json!({"type":"session.send","session_id":id,"text":"look",
                     "attachments":[image]}))
        .await
        .unwrap();
    a.request(
        json!({"type":"session.queue","session_id":id,"item":"q1","rev":1,
                     "op":{"kind":"edit","text":"look at this"}}),
    )
    .await
    .unwrap();
    stored_chat_as(&server, &dir, ASKING_CHAT);

    stop_and_start(&mut server, &mut a).await;
    let mut b = window(&server, "000000000000000b").await;
    let again = listed(&mut b, ASKING_CHAT).await;
    assert_eq!(
        again["queued"],
        json!([{"id":"q1","rev":2,"text":"look at this","images":1,"waits":true}]),
        "{again}"
    );
    let whole = b
        .request(
            json!({"type":"session.queue","session_id":again["session_id"],
                        "item":"q1","rev":2,"op":{"kind":"get"}}),
        )
        .await
        .unwrap();
    assert_eq!(whole["attachments"], json!([image]), "{whole}");
    b.request(json!({"type":"session.open","session_id":again["session_id"],"cwd":dir}))
        .await
        .unwrap();
    b.request(
        json!({"type":"session.queue","session_id":again["session_id"],
                     "item":"q1","rev":2,"op":{"kind":"send_now"}}),
    )
    .await
    .unwrap();
    b.events_until("approval_needed").await;
    let log = fs::read_to_string(dir.join("fake-claude.log")).unwrap();
    let sent = (log.lines())
        .rfind(|l| l.contains("look at this"))
        .unwrap_or_else(|| panic!("{log}"));
    assert!(sent.contains("iVBORw0K"), "{sent}");
}

// Other windows could not tell whether a queue would go: "send now" of
// the message already first, during a turn, let a waiting queue go on
// but changed nothing in the record, so no window heard of it.
#[tokio::test]
async fn other_windows_see_which_queued_messages_wait() {
    let mut server = Server::start();
    let dir = asking_folder(&server, "chat", 2);
    let mut a = window(&server, "000000000000000a").await;
    let (id, _) = asking(&mut a, &dir, "write it").await;
    a.request(json!({"type":"session.send","session_id":id,"text":"then the docs"}))
        .await
        .unwrap();
    // Not kept across the restart: it does not wait.
    let before = sessions(&mut a).await;
    assert_eq!(
        before[0]["queued"],
        json!([{"id":"q1","rev":1,"text":"then the docs"}]),
        "{before:?}"
    );
    stored_chat_as(&server, &dir, ASKING_CHAT);

    stop_and_start(&mut server, &mut a).await;
    let mut b = window(&server, "000000000000000b").await;
    let mut c = window(&server, "000000000000000c").await;
    let held = listed(&mut b, ASKING_CHAT).await;
    let id = held["session_id"].clone();
    assert_eq!(held["queued"][0]["waits"], true, "{held}");
    // A new message starts a turn; the kept one still waits.
    b.request(json!({"type":"session.open","session_id":id,"cwd":dir}))
        .await
        .unwrap();
    b.request(json!({"type":"session.send","session_id":id,"text":"go on"}))
        .await
        .unwrap();
    b.events_until("approval_needed").await;
    let running = listed(&mut c, ASKING_CHAT).await;
    assert_eq!(running["queued"][0]["waits"], true, "{running}");
    // "Send now" of the first: it goes when the turn ends, and the
    // other window hears so.
    b.request(
        json!({"type":"session.queue","session_id":id,"item":"q1","rev":1,
                     "op":{"kind":"send_now"}}),
    )
    .await
    .unwrap();
    let (record, _) = c
        .news_until(|s| s["session_id"] == id && s["queued"][0]["waits"].is_null())
        .await;
    assert_eq!(
        record["queued"],
        json!([{"id":"q1","rev":1,"text":"then the docs"}]),
        "{record}"
    );
}

// A thread whose folder was gone was dropped with its queue: the next
// write of threads.json lost its messages.
#[tokio::test]
async fn a_thread_whose_folder_is_gone_is_held_again_for_its_queue() {
    let mut server = Server::start();
    let moved = server.folder("moved", "resume.jsonl");
    stored_chat_as(&server, &moved, "c-moved");
    fs::remove_dir_all(&moved).unwrap();
    restart_with(
        &mut server,
        json!([{"chat_id":"c-moved","cwd":moved,
                "queued":[{"id":"q2","rev":1,"text":"do not lose me"}],"queue_next":3}]),
    );
    let mut client = window(&server, "000000000000000a").await;
    let held = listed(&mut client, "c-moved").await;
    assert_eq!(
        held["queued"],
        json!([{"id":"q2","rev":1,"text":"do not lose me","waits":true}]),
        "{held}"
    );
    let whole = client
        .request(
            json!({"type":"session.queue","session_id":held["session_id"],
                        "item":"q2","rev":1,"op":{"kind":"get"}}),
        )
        .await
        .unwrap();
    assert_eq!(whole["text"], "do not lose me", "{whole}");
    let log = fs::read_to_string(server.home.join("server.log")).unwrap();
    assert!(log.contains("held again for its queue"), "{log}");
}

// A queued message sent at a turn's end stayed in threads.json until the
// next coalesced write: a crash right after brought it back, to send
// twice.
#[tokio::test]
async fn a_queued_message_sent_does_not_come_back_after_a_crash() {
    let mut server = Server::start();
    let dir = asking_folder(&server, "chat", 2);
    stored_chat_as(&server, &dir, ASKING_CHAT);
    let mut a = window(&server, "000000000000000a").await;
    let (id, request) = asking(&mut a, &dir, "write it").await;
    a.request(json!({"type":"session.send","session_id":id,"text":"then the docs"}))
        .await
        .unwrap();
    allow(&mut a, &id, &request).await;
    // The window hears the queued message went: kill at once.
    let seen = a.events_until("user").await;
    assert_eq!(seen.last().unwrap()["event"]["text"], "then the docs");
    server.kill();
    server.restart();
    let mut b = window(&server, "000000000000000b").await;
    let again = listed(&mut b, ASKING_CHAT).await;
    assert_eq!(again["queued"], Value::Null, "{again}");
}

// A message a script queued (`ctx.session:send()`) was answered before
// it was kept: a crash right after the reply lost it.
#[tokio::test]
async fn a_message_a_script_queued_is_kept_before_the_reply() {
    let mut server = Server::start();
    let scripts = server.home.join("scripts");
    fs::create_dir_all(&scripts).unwrap();
    fs::write(
        scripts.join("later.luau"),
        r#"h7.command("later", "Queue a message", function(args, ctx)
             ctx.session:send(args)
           end)"#,
    )
    .unwrap();
    let dir = asking_folder(&server, "chat", 1);
    stored_chat_as(&server, &dir, ASKING_CHAT);
    let mut a = window(&server, "000000000000000a").await;
    let (id, _) = asking(&mut a, &dir, "write it").await;
    let run = json!({"type":"command.run","session_id":id,"cwd":dir,
                     "name":"later","args":"then the docs"});
    assert_eq!(a.request(run).await.unwrap()["handled"], true);
    server.kill();
    server.restart();
    let mut b = window(&server, "000000000000000b").await;
    let again = listed(&mut b, ASKING_CHAT).await;
    assert_eq!(again["queued"][0]["text"], "then the docs", "{again}");
}

// A message a script queued from an event (or a timer: no request whose
// reply waits for the write) was shown to the window before it was
// kept: a crash right after lost it.
#[tokio::test]
async fn a_message_an_event_queued_is_kept_before_a_window_hears_of_it() {
    let mut server = Server::start();
    let scripts = server.home.join("scripts");
    fs::create_dir_all(&scripts).unwrap();
    fs::write(
        scripts.join("then.luau"),
        r#"h7.on("approval_needed", function(event, ctx)
             ctx.session:send("then the docs")
           end)"#,
    )
    .unwrap();
    let dir = asking_folder(&server, "chat", 1);
    stored_chat_as(&server, &dir, ASKING_CHAT);
    let mut a = window(&server, "000000000000000a").await;
    asking(&mut a, &dir, "write it").await;
    // The window hears it is queued: kill at once.
    loop {
        let updated = a.events_until("session_updated").await;
        let record = &updated.last().unwrap()["event"]["session"];
        if record["queued"][0]["text"] == "then the docs" {
            break;
        }
    }
    server.kill();
    server.restart();
    let mut b = window(&server, "000000000000000b").await;
    let again = listed(&mut b, ASKING_CHAT).await;
    assert_eq!(again["queued"][0]["text"], "then the docs", "{again}");
}

// "Queued: ..." went to the thread's windows straight from the send,
// before the queue was kept: a crash right after a window heard it lost
// the message.
#[tokio::test]
async fn a_message_a_window_heard_was_queued_survives_a_crash() {
    let mut server = Server::start();
    let dir = asking_folder(&server, "chat", 1);
    stored_chat_as(&server, &dir, ASKING_CHAT);
    let mut a = window(&server, "000000000000000a").await;
    let (id, _) = asking(&mut a, &dir, "write it").await;
    let mut b = window(&server, "000000000000000b").await;
    b.request(json!({"type":"session.open","session_id":id,"cwd":dir}))
        .await
        .unwrap();
    // Not waited for: the other window hears it first.
    let send = json!({"type":"session.send","session_id":id,"text":"then the docs","id":99});
    a.send_line(&format!("{send}\n")).await;
    loop {
        let seen = b.events_until("notice").await;
        let text = seen.last().unwrap()["event"]["text"]
            .as_str()
            .unwrap_or_default();
        if text.starts_with("Queued") {
            break;
        }
    }
    server.kill();
    server.restart();
    let mut c = window(&server, "000000000000000c").await;
    let again = listed(&mut c, ASKING_CHAT).await;
    assert_eq!(again["queued"][0]["text"], "then the docs", "{again}");
}

// `steer` was read from `session.send` and nothing tested it: a steer
// during a turn of a CLI that takes none goes first in the queue.
#[tokio::test]
async fn a_steer_during_a_turn_goes_first_in_the_queue() {
    let server = Server::start();
    let dir = asking_folder(&server, "chat", 1);
    let mut a = window(&server, "000000000000000a").await;
    let (id, _) = asking(&mut a, &dir, "write it").await;
    a.request(json!({"type":"session.send","session_id":id,"text":"then the docs"}))
        .await
        .unwrap();
    let steer = json!({"type":"session.send","session_id":id,"text":"stop, use tabs","steer":true});
    a.request(steer).await.unwrap();
    loop {
        let seen = a.events_until("notice").await;
        let text = seen.last().unwrap()["event"]["text"]
            .as_str()
            .unwrap_or_default();
        if text.starts_with("Queued first") {
            break;
        }
    }
    let queued = sessions(&mut a).await[0]["queued"].clone();
    assert_eq!(queued[0]["text"], "stop, use tabs", "{queued}");
    assert_eq!(queued[1]["text"], "then the docs", "{queued}");
}

/// The environments fake-claude logged in `dir` for the chat's launches
/// (not one-off calls, such as a plugin's titles), oldest first.
fn launched_envs(dir: &Path) -> Vec<Value> {
    let lines: Vec<Value> = fs::read_to_string(dir.join("fake-claude.log"))
        .unwrap_or_default()
        .lines()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .collect();
    (lines.windows(2))
        .filter(|w| {
            w[0].as_array()
                .is_some_and(|a| a.contains(&json!("--input-format")))
        })
        .filter_map(|w| w[1].get("env").cloned())
        .collect()
}

/// The notices `/info` shows for thread `id`.
async fn info(client: &mut Client, id: &Value, dir: &Path) -> Vec<String> {
    let run = json!({"type":"command.run","session_id":id,"cwd":dir,"name":"info","args":""});
    client.request(run).await.unwrap();
    let mut lines = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(10);
    while !lines.iter().any(|l: &String| l.starts_with(".h7/env.toml")) {
        let left = deadline.saturating_duration_since(Instant::now());
        let message = client.next_within(left).await.expect("the notices come");
        if message["type"] == "ui" && message["piece"]["kind"] == "notice" {
            lines.push(message["piece"]["text"].as_str().unwrap().to_string());
        }
    }
    lines
}

#[tokio::test]
async fn a_thread_keeps_the_environment_of_the_shell_that_opened_it_across_a_restart() {
    // A variable only the server has: what a window sends of it is never
    // used.
    let mut server = Server::start_with(&[("H7_TEST_UNSHARED", "server")]);
    let dir = server.folder("chat", "resume.jsonl");
    stored_chat(&server, &dir);
    fs::write(
        dir.join("fake-claude.log-env"),
        "PATH\nVIRTUAL_ENV\nH7_TEST_UNSHARED\n",
    )
    .unwrap();
    // Each shell its own PATH, of the test's folders only: none is a link
    // the thread would pin, or has a Node (config.toml names
    // fake-claude, so it needs no PATH).
    let shell_path = |name: &str| {
        let dirs = [name, "tools"].map(|d| server.temp.path().join(d));
        std::env::join_paths(dirs).unwrap().into_string().unwrap()
    };
    let (path_a, path_b) = (shell_path("shell-a"), shell_path("shell-b"));
    let mut a = server.client().await;
    let opened = a
        .request(json!({"type":"session.open","cwd":dir,
                        "env":{"PATH":path_a,"VIRTUAL_ENV":"/venv-a","H7_TEST_UNSHARED":"window"}}))
        .await
        .unwrap();
    let id = opened["session"]["session_id"].clone();
    a.request(json!({"type":"session.send","session_id":id,"text":"hi"}))
        .await
        .unwrap();
    a.events_until("turn_ended").await;
    let lines = info(&mut a, &id, &dir).await;
    assert!(
        lines.contains(&"Python: venv /venv-a".to_string()),
        "{lines:?}"
    );
    let deadline = Instant::now() + Duration::from_secs(10);
    while !fs::read_to_string(server.home.join("threads.json"))
        .unwrap_or_default()
        .contains("/venv-a")
    {
        assert!(Instant::now() < deadline, "the environment was not kept");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let kept = fs::read_to_string(server.home.join("threads.json")).unwrap();
    assert!(!kept.contains("H7_TEST_UNSHARED"), "{kept}");

    stop_and_start(&mut server, &mut a).await;
    let mut b = server.client().await;
    let again = listed(&mut b, CHAT).await;
    // Another shell attaches: the thread keeps the environment it had.
    b.request(
        json!({"type":"session.open","session_id":again["session_id"],"cwd":"",
                     "env":{"PATH":path_b,"VIRTUAL_ENV":"/venv-b"}}),
    )
    .await
    .unwrap();
    b.request(json!({"type":"session.send","session_id":again["session_id"],"text":"more"}))
        .await
        .unwrap();
    b.events_until("turn_ended").await;
    let envs = launched_envs(&dir);
    let log = fs::read_to_string(dir.join("fake-claude.log")).unwrap_or_default();
    assert_eq!(envs.len(), 2, "{envs:?} {log}");
    for env in &envs {
        assert_eq!(env["PATH"], path_a.as_str(), "{envs:?}");
        assert_eq!(env["VIRTUAL_ENV"], "/venv-a", "{envs:?}");
        assert_eq!(env["H7_TEST_UNSHARED"], "server", "{envs:?}");
    }
}
