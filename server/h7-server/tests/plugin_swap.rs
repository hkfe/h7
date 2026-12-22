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
const SWAPPER: &str = r#"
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

/// Codex, run by fake-claude, turned on, and the plugin.
fn server() -> Server {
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
