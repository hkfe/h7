//! Usage limits, from the agents to the plugins: the events a thread's
//! plugins hear, and what `h7.backend_usage` answers. Fake agents only.

#![allow(clippy::expect_used, clippy::unwrap_used)]

mod support;

use std::fs;
use std::path::Path;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use support::{Client, Server};

/// Says each limit event it hears, that a turn ended, and what it is told
/// when it asks.
const PLUGIN: &str = r#"
for _, kind in {"limit_warning", "limit_reached"} do
  h7.on(kind, function(e, ctx)
    ctx.notify(`{e.kind} {e.backend} {e.used_percent} {e.resets_at_ms} {e.window} {e.session_id == ctx.session:id()}`)
  end)
end
h7.on("turn_ended", function(_, ctx) ctx.notify("over") end)
h7.command("ask", "Ask", function(args, ctx)
  local u = h7.backend_usage(args):await()
  ctx.notify(`{u.state} {u.used_percent} {u.resets_at_ms} {u.window} {u.why}`)
end)
h7.command("now", "Now", function(_, ctx) ctx.notify("now") end)
"#;

/// The reset time of the fakes, in ms.
const RESET: &str = "4102444800000";

fn configure(server: &Server, codex: bool) {
    let path = server.home.join("config.toml");
    let now = fs::read_to_string(&path).unwrap();
    let claude = now.lines().find(|l| l.starts_with("claude =")).unwrap();
    let program = claude.trim_start_matches("claude =").trim();
    let text = format!("{claude}\n[backends.codex]\nenabled = {codex}\nprogram = {program}\n");
    fs::write(path, text).unwrap();
}

/// A server with only [`PLUGIN`], and Codex on or off.
fn start(codex: bool, check_ms: &str) -> Server {
    let server = Server::start_with(&[("H7_USAGE_CHECK_MS", check_ms)]);
    let scripts = server.home.join("scripts");
    fs::create_dir_all(&scripts).unwrap();
    fs::write(scripts.join("limits.luau"), PLUGIN).unwrap();
    configure(&server, codex);
    server
}

fn control(dir: &Path, agent: &str, value: Value) {
    let file = dir.join(format!("fake-{agent}.control.json"));
    fs::write(file, value.to_string()).unwrap();
}

/// The next thing the plugin says. No client event is about a limit.
async fn said(client: &mut Client) -> String {
    loop {
        let message = client.next().await.expect("connection closed");
        let kind = message["event"]["kind"].as_str().unwrap_or_default();
        assert!(!kind.contains("limit"), "{message}");
        if message["type"] == "ui" && message["piece"]["kind"] == "notice" {
            return message["piece"]["text"].as_str().unwrap().into();
        }
    }
}

/// What the plugin says from a message on until its turn is over.
async fn turn(client: &mut Client, id: &str, text: &str) -> Vec<String> {
    client
        .request(json!({"type":"session.send","session_id":id,"text":text}))
        .await
        .unwrap();
    let mut all = Vec::new();
    loop {
        match said(client).await {
            over if over == "over" => return all,
            other => all.push(other),
        }
    }
}

async fn command(client: &mut Client, dir: &Path, name: &str, args: &str) {
    let done = client
        .request(json!({"type":"command.run","cwd":dir,"name":name,"args":args}))
        .await
        .unwrap();
    assert_eq!(done["handled"], true);
}

async fn ask(client: &mut Client, dir: &Path, backend: &str) -> String {
    command(client, dir, "ask", backend).await;
    said(client).await
}

async fn open(client: &mut Client, dir: &Path, backend: Option<&str>) -> String {
    let mut request = json!({"type":"session.open","cwd":dir});
    if let Some(backend) = backend {
        request["backend"] = backend.into();
    }
    let opened = client.request(request).await.unwrap();
    opened["session"]["session_id"].as_str().unwrap().into()
}

/// Makes the fake Claude in `dir` play its script many times over.
fn many_turns(dir: &Path) {
    let script = dir.join("fake-claude.jsonl");
    let turn = fs::read_to_string(&script).unwrap();
    fs::write(&script, format!("{}\n", turn.trim_end()).repeat(10)).unwrap();
}

fn near(resets_at: u64) -> Value {
    json!({"rate_limit":{"status":"allowed_warning", "utilization":0.91,
                         "rateLimitType":"five_hour", "resetsAt":resets_at}})
}

#[tokio::test]
async fn claude_s_limits_reach_plugins_once_per_window() {
    let server = start(false, "20000");
    let dir = server.folder("chat", "text.jsonl");
    many_turns(&dir);
    let mut client = server.client().await;
    assert_eq!(
        ask(&mut client, &dir, "claude").await,
        "unknown nil nil nil Claude Code has not said lately how much is left"
    );
    let id = open(&mut client, &dir, None).await;
    control(&dir, "claude", near(4_102_444_800));
    let warned = format!("limit_warning claude 91 {RESET} five_hour true");
    assert_eq!(turn(&mut client, &id, "one").await, [warned]);
    assert!(turn(&mut client, &id, "two").await.is_empty());
    assert_eq!(
        ask(&mut client, &dir, "claude").await,
        format!("warning 91 {RESET} five_hour nil")
    );
    control(&dir, "claude", json!({"limit_turns":2}));
    let reached = format!("limit_reached claude 100 {RESET} five_hour true");
    assert_eq!(turn(&mut client, &id, "three").await, [reached]);
    assert!(turn(&mut client, &id, "four").await.is_empty());
    assert_eq!(
        ask(&mut client, &dir, "claude").await,
        format!("reached 100 {RESET} five_hour nil")
    );
    // Another window: told again, and the answer to it clears the limit.
    control(&dir, "claude", near(4_102_466_400));
    assert_eq!(
        turn(&mut client, &id, "five").await,
        ["limit_warning claude 91 4102466400000 five_hour true"]
    );
    let after = ask(&mut client, &dir, "claude").await;
    assert_eq!(after, "warning 91 4102466400000 five_hour nil");
}

#[tokio::test]
async fn codex_s_limits_reach_plugins_also_before_its_thread_starts() {
    let server = start(true, "20000");
    let path = server.home.join("config.toml");
    let text = fs::read_to_string(&path).unwrap();
    fs::write(&path, format!("default_backend = \"codex\"\n{text}")).unwrap();
    let dir = server.trusted_folder("chat", "text.jsonl");
    let window = json!({"usedPercent":93, "windowDurationMins":300, "resetsAt":4_102_444_800_u64});
    let limits = json!({"limitId":"codex", "primary":window});
    let setup = json!({"tell_limits":limits, "limit_turns":2});
    control(&dir, "codex", setup);
    let mut client = server.client().await;
    let id = open(&mut client, &dir, None).await;
    assert_eq!(
        turn(&mut client, &id, "one").await,
        [
            format!("limit_warning codex 93 {RESET} five_hour true"),
            format!("limit_reached codex 93 {RESET} five_hour true"),
        ]
    );
    assert!(turn(&mut client, &id, "two").await.is_empty());
    // Low percentages alone do not clear it; Codex saying so does.
    let low = json!({"primary":{"usedPercent":5, "windowDurationMins":300}});
    let home = server.codex_home();
    control(
        &home,
        "codex",
        json!({"usage":{"result":{"rateLimits":low}}}),
    );
    assert_eq!(
        ask(&mut client, &dir, "codex").await,
        format!("reached 93 {RESET} five_hour nil")
    );
    control(&home, "codex", json!({"usage":"fine"}));
    assert_eq!(
        ask(&mut client, &dir, "codex").await,
        format!("ok 20 {RESET} seven_day nil")
    );
}

#[tokio::test]
async fn codex_is_asked_and_says_or_does_not() {
    let server = start(true, "20000");
    let home = server.codex_home();
    let dir = server.folder("chat", "text.jsonl");
    let mut client = server.client().await;
    let fine = format!("ok 20 {RESET} seven_day nil");
    assert_eq!(ask(&mut client, &dir, "codex").await, fine);
    // No thread was started for it.
    let log = fs::read_to_string(home.join("fake-codex.log")).unwrap();
    assert!(log.contains("account/rateLimits/read") && !log.contains("thread/"));
    control(&home, "codex", json!({"usage":"used_up"}));
    assert_eq!(
        ask(&mut client, &dir, "codex").await,
        format!("reached 100 {RESET} five_hour nil")
    );
    // What asking found is remembered as what a thread hears is.
    control(&home, "codex", json!({"usage":"fine"}));
    assert_eq!(ask(&mut client, &dir, "codex").await, fine);
    for (usage, why) in [
        ("signed_out", "authentication required"),
        ("missing", "unknown method"),
    ] {
        control(&home, "codex", json!({"usage":usage}));
        let answer = ask(&mut client, &dir, "codex").await;
        assert!(answer.starts_with("unknown nil nil nil codex:"), "{answer}");
        assert!(answer.contains(why), "{answer}");
    }
    let answer = ask(&mut client, &dir, "nobody").await;
    assert_eq!(answer, "unknown nil nil nil no backend \"nobody\"");
}

#[tokio::test]
async fn an_agent_that_is_off_is_never_run() {
    let server = start(false, "20000");
    let dir = server.folder("chat", "text.jsonl");
    let mut client = server.client().await;
    let answer = ask(&mut client, &dir, "codex").await;
    assert_eq!(answer, "unknown nil nil nil Codex CLI is not enabled");
    assert_eq!(fs::read_dir(server.codex_home()).unwrap().count(), 0);
}

#[tokio::test]
async fn a_slow_agent_holds_up_nobody() {
    let server = start(true, "3000");
    let home = server.codex_home();
    control(&home, "codex", json!({"usage":"slow"}));
    let dir = server.folder("chat", "text.jsonl");
    let mut client = server.client().await;
    let begun = Instant::now();
    command(&mut client, &dir, "ask", "codex").await;
    command(&mut client, &dir, "ask", "codex").await;
    command(&mut client, &dir, "now", "").await;
    // The plugins and the hub go on meanwhile: this comes first.
    assert_eq!(said(&mut client).await, "now");
    for _ in 0..2 {
        let answer = said(&mut client).await;
        assert!(answer.starts_with("unknown nil nil nil codex"), "{answer}");
    }
    assert!(begun.elapsed() < Duration::from_secs(9));
    // One program answered for both.
    let log = fs::read_to_string(home.join("fake-codex.log")).unwrap_or_default();
    assert!(log.matches("\"initialize\"").count() <= 1, "{log}");
}
