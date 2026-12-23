//! A plugin starts a thread on another coding agent
//! (`session:new_thread`) in the same folder, and lists the agents
//! (`h7.backends()`). The thread it starts from is left as it was.
//! The bundled `/backend` plugin (`plugin-registry/backend`) does that
//! for the user, end to end.

#![allow(clippy::expect_used, clippy::unwrap_used)]

mod support;

use std::fs;
use std::path::Path;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use support::{Client, Server};

const SWITCHER: &str = r#"
h7.command("switch", "Switch backend", function(args, ctx)
  local result = ctx.session:new_thread({ backend = args, name = "app · " .. args })
  if result.error then
    ctx.notify("error: " .. result.error)
  else
    local made = h7.session(result.session_id)
    ctx.notify(result.session_id .. " " .. made:status().backend .. " " .. made:status().cwd)
  end
end)
h7.command("agents", "List backends", function(_, ctx)
  local ids = {}
  for _, b in h7.backends() do
    table.insert(ids, b.id .. "=" .. tostring(b.enabled))
  end
  ctx.notify(ctx.session:status().backend .. ": " .. table.concat(ids, " "))
end)
"#;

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

/// Runs `/name args` about `session`; the notice it shows.
async fn run(client: &mut Client, session: &Value, dir: &Path, name: &str, args: &str) -> String {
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
        assert!(Instant::now() < deadline, "the script was not loaded");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        let message = client.next_within(left).await.expect("a notice in time");
        if message["type"] == "ui" && message["piece"]["kind"] == "notice" {
            return message["piece"]["text"].as_str().unwrap().to_string();
        }
    }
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
    let server = Server::start();
    configure_codex(&server, true);
    let scripts = server.home.join("scripts");
    fs::create_dir_all(&scripts).unwrap();
    fs::write(scripts.join("switcher.luau"), SWITCHER).unwrap();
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

    let listed = run(&mut client, &source, &dir, "agents", "").await;
    assert!(
        listed.starts_with("claude: claude=true") && listed.contains("codex=true"),
        "{listed}"
    );

    let made = run(&mut client, &source, &dir, "switch", "codex").await;
    let parts: Vec<&str> = made.splitn(3, ' ').collect();
    assert_eq!(parts.len(), 3, "{made}");
    let (id, backend, cwd) = (parts[0], parts[1], parts[2]);
    assert_eq!(backend, "codex");
    assert_eq!(Path::new(cwd), dir.as_path());
    assert_ne!(json!(id), source);

    // Both threads are held; the new one is named and keeps plan mode.
    let all = sessions(&mut client).await;
    let new = (all.iter()).find(|s| s["session_id"] == id).unwrap();
    assert_eq!(new["name"], "app · codex");
    assert_eq!(new["mode"], "plan");
    assert!(all.iter().any(|s| s["session_id"] == source), "{all:?}");

    // Unknown and turned-off backends come back as an error, and no thread.
    let unknown = run(&mut client, &source, &dir, "switch", "nope").await;
    assert_eq!(unknown, "error: Unknown backend 'nope'");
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
    let server = Server::start_with(&[("H7_CHAOS", "hub.carry_mode=epipe:1")]);
    configure_codex(&server, true);
    let scripts = server.home.join("scripts");
    fs::create_dir_all(&scripts).unwrap();
    fs::write(scripts.join("switcher.luau"), SWITCHER).unwrap();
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
        failed.starts_with("error: cannot start the codex thread in plan mode"),
        "{failed}"
    );
    let after = sessions(&mut client).await;
    assert_eq!(after.len(), before.len(), "{after:?}");
    let still = (after.iter()).find(|s| s["session_id"] == source).unwrap();
    assert_eq!(still["mode"], "plan");

    // The fault fired once: the next switch carries plan mode.
    let made = run(&mut client, &source, &dir, "switch", "codex").await;
    let id = made.split(' ').next().unwrap();
    let all = sessions(&mut client).await;
    let new = (all.iter()).find(|s| s["session_id"] == id).unwrap();
    assert_eq!(new["mode"], "plan", "{made}");
}

/// What `/name args` showed about `session`: the notice (its text and
/// level) and the thread an `open_session` action before it asks the
/// window to show, if any.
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

/// The bundled `/backend` plugin: `/backend codex` opens a Codex thread in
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

    let (text, level, opened) = run_seen(&mut client, &source, &dir, "backend", "codex").await;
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
