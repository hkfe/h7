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

/// Adds the `model-check` plugin, allowed to ask a model: its command says
/// what a model call from the thread it is run in answered.
fn add_model_check(server: &Server) {
    let config = server.home.join("config.toml");
    let mut text = fs::read_to_string(&config).unwrap();
    text.push_str("[plugins.allowed]\nmodel-check = ['model']\n");
    fs::write(&config, text).unwrap();
    let scripts = server.home.join("scripts");
    fs::create_dir_all(&scripts).unwrap();
    fs::write(scripts.join("model-check.luau"), "--! permissions: model\nh7.command('model-check', '', function(_, ctx) h7.complete({model='haiku', prompt='title', max_tokens=10}, function(answer) ctx.notify(answer.text or ('no: ' .. answer.error)) end) end)").unwrap();
}

/// Runs `model-check` in thread `id`: what it says.
async fn model_check(client: &mut Client, dir: &Path, id: &Value) -> String {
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
        assert!(Instant::now() < deadline, "test plugin did not load");
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
    loop {
        let message = client
            .next_within(deadline.saturating_duration_since(Instant::now()))
            .await
            .unwrap();
        if message["type"] == "ui" && message["piece"]["kind"] == "notice" {
            return message["piece"]["text"].as_str().unwrap().into();
        }
    }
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
    let dir = server.trusted_folder("codex", "text.jsonl");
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
    let dir = server.trusted_folder("codex", "text.jsonl");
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
async fn a_default_backend_that_cannot_start_opens_claude_with_a_notice() {
    let server = Server::start();
    let dir = server.trusted_folder("codex", "text.jsonl");
    let mut client = server.client().await;
    for (backend, enabled, why) in [
        ("codex", false, "set enabled = true under [backends.codex]"),
        ("typo", true, "\"typo\" is not a backend H7 knows"),
    ] {
        configure(&server, backend, enabled);
        let opened = open(&mut client, &dir).await;
        let notice = (opened["transcript"].as_array().unwrap().iter())
            .find(|e| e["kind"] == "notice")
            .unwrap_or_else(|| panic!("no notice: {opened}"));
        assert_eq!(notice["level"], "warn");
        let text = notice["text"].as_str().unwrap();
        assert!(text.contains(why), "{text}");
        assert!(text.contains("new threads use Claude Code"), "{text}");
        let log = fs::read_to_string(server.home.join("server.log")).unwrap();
        assert_eq!(log.matches(why).count(), 1, "{log}");
    }
    // A broken [backends.codex] table leaves Claude working too.
    let config = server.home.join("config.toml");
    let text = fs::read_to_string(&config).unwrap();
    fs::write(
        &config,
        text.replace("default_backend = \"typo\"", "default_backend = \"codex\"")
            .replace("enabled = true", "enabled = true\nmodel = \"gpt-5\""),
    )
    .unwrap();
    let opened = open(&mut client, &dir).await;
    let id = opened["session"]["session_id"].clone();
    let events = send(&mut client, &id, "hello").await;
    assert!(events.iter().any(|e| e["kind"] == "turn_ended"));
    assert!(!dir.join("fake-codex.log").exists());
    assert!(dir.join("fake-claude.log").exists());
}

#[tokio::test]
async fn a_codex_fork_is_rejected_without_creating_a_claude_session() {
    let server = Server::start();
    configure(&server, "codex", true);
    let dir = server.trusted_folder("codex", "text.jsonl");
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
    let dir = server.trusted_folder("codex", "text.jsonl");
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

fn logged(dir: &Path, method: &str) -> Vec<Value> {
    fs::read_to_string(dir.join("fake-codex.log"))
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).unwrap())
        .filter(|message| message["method"] == method)
        .collect()
}

// Codex's sandbox enforces the mode: default is read-only, so every write
// goes through an approval, and only acceptEdits writes in the workspace.
#[tokio::test]
async fn codex_default_mode_asks_before_writing_and_auto_is_refused() {
    let server = Server::start();
    configure(&server, "codex", true);
    let dir = server.trusted_folder("codex", "text.jsonl");
    let mut client = server.client().await;
    let opened = open(&mut client, &dir).await;
    let id = opened["session"]["session_id"].clone();
    client
        .request(json!({"type":"session.send", "session_id":id, "text":"approve"}))
        .await
        .unwrap();
    let events = client.events_until("approval_needed").await;
    let approval = &events.last().unwrap()["event"];
    let start = &logged(&dir, "thread/start")[0];
    assert_eq!(start["params"]["approvalPolicy"], "on-request");
    assert_eq!(start["params"]["sandbox"], "read-only");
    client
        .request(json!({"type":"session.approve", "session_id":id,
        "request_id":approval["request_id"], "decision":"deny"}))
        .await
        .unwrap();
    client.events_until("turn_ended").await;

    let error = client
        .request(json!({"type":"session.set_mode","session_id":id,"mode":"auto"}))
        .await
        .unwrap_err();
    assert!(error.to_string().contains("auto"), "{error}");
    client
        .request(json!({"type":"session.set_mode","session_id":id,"mode":"acceptEdits"}))
        .await
        .unwrap();
    send(&mut client, &id, "edit").await;
    let turns = logged(&dir, "turn/start");
    let turn = &turns.last().unwrap()["params"];
    assert_eq!(turn["approvalPolicy"], "on-request");
    assert_eq!(turn["sandboxPolicy"]["type"], "workspaceWrite");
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
    fs::write(&config, format!("claude = \"{missing}\"\n{rest}\n")).unwrap();
    add_model_check(&server);
    let dir = server.trusted_folder("codex-missing-claude", "text.jsonl");
    server.restart();
    let mut client = server.client().await;
    let opened = open(&mut client, &dir).await;
    let id = opened["session"]["session_id"].clone();
    let events = send(&mut client, &id, "hello").await;
    assert!(has_text(&json!(events), "Codex echo: hello"));
    // Refused before Claude is looked for.
    assert_eq!(
        model_check(&mut client, &dir, &id).await,
        "no: Plugin model calls are unavailable for this backend"
    );
    let events = send(&mut client, &id, "again").await;
    assert!(has_text(&json!(events), "Codex echo: again"));
    assert!(!dir.join("fake-claude.log").exists());
}

// Plugin model calls run on Claude, so one about a Codex thread is refused:
// neither a plugin's own nor autotitle's (on here) sends it the chat.
#[tokio::test]
async fn a_plugin_model_call_on_a_codex_thread_never_asks_claude() {
    let mut server = Server::start();
    configure(&server, "codex", true);
    add_model_check(&server);
    let dir = server.trusted_folder("codex-titled", "text.jsonl");
    fs::write(
        dir.join("fake-claude.control.json"),
        r#"{"complete":"A Claude title"}"#,
    )
    .unwrap();
    server.restart();
    let mut client = server.client().await;
    let opened = open(&mut client, &dir).await;
    let id = opened["session"]["session_id"].clone();
    // Autotitle asks after each of these turns, before the command runs.
    for text in ["hello", "again"] {
        let events = send(&mut client, &id, text).await;
        assert!(has_text(&json!(events), &format!("Codex echo: {text}")));
    }
    let answer = model_check(&mut client, &dir, &id).await;
    let log = fs::read_to_string(dir.join("fake-claude.log")).unwrap_or_default();
    assert!(log.is_empty(), "Claude was asked: {log}");
    assert_eq!(
        answer,
        "no: Plugin model calls are unavailable for this backend"
    );
    let codex = fs::read_to_string(dir.join("fake-codex.log")).unwrap();
    assert!(!codex.contains(r#""text":"title""#), "{codex}");
}

// With Codex on, a Claude thread's plugins still ask Claude.
#[tokio::test]
async fn a_plugin_model_call_on_a_claude_thread_still_asks_claude() {
    let mut server = Server::start();
    configure(&server, "claude", true);
    add_model_check(&server);
    let dir = server.trusted_folder("claude-titled", "text.jsonl");
    fs::write(
        dir.join("fake-claude.control.json"),
        r#"{"complete":"A Claude title"}"#,
    )
    .unwrap();
    server.restart();
    let mut client = server.client().await;
    let id = open(&mut client, &dir).await["session"]["session_id"].clone();
    send(&mut client, &id, "hello").await;
    assert_eq!(model_check(&mut client, &dir, &id).await, "A Claude title");
    let log = fs::read_to_string(dir.join("fake-claude.log")).unwrap();
    assert!(log.contains(r#""prompt":"title""#), "{log}");
}

// A backend that cannot resume a chat (an ACP agent) is never held again
// across a restart: its next process could not continue the chat.
#[tokio::test]
async fn a_thread_on_a_backend_that_cannot_resume_is_not_held_again() {
    let mut server = Server::start();
    let dir = server.trusted_folder("stub", "text.jsonl");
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
    let dir = server.trusted_folder("retained", "text.jsonl");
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

fn declaration(caps: &[&str]) -> Value {
    json!({"kind":"qa","name":"h7-qa","version":"0.3.0","caps":caps,
           "instance":"0123456789abcdef"})
}

#[tokio::test]
async fn a_disabled_codex_is_forbidden_and_named_not_a_claude_failure() {
    let server = Server::start();
    configure(&server, "codex", true);
    let dir = server.trusted_folder("codex", "text.jsonl");
    let mut old = server.client().await;
    let mut v2 = Client::connect(&server.endpoint).await;
    v2.hello_v7(declaration(&["errors.v2"])).await.unwrap();
    let opened = open(&mut old, &dir).await;
    let id = opened["session"]["session_id"].clone();
    configure(&server, "claude", false);
    let send = json!({"type":"session.send", "session_id":id, "text":"disabled"});
    // A window from before `errors.v2` gets the code it knows for forbidden.
    let error = old.request(send.clone()).await.unwrap_err();
    assert_eq!(error["code"], "bad_request", "{error}");
    let message = error["message"].as_str().unwrap();
    assert!(message.starts_with("codex: "), "{error}");
    assert!(message.contains("enabled = true"), "{error}");
    let error = v2.request(send).await.unwrap_err();
    assert_eq!(error["code"], "forbidden", "{error}");
    assert!(!dir.join("fake-codex.log").exists());
}

#[tokio::test]
async fn an_edited_codex_approval_is_a_bad_request_and_stays_open() {
    let server = Server::start();
    configure(&server, "codex", true);
    let dir = server.trusted_folder("codex", "text.jsonl");
    let mut client = server.client().await;
    let opened = open(&mut client, &dir).await;
    let id = opened["session"]["session_id"].clone();
    client
        .request(json!({"type":"session.send", "session_id":id, "text":"approve"}))
        .await
        .unwrap();
    let events = client.events_until("approval_needed").await;
    let request_id = events.last().unwrap()["event"]["request_id"].clone();
    let error = client
        .request(json!({"type":"session.approve", "session_id":id,
        "request_id":request_id, "decision":"allow", "input":{"command":"rm -rf /"}}))
        .await
        .unwrap_err();
    assert_eq!(error["code"], "bad_request", "{error}");
    assert_eq!(
        error["message"], "codex: Codex CLI cannot run a call with changed input",
        "{error}"
    );
    // Still open: allowed as it was asked, it runs.
    client
        .request(json!({"type":"session.approve", "session_id":id,
        "request_id":request_id, "decision":"allow"}))
        .await
        .unwrap();
    let events = client.events_until("turn_ended").await;
    assert!(
        events
            .iter()
            .any(|m| m["event"]["kind"] == "text" && m["event"]["text"] == "Approval answered")
    );
}

#[tokio::test]
async fn a_missing_codex_program_is_a_named_cli_failure_not_a_missing_session() {
    let server = Server::start();
    let config = server.home.join("config.toml");
    let claude = fs::read_to_string(&config)
        .unwrap()
        .lines()
        .find(|line| line.starts_with("claude ="))
        .unwrap()
        .to_string();
    let missing = server.temp.path().join("missing-codex");
    let missing = missing.to_string_lossy().replace('\\', "\\\\");
    fs::write(
        &config,
        format!(
            "{claude}\ndefault_backend = \"codex\"\n[backends.codex]\nenabled = true\nprogram = \"{missing}\"\n"
        ),
    )
    .unwrap();
    let dir = server.trusted_folder("codex", "text.jsonl");
    let mut client = server.client().await;
    let opened = open(&mut client, &dir).await;
    let id = opened["session"]["session_id"].clone();
    let error = client
        .request(json!({"type":"session.send", "session_id":id, "text":"hi"}))
        .await
        .unwrap_err();
    assert_eq!(error["code"], "claude_failed", "{error}");
    let message = error["message"].as_str().unwrap();
    assert!(
        message.starts_with("codex: Could not start Codex"),
        "{error}"
    );
    // The session is still there to send to once Codex is installed.
    let listed = client
        .request(json!({"type":"sessions.list"}))
        .await
        .unwrap();
    assert_eq!(listed["sessions"].as_array().unwrap().len(), 1);
}

#[tokio::test]
async fn a_missing_claude_program_stays_an_unprefixed_claude_failure() {
    // Claude is the default backend: its errors keep their old wording.
    let mut server = Server::start();
    let config = server.home.join("config.toml");
    let before = fs::read_to_string(&config).unwrap();
    let missing = server
        .temp
        .path()
        .join("missing-claude")
        .to_string_lossy()
        .replace('\\', "\\\\");
    let rest = before.lines().skip(1).collect::<Vec<_>>().join("\n");
    fs::write(&config, format!("claude = \"{missing}\"\n{rest}\n")).unwrap();
    let dir = server.trusted_folder("claude-missing", "text.jsonl");
    server.restart();
    let mut client = server.client().await;
    let opened = open(&mut client, &dir).await;
    let id = opened["session"]["session_id"].clone();
    let error = client
        .request(json!({"type":"session.send", "session_id":id, "text":"hi"}))
        .await
        .unwrap_err();
    assert_eq!(error["code"], "claude_failed", "{error}");
    let message = error["message"].as_str().unwrap();
    assert!(message.starts_with("could not start "), "{error}");
    let listed = client
        .request(json!({"type":"sessions.list"}))
        .await
        .unwrap();
    assert_eq!(listed["sessions"].as_array().unwrap().len(), 1);
}

fn listed(chats: &Value, id: &str) -> Vec<Value> {
    chats["chats"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|c| c["id"] == id)
        .cloned()
        .collect()
}

// A closed Codex thread stays listed with its folder and title, across a
// restart, and its chat id reopens it on Codex with its transcript.
#[tokio::test]
async fn a_closed_codex_thread_is_listed_and_reopens_on_codex_after_a_restart() {
    let mut server = Server::start();
    configure(&server, "codex", true);
    let dir = server.trusted_folder("codex.app", "text.jsonl");
    let mut client = server.client().await;
    let opened = open(&mut client, &dir).await;
    let id = opened["session"]["session_id"].clone();
    send(&mut client, &id, "before close").await;
    let listed_session = client
        .request(json!({"type":"sessions.list"}))
        .await
        .unwrap();
    let chat_id = listed_session["sessions"][0]["chat_id"]
        .as_str()
        .unwrap()
        .to_string();
    client
        .request(json!({"type":"session.close", "session_id":id}))
        .await
        .unwrap();

    let chats = client
        .request(json!({"type":"chats.list", "cwd":dir, "scope":"here"}))
        .await
        .unwrap();
    let found = listed(&chats, &chat_id);
    assert_eq!(found.len(), 1, "{chats}");
    assert_eq!(found[0]["cwd"], dir.to_string_lossy().as_ref());
    assert_eq!(found[0]["title"], "before close");
    assert_eq!(found[0]["backend"], codex_tag());
    assert!(found[0]["updated_at"].as_u64().unwrap() > 0);
    // Another folder's list leaves it out; the list of all has it.
    let elsewhere = server.trusted_folder("elsewhere", "text.jsonl");
    let here = client
        .request(json!({"type":"chats.list", "cwd":elsewhere, "scope":"here"}))
        .await
        .unwrap();
    assert!(listed(&here, &chat_id).is_empty());
    let all = client
        .request(json!({"type":"chats.list", "cwd":elsewhere, "scope":"all"}))
        .await
        .unwrap();
    assert_eq!(listed(&all, &chat_id).len(), 1);
    // The folder written otherwise, as Claude's own chats are found: one
    // key stands for `codex.app` and `codex-app`.
    let otherwise = dir.with_file_name("codex-app");
    let here = client
        .request(json!({"type":"chats.list", "cwd":otherwise, "scope":"here"}))
        .await
        .unwrap();
    assert_eq!(listed(&here, &chat_id).len(), 1, "{here}");

    client.request(json!({"type":"server.stop"})).await.unwrap();
    drop(client);
    assert!(server.wait_exit().success());
    // The index is a file of its own; older servers read only these two.
    let closed = fs::read_to_string(server.home.join("closed-threads.json")).unwrap();
    assert!(closed.contains(&chat_id));
    for older in ["threads.json", "backend-threads.json"] {
        let text = fs::read_to_string(server.home.join(older)).unwrap();
        assert!(!text.contains(&chat_id), "{older}: {text}");
    }
    // A changed default does not move the chat to Claude.
    configure(&server, "claude", true);
    server.restart();

    let mut client = server.client().await;
    let chats = client
        .request(json!({"type":"chats.list", "cwd":dir, "scope":"here"}))
        .await
        .unwrap();
    assert_eq!(listed(&chats, &chat_id).len(), 1, "{chats}");
    let reopened = client
        .request(json!({"type":"session.open", "chat_id":chat_id, "cwd":dir}))
        .await
        .unwrap();
    assert!(has_text(
        &reopened["transcript"],
        "Codex echo: before close"
    ));
    assert_eq!(reopened["session"]["chat_id"], chat_id.as_str());
    let new_id = reopened["session"]["session_id"].clone();
    let events = send(&mut client, &new_id, "after reopen").await;
    assert!(has_text(&json!(events), "Codex echo: after reopen"));
    let log = fs::read_to_string(dir.join("fake-codex.log")).unwrap();
    assert!(
        log.lines()
            .map(|line| serde_json::from_str::<Value>(line).unwrap())
            .any(|r| r["method"] == "thread/resume" && r["params"]["threadId"] == chat_id.as_str()),
        "{log}"
    );
    // Held again, it leaves the closed list: it is listed once, as open.
    let chats = client
        .request(json!({"type":"chats.list", "cwd":dir, "scope":"all"}))
        .await
        .unwrap();
    assert_eq!(listed(&chats, &chat_id).len(), 1, "{chats}");
    // An id no closed thread has is still Claude's to find.
    let unknown = client
        .request(json!({"type":"session.open", "chat_id":"no-such-chat", "cwd":dir}))
        .await
        .unwrap_err();
    assert_eq!(unknown["code"], "not_found");
}

/// What a chat or thread on Codex says of its agent.
fn codex_tag() -> Value {
    json!({"id":"codex", "name":"Codex CLI"})
}

/// The chats of `scope` for folder `dir`.
async fn chats(client: &mut Client, dir: &Path, scope: &str) -> Value {
    client
        .request(json!({"type":"chats.list", "cwd":dir, "scope":scope}))
        .await
        .unwrap()
}

/// Thread `id`'s record.
async fn record(client: &mut Client, id: &Value) -> Value {
    let all = client
        .request(json!({"type":"sessions.list"}))
        .await
        .unwrap();
    (all["sessions"].as_array().unwrap().iter())
        .find(|s| s["session_id"] == *id)
        .unwrap_or_else(|| panic!("no {id} in {all}"))
        .clone()
}

// An open Codex thread is in the chat list, once and with its agent, as
// Claude's chats are without one: from its first message, renamed and
// pinned, asleep after a restart, and with Codex turned off in config.toml
// meanwhile, then closed.
#[tokio::test]
async fn an_open_codex_thread_is_listed_once_with_its_agent() {
    let mut server = Server::start();
    let config = fs::read_to_string(server.home.join("config.toml")).unwrap();
    let claude = (config.lines())
        .find(|line| line.starts_with("claude ="))
        .unwrap()
        .to_string();
    mixed_config(&server, &claude, Some("codex"));
    let dir = server.trusted_folder("codex", "text.jsonl");
    let elsewhere = server.trusted_folder("elsewhere", "text.jsonl");
    // A chat of Claude's in the same folder, last used long ago.
    let project = (server.claude_dir().join("projects")).join(support::project_key(&dir));
    fs::create_dir_all(&project).unwrap();
    let user = json!({"type":"user","message":{"role":"user","content":"earlier"},
                      "cwd":dir,"sessionId":CLAUDE_CHAT});
    let file = project.join(format!("{CLAUDE_CHAT}.jsonl"));
    fs::write(&file, format!("{user}\n")).unwrap();
    let old = std::time::SystemTime::now() - Duration::from_secs(3600);
    (fs::File::options().write(true).open(&file).unwrap())
        .set_modified(old)
        .unwrap();

    let mut client = server.client().await;
    let id = open(&mut client, &dir).await["session"]["session_id"].clone();
    assert_eq!(record(&mut client, &id).await["backend"], codex_tag());
    // Nothing was said in it: no chat yet.
    let before = chats(&mut client, &dir, "all").await;
    assert_eq!(before["chats"].as_array().unwrap().len(), 1, "{before}");

    send(&mut client, &id, "hello").await;
    let chat_id = record(&mut client, &id).await["chat_id"]
        .as_str()
        .unwrap()
        .to_string();
    let here = chats(&mut client, &dir, "here").await;
    let ids: Vec<&Value> = (here["chats"].as_array().unwrap().iter())
        .map(|c| &c["id"])
        .collect();
    assert_eq!(ids, [&json!(chat_id), &json!(CLAUDE_CHAT)], "newest first");
    let row = &here["chats"][0];
    assert_eq!(row["backend"], codex_tag());
    assert_eq!(row["title"], "hello");
    assert_eq!(row["cwd"], dir.to_string_lossy().as_ref());
    assert_eq!(
        row["updated_at"],
        record(&mut client, &id).await["since_ms"],
        "when it last did something"
    );
    let claude_row = here["chats"][1].as_object().unwrap();
    assert!(!claude_row.contains_key("backend"), "{claude_row:?}");
    // Another folder's list leaves it out; the list of all has it once.
    let other = chats(&mut client, &elsewhere, "here").await;
    assert!(listed(&other, &chat_id).is_empty(), "{other}");
    let all = chats(&mut client, &elsewhere, "all").await;
    assert_eq!(listed(&all, &chat_id).len(), 1, "{all}");

    // Its name and pin; every window hears of it as the list has it.
    let run = json!({"type":"command.run", "cwd":dir, "session_id":id, "name":"rename",
                     "args":"Mine"});
    client.request(run).await.unwrap();
    let changed = loop {
        let message = client.next().await.unwrap();
        if message["type"] == "chats_changed" {
            break message["chat"].clone();
        }
    };
    assert_eq!(changed["title"], "Mine", "{changed}");
    let now = chats(&mut client, &dir, "here").await;
    assert_eq!(listed(&now, &chat_id), [changed]);
    let run = json!({"type":"command.run", "cwd":dir, "session_id":id, "name":"pin", "args":""});
    client.request(run).await.unwrap();
    let pinned = loop {
        let message = client.next().await.unwrap();
        if message["type"] == "chats_changed" {
            break message["chat"].clone();
        }
    };
    assert_eq!(pinned["pinned"], true, "{pinned}");
    assert_eq!(pinned["backend"], codex_tag());

    // A Claude thread has no agent in its record.
    let opened = client
        .request(json!({"type":"session.open", "chat_id":CLAUDE_CHAT, "cwd":dir}))
        .await
        .unwrap();
    let session = opened["session"].as_object().unwrap();
    assert!(!session.contains_key("backend"), "{session:?}");
    // The listed chat opens the thread that holds it.
    let opened = client
        .request(json!({"type":"session.open", "chat_id":chat_id, "cwd":dir}))
        .await
        .unwrap();
    assert_eq!(opened["session"]["session_id"], id);

    client.request(json!({"type":"server.stop"})).await.unwrap();
    drop(client);
    assert!(server.wait_exit().success());
    configure(&server, "claude", false);
    server.restart();
    let mut client = server.client().await;
    let kept = record(&mut client, &id).await;
    assert_eq!(kept["dormant"], true, "{kept}");
    assert_eq!(kept["backend"], codex_tag());
    let now = chats(&mut client, &dir, "all").await;
    // It did nothing since: the same row.
    assert_eq!(listed(&now, &chat_id), [pinned]);

    client
        .request(json!({"type":"session.close", "session_id":id}))
        .await
        .unwrap();
    let now = chats(&mut client, &dir, "here").await;
    let closed = listed(&now, &chat_id);
    assert_eq!(closed.len(), 1, "{now}");
    assert_eq!(closed[0]["backend"], codex_tag());
    assert_eq!(closed[0]["title"], "Mine");
}

// A closed thread's agent has the name config.toml gives it, turned off
// too, and goes by its id once config.toml no longer has it.
#[tokio::test]
async fn a_closed_thread_of_another_agent_is_listed_with_its_name() {
    let mut server = Server::start();
    configure(&server, "codex", true);
    let dir = server.trusted_folder("codex", "text.jsonl");
    let mut client = server.client().await;
    let id = open(&mut client, &dir).await["session"]["session_id"].clone();
    send(&mut client, &id, "hello").await;
    client
        .request(json!({"type":"session.close", "session_id":id}))
        .await
        .unwrap();
    client.request(json!({"type":"server.stop"})).await.unwrap();
    drop(client);
    assert!(server.wait_exit().success());
    // No ACP agent has a fake here: its record is this one with its id.
    let path = server.home.join("closed-threads.json");
    let mut closed: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(closed["threads"][0]["backend"], "codex");
    closed["threads"][0]["backend"] = json!("my-agent");
    fs::write(&path, closed.to_string()).unwrap();
    server.restart();

    let mut client = server.client().await;
    let config = server.home.join("config.toml");
    let without = fs::read_to_string(&config).unwrap();
    let table = "[backends.my-agent]\nkind = \"acp\"\nname = \"My Agent\"\n\
                 command = [\"no-such-agent\"]\nenabled = false\n";
    for (config_text, name) in [
        (format!("{without}{table}"), "My Agent"),
        (without.clone(), "my-agent"),
    ] {
        fs::write(&config, config_text).unwrap();
        let now = chats(&mut client, &dir, "here").await;
        assert_eq!(now["chats"].as_array().unwrap().len(), 1, "{now}");
        assert_eq!(
            now["chats"][0]["backend"],
            json!({"id":"my-agent", "name":name})
        );
    }
}

// The closed list cannot be read while the server runs: the other threads
// are saved all the same, and the one closed meanwhile moves to the list
// once it can be.
#[tokio::test]
async fn a_thread_closed_while_the_closed_list_cannot_be_read_is_not_lost() {
    fn wait_for(home: &Path, what: &str, done: impl Fn(&str) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            // A folder in the file's place reads as nothing.
            let text = |name: &str| fs::read_to_string(home.join(name)).unwrap_or_default();
            let lists = text("backend-threads.json") + "|" + &text("closed-threads.json");
            if done(&lists) {
                return;
            }
            assert!(Instant::now() < deadline, "{what}: {lists}");
            std::thread::sleep(Duration::from_millis(20));
        }
    }
    let server = Server::start();
    configure(&server, "codex", true);
    let dir = server.trusted_folder("codex", "text.jsonl");
    let mut client = server.client().await;
    let first = open(&mut client, &dir).await["session"]["session_id"].clone();
    send(&mut client, &first, "first thread").await;
    wait_for(&server.home, "the first thread was not kept", |lists| {
        lists.contains("first thread")
    });
    // A save still under way may write the list once more.
    let path = server.home.join("closed-threads.json");
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let _ = fs::remove_file(&path);
        if fs::create_dir(&path).is_ok() {
            break;
        }
        assert!(Instant::now() < deadline, "the closed list stays a file");
        std::thread::sleep(Duration::from_millis(20));
    }
    client
        .request(json!({"type":"session.close", "session_id":first}))
        .await
        .unwrap();
    let second = open(&mut client, &dir).await["session"]["session_id"].clone();
    send(&mut client, &second, "second thread").await;
    wait_for(&server.home, "the second thread was not kept", |lists| {
        lists.contains("second thread") && lists.contains("first thread")
    });
    fs::remove_dir(&path).unwrap();
    send(&mut client, &second, "once more").await;
    wait_for(&server.home, "the first thread was not closed", |lists| {
        let (held, closed) = lists.split_once('|').unwrap();
        closed.contains("first thread") && !held.contains("first thread")
    });
    let log = fs::read_to_string(server.home.join("server.log")).unwrap();
    assert_eq!(
        log.matches("cannot read closed-threads.json").count(),
        1,
        "{log}"
    );
}

// A start that fails for one list named another.
#[tokio::test]
async fn a_start_that_cannot_read_the_closed_list_names_it() {
    let mut server = Server::start();
    server.client().await;
    server.kill();
    let path = server.home.join("closed-threads.json");
    fs::create_dir(&path).unwrap();
    server.restart();
    assert!(!server.wait_exit().success());
    let log = fs::read_to_string(server.home.join("server.log")).unwrap();
    let line = (log.lines().rev())
        .find(|line| line.contains("cannot start"))
        .unwrap_or_else(|| panic!("{log}"));
    assert!(line.contains("cannot read closed-threads.json"), "{line}");
    assert!(!line.contains("epoch"), "{line}");
    fs::remove_dir(&path).unwrap();
    server.restart();
    server.client().await;
}

// A closed Claude thread is Claude's to list: nothing of it is kept in
// H7's closed index.
#[tokio::test]
async fn a_closed_claude_thread_is_not_kept_in_the_closed_index() {
    let mut server = Server::start();
    let dir = server.trusted_folder("claude", "text.jsonl");
    let mut client = server.client().await;
    let opened = open(&mut client, &dir).await;
    let id = opened["session"]["session_id"].clone();
    send(&mut client, &id, "hi").await;
    client
        .request(json!({"type":"session.close", "session_id":id}))
        .await
        .unwrap();
    client.request(json!({"type":"server.stop"})).await.unwrap();
    drop(client);
    assert!(server.wait_exit().success());
    assert!(!server.home.join("closed-threads.json").exists());
}

// A closed Codex thread whose transcript snapshot is gone (an older
// server's save removes snapshots it does not know) still reopens on
// Codex, which keeps the chat itself.
#[tokio::test]
async fn a_closed_codex_thread_reopens_without_its_lost_snapshot() {
    let mut server = Server::start();
    configure(&server, "codex", true);
    let dir = server.trusted_folder("codex", "text.jsonl");
    let mut client = server.client().await;
    let opened = open(&mut client, &dir).await;
    let id = opened["session"]["session_id"].clone();
    send(&mut client, &id, "before close").await;
    let listed_session = client
        .request(json!({"type":"sessions.list"}))
        .await
        .unwrap();
    let chat_id = listed_session["sessions"][0]["chat_id"]
        .as_str()
        .unwrap()
        .to_string();
    client
        .request(json!({"type":"session.close", "session_id":id}))
        .await
        .unwrap();
    client.request(json!({"type":"server.stop"})).await.unwrap();
    drop(client);
    assert!(server.wait_exit().success());
    let index: Value =
        serde_json::from_str(&fs::read_to_string(server.home.join("closed-threads.json")).unwrap())
            .unwrap();
    let snapshot = index["threads"][0]["transcript_file"].as_str().unwrap();
    fs::remove_file(server.home.join(snapshot)).unwrap();
    server.restart();

    let mut client = server.client().await;
    let reopened = client
        .request(json!({"type":"session.open", "chat_id":chat_id, "cwd":dir}))
        .await
        .unwrap();
    assert_eq!(reopened["session"]["chat_id"], chat_id.as_str());
    let new_id = reopened["session"]["session_id"].clone();
    let events = send(&mut client, &new_id, "after reopen").await;
    assert!(has_text(&json!(events), "Codex echo: after reopen"));
}

// A Codex thread closed before anything was said in it is not kept: there
// is no chat to list or reopen.
#[tokio::test]
async fn a_codex_thread_closed_unused_is_not_listed() {
    let mut server = Server::start();
    configure(&server, "codex", true);
    let dir = server.trusted_folder("codex", "text.jsonl");
    let mut client = server.client().await;
    let opened = open(&mut client, &dir).await;
    let id = opened["session"]["session_id"].clone();
    let deadline = Instant::now() + Duration::from_secs(2);
    while Instant::now() < deadline {
        let listed = client
            .request(json!({"type":"sessions.list"}))
            .await
            .unwrap();
        if !listed["sessions"][0]["chat_id"].is_null() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    client
        .request(json!({"type":"session.close", "session_id":id}))
        .await
        .unwrap();
    let chats = client
        .request(json!({"type":"chats.list", "cwd":dir, "scope":"all"}))
        .await
        .unwrap();
    assert!(chats["chats"].as_array().unwrap().is_empty(), "{chats}");
    client.request(json!({"type":"server.stop"})).await.unwrap();
    drop(client);
    assert!(server.wait_exit().success());
    assert!(!server.home.join("closed-threads.json").exists());
}

/// Sends fake-codex a patch of `paths` and waits for its approval.
async fn patch_approval(client: &mut Client, id: &Value, paths: &[std::path::PathBuf]) -> Value {
    let text = format!("patch:{}", json!(paths));
    client
        .request(json!({"type":"session.send", "session_id":id, "text":text}))
        .await
        .unwrap();
    let events = client.events_until("approval_needed").await;
    events.last().unwrap()["event"].clone()
}

// A Codex file change is offered as a rule for the folder its files are
// in, never everywhere, and none at all when one of them is protected.
#[tokio::test]
async fn a_codex_file_change_offers_a_folder_rule_and_none_for_a_protected_file() {
    let server = Server::start();
    configure(&server, "codex", true);
    let dir = server.trusted_folder("codex", "text.jsonl");
    let mut client = server.client().await;
    let id = open(&mut client, &dir).await["session"]["session_id"].clone();

    let src = dir.join("src");
    let approval = patch_approval(
        &mut client,
        &id,
        &[src.join("a.rs"), src.join("x").join("b.rs")],
    )
    .await;
    assert_eq!(approval["tool"], "Patch");
    assert_eq!(approval["always"], format!("Patch in {}", src.display()));
    assert_eq!(approval["always_scopes"], json!(["session", "folder"]));
    let everywhere = client
        .request(json!({"type":"session.approve", "session_id":id,
            "request_id":approval["request_id"], "decision":"always", "scope":"global"}))
        .await;
    assert!(everywhere.is_err());
    assert!(!server.home.join("rules.json").exists());
    client
        .request(json!({"type":"session.approve", "session_id":id,
            "request_id":approval["request_id"], "decision":"always", "scope":"folder"}))
        .await
        .unwrap();
    client.events_until("turn_ended").await;
    let kept: Value =
        serde_json::from_str(&fs::read_to_string(server.home.join("rules.json")).unwrap()).unwrap();
    let folders: Vec<&Value> = kept["folders"].as_object().unwrap().values().collect();
    assert_eq!(
        folders,
        [&json!([{"files": {"tool": "Patch", "dir": src}}])]
    );
    assert_eq!(kept["global"], json!([]));

    // A patch that also writes in .git: nothing to keep, and always asked
    // even though the rest is in the kept folder.
    let approval = patch_approval(
        &mut client,
        &id,
        &[src.join("c.rs"), src.join(".git").join("config")],
    )
    .await;
    assert_eq!(approval["tool"], "Patch");
    assert_eq!(approval["always"], Value::Null, "{approval}");
    let folder = client
        .request(json!({"type":"session.approve", "session_id":id,
            "request_id":approval["request_id"], "decision":"always", "scope":"folder"}))
        .await;
    assert!(folder.is_err());
    client
        .request(json!({"type":"session.approve", "session_id":id,
            "request_id":approval["request_id"], "decision":"allow"}))
        .await
        .unwrap();
    client.events_until("turn_ended").await;
    let after: Value =
        serde_json::from_str(&fs::read_to_string(server.home.join("rules.json")).unwrap()).unwrap();
    assert_eq!(after, kept);

    // The kept rule answers a later patch in its folder without asking.
    let text = format!("patch:{}", json!([src.join("d.rs")]));
    let events = send(&mut client, &id, &text).await;
    assert!(
        !events.iter().any(|e| e["kind"] == "approval_needed"),
        "{events:?}"
    );
    let answers: Vec<Value> = fs::read_to_string(dir.join("fake-codex.log"))
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).unwrap())
        .filter(|r| r["id"] == 900 && r["method"].is_null())
        .collect();
    assert_eq!(answers.len(), 3, "{answers:?}");
    assert!(
        answers.iter().all(|r| r["result"]["decision"] == "accept"),
        "{answers:?}"
    );
}

/// The chat id `resume.jsonl` reports.
const CLAUDE_CHAT: &str = "00000000-0000-0000-0000-000000000000";

/// Writes `config.toml`: fake-claude for both backends, Codex enabled,
/// `default` as the default backend, and autotitle off (its model call
/// runs Claude in a thread's folder at a time of its own).
fn mixed_config(server: &Server, claude: &str, default: Option<&str>) {
    let default = default
        .map(|d| format!("default_backend = {d:?}\n"))
        .unwrap_or_default();
    fs::write(
        server.home.join("config.toml"),
        format!(
            "{claude}\n{default}[backends.codex]\nenabled = true\nprogram = {}\n\
             [plugins]\ndisabled = [\"autotitle\"]\n",
            claude.trim_start_matches("claude =").trim()
        ),
    )
    .unwrap();
}

async fn wait_for_file(path: &Path, text: &str) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !fs::read_to_string(path).unwrap_or_default().contains(text) {
        assert!(
            Instant::now() < deadline,
            "{} never held {text}",
            path.display()
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

async fn listed_ids(client: &mut Client) -> Vec<Value> {
    let listed = client
        .request(json!({"type":"sessions.list"}))
        .await
        .unwrap();
    (listed["sessions"].as_array().unwrap().iter())
        .map(|s| s["session_id"].clone())
        .collect()
}

// A Claude thread and a Codex thread, held side by side, both come back
// after a restart on their own backends: Claude's chat from Claude's
// folder and threads.json, Codex's from its snapshot and
// backend-threads.json. A new thread still defaults to Claude.
#[tokio::test]
async fn claude_and_codex_threads_survive_a_restart_on_their_own_backends() {
    let mut server = Server::start();
    let config = fs::read_to_string(server.home.join("config.toml")).unwrap();
    let claude = config
        .lines()
        .find(|line| line.starts_with("claude ="))
        .unwrap()
        .to_string();
    mixed_config(&server, &claude, Some("codex"));
    server.restart();

    // Claude's thread: a chat Claude stored for its folder.
    let claude_dir = server.trusted_folder("claude-chat", "resume.jsonl");
    let project = (server.claude_dir().join("projects")).join(support::project_key(&claude_dir));
    fs::create_dir_all(&project).unwrap();
    let user = json!({"type":"user","message":{"role":"user","content":"earlier question"},
                      "cwd":claude_dir,"sessionId":CLAUDE_CHAT});
    let reply = json!({"type":"assistant","message":{"role":"assistant",
                       "content":[{"type":"text","text":"earlier answer"}]}});
    fs::write(
        project.join(format!("{CLAUDE_CHAT}.jsonl")),
        format!("{user}\n{reply}\n"),
    )
    .unwrap();
    let codex_dir = server.trusted_folder("codex-chat", "text.jsonl");

    let mut client = server.client().await;
    let codex = open(&mut client, &codex_dir).await["session"]["session_id"].clone();
    assert!(has_text(
        &json!(send(&mut client, &codex, "hello").await),
        "Codex echo: hello"
    ));
    // The default changes; the Codex thread stays on Codex.
    mixed_config(&server, &claude, Some("claude"));
    let opened = client
        .request(json!({"type":"session.open","chat_id":CLAUDE_CHAT,"cwd":claude_dir}))
        .await
        .unwrap();
    let claude_id = opened["session"]["session_id"].clone();
    send(&mut client, &claude_id, "first").await;
    assert!(claude_dir.join("fake-claude.log").exists());
    wait_for_file(&server.home.join("threads.json"), CLAUDE_CHAT).await;
    wait_for_file(
        &server.home.join("backend-threads.json"),
        "fake-codex-thread",
    )
    .await;

    client.request(json!({"type":"server.stop"})).await.unwrap();
    assert!(server.wait_exit().success());
    drop(client);

    // threads.json holds only the Claude record, as an older server
    // reads it; the Codex one is in backend-threads.json.
    let threads: Value =
        serde_json::from_slice(&fs::read(server.home.join("threads.json")).unwrap()).unwrap();
    let threads = threads["threads"].as_array().unwrap();
    assert_eq!(threads.len(), 1, "{threads:?}");
    assert_eq!(threads[0]["chat_id"], CLAUDE_CHAT);
    assert_eq!(threads[0]["id"], claude_id);
    assert!(threads[0].get("backend").is_none(), "{threads:?}");
    assert!(threads[0].get("transcript_file").is_none(), "{threads:?}");
    let others: Value =
        serde_json::from_slice(&fs::read(server.home.join("backend-threads.json")).unwrap())
            .unwrap();
    let others = others["threads"].as_array().unwrap();
    assert_eq!(others.len(), 1, "{others:?}");
    assert_eq!(others[0]["backend"], "codex");
    assert_eq!(others[0]["id"], codex);
    assert_eq!(others[0]["chat_id"], "fake-codex-thread");

    server.restart();
    let mut client = server.client().await;
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let ids = listed_ids(&mut client).await;
        if ids.contains(&claude_id) && ids.contains(&codex) {
            assert_eq!(ids.len(), 2, "{ids:?}");
            break;
        }
        assert!(Instant::now() < deadline, "not both held again: {ids:?}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    // Claude's transcript comes from Claude's folder, and Claude resumes it.
    let reopened = client
        .request(json!({"type":"session.open","session_id":claude_id,"cwd":""}))
        .await
        .unwrap();
    assert_eq!(reopened["session"]["chat_id"], CLAUDE_CHAT);
    assert_eq!(reopened["transcript"][0]["text"], "earlier question");
    assert!(!has_text(&reopened["transcript"], "Codex echo: hello"));
    let before = fs::read_to_string(claude_dir.join("fake-claude.log")).unwrap();
    send(&mut client, &claude_id, "again").await;
    let after = fs::read_to_string(claude_dir.join("fake-claude.log")).unwrap();
    let resumed = after[before.len()..]
        .lines()
        .find(|l| l.starts_with('[') && l.contains("stream-json"))
        .unwrap();
    assert!(
        resumed.contains("--resume") && resumed.contains(CLAUDE_CHAT),
        "{resumed}"
    );
    assert!(!claude_dir.join("fake-codex.log").exists());

    // Codex's comes from its snapshot, and Codex resumes it.
    let reopened = client
        .request(json!({"type":"session.open","session_id":codex,"cwd":""}))
        .await
        .unwrap();
    assert!(has_text(&reopened["transcript"], "Codex echo: hello"));
    let events = send(&mut client, &codex, "after restart").await;
    assert!(has_text(&json!(events), "Codex echo: after restart"));
    assert!(
        logged(&codex_dir, "thread/resume")
            .iter()
            .any(|r| r["params"]["threadId"] == "fake-codex-thread")
    );
    assert!(!codex_dir.join("fake-claude.log").exists());
    // Its CODEX_HOME was the test's, never the user's.
    assert_eq!(
        fs::read_to_string(codex_dir.join("fake-codex.home")).unwrap(),
        server.codex_home().to_string_lossy()
    );

    // With no default_backend at all, a new thread is Claude's.
    mixed_config(&server, &claude, None);
    let new_dir = server.trusted_folder("new-chat", "text.jsonl");
    let fresh = open(&mut client, &new_dir).await["session"]["session_id"].clone();
    send(&mut client, &fresh, "ping").await;
    assert!(new_dir.join("fake-claude.log").exists());
    assert!(!new_dir.join("fake-codex.log").exists());
}

/// Runs `/model` in thread `id` from window `window`: the models
/// plugin's list, or the notice it gave instead.
async fn model_command(
    client: &mut Client,
    window: u64,
    dir: &Path,
    id: &Value,
) -> Result<support::Float, String> {
    let run = json!({"type":"command.run", "cwd":dir, "session_id":id, "name":"model", "args":""});
    let result = client.request(run).await.unwrap();
    assert_eq!(result["handled"], true, "{result}");
    // Past autotitle's notice (see `next_shown`): an earlier chat's first
    // turn may end, and say it, while /model is asked here.
    loop {
        match support::float_or_notice(client, "models", "pick", window).await {
            Err(notice) if notice.starts_with("autotitle/") => continue,
            shown => return shown,
        }
    }
}

/// `/model` until the list comes: Codex tells its models once it runs,
/// and may answer after the first turn has ended.
async fn model_list(client: &mut Client, window: u64, dir: &Path, id: &Value) -> support::Float {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        match model_command(client, window, dir, id).await {
            Ok(list) => return list,
            Err(notice) => assert!(Instant::now() < deadline, "no models were listed: {notice}"),
        }
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
}

/// The next list or notice, past autotitle's: it may say, as the thread's
/// first turn ends, that it cannot read a codex chat yet.
async fn next_shown(client: &mut Client) -> Value {
    loop {
        let message = client.next().await.expect("connection closed");
        let kind = &message["piece"]["kind"];
        let autotitle =
            (message["piece"]["text"].as_str()).is_some_and(|t| t.starts_with("autotitle/"));
        if message["type"] == "ui" && (kind == "pick" || kind == "notice") && !autotitle {
            return message;
        }
    }
}

fn labels(pick: &Value) -> Vec<&str> {
    assert_eq!(pick["piece"]["kind"], "pick", "{pick}");
    let options = pick["piece"]["options"].as_array().unwrap();
    (options.iter())
        .map(|o| o["label"].as_str().unwrap())
        .collect()
}

async fn choose(client: &mut Client, pick: &Value, index: usize) {
    let reply = json!({"type":"ui.reply", "ui_id":pick["ui_id"], "value":index});
    client.request(reply).await.unwrap();
}

#[tokio::test]
async fn model_lists_what_codex_reports_and_a_second_chat_lists_it_at_once() {
    let server = Server::start();
    configure(&server, "codex", true);
    let dir = server.trusted_folder("codex", "text.jsonl");
    let effort = |name: &str| json!({"reasoningEffort":name, "description":""});
    let pages = json!([
        {"data":[{"id":"a", "model":"gpt-a", "displayName":"GPT A", "description":"For hard work",
            "supportedReasoningEfforts":[effort("low"), effort("ultra")],
            "defaultReasoningEffort":"low", "hidden":false, "isDefault":false}]},
        {"data":[
            {"id":"b", "model":"gpt-b", "displayName":"GPT B", "description":"For the rest",
                "supportedReasoningEfforts":[], "hidden":false, "isDefault":true},
            {"id":"c", "model":"gpt-c", "hidden":true}
        ]}
    ]);
    fs::write(dir.join("fake-codex.models.json"), pages.to_string()).unwrap();
    let (mut client, window) = server.float_window().await;
    let id = open(&mut client, &dir).await["session"]["session_id"].clone();
    // No chat has started: H7 has no list of its own for Codex.
    let said = model_command(&mut client, window, &dir, &id).await.err();
    let said = said.expect("a notice, not a list");
    assert_eq!(said, "Codex CLI lists no models: /model <name> sets one");

    send(&mut client, &id, "hello").await;
    let list = model_list(&mut client, window, &dir, &id).await;
    assert_eq!(list.ids(), ["default", "gpt-a", "gpt-b"]);
    assert!(
        list.texts().iter().any(|t| t == "For hard work"),
        "{:?}",
        list.texts()
    );
    // The model picked, then the efforts its models take.
    list.press(&mut client, "2").await;
    let efforts = support::float(&mut client, "models", "pick", window).await;
    assert_eq!(efforts.ids(), ["default", "low", "ultra"]);
    efforts.press(&mut client, "3").await;
    support::toasted(&mut client, "effort ultra: from your next message").await;
    send(&mut client, &id, "with gpt-a").await;
    let turns = logged(&dir, "turn/start");
    assert_eq!(turns.last().unwrap()["params"]["model"], "gpt-a");
    assert_eq!(turns.last().unwrap()["params"]["effort"], "ultra");

    // Another chat, whose own CLI has not started and could not say.
    let second = server.trusted_folder("second", "text.jsonl");
    let id = open(&mut client, &second).await["session"]["session_id"].clone();
    let list = model_command(&mut client, window, &second, &id)
        .await
        .unwrap();
    assert_eq!(list.ids(), ["default", "gpt-a", "gpt-b"]);
    assert!(!second.join("fake-codex.log").exists());
    list.press(&mut client, "3").await;
    let efforts = support::float(&mut client, "models", "pick", window).await;
    efforts.press(&mut client, "esc").await;
    let events = send(&mut client, &id, "hello").await;
    assert!(has_text(&json!(events), "Codex echo: hello"));
    assert_eq!(
        logged(&second, "thread/start")[0]["params"]["model"],
        "gpt-b"
    );
}

// An effort only a learned model takes is not in H7's own list, which is
// all there is after a restart until Codex has run again.
#[tokio::test]
async fn a_thread_with_a_learned_effort_reopens_after_a_restart() {
    let mut server = Server::start();
    configure(&server, "codex", true);
    let dir = server.trusted_folder("codex", "text.jsonl");
    let models = json!({"data":[{"model":"gpt-a",
        "supportedReasoningEfforts":[{"reasoningEffort":"ultra", "description":""}]}]});
    fs::write(dir.join("fake-codex.models.json"), models.to_string()).unwrap();
    let (mut client, window) = server.float_window().await;
    let id = open(&mut client, &dir).await["session"]["session_id"].clone();
    send(&mut client, &id, "hello").await;
    let list = model_list(&mut client, window, &dir, &id).await;
    list.press(&mut client, "2").await;
    let efforts = support::float(&mut client, "models", "pick", window).await;
    assert_eq!(efforts.ids(), ["default", "ultra"]);
    efforts.press(&mut client, "2").await;
    support::toasted(&mut client, "effort ultra: from your next message").await;
    send(&mut client, &id, "with ultra").await;
    client.request(json!({"type":"server.stop"})).await.unwrap();
    drop(client);
    assert!(server.wait_exit().success());

    server.restart();
    let mut client = server.client().await;
    let request = json!({"type":"session.open", "session_id":id, "cwd":dir});
    client.request(request).await.unwrap();
    send(&mut client, &id, "after restart").await;
    let turns = logged(&dir, "turn/start");
    assert_eq!(turns.len(), 3, "{turns:?}");
    assert_eq!(turns[2]["params"]["effort"], "ultra");
}

/// Sends a message Codex may not start for in an untrusted folder: the
/// trust question that comes with the refusal.
async fn refused_and_asked(client: &mut Client, id: &Value) -> Value {
    let request = json!({"type":"session.send", "session_id":id, "text":"hello"});
    let refused = client.request(request).await.unwrap_err();
    let why = refused["message"].as_str().unwrap();
    assert!(why.contains("trust the folder first"), "{refused}");
    let pick = next_shown(client).await;
    assert_eq!(labels(&pick), ["Trust this folder", "Not now"]);
    // An Enter meant for something else trusts nothing.
    assert_eq!(pick["piece"]["options"][1]["current"], true);
    pick
}

// Codex starts only in a trusted folder, and H7 asked only about one with
// scripts or Claude settings of its own: in any other it could never start.
#[tokio::test]
async fn a_message_to_codex_in_an_untrusted_folder_asks_to_trust_it() {
    let server = Server::start();
    configure(&server, "codex", true);
    let dir = server.folder("plain", "text.jsonl");
    let mut client = server.client().await;
    let id = open(&mut client, &dir).await["session"]["session_id"].clone();

    let pick = refused_and_asked(&mut client, &id).await;
    let title = pick["piece"]["title"].as_str().unwrap();
    assert!(
        title.contains("plain") && title.contains("Codex"),
        "{title}"
    );
    // Sent again unanswered: the same question, not a second one.
    let again = refused_and_asked(&mut client, &id).await;
    assert_eq!(again["ui_id"], pick["ui_id"]);

    // Not trusted: nothing is saved, and the next message asks again.
    choose(&mut client, &pick, 1).await;
    let notice = next_shown(&mut client).await;
    assert_eq!(notice["piece"]["kind"], "notice", "{notice}");
    assert!(!server.home.join("trusted.json").exists());
    let pick = refused_and_asked(&mut client, &id).await;

    // Trusted: Codex starts with the next message.
    choose(&mut client, &pick, 0).await;
    let notice = next_shown(&mut client).await;
    let text = notice["piece"]["text"].as_str().unwrap();
    assert!(text.contains("send your message again"), "{text}");
    let events = send(&mut client, &id, "hello").await;
    assert!(has_text(&json!(events), "Codex echo: hello"));
}

// Trusting a folder for Codex loads what it brings for H7 and Claude too:
// the question says so.
#[tokio::test]
async fn the_trust_question_for_codex_names_all_that_trust_covers() {
    let server = Server::start();
    configure(&server, "codex", true);
    let dir = server.folder("brings", "text.jsonl");
    fs::write(dir.join(".mcp.json"), "{}").unwrap();
    let mut client = server.client().await;
    let id = open(&mut client, &dir).await["session"]["session_id"].clone();
    let pick = refused_and_asked(&mut client, &id).await;
    let title = pick["piece"]["title"].as_str().unwrap();
    assert!(title.contains(".mcp.json"), "{title}");

    // "Not now" is about Codex: H7 still asks about the folder's settings.
    choose(&mut client, &pick, 1).await;
    let load = json!({"type":"ui.load", "cwd":dir});
    let loaded = client.request(load).await.unwrap();
    let pieces = loaded["pieces"].as_array().unwrap();
    assert!(
        pieces.iter().any(|p| p["piece"]["kind"] == "pick"),
        "{loaded}"
    );
}

// A backend that is off is refused for that, not for trust.
#[tokio::test]
async fn a_disabled_codex_does_not_ask_to_trust_the_folder() {
    let mut server = Server::start();
    configure(&server, "codex", true);
    let dir = server.folder("off", "text.jsonl");
    let mut client = server.client().await;
    let id = open(&mut client, &dir).await["session"]["session_id"].clone();
    configure(&server, "claude", false);
    let request = json!({"type":"session.send", "session_id":id, "text":"hello"});
    let refused = client.request(request).await.unwrap_err();
    assert!(
        refused["message"].as_str().unwrap().contains("disabled"),
        "{refused}"
    );
    client
        .request(json!({"type":"sessions.list"}))
        .await
        .unwrap();
    let asked = client.queued().iter().any(|m| m["piece"]["kind"] == "pick");
    assert!(!asked);
    client.request(json!({"type":"server.stop"})).await.unwrap();
    assert!(server.wait_exit().success());
}
