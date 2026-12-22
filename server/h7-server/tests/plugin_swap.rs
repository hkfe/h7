//! A plugin changes a thread's agent in place (`session:swap`), end to end.
//! A swap waits seconds for the old agent to stop: the plugin thread, which
//! every plugin and window waits for, must go on meanwhile, and a plugin
//! that waits for the thread must not hold the swap up for good.

#![allow(clippy::expect_used, clippy::unwrap_used)]

mod support;

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use support::{Client, Server};

/// `/swap <backend>` says `now <backend>` or `refused: <why>`. After
/// `/poke`, the plugin sends a message to the thread as soon as it hears
/// the notice of the swap: while the old agent is still being stopped.
const SWAPPER: &str = r#"--! permissions: swap
local poke = false
h7.command("swap", "Change the agent", function(args, ctx)
  local result, err = ctx.session:swap({ backend = args }):await()
  ctx.notify(if result
    then `now {result.backend} {ctx.session:status().backend}`
    else "refused: " .. err.message)
end)
h7.command("mark", "Says it ran", function(_, ctx) ctx.notify("marked") end)
h7.command("poke", "Send during the next swap", function(_, ctx)
  poke = true
  ctx.notify("ready")
end)
h7.on("notice", function(_, ctx)
  if poke then
    poke = false
    ctx.session:send("from the plugin")
  end
end)
"#;

/// How long the old agent takes to stop in the tests that need it slow:
/// less than the 5 s it is given.
const LINGER: Duration = Duration::from_millis(3000);

/// Codex, run by fake-claude, turned on, and the plugin, which the user let
/// change agents.
fn server() -> Server {
    let server = asking();
    let path = server.home.join("config.toml");
    let config = fs::read_to_string(&path).unwrap();
    let allowed = "[plugins.allowed]\nswapper = [\"swap\"]\n";
    fs::write(path, format!("{config}{allowed}")).unwrap();
    server
}

/// The same, but the user was not asked about the plugin yet.
fn asking() -> Server {
    let server = Server::start();
    let path = server.home.join("config.toml");
    let claude = fs::read_to_string(&path).unwrap();
    let program = claude.trim_start_matches("claude =").trim();
    let config = format!("{claude}[backends.codex]\nenabled = true\nprogram = {program}\n");
    fs::write(path, config).unwrap();
    let scripts = server.home.join("scripts");
    fs::create_dir_all(&scripts).unwrap();
    fs::write(scripts.join("swapper.luau"), SWAPPER).unwrap();
    server
}

/// A Claude thread in `dir` with one turn done.
async fn thread(client: &mut Client, dir: &Path) -> String {
    let opened = client
        .request(json!({"type":"session.open","cwd":dir}))
        .await
        .unwrap();
    let id = opened["session"]["session_id"]
        .as_str()
        .unwrap()
        .to_string();
    client
        .request(json!({"type":"session.send","session_id":id,"text":"one"}))
        .await
        .unwrap();
    client.events_until("turn_ended").await;
    id
}

/// Asks for `/name args` about thread `id`, once the plugin is loaded.
async fn command(client: &mut Client, id: &str, name: &str, args: &str) {
    let deadline = Instant::now() + Duration::from_secs(10);
    let run = json!({"type":"command.run","cwd":"","session_id":id,"name":name,"args":args});
    while client.request(run.clone()).await.unwrap()["handled"] != true {
        assert!(Instant::now() < deadline, "/{name} is not there");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// The next text a plugin shows that starts with `start`.
async fn said(client: &mut Client, start: &str) -> String {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        let message = (client.next_within(left).await)
            .unwrap_or_else(|| panic!("no plugin said {start:?} in time"));
        if message["type"] == "ui"
            && let Some(text) = message["piece"]["text"].as_str()
            && text.starts_with(start)
        {
            return text.to_string();
        }
    }
}

/// The whole texts Codex was sent in `dir`.
fn to_codex(dir: &Path) -> Vec<String> {
    (fs::read_to_string(dir.join("fake-codex.log")).unwrap_or_default())
        .lines()
        .map(|l| serde_json::from_str::<Value>(l).unwrap())
        .filter(|l| l["method"] == "turn/start")
        .map(|l| l["params"]["input"][0]["text"].as_str().unwrap().into())
        .collect()
}

/// A trusted folder whose Claude takes [`LINGER`] to stop.
fn lingering(server: &Server) -> PathBuf {
    let dir = server.trusted_folder("app", "text.jsonl");
    let linger = LINGER.as_millis().to_string();
    fs::write(dir.join("fake-claude.linger"), linger).unwrap();
    dir
}

#[tokio::test]
async fn a_plugin_changes_the_agent_and_is_told_why_not() {
    let server = server();
    let dir = server.trusted_folder("app", "text.jsonl");
    let mut client = server.client().await;
    let id = thread(&mut client, &dir).await;

    for (to, why) in [
        ("claude", "Claude Code"),
        ("nope", "nope"),
        ("gemini", "gemini"),
    ] {
        command(&mut client, &id, "swap", to).await;
        let refused = said(&mut client, "refused: ").await;
        assert!(
            refused.to_lowercase().contains(&why.to_lowercase()),
            "{refused}"
        );
    }

    command(&mut client, &id, "swap", "codex").await;
    assert_eq!(said(&mut client, "now ").await, "now codex codex");
    client
        .request(json!({"type":"session.send","session_id":id,"text":"two"}))
        .await
        .unwrap();
    client.events_until("turn_ended").await;
    let sent = to_codex(&dir);
    assert!(sent[0].starts_with("<h7-handoff>") && sent[0].ends_with("two"));
}

#[tokio::test]
async fn plugins_go_on_while_a_swap_waits_for_the_old_agent() {
    let server = server();
    let dir = lingering(&server);
    let other = server.trusted_folder("other", "text.jsonl");
    let mut client = server.client().await;
    let mut second = server.client().await;
    let id = thread(&mut client, &dir).await;
    let elsewhere = thread(&mut second, &other).await;
    // The plugin is loaded by then: what is timed is the swap only.
    command(&mut second, &elsewhere, "mark", "").await;
    said(&mut second, "marked").await;

    let asked = Instant::now();
    command(&mut client, &id, "swap", "codex").await;
    // The swap is made and the old agent told to stop.
    client.events_until("notice").await;
    // About another thread, and about the one that changes.
    command(&mut second, &elsewhere, "mark", "").await;
    said(&mut second, "marked").await;
    command(&mut client, &id, "mark", "").await;
    said(&mut client, "marked").await;
    let served = asked.elapsed();
    // A second one is refused, not queued.
    command(&mut client, &id, "swap", "claude").await;
    let refused = said(&mut client, "refused: ").await;
    assert!(refused.contains("already changing"), "{refused}");

    assert_eq!(said(&mut client, "now ").await, "now codex codex");
    let done = asked.elapsed();
    assert!(done >= LINGER, "the old agent did not linger: {done:?}");
    assert!(served < LINGER / 2, "the plugins waited {served:?}");
}

/// The worst case: the plugin thread waits for the swap (`session:send`
/// waits for the thread's transition) while the swap goes on. Nothing in
/// the swap waits for the plugin thread, so both finish.
#[tokio::test]
async fn a_plugin_that_waits_for_the_swap_does_not_deadlock_it() {
    let server = server();
    let dir = lingering(&server);
    let mut client = server.client().await;
    let id = thread(&mut client, &dir).await;
    command(&mut client, &id, "poke", "").await;
    said(&mut client, "ready").await;

    let asked = Instant::now();
    command(&mut client, &id, "swap", "codex").await;
    assert_eq!(said(&mut client, "now ").await, "now codex codex");
    let done = asked.elapsed();
    assert!(done >= LINGER, "the old agent did not linger: {done:?}");
    // The message went to the new agent, with the conversation before it.
    let deadline = Instant::now() + Duration::from_secs(10);
    while to_codex(&dir).is_empty() {
        assert!(Instant::now() < deadline, "the message never went");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let sent = to_codex(&dir);
    assert!(sent[0].starts_with("<h7-handoff>"), "{sent:?}");
    assert!(sent[0].ends_with("from the plugin"), "{sent:?}");
}

/// The user turned Codex off again before anything was sent to it: no
/// plugin's message starts it, which would hand it the conversation.
#[tokio::test]
async fn a_plugin_sends_nothing_to_a_new_agent_that_was_turned_off() {
    const SAYS: &str = r#"
h7.command("say", "Send a message", function(args, ctx)
  local ok, err = pcall(function() ctx.session:send(args) end)
  ctx.notify(if ok then "says: sent" else `says: not sent: {err}`)
end)
"#;
    let server = server();
    fs::write(server.home.join("scripts/says.luau"), SAYS).unwrap();
    let dir = server.trusted_folder("app", "text.jsonl");
    let mut client = server.client().await;
    let id = thread(&mut client, &dir).await;
    command(&mut client, &id, "backend", "codex").await;
    client.events_until("notice").await;

    let path = server.home.join("config.toml");
    let on = fs::read_to_string(&path).unwrap();
    fs::write(&path, on.replace("enabled = true", "enabled = false")).unwrap();
    command(&mut client, &id, "say", "two").await;
    let answer = said(&mut client, "says: ").await;
    assert!(answer.starts_with("says: not sent: "), "{answer}");
    assert!(answer.contains("'codex' is disabled"), "{answer}");
    assert_eq!(to_codex(&dir), Vec::<String>::new());

    fs::write(&path, on).unwrap();
    command(&mut client, &id, "say", "three").await;
    assert_eq!(said(&mut client, "says: ").await, "says: sent");
    client.events_until("turn_ended").await;
    let sent = to_codex(&dir);
    assert_eq!(sent.len(), 1, "{sent:?}");
    assert!(
        sent[0].starts_with("<h7-handoff>") && sent[0].ends_with("three"),
        "{sent:?}"
    );
}

const TITLE: &str = "Let the swapper plugin change which agent your threads use?";

/// The next question `client` is shown.
async fn question(client: &mut Client) -> Value {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        let message = client.next_within(left).await.expect("a question in time");
        if message["piece"]["kind"] == "pick" {
            return message;
        }
    }
}

async fn reply(client: &mut Client, question: &Value, option: u64) {
    client
        .request(json!({"type":"ui.reply","ui_id":question["ui_id"],"value":option}))
        .await
        .unwrap();
}

/// Runs `/name args`, which must show no question; what the plugin or H7
/// says that starts with `start`.
async fn unasked(client: &mut Client, id: &str, name: &str, args: &str, start: &str) -> String {
    command(client, id, name, args).await;
    loop {
        let message = client.next().await.expect("connection closed");
        assert_ne!(message["piece"]["kind"], "pick", "{message}");
        let texts = [&message["piece"]["text"], &message["event"]["text"]];
        if let Some(text) = (texts.iter()).find_map(|t| t.as_str().filter(|t| t.starts_with(start)))
        {
            return text.into();
        }
    }
}

async fn agent_of(client: &mut Client, id: &str) -> Value {
    let all = client
        .request(json!({"type":"sessions.list"}))
        .await
        .unwrap();
    (all["sessions"].as_array().unwrap().iter())
        .find(|s| s["session_id"] == id)
        .map(|s| s["backend"].clone())
        .unwrap()
}

/// Two threads ask at once: one question, nothing changes before the
/// answer, and Allow changes both. It is kept: nobody is asked again.
#[tokio::test]
async fn the_user_is_asked_once_and_allow_starts_what_waited() {
    let mut server = asking();
    let dir = server.trusted_folder("app", "text.jsonl");
    let other = server.trusted_folder("other", "text.jsonl");
    let mut client = server.client().await;
    let mut second = server.client().await;
    let id = thread(&mut client, &dir).await;
    let elsewhere = thread(&mut second, &other).await;

    command(&mut client, &id, "swap", "codex").await;
    let asked = question(&mut client).await;
    assert_eq!(asked["piece"]["title"], TITLE);
    command(&mut second, &elsewhere, "swap", "codex").await;
    assert_eq!(question(&mut second).await["ui_id"], asked["ui_id"]);
    let before = agent_of(&mut client, &id).await;
    assert_ne!(before, "codex");
    assert_eq!(agent_of(&mut client, &elsewhere).await, before);

    reply(&mut client, &asked, 0).await;
    assert_eq!(said(&mut client, "now ").await, "now codex codex");
    assert_eq!(said(&mut second, "now ").await, "now codex codex");
    let config = fs::read_to_string(server.home.join("config.toml")).unwrap();
    assert!(config.contains("[plugins.allowed]") && config.contains("swapper"));

    server.restart();
    let mut client = server.client().await;
    let id = thread(&mut client, &dir).await;
    let now = unasked(&mut client, &id, "swap", "codex", "now ").await;
    assert_eq!(now, "now codex codex");
}

#[tokio::test]
async fn dont_allow_changes_nothing_and_sends_nothing() {
    let server = asking();
    let dir = server.trusted_folder("app", "text.jsonl");
    // Claude answers two messages.
    let script = dir.join("fake-claude.jsonl");
    let turn = fs::read_to_string(&script).unwrap();
    fs::write(&script, format!("{}\n", turn.trim_end()).repeat(2)).unwrap();
    let mut client = server.client().await;
    let id = thread(&mut client, &dir).await;
    let no =
        "refused: you did not let the swapper plugin change a thread's agent (until H7 restarts)";

    command(&mut client, &id, "swap", "codex").await;
    let asked = question(&mut client).await;
    reply(&mut client, &asked, 1).await;
    assert_eq!(said(&mut client, "refused: ").await, no);
    let again = unasked(&mut client, &id, "swap", "codex", "refused: ").await;
    assert_eq!(again, no);

    assert_ne!(agent_of(&mut client, &id).await, "codex");
    client
        .request(json!({"type":"session.send","session_id":id,"text":"two"}))
        .await
        .unwrap();
    client.events_until("turn_ended").await;
    assert!(!dir.join("fake-codex.log").exists(), "Codex ran");
    let config = fs::read_to_string(server.home.join("config.toml")).unwrap();
    assert!(!config.contains("[plugins.allowed]"), "{config}");
}

/// A swap that waited is checked when it starts: a turn began meanwhile.
#[tokio::test]
async fn a_swap_that_waited_is_checked_when_it_starts() {
    let server = asking();
    let dir = server.trusted_folder("app", "approval_allow.jsonl");
    let mut client = server.client().await;
    let opened = client
        .request(json!({"type":"session.open","cwd":dir}))
        .await
        .unwrap();
    let id = opened["session"]["session_id"]
        .as_str()
        .unwrap()
        .to_string();
    command(&mut client, &id, "swap", "codex").await;
    let asked = question(&mut client).await;
    client
        .request(json!({"type":"session.send","session_id":id,"text":"one"}))
        .await
        .unwrap();
    client.events_until("approval_needed").await;
    reply(&mut client, &asked, 0).await;
    let refused = said(&mut client, "refused: ").await;
    assert!(refused.contains("approval"), "{refused}");
    assert_ne!(agent_of(&mut client, &id).await, "codex");
}

/// The `/backend` H7 ships needs no answer; a copy the user edited is not
/// H7's own and does.
#[tokio::test]
async fn only_an_edited_backend_plugin_is_asked() {
    let mut server = asking();
    let dir = server.trusted_folder("app", "text.jsonl");
    let mut client = server.client().await;
    let id = thread(&mut client, &dir).await;
    unasked(
        &mut client,
        &id,
        "backend",
        "codex",
        "This thread is on Codex",
    )
    .await;

    let script = server.home.join("scripts/backend/init.luau");
    let text = fs::read_to_string(&script).unwrap();
    fs::write(&script, format!("{text}\n-- mine\n")).unwrap();
    server.restart();
    let mut client = server.client().await;
    let id = thread(&mut client, &dir).await;
    command(&mut client, &id, "backend", "codex").await;
    let asked = question(&mut client).await;
    assert_eq!(asked["piece"]["title"], TITLE.replace("swapper", "backend"));
    assert_ne!(agent_of(&mut client, &id).await, "codex");
    reply(&mut client, &asked, 1).await;
    let refused = said(&mut client, "backend: ").await;
    assert!(
        refused.contains("you did not let the backend plugin"),
        "{refused}"
    );
}
