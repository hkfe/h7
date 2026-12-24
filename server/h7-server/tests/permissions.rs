//! Plugin permissions follow which plugin asks, not its name: only H7's
//! unedited defaults go without asking, and answers outlast a reload.

#![allow(clippy::expect_used, clippy::unwrap_used)]

mod support;

use std::fs;
use std::path::Path;
use std::time::{Duration, SystemTime};

use serde_json::{Value, json};
use support::{Client, Server};

fn home_script(server: &Server, name: &str, code: &str) {
    let dir = server.home.join("scripts");
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join(name), code).unwrap();
}

async fn open(client: &mut Client, dir: &Path) -> Value {
    let opened = client
        .request(json!({"type":"session.open","cwd":dir}))
        .await
        .unwrap();
    opened["session"]["session_id"].clone()
}

/// Runs `/name args` in session `id`; the pieces it showed (they come
/// before the answer).
async fn run(client: &mut Client, id: &Value, dir: &Path, line: &str) -> Vec<Value> {
    let before = client.queued().len();
    let (name, args) = line.split_once(' ').unwrap_or((line, ""));
    let run = json!({"type":"command.run","session_id":id,"cwd":dir,"name":name,"args":args});
    let result = client.request(run).await.unwrap();
    assert_eq!(result["handled"], true, "{line}: {result}");
    (client.queued().into_iter().skip(before))
        .filter(|m| m["type"] == "ui")
        .map(|m| json!({"ui_id": m["ui_id"], "piece": m["piece"]}))
        .collect()
}

fn picks(shown: &[Value]) -> Vec<Value> {
    (shown.iter())
        .filter(|p| p["piece"]["kind"] == "pick")
        .cloned()
        .collect()
}

fn notices(shown: &[Value]) -> Vec<String> {
    (shown.iter())
        .filter_map(|p| p["piece"]["text"].as_str().map(String::from))
        .collect()
}

async fn answer(client: &mut Client, pick: &Value, value: u64) {
    let reply = json!({"type":"ui.reply","ui_id":pick["ui_id"],"value":value});
    client.request(reply).await.unwrap();
}

async fn sessions(client: &mut Client) -> Vec<Value> {
    let list = client
        .request(json!({"type":"sessions.list"}))
        .await
        .unwrap();
    list["sessions"].as_array().unwrap().clone()
}

async fn mode(client: &mut Client, id: &Value) -> String {
    let all = sessions(client).await;
    let session = all.iter().find(|s| s["session_id"] == *id).unwrap();
    session["mode"].as_str().unwrap().to_string()
}

/// Makes the scripts reload: gives `path` a later change time.
fn touch(path: &Path) {
    let file = fs::OpenOptions::new().write(true).open(path).unwrap();
    file.set_modified(SystemTime::now() + Duration::from_secs(5))
        .unwrap();
}

/// Waits past the server's check for changed scripts.
async fn reloaded() {
    tokio::time::sleep(Duration::from_millis(1500)).await;
}

/// A plugin that starts a background session on `/go [mode]`.
fn starter(name: &str, permissions: &str) -> String {
    format!(
        r#"--! permissions: {permissions}
h7.command("go", "Start one", function(args, ctx)
  local mode = nil
  if args ~= "" then mode = args end
  h7.agents.start({{ prompt = "hi", name = "{name}", mode = mode }}, function(result, ctx)
    ctx.notify(result.error or ("started " .. result.session_id))
  end)
end)"#
    )
}

/// The mode of session `id` once it is `want`, or after a few seconds:
/// models runs on the plugin API v2, whose commands answer before they
/// are done.
async fn mode_after(client: &mut Client, id: &Value, want: &str) -> String {
    mode_within(client, id, want, Duration::from_secs(5)).await
}

/// The mode of session `id` once a refused `want` would have been set: a
/// mode the plugin may set is there in well under 200 ms, so 2 s of it
/// still not being `want` is a refusal.
async fn mode_refused(client: &mut Client, id: &Value, want: &str) -> String {
    mode_within(client, id, want, Duration::from_secs(2)).await
}

async fn mode_within(client: &mut Client, id: &Value, want: &str, most: Duration) -> String {
    let deadline = std::time::Instant::now() + most;
    loop {
        let now = mode(client, id).await;
        if now == want || std::time::Instant::now() > deadline {
            return now;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

// models is on the plugin API v2: H7's unedited defaults hold the scopes
// they declare, so the shipped one may set bypassPermissions.
#[tokio::test]
async fn the_shipped_models_may_set_bypass_permissions() {
    let server = Server::start();
    let mut client = server.client().await;
    let dir = server.folder("chat", "text.jsonl");
    let id = open(&mut client, &dir).await;
    let shown = run(&mut client, &id, &dir, "mode bypassPermissions").await;
    assert!(picks(&shown).is_empty(), "{shown:?}");
    assert_eq!(
        mode_after(&mut client, &id, "bypassPermissions").await,
        "bypassPermissions"
    );
}

/// Stops `server` and starts it again: a plugin API v2 plugin's grant is
/// read when the server starts.
async fn restarted(server: &mut Server, client: Client) -> Client {
    let mut client = client;
    client.request(json!({"type":"server.stop"})).await.unwrap();
    drop(client);
    assert!(server.wait_exit().success());
    server.restart();
    server.client().await
}

// One from a registry with the same name and files is not H7's: it holds
// no scope it was not given at install (v2 consent asks then, not in the
// chat), so it cannot set bypassPermissions.
#[tokio::test]
async fn a_registry_plugin_named_models_gets_no_default_trust() {
    let mut server = Server::start();
    let client = server.client().await;
    // The server seeded the defaults; `models` now says it came from a
    // registry, with the same files.
    let lock = server.home.join("scripts").join("lock.json");
    let mut value: Value = serde_json::from_str(&fs::read_to_string(&lock).unwrap()).unwrap();
    value["plugins"]["models"]["source"] = json!("registry");
    fs::write(&lock, serde_json::to_string_pretty(&value).unwrap()).unwrap();
    let mut client = restarted(&mut server, client).await;
    let dir = server.folder("chat", "text.jsonl");
    let id = open(&mut client, &dir).await;
    let shown = run(&mut client, &id, &dir, "mode bypassPermissions").await;
    assert!(picks(&shown).is_empty(), "{shown:?}");
    assert_eq!(
        mode_refused(&mut client, &id, "bypassPermissions").await,
        "default"
    );
}

// An edited default is the user's: the same.
#[tokio::test]
async fn an_edited_default_gets_no_default_trust() {
    let mut server = Server::start();
    // Connected: the server seeded the defaults. One is edited.
    let client = server.client().await;
    let init = server.home.join("scripts/models/src/init.luau");
    let code = fs::read_to_string(&init).unwrap();
    fs::write(&init, format!("{code}\n-- mine\n")).unwrap();
    let mut client = restarted(&mut server, client).await;
    let dir = server.folder("chat", "text.jsonl");
    let id = open(&mut client, &dir).await;
    let shown = run(&mut client, &id, &dir, "mode bypassPermissions").await;
    assert!(picks(&shown).is_empty(), "{shown:?}");
    assert_eq!(
        mode_refused(&mut client, &id, "bypassPermissions").await,
        "default"
    );
}

/// Starts a server whose config's permission mode is `mode`, with a home
/// plugin allowed to start sessions; the mode of the session `/go` starts.
async fn agent_mode_under(mode: &str) -> String {
    let mut server = Server::start();
    let path = server.home.join("config.toml");
    let config = fs::read_to_string(&path).unwrap();
    fs::write(
        &path,
        format!(
            "permission_mode = \"{mode}\"\n{config}\n[plugins.allowed]\nstarter = [\"agents\"]\n"
        ),
    )
    .unwrap();
    home_script(&server, "starter.luau", &starter("starter", "agents"));
    server.restart();
    let dir = server.folder("chat", "text.jsonl");
    let mut client = server.client().await;
    let id = open(&mut client, &dir).await;
    let shown = run(&mut client, &id, &dir, "go").await;
    let said = notices(&shown);
    let started = said
        .iter()
        .find_map(|n| n.strip_prefix("started "))
        .unwrap_or_else(|| panic!("{said:?}"))
        .to_string();
    let started = json!(started);
    // Read once its `claude` has started and said which mode it runs in.
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    loop {
        let all = sessions(&mut client).await;
        let session = all.iter().find(|s| s["session_id"] == started).unwrap();
        if session["chat_id"].is_string() && session["busy"] == false {
            break;
        }
        assert!(std::time::Instant::now() < deadline, "{session}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    self::mode(&mut client, &started).await
}

#[tokio::test]
async fn an_agent_started_without_a_mode_does_not_inherit_bypass() {
    assert_eq!(agent_mode_under("bypassPermissions").await, "default");
}

#[tokio::test]
async fn an_agent_started_without_a_mode_keeps_a_safe_config_mode() {
    assert_eq!(agent_mode_under("acceptEdits").await, "acceptEdits");
}

#[tokio::test]
async fn set_mode_refuses_unknown_modes() {
    let server = Server::start();
    home_script(
        &server,
        "moder.luau",
        r#"h7.command("m", "Set the mode", function(args, ctx)
  local ok, err = pcall(function() ctx.session:set_mode(args) end)
  ctx.notify(ok and "set" or tostring(err))
end)"#,
    );
    let dir = server.folder("chat", "text.jsonl");
    let mut client = server.client().await;
    let id = open(&mut client, &dir).await;
    let said = notices(&run(&mut client, &id, &dir, "m nope").await);
    assert!(
        said.iter().any(|n| n.contains(
            "session:set_mode: mode is one of default, acceptEdits, plan, auto, bypassPermissions"
        )),
        "{said:?}"
    );
    assert_eq!(mode(&mut client, &id).await, "default");
    let said = notices(&run(&mut client, &id, &dir, "m plan").await);
    assert_eq!(said, ["set"]);
    assert_eq!(mode(&mut client, &id).await, "plan");
}

const ASKER: &str = r#"--! permissions: model
h7.command("ask", "Ask a model", function(_, ctx)
  h7.complete({ prompt = "hi" }, function(result, ctx)
    ctx.notify(result.error or "answered")
  end)
end)"#;

#[tokio::test]
async fn a_denial_survives_a_reload() {
    let server = Server::start();
    home_script(&server, "asker.luau", ASKER);
    home_script(&server, "other.luau", "-- nothing");
    let dir = server.folder("chat", "text.jsonl");
    let mut client = server.client().await;
    let id = open(&mut client, &dir).await;
    let asked = picks(&run(&mut client, &id, &dir, "ask").await);
    assert_eq!(asked.len(), 1);
    answer(&mut client, &asked[0], 1).await;
    touch(&server.home.join("scripts").join("other.luau"));
    reloaded().await;
    let shown = run(&mut client, &id, &dir, "ask").await;
    assert!(picks(&shown).is_empty(), "{shown:?}");
    assert!(
        notices(&shown).contains(&"not allowed to use the model".to_string()),
        "{shown:?}"
    );
}

#[tokio::test]
async fn a_question_survives_a_reload() {
    let server = Server::start();
    home_script(&server, "asker.luau", ASKER);
    home_script(&server, "other.luau", "-- nothing");
    let dir = server.folder("chat", "text.jsonl");
    let mut client = server.client().await;
    let id = open(&mut client, &dir).await;
    let asked = picks(&run(&mut client, &id, &dir, "ask").await);
    assert_eq!(asked.len(), 1);
    touch(&server.home.join("scripts").join("other.luau"));
    reloaded().await;
    // Asked once: the open question still stands, and shows again under
    // its own id, for a window that never answered it.
    let shown = run(&mut client, &id, &dir, "ask").await;
    let again = picks(&shown);
    assert_eq!(again.len(), 1, "{shown:?}");
    assert_eq!(again[0]["ui_id"], asked[0]["ui_id"]);
    touch(&server.home.join("scripts").join("asker.luau"));
    reloaded().await;
    // Answered after the scripts that asked are gone: it still counts.
    answer(&mut client, &asked[0], 0).await;
    let config = fs::read_to_string(server.home.join("config.toml")).unwrap();
    assert!(config.contains("asker = [\"model\"]"), "{config}");
}
