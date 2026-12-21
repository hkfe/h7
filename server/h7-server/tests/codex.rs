//! Opt-in Codex sessions, using fake-claude's app-server mode only.
#![allow(clippy::expect_used, clippy::unwrap_used)]

mod support;

use std::fs;
use std::path::Path;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use support::{Client, Server};

fn configure(server: &Server, selected: &str, enabled: bool) {
    let path = server.home.join("config.toml");
    let existing = fs::read_to_string(&path).unwrap();
    let claude = existing
        .lines()
        .find(|line| line.starts_with("claude ="))
        .unwrap();
    let program = claude.trim_start_matches("claude =").trim();
    fs::write(path, format!(
        "{claude}\ndefault_backend = {selected:?}\n[backends.codex]\nenabled = {enabled}\nprogram = {program}\n"
    )).unwrap();
}

async fn open(client: &mut Client, cwd: &Path) -> Value {
    client
        .request(json!({"type":"session.open", "cwd":cwd}))
        .await
        .unwrap()
}

async fn send(client: &mut Client, id: &Value, text: &str) -> Vec<Value> {
    client
        .request(json!({"type":"session.send", "session_id":id, "text":text}))
        .await
        .unwrap();
    client
        .events_until("turn_ended")
        .await
        .into_iter()
        .map(|message| message["event"].clone())
        .collect()
}

fn has_text(events: &Value, text: &str) -> bool {
    events
        .as_array()
        .unwrap()
        .iter()
        .any(|e| e["kind"] == "text" && e["text"] == text)
}

#[tokio::test]
async fn disabled_codex_restores_history_and_discards_old_approval_requests() {
    let mut server = Server::start();
    configure(&server, "codex", true);
    let dir = server.folder("codex", "text.jsonl");
    let mut client = server.client().await;
    let opened = open(&mut client, &dir).await;
    let id = opened["session"]["session_id"].clone();
    send(&mut client, &id, "saved").await;
    client
        .request(json!({"type":"session.send", "session_id":id, "text":"approve"}))
        .await
        .unwrap();
    client.events_until("approval_needed").await;
    client.request(json!({"type":"server.stop"})).await.unwrap();
    assert!(server.wait_exit().success());
    drop(client);
    configure(&server, "claude", false);
    server.restart();
    let mut client = server.client().await;
    let opened = client
        .request(json!({"type":"session.open", "session_id":id, "cwd":dir}))
        .await
        .unwrap();
    assert!(has_text(&opened["transcript"], "Codex echo: saved"));
    assert!(has_text(&opened["transcript"], "Waiting for approval"));
    let last_status = opened["transcript"]
        .as_array()
        .unwrap()
        .iter()
        .rev()
        .find(|e| e["kind"] == "status")
        .unwrap();
    assert_eq!(last_status["busy"], false);
    assert_eq!(last_status["mode"], opened["session"]["mode"]);
    assert!(
        !opened["transcript"]
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e["kind"] == "approval_needed")
    );
    let before = fs::read_to_string(dir.join("fake-codex.log")).unwrap();
    let error = client
        .request(json!({"type":"session.send", "session_id":id, "text":"disabled"}))
        .await
        .unwrap_err();
    assert!(
        error["message"]
            .as_str()
            .unwrap()
            .contains("enabled = true")
    );
    assert_eq!(
        fs::read_to_string(dir.join("fake-codex.log")).unwrap(),
        before
    );
    configure(&server, "claude", true);
    let events = send(&mut client, &id, "enabled again").await;
    assert!(has_text(&json!(events), "Codex echo: enabled again"));
}

#[tokio::test]
async fn codex_streams_reconnects_sleeps_and_resumes_after_restart() {
    let mut server = Server::start_with(&[("H7_IDLE_TIMEOUT_MS", "300")]);
    let dir = server.folder("codex", "text.jsonl");
    configure(&server, "codex", true);
    let mut client = server.client().await;
    let opened = open(&mut client, &dir).await;
    let id = opened["session"]["session_id"].clone();
    let events = send(&mut client, &id, "hello").await;
    assert!(events.iter().any(|e| e["kind"] == "text_delta"));
    assert!(has_text(&json!(events), "Codex echo: hello"));

    // A second window sees the same transcript without another process.
    let mut other = server.client().await;
    let reopened = other
        .request(json!({"type":"session.open", "session_id":id, "cwd":dir}))
        .await
        .unwrap();
    assert!(has_text(&reopened["transcript"], "Codex echo: hello"));
    drop(client);
    drop(other);
    let mut observer = server.client().await;
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let listed = observer
            .request(json!({"type":"sessions.list"}))
            .await
            .unwrap();
        if listed["sessions"]
            .as_array()
            .unwrap()
            .iter()
            .any(|s| s["session_id"] == id && s["dormant"] == true)
        {
            break;
        }
        assert!(Instant::now() < deadline, "Codex session did not sleep");
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
    let reopened = observer
        .request(json!({"type":"session.open", "session_id":id, "cwd":dir}))
        .await
        .unwrap();
    assert!(has_text(&reopened["transcript"], "Codex echo: hello"));
    send(&mut observer, &id, "after sleep").await;
    // Shutdown flushes the transcript and session identity.
    observer
        .request(json!({"type":"server.stop"}))
        .await
        .unwrap();
    drop(observer);
    assert!(server.wait_exit().success());
    // A changed default must not change the backend of an existing thread.
    configure(&server, "claude", true);
    server.restart();
    let mut client = server.client().await;
    let reopened = client
        .request(json!({"type":"session.open", "session_id":id, "cwd":dir}))
        .await
        .unwrap();
    assert!(has_text(&reopened["transcript"], "Codex echo: hello"));
    assert!(has_text(&reopened["transcript"], "Codex echo: after sleep"));
    let events = send(&mut client, &id, "after restart").await;
    assert!(has_text(&json!(events), "Codex echo: after restart"));
    let log = fs::read_to_string(dir.join("fake-codex.log")).unwrap();
    let requests: Vec<Value> = log
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert!(
        requests
            .iter()
            .filter(|r| r["method"] == "thread/resume")
            .all(|r| r["params"]["threadId"] == "fake-codex-thread")
    );
    assert_eq!(
        requests
            .iter()
            .filter(|r| r["method"] == "thread/start")
            .count(),
        1
    );
    assert!(
        requests
            .iter()
            .filter(|r| r["method"] == "thread/resume")
            .count()
            >= 2
    );
}

#[tokio::test]
async fn disabled_and_unknown_backends_fail_without_starting_a_cli() {
    let server = Server::start();
    let dir = server.folder("codex", "text.jsonl");
    let mut client = server.client().await;
    for (backend, enabled) in [("codex", false), ("typo", true)] {
        configure(&server, backend, enabled);
        let error = client
            .request(json!({"type":"session.open", "cwd":dir}))
            .await
            .unwrap_err();
        assert_eq!(error["code"], "bad_request");
        let message = error["message"].as_str().unwrap();
        if backend == "typo" {
            assert!(message.contains("Unknown default_backend 'typo'"));
        } else {
            assert!(message.contains("disabled or misconfigured"));
            assert!(message.contains("[backends.codex]"));
        }
    }
    assert!(!dir.join("fake-codex.log").exists());
    assert!(!dir.join("fake-claude.log").exists());
}

#[tokio::test]
async fn a_codex_fork_is_rejected_without_creating_a_claude_session() {
    let server = Server::start();
    configure(&server, "codex", true);
    let dir = server.folder("codex", "text.jsonl");
    let scripts = server.home.join("scripts");
    fs::create_dir_all(&scripts).unwrap();
    fs::write(scripts.join("fork-check.luau"),
        "h7.command('fork-check', '', function(_, ctx) local result = ctx.session:fork() ctx.notify(result.error or 'unexpected success') end)").unwrap();
    let mut client = server.client().await;
    let opened = open(&mut client, &dir).await;
    let id = opened["session"]["session_id"].clone();
    send(&mut client, &id, "before fork").await;
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let result = client
            .request(json!({"type":"command.run", "cwd":dir,
            "session_id":id, "name":"fork-check", "args":""}))
            .await
            .unwrap();
        if result["handled"] == true {
            break;
        }
        assert!(Instant::now() < deadline, "test plugin did not load");
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
    loop {
        let message = client
            .next_within(deadline.saturating_duration_since(Instant::now()))
            .await
            .unwrap();
        if message["type"] == "ui" && message["piece"]["kind"] == "notice" {
            assert!(
                message["piece"]["text"]
                    .as_str()
                    .unwrap()
                    .contains("codex threads cannot be forked")
            );
            break;
        }
    }
    let listed = client
        .request(json!({"type":"sessions.list"}))
        .await
        .unwrap();
    assert_eq!(listed["sessions"].as_array().unwrap().len(), 1);
    assert!(!dir.join("fake-claude.log").exists());
}

#[tokio::test]
async fn codex_approvals_use_the_existing_session_api() {
    let server = Server::start();
    configure(&server, "codex", true);
    let dir = server.folder("codex", "text.jsonl");
    let mut client = server.client().await;
    let opened = open(&mut client, &dir).await;
    let id = opened["session"]["session_id"].clone();
    client
        .request(json!({"type":"session.send", "session_id":id, "text":"approve"}))
        .await
        .unwrap();
    let events = client.events_until("approval_needed").await;
    let approval = &events.last().unwrap()["event"];
    client
        .request(json!({"type":"session.approve", "session_id":id,
        "request_id":approval["request_id"], "decision":"allow"}))
        .await
        .unwrap();
    let events: Vec<Value> = client
        .events_until("turn_ended")
        .await
        .into_iter()
        .map(|message| message["event"].clone())
        .collect();
    assert!(has_text(&json!(events), "Approval answered"));
    let log = fs::read_to_string(dir.join("fake-codex.log")).unwrap();
    assert!(
        log.lines()
            .map(|line| serde_json::from_str::<Value>(line).unwrap())
            .any(|r| r["id"] == 900 && r["result"]["decision"] == "accept")
    );
}

#[tokio::test]
async fn codex_works_with_claude_missing_even_when_a_plugin_requests_a_model() {
    let mut server = Server::start();
    configure(&server, "codex", true);
    let config = server.home.join("config.toml");
    let before = fs::read_to_string(&config).unwrap();
    let missing = server
        .temp
        .path()
        .join("missing-claude")
        .to_string_lossy()
        .replace('\\', "\\\\");
    let rest = before.lines().skip(1).collect::<Vec<_>>().join("\n");
    fs::write(
        &config,
        format!("claude = \"{missing}\"\n{rest}\n[plugins.allowed]\nmodel-check = ['model']\n"),
    )
    .unwrap();
    let scripts = server.home.join("scripts");
    fs::create_dir_all(&scripts).unwrap();
    fs::write(scripts.join("model-check.luau"), "--! permissions: model\nh7.command('model-check', '', function(_, ctx) h7.complete({model='haiku', prompt='title', max_tokens=10}, function(answer) ctx.notify(answer.error or 'unexpected model response') end) end)").unwrap();
    let dir = server.folder("codex-missing-claude", "text.jsonl");
    server.restart();
    let mut client = server.client().await;
    let opened = open(&mut client, &dir).await;
    let id = opened["session"]["session_id"].clone();
    let events = send(&mut client, &id, "hello").await;
    assert!(has_text(&json!(events), "Codex echo: hello"));
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let result = client
            .request(json!({"type":"command.run", "cwd":dir, "session_id":id,
            "name":"model-check", "args":""}))
            .await
            .unwrap();
        if result["handled"] == true {
            break;
        }
        assert!(Instant::now() < deadline);
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
    loop {
        let message = client
            .next_within(deadline.saturating_duration_since(Instant::now()))
            .await
            .unwrap();
        if message["type"] == "ui" && message["piece"]["kind"] == "notice" {
            // The call goes to Claude, which cannot start: it says so.
            let text = message["piece"]["text"].as_str().unwrap();
            assert!(text.contains("could not start"), "{text}");
            assert!(text.contains("missing-claude"), "{text}");
            break;
        }
    }
    assert!(!dir.join("fake-claude.log").exists());
}

// A plugin's model call (autotitle's, say) about a Codex thread runs
// through Claude, which needs nothing of the thread.
#[tokio::test]
async fn a_plugin_model_call_on_a_codex_thread_asks_claude() {
    let mut server = Server::start();
    configure(&server, "codex", true);
    let config = server.home.join("config.toml");
    let mut text = fs::read_to_string(&config).unwrap();
    text.push_str("[plugins.allowed]\nmodel-check = ['model']\n");
    fs::write(&config, text).unwrap();
    let scripts = server.home.join("scripts");
    fs::create_dir_all(&scripts).unwrap();
    fs::write(scripts.join("model-check.luau"), "--! permissions: model\nh7.command('model-check', '', function(_, ctx) h7.complete({model='haiku', prompt='title', max_tokens=10}, function(answer) ctx.notify(answer.text or ('no: ' .. answer.error)) end) end)").unwrap();
    let dir = server.folder("codex-titled", "text.jsonl");
    fs::write(
        dir.join("fake-claude.control.json"),
        r#"{"complete":"A Codex title"}"#,
    )
    .unwrap();
    server.restart();
    let mut client = server.client().await;
    let opened = open(&mut client, &dir).await;
    let id = opened["session"]["session_id"].clone();
    let events = send(&mut client, &id, "hello").await;
    assert!(has_text(&json!(events), "Codex echo: hello"));
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let result = client
            .request(json!({"type":"command.run", "cwd":dir, "session_id":id,
            "name":"model-check", "args":""}))
            .await
            .unwrap();
        if result["handled"] == true {
            break;
        }
        assert!(Instant::now() < deadline);
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
    loop {
        let message = client
            .next_within(deadline.saturating_duration_since(Instant::now()))
            .await
            .unwrap();
        if message["type"] == "ui" && message["piece"]["kind"] == "notice" {
            assert_eq!(message["piece"]["text"], "A Codex title");
            break;
        }
    }
    // Claude answered, headless; Codex saw only the thread's own turn.
    let log = fs::read_to_string(dir.join("fake-claude.log")).unwrap();
    assert!(log.contains(r#""prompt":"title""#), "{log}");
    let codex = fs::read_to_string(dir.join("fake-codex.log")).unwrap();
    assert!(!codex.contains(r#""text":"title""#), "{codex}");
}

// A backend that cannot resume a chat (an ACP agent) is never held again
// across a restart: its next process could not continue the chat.
#[tokio::test]
async fn a_thread_on_a_backend_that_cannot_resume_is_not_held_again() {
    let mut server = Server::start();
    let dir = server.folder("stub", "text.jsonl");
    let config = server.home.join("config.toml");
    let mut text = fs::read_to_string(&config).unwrap();
    text.push_str("[backends.stub]\nkind = 'acp'\ncommand = ['stub-agent']\nenabled = true\n");
    fs::write(&config, text).unwrap();
    let metadata = server.home.join("backend-threads.json");
    let records = json!({"epoch":20, "threads":[
        {"id":"s20-1", "backend":"stub", "chat_id":"stub-chat", "cwd":dir},
        {"id":"s20-2", "backend":"future", "chat_id":"future", "cwd":dir}
    ]});
    fs::write(&metadata, serde_json::to_vec(&records).unwrap()).unwrap();
    server.restart();
    let mut client = server.client().await;
    let listed = client
        .request(json!({"type":"sessions.list"}))
        .await
        .unwrap();
    assert!(!listed.to_string().contains("stub-chat"), "{listed}");
    client.request(json!({"type":"server.stop"})).await.unwrap();
    assert!(server.wait_exit().success());
    let saved: Value = serde_json::from_slice(&fs::read(&metadata).unwrap()).unwrap();
    let threads = saved["threads"].as_array().unwrap();
    assert!(!threads.iter().any(|t| t["backend"] == "stub"), "{saved}");
    // One whose backend is unknown is kept as it was.
    assert!(threads.iter().any(|t| t["backend"] == "future"), "{saved}");
}

#[tokio::test]
async fn unknown_backend_and_damaged_history_survive_repeated_restarts() {
    let mut server = Server::start();
    let dir = server.folder("retained", "text.jsonl");
    let metadata = server.home.join("backend-threads.json");
    let records = json!({"epoch":20, "threads":[
        {"id":"s20-1", "backend":"future", "chat_id":"future", "cwd":dir, "newer_field":{"keep":true}},
        {"id":"s20-2", "backend":"codex", "chat_id":"damaged", "cwd":dir, "transcript_file":"transcript-missing.json"}
    ]});
    fs::write(&metadata, serde_json::to_vec(&records).unwrap()).unwrap();
    for _ in 0..2 {
        server.restart();
        let mut client = server.client().await;
        let opened = open(&mut client, &dir).await;
        assert!(opened["session"]["session_id"].is_string());
        client.request(json!({"type":"server.stop"})).await.unwrap();
        assert!(server.wait_exit().success());
        let saved: Value = serde_json::from_slice(&fs::read(&metadata).unwrap()).unwrap();
        assert_eq!(saved["threads"].as_array().unwrap().len(), 2);
        assert!(
            saved["threads"]
                .as_array()
                .unwrap()
                .iter()
                .any(|t| t["backend"] == "future" && t["newer_field"]["keep"] == true)
        );
        assert!(
            saved["threads"]
                .as_array()
                .unwrap()
                .iter()
                .any(|t| t["transcript_file"] == "transcript-missing.json")
        );
    }
}
