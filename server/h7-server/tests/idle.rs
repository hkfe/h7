//! Sessions nobody uses go dormant: their `claude` stops, but they stay
//! listed, and the next message resumes them with `--resume`.

#![allow(clippy::expect_used, clippy::unwrap_used)]

mod support;

use std::fs;
use std::path::Path;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use support::{Client, Server, project_key};

/// The idle time the test server uses instead of 30 minutes.
const IDLE_MS: u64 = 300;
/// The chat id `resume.jsonl` reports.
const CHAT: &str = "00000000-0000-0000-0000-000000000000";

fn idle_server() -> Server {
    Server::start_with(&[("H7_IDLE_TIMEOUT_MS", &IDLE_MS.to_string())])
}

async fn session_ids(client: &mut Client) -> Vec<Value> {
    let listed = client
        .request(json!({"type":"sessions.list"}))
        .await
        .unwrap();
    listed["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["session_id"].clone())
        .collect()
}

async fn record(client: &mut Client, id: &Value) -> Option<Value> {
    let listed = client
        .request(json!({"type":"sessions.list"}))
        .await
        .unwrap();
    (listed["sessions"].as_array().unwrap().iter())
        .find(|s| &s["session_id"] == id)
        .cloned()
}

/// Waits for session `id` to go dormant; it stays listed.
async fn wait_dormant(client: &mut Client, id: &Value) -> Value {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let found = record(client, id).await.expect("the session is listed");
        if found["dormant"] == true {
            return found;
        }
        assert!(Instant::now() < deadline, "session {id} did not go dormant");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// Waits for the session to go idle after a turn.
async fn finish_turn(client: &mut Client) {
    client.events_until("turn_ended").await;
    let status = client.events_until("status").await;
    assert_eq!(status.last().unwrap()["event"]["busy"], false);
}

/// A chat Claude has stored for `dir`, with the id `resume.jsonl` reports.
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

#[tokio::test]
async fn an_idle_session_goes_dormant_and_a_message_resumes_it() {
    let server = idle_server();
    let dir = server.folder("chat", "resume.jsonl");
    stored_chat(&server, &dir);
    let mut a = server.client().await;
    let opened = a
        .request(json!({"type":"session.open","chat_id":CHAT,"cwd":dir}))
        .await
        .unwrap();
    let id = opened["session"]["session_id"].clone();
    a.request(json!({"type":"session.send","session_id":id,"text":"hi"}))
        .await
        .unwrap();
    finish_turn(&mut a).await;

    // Kept while a client is attached.
    tokio::time::sleep(Duration::from_millis(IDLE_MS * 3)).await;
    assert_ne!(record(&mut a, &id).await.unwrap()["dormant"], true);

    a.request(json!({"type":"session.detach","session_id":id}))
        .await
        .unwrap();
    let dormant = wait_dormant(&mut a, &id).await;
    // Listed as it was.
    assert_eq!(dormant["chat_id"], CHAT);
    assert_ne!(dormant["title"], "");
    assert_eq!(dormant["busy"], false);
    let log = fs::read_to_string(server.home.join("server.log")).unwrap();
    assert!(log.contains("idle, dormant"), "{log}");
    // Its claude stopped.
    let deadline = Instant::now() + Duration::from_secs(10);
    while !fs::read_to_string(dir.join("fake-claude.log"))
        .unwrap_or_default()
        .contains("\"exit\"")
    {
        assert!(Instant::now() < deadline, "claude did not stop");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    // A window opens it: the same session, its chat read again.
    let attached = a
        .request(json!({"type":"session.open","session_id":id,"cwd":""}))
        .await
        .unwrap();
    assert_eq!(attached["transcript"][0]["text"], "earlier question");
    a.request(json!({"type":"session.send","session_id":id,"text":"more"}))
        .await
        .unwrap();
    a.events_until("turn_ended").await;
    let launches: Vec<String> = fs::read_to_string(dir.join("fake-claude.log"))
        .unwrap()
        .lines()
        .filter(|l| l.starts_with('['))
        // Chats, not the autotitle plugin's one-off calls.
        .filter(|l| l.contains("stream-json"))
        .map(str::to_string)
        .collect();
    assert_eq!(launches.len(), 2, "{launches:?}");
    assert!(launches[1].contains("--resume") && launches[1].contains(CHAT));
    assert_ne!(record(&mut a, &id).await.unwrap()["dormant"], true);
}

#[tokio::test]
async fn a_message_wakes_a_dormant_session_no_window_shows() {
    let server = idle_server();
    let dir = server.folder("chat", "resume.jsonl");
    // The launch can be logged while the hub still shows the old idle
    // record. Hold the turn at init until the hub reports it busy.
    let pause = json!({"pause_after_lines": 1});
    fs::write(dir.join("fake-claude.chaos.json"), pause.to_string()).unwrap();
    stored_chat(&server, &dir);
    let mut a = server.client().await;
    let opened = a
        .request(json!({"type":"session.open","chat_id":CHAT,"cwd":dir}))
        .await
        .unwrap();
    let id = opened["session"]["session_id"].clone();
    a.request(json!({"type":"session.detach","session_id":id}))
        .await
        .unwrap();
    wait_dormant(&mut a, &id).await;
    // Sent to without a window: it wakes, and a window that comes later
    // gets the stored chat and the new turn, in order.
    a.request(json!({"type":"session.send","session_id":id,"text":"more"}))
        .await
        .unwrap();
    a.news_until(|s| s["session_id"] == id && s["busy"] == true)
        .await;
    fs::write(dir.join("fake-claude.go"), "").unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    while record(&mut a, &id).await.unwrap()["busy"] == true
        || !fs::read_to_string(dir.join("fake-claude.log"))
            .unwrap_or_default()
            .contains("--resume")
    {
        assert!(Instant::now() < deadline, "the turn did not run");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let attached = a
        .request(json!({"type":"session.open","session_id":id,"cwd":""}))
        .await
        .unwrap();
    let texts: Vec<&str> = (attached["transcript"].as_array().unwrap().iter())
        .filter(|e| e["kind"] == "user")
        .filter_map(|e| e["text"].as_str())
        .collect();
    assert_eq!(texts, ["earlier question", "more"]);
}

#[tokio::test]
async fn a_session_waiting_for_an_approval_is_kept_without_clients() {
    let server = idle_server();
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
    drop(a);

    tokio::time::sleep(Duration::from_millis(IDLE_MS * 4)).await;
    let mut b = server.client().await;
    assert!(session_ids(&mut b).await.contains(&id));

    // Once answered and finished, it goes like any other.
    b.request(json!({"type":"session.open","session_id":id,"cwd":""}))
        .await
        .unwrap();
    b.request(json!({"type":"session.approve","session_id":id,
                     "request_id":request_id,"decision":"allow"}))
        .await
        .unwrap();
    finish_turn(&mut b).await;
    b.request(json!({"type":"session.detach","session_id":id}))
        .await
        .unwrap();
    wait_dormant(&mut b, &id).await;
}

// Idle sessions resting together stop side by side, not one slow
// `claude` after another.
#[tokio::test]
async fn idle_sessions_resting_together_stop_side_by_side() {
    // A moment inside the second the server gives a `claude` to exit
    // before it is killed (a killed one never logs "exit"), with room for
    // a slow runner's start and exit; long enough that one stop after
    // another shows.
    const LINGER_MS: u64 = 600;
    let server = idle_server();
    // A window each: a window is on one thread at a time, and one that
    // opened the next thread left the last, which then went idle alone
    // (it slept by itself, a sweep or more before the others).
    let mut windows = Vec::new();
    let mut dirs = Vec::new();
    for i in 0..4 {
        let mut window = server.client().await;
        let dir = server.folder(&format!("chat{i}"), "text.jsonl");
        fs::write(dir.join("fake-claude.linger"), LINGER_MS.to_string()).unwrap();
        let opened = window
            .request(json!({"type":"session.open","cwd":dir}))
            .await
            .unwrap();
        let id = opened["session"]["session_id"].clone();
        window
            .request(json!({"type":"session.send","session_id":id,"text":"hi"}))
            .await
            .unwrap();
        finish_turn(&mut window).await;
        windows.push(window);
        dirs.push(dir);
    }
    // All four go idle at once when their windows go.
    let left = Instant::now();
    drop(windows);
    let mut b = server.client().await;
    let deadline = Instant::now() + Duration::from_secs(10);
    // Each goes dormant, and its claude exits on its own: the list can say
    // dormant while it still finishes (the thread is already asleep then:
    // nothing wakes or attaches to it until its claude is gone).
    let exited = |dir: &Path| {
        let log = fs::read_to_string(dir.join("fake-claude.log")).unwrap_or_default();
        log.contains("\"exit\"")
    };
    loop {
        let listed = b.request(json!({"type":"sessions.list"})).await.unwrap();
        let all = listed["sessions"].as_array().unwrap();
        let dormant = all.len() == 4 && all.iter().all(|s| s["dormant"] == true);
        if dormant && dirs.iter().all(|dir| exited(dir)) {
            break;
        }
        if Instant::now() >= deadline {
            let logs: Vec<String> = (dirs.iter())
                .map(|dir| fs::read_to_string(dir.join("fake-claude.log")).unwrap_or_default())
                .collect();
            panic!("the sessions did not go dormant, their claudes exited: {all:?} {logs:?}");
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    // One after another would take four lingers after the idle time.
    let took = left.elapsed();
    assert!(
        took < Duration::from_millis(IDLE_MS + LINGER_MS * 3),
        "they stopped one after another: {took:?}"
    );
}

// A thread a window put in `bypassPermissions` woke in it after any time
// dormant. Now it goes back to the config's mode as it goes dormant; only
// a plugin's thread started so keeps it (see kept.rs).
#[tokio::test]
async fn a_dormant_thread_wakes_in_the_config_mode_not_bypass() {
    let server = idle_server();
    let dir = server.folder("chat", "resume.jsonl");
    stored_chat(&server, &dir);
    let mut a = server.client().await;
    let opened = a
        .request(json!({"type":"session.open","chat_id":CHAT,"cwd":dir}))
        .await
        .unwrap();
    let id = opened["session"]["session_id"].clone();
    a.request(json!({"type":"session.set_mode","session_id":id,"mode":"bypassPermissions"}))
        .await
        .unwrap();
    a.request(json!({"type":"session.detach","session_id":id}))
        .await
        .unwrap();
    wait_dormant(&mut a, &id).await;
    let deadline = Instant::now() + Duration::from_secs(10);
    while record(&mut a, &id).await.unwrap()["mode"] != "default" {
        assert!(Instant::now() < deadline, "still in bypassPermissions");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// The next `ui` message (events in between are skipped).
async fn next_ui(client: &mut Client) -> Value {
    loop {
        let message = client.next().await.expect("connection closed");
        if message["type"] == "ui" {
            return message;
        }
    }
}

// Scripts heard `dropped` both for a thread that went dormant (still
// listed) and for one that was gone, and nothing when it woke; and a
// thread that ended was `closed` or `dropped` by how it ended.
#[tokio::test]
async fn scripts_hear_dormant_woke_and_closed_once_each() {
    let server = idle_server();
    let scripts = server.home.join("scripts");
    fs::create_dir_all(&scripts).unwrap();
    fs::write(
        scripts.join("heard.luau"),
        r#"local heard = {}
           for _, kind in {"dormant", "woke", "dropped", "closed"} do
             h7.on(kind, function(event) table.insert(heard, event.kind) end)
           end
           h7.command("heard", "What was heard", function(_, ctx)
             ctx.notify(table.concat(heard, ","))
           end)"#,
    )
    .unwrap();
    let dir = server.folder("chat", "resume.jsonl");
    stored_chat(&server, &dir);
    let mut a = server.client().await;
    let heard = async |a: &mut support::Client, want: &str| {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let run = json!({"type":"command.run","cwd":dir,"name":"heard","args":""});
            assert!(a.request(run).await.unwrap()["handled"] == true);
            let heard = next_ui(a).await["piece"]["text"].clone();
            if heard == want {
                return;
            }
            assert!(Instant::now() < deadline, "heard {heard}, not {want}");
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    };

    // A thread nobody used ends as its window leaves.
    let fresh = a
        .request(json!({"type":"session.open","cwd":dir}))
        .await
        .unwrap()["session"]["session_id"]
        .clone();
    a.request(json!({"type":"session.detach","session_id":fresh}))
        .await
        .unwrap();
    heard(&mut a, "closed").await;

    // One with a chat sleeps, wakes, and is closed.
    let opened = a
        .request(json!({"type":"session.open","chat_id":CHAT,"cwd":dir}))
        .await
        .unwrap();
    let id = opened["session"]["session_id"].clone();
    a.request(json!({"type":"session.detach","session_id":id}))
        .await
        .unwrap();
    wait_dormant(&mut a, &id).await;
    a.request(json!({"type":"session.open","session_id":id,"cwd":""}))
        .await
        .unwrap();
    heard(&mut a, "closed,dormant,woke").await;
    a.request(json!({"type":"session.close","session_id":id}))
        .await
        .unwrap();
    heard(&mut a, "closed,dormant,woke,closed").await;
    // Nothing more comes of it.
    tokio::time::sleep(Duration::from_millis(300)).await;
    heard(&mut a, "closed,dormant,woke,closed").await;
}

// A window that attached just as its thread went dormant could get an
// empty transcript: the log was let go between its check and its attach.
#[tokio::test]
async fn an_attach_racing_the_idle_sweep_always_gets_the_whole_transcript() {
    let server = idle_server();
    let dir = server.folder("chat", "resume.jsonl");
    stored_chat(&server, &dir);
    let mut a = server.client().await;
    let opened = a
        .request(json!({"type":"session.open","chat_id":CHAT,"cwd":dir}))
        .await
        .unwrap();
    let id = opened["session"]["session_id"].clone();
    for n in 0..12u64 {
        a.request(json!({"type":"session.detach","session_id":id}))
            .await
            .unwrap();
        // Around the moment it goes dormant.
        tokio::time::sleep(Duration::from_millis(IDLE_MS + (n % 4) * 20)).await;
        let attached = a
            .request(json!({"type":"session.open","session_id":id,"cwd":""}))
            .await
            .unwrap();
        assert_eq!(
            attached["transcript"][0]["text"], "earlier question",
            "try {n}: {attached}"
        );
    }
}

// T4b-12 (b): a message that woke a thread while it went to sleep could
// find its log let go after the turn had started in it. Now the sleep and
// the wake are one after the other, never interleaved.
#[tokio::test]
async fn a_send_during_sleep_never_clears_a_running_turns_log() {
    send_during_sleep(false).await;
}

// R5 round 6: a thread with receipts keeps its turn before its clients
// hear of it, on the thread that forwards its events: the same race, as
// the TUI sends (with a `send_id`).
#[tokio::test]
async fn a_send_with_an_id_during_sleep_never_clears_a_running_turns_log() {
    send_during_sleep(true).await;
}

/// Sends a message around the moment its thread goes to sleep, eight
/// times; `tagged`: each with a `send_id`.
async fn send_during_sleep(tagged: bool) {
    let server = idle_server();
    let dir = server.folder("chat", "resume.jsonl");
    stored_chat(&server, &dir);
    // A turn for every message, whether it wakes the thread or finds its
    // claude still up.
    let turn = fs::read_to_string(dir.join("fake-claude.jsonl")).unwrap();
    fs::write(dir.join("fake-claude.jsonl"), turn.repeat(8)).unwrap();
    let mut a = server.client().await;
    let opened = a
        .request(json!({"type":"session.open","chat_id":CHAT,"cwd":dir}))
        .await
        .unwrap();
    let id = opened["session"]["session_id"].clone();
    for n in 0..8u64 {
        a.request(json!({"type":"session.detach","session_id":id}))
            .await
            .unwrap();
        // Around the moment it goes to sleep.
        tokio::time::sleep(Duration::from_millis(IDLE_MS + (n % 4) * 15 - 30)).await;
        let text = format!("message {n}");
        let mut send = json!({"type":"session.send","session_id":id,"text":text});
        if tagged {
            send["send_id"] = json!(format!("m{n}"));
        }
        a.request(send).await.unwrap();
        let attached = a
            .request(json!({"type":"session.open","session_id":id,"cwd":""}))
            .await
            .unwrap();
        let transcript = attached["transcript"].as_array().unwrap().clone();
        assert_eq!(transcript[0]["text"], "earlier question", "round {n}");
        // The message is in the transcript, or came live after it: once.
        // A thread with receipts keeps the turn before it tells of it, so
        // its events may come a moment after the send's reply.
        let shown = |a: &Client| {
            let live = (a.queued().into_iter())
                .filter(|m| m["type"] == "event" && m["session_id"] == id)
                .map(|m| m["event"].clone());
            (transcript.iter().cloned().chain(live))
                .filter(|e| e["kind"] == "user" && e["text"] == text.as_str())
                .count()
        };
        let deadline = Instant::now() + Duration::from_secs(10);
        while record(&mut a, &id).await.unwrap()["busy"] == true || shown(&a) == 0 {
            assert!(Instant::now() < deadline, "round {n}: the turn did not end");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(shown(&a), 1, "round {n}");
    }
}

// A thread opened new, which got its chat in its first turn, woke from
// sleep with no transcript: only a reopened chat knew where to read it.
#[tokio::test]
async fn a_new_thread_that_slept_wakes_with_its_chat() {
    const TEXT_CHAT: &str = "4dc73d39-8383-4de2-9a29-ae27cf1d62c5";
    let server = idle_server();
    let dir = server.folder("chat", "text.jsonl");
    let mut a = server.client().await;
    let opened = a
        .request(json!({"type":"session.open","cwd":dir}))
        .await
        .unwrap();
    let id = opened["session"]["session_id"].clone();
    a.request(json!({"type":"session.send","session_id":id,"text":"hi"}))
        .await
        .unwrap();
    finish_turn(&mut a).await;
    // What Claude stored of it (fake-claude writes no chat files).
    let project = server.claude_dir().join("projects").join(project_key(&dir));
    fs::create_dir_all(&project).unwrap();
    let user = json!({"type":"user","message":{"role":"user","content":"hi"},
                      "cwd":dir,"sessionId":TEXT_CHAT});
    fs::write(
        project.join(format!("{TEXT_CHAT}.jsonl")),
        format!("{user}\n"),
    )
    .unwrap();
    a.request(json!({"type":"session.detach","session_id":id}))
        .await
        .unwrap();
    wait_dormant(&mut a, &id).await;
    let attached = a
        .request(json!({"type":"session.open","session_id":id,"cwd":""}))
        .await
        .unwrap();
    assert_eq!(attached["transcript"][0]["text"], "hi", "{attached}");
}

// Its subagents were rebuilt from the stored chat on wake, which holds
// none of their lines: each came back with no events, tools or tokens.
#[tokio::test]
async fn a_thread_that_slept_keeps_its_subagents_events() {
    const AGENTS_CHAT: &str = "00000000-0000-0000-0000-0000000000b2";
    let server = idle_server();
    let dir = server.folder("chat", "subagents.jsonl");
    let mut a = server.client().await;
    let opened = a
        .request(json!({"type":"session.open","cwd":dir}))
        .await
        .unwrap();
    let id = opened["session"]["session_id"].clone();
    a.request(json!({"type":"session.send","session_id":id,"text":"audit it"}))
        .await
        .unwrap();
    let events = a.events_until("approval_needed").await;
    let request_id = events.last().unwrap()["event"]["request_id"].clone();
    a.request(json!({"type":"session.approve","session_id":id,
                     "request_id":request_id,"decision":"allow"}))
        .await
        .unwrap();
    finish_turn(&mut a).await;
    // What Claude stored of the main chat: no subagent lines.
    let project = server.claude_dir().join("projects").join(project_key(&dir));
    fs::create_dir_all(&project).unwrap();
    let lines = [
        json!({"type":"user","message":{"role":"user","content":"audit it"},
               "cwd":dir,"sessionId":AGENTS_CHAT}),
        json!({"type":"assistant","sessionId":AGENTS_CHAT,"message":{"role":"assistant","content":[
            {"type":"tool_use","id":"toolu_task1","name":"Task",
             "input":{"description":"audit the auth module","subagent_type":"general-purpose","prompt":"go"}}]}}),
        json!({"type":"user","sessionId":AGENTS_CHAT,"message":{"role":"user","content":[
            {"type":"tool_result","tool_use_id":"toolu_task1","content":"fine"}]}}),
    ];
    let text: Vec<String> = lines.iter().map(Value::to_string).collect();
    fs::write(
        project.join(format!("{AGENTS_CHAT}.jsonl")),
        text.join("\n"),
    )
    .unwrap();
    a.request(json!({"type":"session.detach","session_id":id}))
        .await
        .unwrap();
    wait_dormant(&mut a, &id).await;
    a.request(json!({"type":"session.open","session_id":id,"cwd":""}))
        .await
        .unwrap();
    let agent = a
        .request(json!({"type":"session.agent","session_id":id,"agent_id":"toolu_task1"}))
        .await
        .unwrap();
    assert_eq!(agent["agent"]["tools"], 2, "{agent}");
    assert!(!agent["events"].as_array().unwrap().is_empty(), "{agent}");
}
