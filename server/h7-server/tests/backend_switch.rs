//! A plugin starts a thread on another coding agent in the same folder
//! and shows it (`Window:SwitchBackend`), and lists the agents
//! (`Backends.All`). The thread it starts from is left as it was. The
//! bundled `/backend` plugin (`plugins/backend`) does that for the user
//! with `--new`, end to end; without it, it changes the thread's own agent.

#![allow(clippy::expect_used, clippy::unwrap_used)]

mod support;

use std::fs;
use std::path::Path;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use support::{Client, Server};

/// A test plugin on plugin API v2: `/switch <backend>` and `/agents`.
const SWITCHER_TOML: &str = r#"schema = 3
name = "switcher"
version = "0.5.0"
description = "Test only: Window:SwitchBackend and Backends.All"
authors = ["h7"]

[h7]
min = "0.5.0"

[services]
ui = "^2.0"
input = "^2.0"
backends = "^2.0"
sessions = { version = "^2.0", scopes = ["read"] }
windows = { version = "^2.0", scopes = ["drive"] }

[load]
eager = true

[commands.switch]
description = "Switch backend"

[commands.agents]
description = "List backends"
"#;

const SWITCHER: &str = r#"
local Input = h7:GetService("Input")
local UI = h7:GetService("UI")
local Backends = h7:GetService("Backends")
Input:Command({
  Name = "switch",
  Description = "Switch backend",
  Run = function(inv)
    local ok, err = pcall(function()
      inv.Window:SwitchBackend(inv.Session, inv.Args, { Name = "app · " .. inv.Args })
    end)
    UI:Toast(inv.Window, if ok then "switched" else "error: " .. tostring(err))
  end,
})
Input:Command({
  Name = "agents",
  Description = "List backends",
  Run = function(inv)
    local ids = {}
    for _, b in Backends.All:Get() do
      table.insert(ids, b.Id .. "=" .. tostring(b.Enabled))
    end
    UI:Toast(inv.Window, inv.Session.Backend .. ": " .. table.concat(ids, " "))
  end,
})
"#;

/// The consent an install of the switcher writes once the user agrees.
const CONSENT: &str = "[plugins.switcher]\nversion = \"0.5.0\"\n\
    items = [\"sessions\", \"sessions:read\", \"windows\", \"windows:drive\"]\n";

/// A server with the switcher in `<home>/scripts`.
fn with_switcher(env: &[(&str, &str)]) -> Server {
    Server::start_prepared(env, |home| {
        let dir = home.join("scripts").join("switcher");
        fs::create_dir_all(dir.join("src")).unwrap();
        fs::write(dir.join("plugin.toml"), SWITCHER_TOML).unwrap();
        fs::write(dir.join("src").join("init.luau"), SWITCHER).unwrap();
        fs::write(home.join("consent.toml"), CONSENT).unwrap();
    })
}

/// Claude Code by default; Codex, run by fake-claude, turned on or off.
fn configure_codex(server: &Server, enabled: bool) {
    let path = server.home.join("config.toml");
    let existing = fs::read_to_string(&path).unwrap();
    let claude = (existing.lines())
        .find(|line| line.starts_with("claude ="))
        .unwrap();
    let program = claude.trim_start_matches("claude =").trim();
    fs::write(
        path,
        format!("{claude}\n[backends.codex]\nenabled = {enabled}\nprogram = {program}\n"),
    )
    .unwrap();
}

/// Runs `/name args` about `session`; the toast it shows.
async fn run(client: &mut Client, session: &Value, dir: &Path, name: &str, args: &str) -> String {
    run_seen(client, session, dir, name, args).await.0
}

fn has_text(events: &Value, text: &str) -> bool {
    (events.as_array().into_iter().flatten()).any(|e| e["kind"] == "text" && e["text"] == text)
}

async fn sessions(client: &mut Client) -> Vec<Value> {
    let listed = client
        .request(json!({"type":"sessions.list"}))
        .await
        .unwrap();
    listed["sessions"].as_array().unwrap().clone()
}

#[tokio::test]
async fn a_plugin_starts_a_thread_on_another_backend_in_the_same_folder() {
    let server = with_switcher(&[]);
    configure_codex(&server, true);
    let dir = server.folder("app", "text.jsonl");
    let mut client = server.client().await;
    let opened = client
        .request(json!({"type":"session.open","cwd":dir}))
        .await
        .unwrap();
    let source = opened["session"]["session_id"].clone();
    client
        .request(json!({"type":"session.set_mode","session_id":source,"mode":"plan"}))
        .await
        .unwrap();

    let listed_agents = run(&mut client, &source, &dir, "agents", "").await;
    assert!(
        listed_agents.starts_with("claude: claude=true") && listed_agents.contains("codex=true"),
        "{listed_agents}"
    );

    let (made, _, opened) = run_seen(&mut client, &source, &dir, "switch", "codex").await;
    assert_eq!(made, "switched");
    let id = opened.unwrap_or_else(|| panic!("no open_session before {made:?}"));
    assert_ne!(json!(id), source);

    // Both threads are held, in the same folder; the new one is named,
    // keeps plan mode and runs on Codex.
    let all = sessions(&mut client).await;
    let new = listed(&all, &id);
    assert_eq!(new["name"], "app · codex");
    assert_eq!(new["mode"], "plan");
    assert_eq!(Path::new(new["cwd"].as_str().unwrap()), dir.as_path());
    assert!(all.iter().any(|s| s["session_id"] == source), "{all:?}");
    let on = run(&mut client, &json!(id), &dir, "agents", "").await;
    assert!(on.starts_with("codex: "), "{on}");

    // Unknown and turned-off backends come back as an error, and no thread.
    let unknown = run(&mut client, &source, &dir, "switch", "nope").await;
    assert!(
        unknown.starts_with("error: ")
            && unknown.contains("h7/unavailable: Unknown backend 'nope'"),
        "{unknown}"
    );
    let off = run(&mut client, &source, &dir, "switch", "gemini").await;
    assert!(
        off.starts_with("error: ") && off.contains("disabled"),
        "{off}"
    );
    assert_eq!(sessions(&mut client).await.len(), all.len());
}

/// A mode that should carry but cannot fails the switch: never a new
/// thread in its backend's default (which may write) while the user
/// thinks it is in plan mode.
#[cfg(feature = "testkit")]
#[tokio::test]
async fn testkit_a_switch_whose_plan_mode_does_not_carry_fails_and_adds_no_thread() {
    let server = with_switcher(&[("H7_CHAOS", "hub.carry_mode=epipe:1")]);
    configure_codex(&server, true);
    let dir = server.trusted_folder("app", "text.jsonl");
    let mut client = server.client().await;
    let opened = client
        .request(json!({"type":"session.open","cwd":dir}))
        .await
        .unwrap();
    let source = opened["session"]["session_id"].clone();
    client
        .request(json!({"type":"session.set_mode","session_id":source,"mode":"plan"}))
        .await
        .unwrap();
    let before = sessions(&mut client).await;

    let failed = run(&mut client, &source, &dir, "switch", "codex").await;
    assert!(
        failed.starts_with("error: ")
            && failed.contains("cannot start the codex thread in plan mode"),
        "{failed}"
    );
    let after = sessions(&mut client).await;
    assert_eq!(after.len(), before.len(), "{after:?}");
    let still = (after.iter()).find(|s| s["session_id"] == source).unwrap();
    assert_eq!(still["mode"], "plan");

    // The fault fired once: the next switch carries plan mode.
    let (made, _, opened) = run_seen(&mut client, &source, &dir, "switch", "codex").await;
    let id = opened.unwrap_or_else(|| panic!("no open_session before {made:?}"));
    let all = sessions(&mut client).await;
    let new = listed(&all, &id);
    assert_eq!(new["mode"], "plan", "{made}");
}

/// What `/name args` showed about `session`: the toast (its text, and
/// its level: a warning comes as a notice, anything else as a `toast`
/// action at "info") and the thread an `open_session` action before it
/// asks the window to show, if any.
async fn run_seen(
    client: &mut Client,
    session: &Value,
    dir: &Path,
    name: &str,
    args: &str,
) -> (String, String, Option<String>) {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let handled = client
            .request(
                json!({"type":"command.run","cwd":dir,"name":name,"args":args,
                            "session_id":session}),
            )
            .await
            .unwrap();
        if handled["handled"] == true {
            break;
        }
        assert!(Instant::now() < deadline, "/{name} was not loaded");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let mut opened = None;
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        let message = client.next_within(left).await.expect("a notice in time");
        if message["type"] != "ui" {
            continue;
        }
        let piece = &message["piece"];
        if piece["kind"] == "action" && piece["name"] == "open_session" {
            opened = Some(piece["arg"].as_str().unwrap().to_string());
        }
        if piece["kind"] == "action" && piece["name"] == "toast" {
            let text = piece["arg"].as_str().unwrap().to_string();
            return (text, "info".to_string(), opened);
        }
        if piece["kind"] == "notice" {
            let text = piece["text"].as_str().unwrap().to_string();
            let level = piece["level"].as_str().unwrap_or("info").to_string();
            return (text, level, opened);
        }
    }
}

/// The listed thread `id`.
fn listed<'a>(all: &'a [Value], id: &str) -> &'a Value {
    (all.iter())
        .find(|s| s["session_id"] == id)
        .unwrap_or_else(|| panic!("no thread {id} in {all:?}"))
}

/// A backend's display name, as `backends.list` gives it.
async fn backend_name(client: &mut Client, id: &str) -> String {
    let listed = client
        .request(json!({"type":"backends.list"}))
        .await
        .unwrap();
    let backends = listed["backends"].as_array().unwrap();
    let entry = (backends.iter()).find(|b| b["id"] == id).unwrap();
    entry["name"].as_str().unwrap().to_string()
}

/// A Claude thread in `dir` with one message sent; its id.
async fn claude_thread(client: &mut Client, dir: &Path) -> Value {
    let opened = client
        .request(json!({"type":"session.open","cwd":dir}))
        .await
        .unwrap();
    let id = opened["session"]["session_id"].clone();
    client
        .request(json!({"type":"session.send","session_id":id,"text":"hello"}))
        .await
        .unwrap();
    client.events_until("turn_ended").await;
    id
}

/// `/backend codex` changes the agent of the thread itself: no other thread,
/// and Codex answers next, with the conversation so far.
#[tokio::test]
async fn slash_backend_changes_the_agent_of_this_thread() {
    let server = Server::start();
    configure_codex(&server, true);
    let dir = server.trusted_folder("app", "text.jsonl");
    let mut client = server.client().await;
    let id = claude_thread(&mut client, &dir).await;
    let before = sessions(&mut client).await.len();
    let codex = backend_name(&mut client, "codex").await;

    let run = json!({"type":"command.run","cwd":dir,"name":"backend","args":"codex",
                     "session_id":id});
    let deadline = Instant::now() + Duration::from_secs(10);
    while client.request(run.clone()).await.unwrap()["handled"] != true {
        assert!(Instant::now() < deadline, "/backend was not loaded");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let told = client.events_until("notice").await.pop().unwrap();
    let text = told["event"]["text"].as_str().unwrap();
    assert!(text.contains(&codex), "{text}");

    client
        .request(json!({"type":"session.send","session_id":id,"text":"go on"}))
        .await
        .unwrap();
    let events: Vec<Value> = (client.events_until("turn_ended").await.into_iter())
        .map(|m| m["event"].clone())
        .collect();
    assert!(has_text(&json!(events), "Codex echo: go on"), "{events:?}");
    let log = fs::read_to_string(dir.join("fake-codex.log")).unwrap();
    assert!(log.contains("> hello"), "{log}");
    assert_eq!(sessions(&mut client).await.len(), before);
}

/// The bundled `/backend` plugin: `/backend codex --new` opens a Codex thread
/// in
/// the same folder and shows it, the Claude thread stays listed, and both
/// are still there after a restart.
#[tokio::test]
async fn slash_backend_switches_the_window_to_a_new_thread_on_that_backend() {
    let mut server = Server::start();
    configure_codex(&server, true);
    let dir = server.trusted_folder("app", "text.jsonl");
    let mut client = server.client().await;
    let source = claude_thread(&mut client, &dir).await;
    let source_id = source.as_str().unwrap().to_string();
    let before = sessions(&mut client).await;
    let title = listed(&before, &source_id)["title"]
        .as_str()
        .unwrap()
        .to_string();
    let codex = backend_name(&mut client, "codex").await;

    let (text, level, opened) =
        run_seen(&mut client, &source, &dir, "backend", "codex --new").await;
    assert_ne!(level, "warn", "{text}");
    let id = opened.unwrap_or_else(|| panic!("no open_session before {text:?}"));
    assert_ne!(id, source_id);
    assert!(text.contains("thread list"), "{text}");

    // The window does what the TUI does with `open_session`.
    let shown = client
        .request(json!({"type":"session.open","session_id":id,"cwd":dir}))
        .await
        .unwrap();
    assert_eq!(shown["session"]["session_id"], id);
    let all = sessions(&mut client).await;
    assert_eq!(all.len(), before.len() + 1, "{all:?}");
    let new = listed(&all, &id);
    assert_eq!(Path::new(new["cwd"].as_str().unwrap()), dir.as_path());
    assert_eq!(new["attached_clients"], 1, "{new}");
    let expected = if title.is_empty() {
        "app".to_string()
    } else {
        title.clone()
    };
    assert_eq!(new["name"], format!("{expected} · {codex}"));
    let old = listed(&all, &source_id);
    assert_eq!(old["cwd"], new["cwd"]);
    assert_eq!(old["attached_clients"], 0, "{old}");

    // It runs on Codex: fake-claude answers as Codex, and nothing of the
    // Claude chat came along.
    assert!(
        !has_text(&shown["transcript"], "hello"),
        "{}",
        shown["transcript"]
    );
    client
        .request(json!({"type":"session.send","session_id":id,"text":"on codex"}))
        .await
        .unwrap();
    let events: Vec<Value> = (client.events_until("turn_ended").await.into_iter())
        .map(|m| m["event"].clone())
        .collect();
    assert!(
        has_text(&json!(events), "Codex echo: on codex"),
        "{events:?}"
    );

    // Both threads are kept across a restart.
    client.request(json!({"type":"server.stop"})).await.unwrap();
    drop(client);
    assert!(server.wait_exit().success());
    server.restart();
    let mut client = server.client().await;
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let all = sessions(&mut client).await;
        let has = |want: &str| all.iter().any(|s| s["session_id"] == want);
        if has(&source_id) && has(&id) {
            assert_eq!(listed(&all, &id)["cwd"], listed(&all, &source_id)["cwd"]);
            break;
        }
        assert!(Instant::now() < deadline, "{all:?}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let reopened = client
        .request(json!({"type":"session.open","session_id":id,"cwd":dir}))
        .await
        .unwrap();
    assert!(has_text(&reopened["transcript"], "Codex echo: on codex"));
}

/// `/backend claude` on a Claude thread says so and starts nothing.
#[tokio::test]
async fn slash_backend_to_the_same_backend_does_nothing() {
    let server = Server::start();
    configure_codex(&server, true);
    let dir = server.folder("app", "text.jsonl");
    let mut client = server.client().await;
    let source = claude_thread(&mut client, &dir).await;
    let before = sessions(&mut client).await;

    let (text, level, opened) = run_seen(&mut client, &source, &dir, "backend", "claude").await;
    assert_eq!(opened, None, "{text}");
    assert_ne!(level, "warn", "{text}");
    assert!(text.contains("already"), "{text}");
    let after = sessions(&mut client).await;
    assert_eq!(after.len(), before.len(), "{after:?}");
    assert_eq!(
        listed(&after, source.as_str().unwrap())["attached_clients"],
        1
    );
}

/// `/backend codex` with Codex turned off warns and starts nothing.
#[tokio::test]
async fn slash_backend_to_a_disabled_backend_warns_and_starts_nothing() {
    let server = Server::start();
    configure_codex(&server, false);
    let dir = server.folder("app", "text.jsonl");
    let mut client = server.client().await;
    let source = claude_thread(&mut client, &dir).await;
    let before = sessions(&mut client).await;

    let (text, level, opened) = run_seen(&mut client, &source, &dir, "backend", "codex").await;
    assert_eq!(opened, None, "{text}");
    assert_eq!(level, "warn", "{text}");
    assert!(text.contains("off"), "{text}");
    assert_eq!(sessions(&mut client).await.len(), before.len());
    assert!(!dir.join("fake-codex.log").exists());
}
