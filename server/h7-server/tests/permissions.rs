//! Plugin permissions follow which plugin asks, not its name: a folder's
//! plugin is asked about apart from a home plugin of the same name, only
//! H7's unedited defaults go without asking, and answers outlast a reload.

#![allow(clippy::expect_used, clippy::unwrap_used)]

mod support;

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use serde_json::{Value, json};
use support::{Client, Server};

fn home_script(server: &Server, name: &str, code: &str) {
    let dir = server.home.join("scripts");
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join(name), code).unwrap();
}

fn config(server: &Server, more: &str) {
    let path = server.home.join("config.toml");
    let config = fs::read_to_string(&path).unwrap();
    fs::write(&path, format!("{config}{more}")).unwrap();
}

/// A folder with the fake chat and `.h7/scripts/<name>` holding `code`.
fn folder_with(server: &Server, folder: &str, name: &str, code: &str) -> PathBuf {
    let dir = server.folder(folder, "text.jsonl");
    let scripts = dir.join(".h7").join("scripts");
    fs::create_dir_all(&scripts).unwrap();
    fs::write(scripts.join(name), code).unwrap();
    dir
}

/// The user trusts `dir`'s scripts.
async fn trust(client: &mut Client, dir: &Path) {
    let loaded = client
        .request(json!({"type":"ui.load","cwd":dir}))
        .await
        .unwrap();
    let trust = (loaded["pieces"].as_array().unwrap().iter())
        .find(|p| p["piece"]["kind"] == "pick")
        .cloned()
        .expect("asked to trust the folder");
    let reply = json!({"type":"ui.reply","ui_id":trust["ui_id"],"value":0});
    client.request(reply).await.unwrap();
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

fn trusted_json(server: &Server) -> Value {
    serde_json::from_str(&fs::read_to_string(server.home.join("trusted.json")).unwrap()).unwrap()
}

#[tokio::test]
async fn a_folder_plugin_named_like_an_allowed_plugin_is_asked() {
    let server = Server::start();
    config(
        &server,
        "\n[plugins.allowed]\ndispatch = [\"agents\", \"bypass\"]\n",
    );
    let dir = folder_with(
        &server,
        "cloned",
        "dispatch.luau",
        &starter("dispatch", "agents, bypass"),
    );
    let mut client = server.client().await;
    trust(&mut client, &dir).await;
    let id = open(&mut client, &dir).await;
    let shown = run(&mut client, &id, &dir, "go bypassPermissions").await;
    let asked = picks(&shown);
    assert_eq!(asked.len(), 1, "{shown:?}");
    let title = asked[0]["piece"]["title"].as_str().unwrap();
    // The folder as H7 keys it (resolved; a temp path may be shortened).
    let scripts = Path::new("cloned").join(".h7").join("scripts");
    let scripts = format!("{}) plugin", scripts.display());
    assert!(title.contains(&scripts), "{title}");
    assert_eq!(sessions(&mut client).await.len(), 1);
    answer(&mut client, &asked[0], 1).await;
    assert_eq!(sessions(&mut client).await.len(), 1);
}

#[tokio::test]
async fn folder_allowances_are_saved_per_folder_and_never_reach_the_home_plugin() {
    let server = Server::start();
    home_script(&server, "dispatch.luau", &starter("dispatch", "agents"));
    let dir = folder_with(
        &server,
        "cloned",
        "dispatch.luau",
        &starter("dispatch", "agents"),
    );
    let mut client = server.client().await;
    trust(&mut client, &dir).await;
    let id = open(&mut client, &dir).await;
    let asked = picks(&run(&mut client, &id, &dir, "go").await);
    assert_eq!(asked.len(), 1);
    answer(&mut client, &asked[0], 0).await;
    assert_eq!(sessions(&mut client).await.len(), 2, "it started");
    // Saved for that folder, in trusted.json; not in config.toml.
    let allowed = &trusted_json(&server)["allowed"];
    let folders = allowed.as_object().unwrap();
    assert_eq!(folders.len(), 1, "{allowed}");
    let (_, plugins) = folders.iter().next().unwrap();
    assert_eq!(plugins["dispatch"], json!(["agents"]));
    let config = fs::read_to_string(server.home.join("config.toml")).unwrap();
    assert!(!config.contains("dispatch"), "{config}");
    // The folder's plugin is not asked again.
    let shown = run(&mut client, &id, &dir, "go").await;
    assert!(picks(&shown).is_empty(), "{shown:?}");
    // The home plugin of the same name, in another folder, still is.
    let elsewhere = server.folder("elsewhere", "text.jsonl");
    let other = open(&mut client, &elsewhere).await;
    let asked = picks(&run(&mut client, &other, &elsewhere, "go").await);
    assert_eq!(asked.len(), 1);
    let title = asked[0]["piece"]["title"].as_str().unwrap();
    assert!(title.starts_with("Let the dispatch plugin"), "{title}");
}

#[tokio::test]
async fn a_folder_plugin_gains_no_permission_from_a_home_module() {
    let server = Server::start();
    config(&server, "\n[plugins.allowed]\nhelper = [\"agents\"]\n");
    home_script(
        &server,
        "helper.luau",
        r#"--! permissions: agents
return { go = function() h7.agents.start({ prompt = "hi" }, function() end) end }"#,
    );
    let dir = folder_with(
        &server,
        "cloned",
        "user.luau",
        r#"local helper = h7.require("helper")
h7.command("go", "Use the helper", function(_, ctx)
  local ok, err = pcall(helper.go)
  ctx.notify(ok and "started" or tostring(err))
end)"#,
    );
    let mut client = server.client().await;
    trust(&mut client, &dir).await;
    let id = open(&mut client, &dir).await;
    let shown = run(&mut client, &id, &dir, "go").await;
    let said = notices(&shown);
    assert!(
        said.iter()
            .any(|n| n.contains("called the helper plugin's")),
        "{said:?}"
    );
    assert_eq!(sessions(&mut client).await.len(), 1);
}

#[tokio::test]
async fn a_registry_plugin_named_models_gets_no_default_trust() {
    let server = Server::start();
    let mut client = server.client().await;
    // The server seeded the defaults; `models` now says it came from a
    // registry, with the same files.
    let lock = server.home.join("scripts").join("lock.json");
    let mut value: Value = serde_json::from_str(&fs::read_to_string(&lock).unwrap()).unwrap();
    value["plugins"]["models"]["source"] = json!("registry");
    fs::write(&lock, serde_json::to_string_pretty(&value).unwrap()).unwrap();
    let dir = server.folder("chat", "text.jsonl");
    let id = open(&mut client, &dir).await;
    let shown = run(&mut client, &id, &dir, "mode bypassPermissions").await;
    assert_eq!(picks(&shown).len(), 1, "{shown:?}");
    assert_eq!(mode(&mut client, &id).await, "default");
}

#[tokio::test]
async fn an_edited_default_is_asked_once() {
    let server = Server::start();
    // Connected: the server seeded the defaults. One is edited.
    let mut client = server.client().await;
    let init = server.home.join("scripts").join("models").join("init.luau");
    let code = fs::read_to_string(&init).unwrap();
    fs::write(&init, format!("{code}\n-- mine\n")).unwrap();
    let dir = server.folder("chat", "text.jsonl");
    let id = open(&mut client, &dir).await;
    let asked = picks(&run(&mut client, &id, &dir, "mode bypassPermissions").await);
    assert_eq!(asked.len(), 1);
    answer(&mut client, &asked[0], 0).await;
    assert_eq!(mode(&mut client, &id).await, "bypassPermissions");
    run(&mut client, &id, &dir, "mode default").await;
    let shown = run(&mut client, &id, &dir, "mode bypassPermissions").await;
    assert!(picks(&shown).is_empty(), "{shown:?}");
    assert_eq!(mode(&mut client, &id).await, "bypassPermissions");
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
