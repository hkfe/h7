//! The five rules of threads, each pinned by tests against a real server:
//!
//! 1. A thread belongs to the server and lives until it is closed.
//! 2. A client attaches to one thread and gets the history, then
//!    everything new, in order.
//! 3. Anything a client does goes to the thread, and every attached client
//!    sees the result.
//! 4. An idle thread's `claude` sleeps and wakes with `--resume`.
//! 5. A dropped client reconnects and attaches again.

#![allow(clippy::expect_used, clippy::unwrap_used)]

mod support;

use std::fs;
use std::path::Path;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use support::{Client, Server, project_key};

/// The chat id `resume.jsonl` reports.
const CHAT: &str = "00000000-0000-0000-0000-000000000000";

/// The idle time of the servers that test sleeping.
const IDLE_MS: u64 = 100;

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

/// fake-claude's script in `dir`: `text.jsonl` with `deltas` text deltas
/// after its first line.
fn chatty(dir: &Path, deltas: usize) {
    let fixture =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../h7-claude/tests/fixtures/text.jsonl");
    let text = fs::read_to_string(fixture).unwrap();
    let mut lines: Vec<String> = text.lines().map(str::to_string).collect();
    let delta = json!({"type":"stream_event","event":{"type":"content_block_delta","index":0,
                       "delta":{"type":"text_delta","text":"z"}}});
    for _ in 0..deltas {
        lines.insert(1, delta.to_string());
    }
    fs::write(dir.join("fake-claude.jsonl"), lines.join("\n") + "\n").unwrap();
}

/// The chat launches fake-claude logged in `dir` (not one-off calls).
/// Only whole lines: one read while fake-claude writes it has its first
/// bytes (`stream-json` among them) but not yet its `--resume`.
fn launches(dir: &Path) -> Vec<String> {
    let log = fs::read_to_string(dir.join("fake-claude.log")).unwrap_or_default();
    (log.split_inclusive('\n'))
        .filter_map(|l| l.strip_suffix('\n'))
        .map(|l| l.trim_end_matches('\r'))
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

async fn record(client: &mut Client, id: &Value) -> Option<Value> {
    (sessions(client).await.into_iter()).find(|s| &s["session_id"] == id)
}

/// Waits until `done` holds for the list of threads.
async fn until_listed(client: &mut Client, what: &str, done: impl Fn(&[Value]) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if done(&sessions(client).await) {
            return;
        }
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// Waits until threads.json holds `text`.
async fn kept(server: &Server, text: &str) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !fs::read_to_string(server.home.join("threads.json"))
        .unwrap_or_default()
        .contains(text)
    {
        assert!(Instant::now() < deadline, "threads.json never held {text}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// Opens `body` (a `session.open`); the thread's id.
async fn open(client: &mut Client, body: Value) -> Value {
    let mut request = json!({"type":"session.open"});
    request
        .as_object_mut()
        .unwrap()
        .extend(body.as_object().unwrap().clone());
    let opened = client.request(request).await.unwrap();
    opened["session"]["session_id"].clone()
}

async fn send(client: &mut Client, id: &Value, text: &str) {
    client
        .request(json!({"type":"session.send","session_id":id,"text":text}))
        .await
        .unwrap();
}

/// The live events of one thread, records left out.
fn of(events: &[Value], id: &Value) -> Vec<Value> {
    (events.iter())
        .filter(|e| &e["session_id"] == id && e["event"]["kind"] != "session_updated")
        .cloned()
        .collect()
}

// Rule 1.

#[tokio::test]
async fn rule1_a_thread_outlives_its_windows() {
    let server = Server::start();
    let dir = server.folder("chat", "text.jsonl");
    let mut a = server.client().await;
    let id = open(&mut a, json!({"cwd":dir})).await;
    send(&mut a, &id, "hi").await;
    a.events_until("turn_ended").await;
    drop(a);

    let mut b = server.client().await;
    until_listed(&mut b, "A's thread, with no window", |all| {
        all.iter()
            .any(|s| s["session_id"] == id && s["attached_clients"] == 0)
    })
    .await;
    let attached = b
        .request(json!({"type":"session.open","session_id":id,"cwd":""}))
        .await
        .unwrap();
    let kinds: Vec<&str> = (attached["transcript"].as_array().unwrap().iter())
        .filter_map(|e| e["kind"].as_str())
        .collect();
    assert!(
        kinds.contains(&"user") && kinds.contains(&"text"),
        "{kinds:?}"
    );
    assert_eq!(attached["transcript"][0]["text"], "hi");
}

#[tokio::test]
async fn rule1_only_close_ends_a_thread() {
    let mut server = Server::start();
    let dir = server.folder("chat", "resume.jsonl");
    stored_chat(&server, &dir, CHAT);
    let mut a = server.client().await;
    let mut b = server.client().await;
    let id = open(&mut a, json!({"chat_id":CHAT,"cwd":dir})).await;
    b.request(json!({"type":"session.open","session_id":id,"cwd":""}))
        .await
        .unwrap();
    kept(&server, CHAT).await;

    a.request(json!({"type":"session.close","session_id":id}))
        .await
        .unwrap();
    let ended = b.events_until("ended").await;
    assert_eq!(ended.last().unwrap()["session_id"], id);
    for client in [&mut a, &mut b] {
        loop {
            let news = client.news().await.unwrap();
            if (news["removed"].as_array()).is_some_and(|r| r.contains(&id)) {
                break;
            }
        }
    }

    // Gone for good: the next server does not hold it again. The reply
    // and the news come before threads.json is written: the restart (a
    // crash) waits for the write.
    let deadline = Instant::now() + Duration::from_secs(10);
    while fs::read_to_string(server.home.join("threads.json"))
        .unwrap_or_default()
        .contains(id.as_str().unwrap())
    {
        assert!(Instant::now() < deadline, "threads.json still holds {id}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    server.restart();
    let mut c = server.client().await;
    assert_eq!(sessions(&mut c).await, Vec::<Value>::new());
}

#[tokio::test]
async fn rule1_an_empty_thread_ends_when_its_last_window_leaves() {
    let server = Server::start();
    let dir = server.folder("chat", "text.jsonl");
    let mut a = server.client().await;
    let mut b = server.client().await;
    let mut c = server.client().await;
    let fresh = open(&mut a, json!({"cwd":dir})).await;
    b.request(json!({"type":"session.open","session_id":fresh,"cwd":""}))
        .await
        .unwrap();
    // A leaves, B is still on it: it stays.
    a.request(json!({"type":"session.detach","session_id":fresh}))
        .await
        .unwrap();
    assert!(record(&mut c, &fresh).await.is_some());
    // The last window goes: nothing was ever in it, so it ends.
    drop(b);
    until_listed(&mut c, "the empty thread to end", |all| {
        all.iter().all(|s| s["session_id"] != fresh)
    })
    .await;

    // A window that opens another thread leaves its empty one too.
    let first = open(&mut a, json!({"cwd":dir})).await;
    let second = open(&mut a, json!({"cwd":dir})).await;
    until_listed(&mut c, "the first empty thread to end", |all| {
        all.iter().all(|s| s["session_id"] != first)
            && all.iter().any(|s| s["session_id"] == second)
    })
    .await;

    // One with a message in it stays when its window leaves.
    send(&mut a, &second, "hi").await;
    a.events_until("turn_ended").await;
    a.request(json!({"type":"session.detach","session_id":second}))
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(record(&mut c, &second).await.is_some());
}

#[tokio::test]
async fn rule1_a_mode_change_does_not_keep_an_empty_thread() {
    let server = Server::start();
    let dir = server.folder("chat", "text.jsonl");
    let mut a = server.client().await;
    let fresh = open(&mut a, json!({"cwd":dir})).await;
    a.request(json!({"type":"session.set_mode","session_id":fresh,"mode":"plan"}))
        .await
        .unwrap();
    a.request(json!({"type":"session.set_model","session_id":fresh,"model":"haiku"}))
        .await
        .unwrap();
    a.request(json!({"type":"session.detach","session_id":fresh}))
        .await
        .unwrap();
    until_listed(&mut a, "the empty thread to end", |all| {
        all.iter().all(|s| s["session_id"] != fresh)
    })
    .await;
}

// Rule 2.

#[tokio::test]
async fn rule2_attach_gets_history_then_everything_new_in_order() {
    let server = Server::start();
    let dir = server.folder("chatty", "text.jsonl");
    let deltas = 5_000;
    chatty(&dir, deltas);
    // Claude holds the rest of its answer after the last delta (the init
    // line is the first) until B is on the thread: on a fast machine the
    // turn could end before B opened it, and B would hear no turn_ended.
    fs::write(
        dir.join("fake-claude.chaos.json"),
        json!({"pause_after_lines": 1 + deltas}).to_string(),
    )
    .unwrap();
    let mut a = server.client().await;
    let id = open(&mut a, json!({"cwd":dir})).await;
    send(&mut a, &id, "hi").await;
    // B attaches while the answer streams.
    a.events_until("text_delta").await;
    let mut b = server.client().await;
    let attached = b
        .request(json!({"type":"session.open","session_id":id,"cwd":""}))
        .await
        .unwrap();
    let seq = attached["seq"].as_u64().unwrap();
    assert!(seq > 0);
    assert_eq!(attached["transcript"][0]["kind"], "user");
    fs::write(dir.join("fake-claude.go"), "").unwrap();

    let seen_by_a = of(&a.events_until("turn_ended").await, &id);
    let seen_by_b = of(&b.events_until("turn_ended").await, &id);
    // B's first live event is the one after its transcript, none missing.
    let seqs: Vec<u64> = (seen_by_b.iter())
        .map(|e| e["seq"].as_u64().unwrap())
        .collect();
    assert_eq!(seqs[0], seq + 1, "{seqs:?}");
    assert!(seqs.windows(2).all(|w| w[1] == w[0] + 1), "{seqs:?}");
    // And exactly what A saw from that point.
    let a_after: Vec<Value> = (seen_by_a.into_iter())
        .filter(|e| e["seq"].as_u64().unwrap() > seq)
        .collect();
    assert_eq!(seen_by_b, a_after);
}

#[tokio::test]
async fn rule2_attaching_elsewhere_moves_the_window() {
    let server = Server::start();
    let dir = server.folder("chat", "text.jsonl");
    // Two turns.
    let turn = fs::read_to_string(dir.join("fake-claude.jsonl")).unwrap();
    fs::write(dir.join("fake-claude.jsonl"), turn.repeat(2)).unwrap();
    let other = server.folder("other", "text.jsonl");
    let mut a = server.client().await;
    let mut b = server.client().await;
    let first = open(&mut a, json!({"cwd":dir})).await;
    send(&mut a, &first, "hi").await;
    a.events_until("turn_ended").await;
    // A goes to another thread: it is off the first.
    let second = open(&mut a, json!({"cwd":other})).await;
    let listed = sessions(&mut b).await;
    let count = |id: &Value| {
        (listed.iter())
            .find(|s| &s["session_id"] == id)
            .map(|s| s["attached_clients"].clone())
    };
    assert_eq!(count(&first), Some(json!(0)));
    assert_eq!(count(&second), Some(json!(1)));

    // What happens on the first now reaches B, not A.
    let attached = b
        .request(json!({"type":"session.open","session_id":first,"cwd":""}))
        .await
        .unwrap();
    let from = attached["seq"].as_u64().unwrap();
    send(&mut b, &first, "more").await;
    b.events_until("turn_ended").await;
    // Everything sent to A before this reply is read by now.
    sessions(&mut a).await;
    let leaked: Vec<Value> = (a.queued().into_iter())
        .filter(|m| m["type"] == "event" && m["session_id"] == first)
        .filter(|m| m["seq"].as_u64().unwrap() > from)
        .collect();
    assert!(leaked.is_empty(), "{leaked:?}");
}

// Rule 3.

#[tokio::test]
async fn rule3_what_one_window_does_every_window_sees() {
    let server = Server::start();
    let dir = server.folder("chat", "approval_allow.jsonl");
    let mut a = server.client().await;
    let mut b = server.client().await;
    let id = open(&mut a, json!({"cwd":dir})).await;
    b.request(json!({"type":"session.open","session_id":id,"cwd":""}))
        .await
        .unwrap();

    // A sets the mode: B's record follows.
    a.request(json!({"type":"session.set_mode","session_id":id,"mode":"plan"}))
        .await
        .unwrap();
    loop {
        let updated = b.events_until("session_updated").await;
        if updated.last().unwrap()["event"]["session"]["mode"] == "plan" {
            break;
        }
    }

    // A sends: B sees the message and the approval.
    send(&mut a, &id, "write it").await;
    let seen = b.events_until("approval_needed").await;
    assert!(
        (seen.iter()).any(|e| e["event"]["kind"] == "user" && e["event"]["text"] == "write it"),
        "{seen:?}"
    );
    let request_id = seen.last().unwrap()["event"]["request_id"].clone();
    // B answers: A sees it answered, and the turn go on.
    b.request(json!({"type":"session.approve","session_id":id,
                     "request_id":request_id,"decision":"allow"}))
        .await
        .unwrap();
    let after = a.events_until("approval_resolved").await;
    assert_eq!(after.last().unwrap()["event"]["request_id"], request_id);
    a.events_until("turn_ended").await;
    b.events_until("turn_ended").await;
}

// Rule 4.

#[tokio::test]
async fn rule4_an_idle_thread_sleeps_and_a_send_wakes_it_with_resume() {
    let server = Server::start_with(&[("H7_IDLE_TIMEOUT_MS", &IDLE_MS.to_string())]);
    let dir = server.folder("chat", "resume.jsonl");
    stored_chat(&server, &dir, CHAT);
    let mut a = server.client().await;
    let id = open(&mut a, json!({"chat_id":CHAT,"cwd":dir})).await;
    send(&mut a, &id, "hi").await;
    a.events_until("turn_ended").await;
    a.request(json!({"type":"session.detach","session_id":id}))
        .await
        .unwrap();
    until_listed(&mut a, "the thread to sleep", |all| {
        all.iter()
            .any(|s| s["session_id"] == id && s["dormant"] == true)
    })
    .await;

    // A message wakes it: the same thread, its claude resumed. No window
    // is on it, so the turn is seen in fake-claude's log (it may end, and
    // the thread sleep again, before a window could attach).
    send(&mut a, &id, "more").await;
    let deadline = Instant::now() + Duration::from_secs(10);
    while launches(&dir).len() < 2 {
        assert!(Instant::now() < deadline, "no second launch");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let launched = launches(&dir);
    assert_eq!(launched.len(), 2, "{launched:?}");
    assert!(launched[1].contains("--resume") && launched[1].contains(CHAT));
    let attached = a
        .request(json!({"type":"session.open","session_id":id,"cwd":""}))
        .await
        .unwrap();
    assert_eq!(attached["session"]["session_id"], id);
    assert_eq!(attached["transcript"][0]["text"], "earlier question");
}

#[tokio::test]
async fn rule4_attach_and_sleep_racing_never_lose_the_transcript() {
    let server = Server::start_with(&[("H7_IDLE_TIMEOUT_MS", &IDLE_MS.to_string())]);
    let dir = server.folder("chat", "resume.jsonl");
    stored_chat(&server, &dir, CHAT);
    let mut a = server.client().await;
    let id = open(&mut a, json!({"chat_id":CHAT,"cwd":dir})).await;
    for n in 0..40u64 {
        a.request(json!({"type":"session.detach","session_id":id}))
            .await
            .unwrap();
        // Around the moment the sweep puts it to sleep.
        tokio::time::sleep(Duration::from_millis(IDLE_MS + (n % 8) * 5)).await;
        let attached = a
            .request(json!({"type":"session.open","session_id":id,"cwd":""}))
            .await
            .unwrap();
        assert_eq!(
            attached["transcript"][0]["text"], "earlier question",
            "round {n}: {attached}"
        );
    }
}

// Rule 5.

#[tokio::test]
async fn rule5_reconnect_after_a_restart_keeps_the_threads_settings() {
    let mut server = Server::start();
    let dir = server.folder("chat", "resume.jsonl");
    stored_chat(&server, &dir, CHAT);
    let mut a = server.client().await;
    let id = open(&mut a, json!({"chat_id":CHAT,"cwd":dir})).await;
    for (kind, key, value) in [
        ("session.set_mode", "mode", "plan"),
        ("session.set_model", "model", "haiku"),
    ] {
        a.request(json!({"type":kind,"session_id":id,key:value}))
            .await
            .unwrap();
    }
    kept(&server, "\"haiku\"").await;
    kept(&server, "\"plan\"").await;

    // A crash, and the window comes back at once.
    server.restart();
    let mut a = server.client().await;
    let opened = a
        .request(json!({"type":"session.open","chat_id":CHAT,"cwd":dir}))
        .await
        .unwrap();
    assert_eq!(opened["session"]["mode"], "plan");
    assert_eq!(opened["session"]["model"], "haiku");
    assert_eq!(opened["transcript"][0]["text"], "earlier question");
}

#[tokio::test]
async fn rule5_two_windows_come_back_to_their_own_threads_after_a_real_restart() {
    let mut server = Server::start();
    let dir = server.folder("chat", "resume.jsonl");
    let other = server.folder("other", "resume.jsonl");
    stored_chat(&server, &dir, CHAT);
    let second_chat = "11111111-1111-1111-1111-111111111111";
    stored_chat(&server, &other, second_chat);
    let mut a = server.client().await;
    let mut b = server.client().await;
    let mut c = server.client().await;
    // C's thread has no chat: it is not kept, and its id is not reused.
    let fresh = open(&mut c, json!({"cwd":dir})).await;
    let on_a = open(&mut a, json!({"chat_id":CHAT,"cwd":dir})).await;
    let on_b = open(&mut b, json!({"chat_id":second_chat,"cwd":other})).await;
    kept(&server, second_chat).await;
    kept(&server, CHAT).await;

    server.restart();
    let mut a = server.client().await;
    let mut b = server.client().await;
    let mut c = server.client().await;
    // Each window attaches to its thread by id again, and finds its chat.
    for (client, id, chat) in [(&mut a, &on_a, CHAT), (&mut b, &on_b, second_chat)] {
        let attached = client
            .request(json!({"type":"session.open","session_id":id,"cwd":""}))
            .await
            .unwrap();
        assert_eq!(attached["session"]["chat_id"], chat);
        assert_eq!(attached["transcript"][0]["text"], "earlier question");
    }
    // The window whose thread had no chat finds no other's thread: it
    // gets a new one in its folder.
    let new = open(&mut c, json!({"session_id":fresh,"cwd":dir})).await;
    assert!(new != on_a && new != on_b && new != fresh, "{new}");
}

#[tokio::test]
async fn rule5_ids_and_seqs_are_ordered_across_a_real_restart() {
    let mut server = Server::start();
    let dir = server.folder("chat", "resume.jsonl");
    stored_chat(&server, &dir, CHAT);
    let mut a = Client::connect(&server.endpoint).await;
    let before = a.hello().await["epoch"].as_u64().unwrap();
    let id = open(&mut a, json!({"chat_id":CHAT,"cwd":dir})).await;
    send(&mut a, &id, "hi").await;
    let seen = a.events_until("turn_ended").await;
    let last = seen.last().unwrap()["seq"].as_u64().unwrap();
    kept(&server, CHAT).await;

    server.restart();
    let mut a = Client::connect(&server.endpoint).await;
    let after = a.hello().await["epoch"].as_u64().unwrap();
    assert!(after > before, "{before} then {after}");
    let opened = a
        .request(json!({"type":"session.open","session_id":id,"cwd":dir}))
        .await
        .unwrap();
    // The same thread, and its cursor after the restart is past any
    // before it, though its seq started again.
    assert_eq!(opened["session"]["session_id"], id);
    let seq = opened["seq"].as_u64().unwrap();
    assert!(
        (after, seq) > (before, last),
        "({before}, {last}) then ({after}, {seq})"
    );
}
