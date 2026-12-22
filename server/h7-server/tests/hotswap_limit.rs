//! The bundled `/backend` plugin offers the other agent when a thread's
//! agent is near its plan's usage limit or reached it. Fake agents only.

#![allow(clippy::expect_used, clippy::unwrap_used)]

mod support;

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};
use support::{Client, Server};

/// The reset time of the limits here: far away.
const RESET: u64 = 4_102_444_800;

/// Says how much Codex has left, asked twice in a row: by the second answer
/// the plugin has the one it asked for at the end of the turn.
const ASK: &str = r#"
h7.command("ask", "Ask", function(_, ctx)
  h7.backend_usage("codex"):await()
  local usage = h7.backend_usage("codex"):await()
  ctx.notify("asked: " .. usage.state)
end)
"#;

/// A server on which Codex is on or off, and a trusted folder in which the
/// fake Claude answers many times.
fn ready(codex: bool, top: &str) -> (Server, PathBuf) {
    let mut server = Server::start_with(&[("H7_USAGE_CHECK_MS", "20000")]);
    let path = server.home.join("config.toml");
    let now = fs::read_to_string(&path).unwrap();
    let claude = now.lines().find(|l| l.starts_with("claude =")).unwrap();
    let program = claude.trim_start_matches("claude =").trim();
    // The title plugin would call the fake Claude at moments of its own.
    let text = format!(
        "{claude}\n{top}\n[plugins]\ndisabled = [\"autotitle\"]\n\
         [backends.codex]\nenabled = {codex}\nprogram = {program}\n"
    );
    fs::write(path, text).unwrap();
    let scripts = server.home.join("scripts");
    fs::create_dir_all(&scripts).unwrap();
    fs::write(scripts.join("ask.luau"), ASK).unwrap();
    let dir = folder(&server, "app");
    server.restart();
    (server, dir)
}

fn control(dir: &Path, agent: &str, value: &Value) {
    let file = dir.join(format!("fake-{agent}.control.json"));
    fs::write(file, value.to_string()).unwrap();
}

/// Claude is near its five-hour limit.
fn near() -> Value {
    json!({"chat_ids":true, "rate_limit":{"status":"allowed_warning", "utilization":0.91,
           "rateLimitType":"five_hour", "resetsAt":RESET}})
}

async fn open(client: &mut Client, dir: &Path) -> String {
    let opened = client
        .request(json!({"type":"session.open","cwd":dir}))
        .await
        .unwrap();
    opened["session"]["session_id"].as_str().unwrap().into()
}

async fn send(client: &mut Client, id: &str, text: &str) {
    client
        .request(json!({"type":"session.send","session_id":id,"text":text}))
        .await
        .unwrap();
}

/// The offer that comes next, and whether a turn ended before it.
async fn offer(client: &mut Client) -> (Value, bool) {
    let deadline = Instant::now() + Duration::from_secs(20);
    let mut ended = false;
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        let message = client.next_within(left).await.expect("an offer in time");
        ended |= message["event"]["kind"] == "turn_ended";
        if message["piece"]["kind"] == "pick" {
            return (message, ended);
        }
    }
}

/// Runs a turn that must bring no offer, nor may one come once Codex was
/// asked again.
async fn no_offer(client: &mut Client, id: &str, dir: &Path, text: &str) -> String {
    send(client, id, text).await;
    let mut seen = client.events_until("turn_ended").await;
    client
        .request(json!({"type":"command.run","cwd":dir,"name":"ask","args":"","session_id":id}))
        .await
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        let message = client.next_within(left).await.expect("an answer in time");
        let text = message["piece"]["text"].as_str().unwrap_or_default();
        let answer = text.strip_prefix("asked: ").map(String::from);
        seen.push(message);
        if let Some(answer) = answer {
            let offered = seen.iter().find(|m| m["piece"]["kind"] == "pick");
            assert_eq!(offered, None);
            return answer;
        }
    }
}

fn title(offer: &Value) -> &str {
    offer["piece"]["title"].as_str().unwrap()
}

/// What the offer says about the other agent beside its name, if anything.
fn about(offer: &Value) -> Option<&str> {
    offer["piece"]["options"][1]["description"].as_str()
}

async fn choose(client: &mut Client, offer: &Value, index: u64) {
    client
        .request(json!({"type":"ui.reply","ui_id":offer["ui_id"],"value":index}))
        .await
        .unwrap();
}

/// Waits for the notice that the thread is on Codex.
async fn on_codex(client: &mut Client) {
    loop {
        let events = client.events_until("notice").await;
        let text = events.last().unwrap()["event"]["text"].clone();
        if (text.as_str()).is_some_and(|t| t.starts_with("This thread is on Codex CLI now.")) {
            return;
        }
    }
}

/// Runs a turn and checks that Claude had it: the thread was not changed.
async fn still_on_claude(client: &mut Client, id: &str, dir: &Path) {
    let before = turns(dir);
    send(client, id, "still there?").await;
    client.events_until("turn_ended").await;
    assert_eq!((turns(dir), codex_threads(dir)), (before + 1, 0));
}

/// Waits until the plugin's note of an offer is on disk: a server that is
/// killed right after it was made may lose it.
async fn offer_kept(server: &Server) {
    let file = server.home.join("plugin-data/backend/store.json");
    let deadline = Instant::now() + Duration::from_secs(20);
    while !fs::read_to_string(&file).is_ok_and(|text| text.contains("five_hour")) {
        assert!(Instant::now() < deadline, "no offer in {}", file.display());
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// Another trusted folder whose fake Claude answers many times.
fn folder(server: &Server, name: &str) -> PathBuf {
    let dir = server.trusted_folder(name, "text.jsonl");
    let script = dir.join("fake-claude.jsonl");
    let turn = fs::read_to_string(&script).unwrap();
    fs::write(&script, format!("{}\n", turn.trim_end()).repeat(20)).unwrap();
    dir
}

/// How many messages the fake Claude in `dir` read.
fn turns(dir: &Path) -> usize {
    let log = fs::read_to_string(dir.join("fake-claude.log")).unwrap_or_default();
    log.matches("\"type\":\"user\"").count()
}

/// How many threads Codex was asked to start.
fn codex_threads(dir: &Path) -> usize {
    let log = fs::read_to_string(dir.join("fake-codex.log")).unwrap_or_default();
    log.matches("\"thread/start\"").count()
}

#[tokio::test]
async fn a_limit_is_offered_once_near_and_once_reached() {
    let (server, dir) = ready(true, "");
    let mut client = server.client().await;
    let id = open(&mut client, &dir).await;
    control(&dir, "claude", &near());
    send(&mut client, &id, "one").await;
    let (first, ended) = offer(&mut client).await;
    assert!(ended, "a swap is refused while the turn runs");
    let text = title(&first);
    assert!(
        text.starts_with("Claude Code has used 91% of its 5-hour limit (resets on "),
        "{text}"
    );
    assert!(
        text.ends_with(
            "). Switch this thread to Codex CLI? \
             Your next message then sends the conversation to OpenAI."
        ),
        "{text}"
    );
    assert_eq!(about(&first), Some("80% of its limit left"));
    assert_eq!(first["session_id"], id.as_str());
    let options = &first["piece"]["options"];
    assert_eq!(options[0]["label"], "Stay on Claude Code");

    // No is no: nothing changes, and it is not asked again for a warning.
    choose(&mut client, &first, 0).await;
    assert_eq!(no_offer(&mut client, &id, &dir, "two").await, "ok");
    assert_eq!(codex_threads(&dir), 0);

    // Reached, it is offered once more.
    control(&dir, "claude", &json!({"chat_ids":true,"limit_turns":2}));
    send(&mut client, &id, "three").await;
    let (second, ended) = offer(&mut client).await;
    assert!(ended);
    let text = title(&second);
    assert!(text.starts_with("Claude Code has reached its "), "{text}");
    assert_eq!(no_offer(&mut client, &id, &dir, "four").await, "ok");

    // Yes changes the agent, and the next message brings all along.
    choose(&mut client, &second, 1).await;
    on_codex(&mut client).await;
    assert_eq!(codex_threads(&dir), 0);
    send(&mut client, &id, "five").await;
    client.events_until("turn_ended").await;
    let sent = fs::read_to_string(dir.join("fake-codex.log")).unwrap();
    assert!(sent.contains("<h7-handoff>") && sent.contains("four"));
}

#[tokio::test]
async fn an_agent_that_is_used_up_or_off_is_not_offered() {
    let (server, dir) = ready(true, "");
    control(&server.codex_home(), "codex", &json!({"usage":"used_up"}));
    control(&dir, "claude", &near());
    let mut client = server.client().await;
    let id = open(&mut client, &dir).await;
    assert_eq!(no_offer(&mut client, &id, &dir, "one").await, "reached");

    let (server, dir) = ready(false, "");
    control(&dir, "claude", &near());
    let mut client = server.client().await;
    let id = open(&mut client, &dir).await;
    assert_eq!(no_offer(&mut client, &id, &dir, "one").await, "unknown");
    // It was never run.
    assert_eq!(fs::read_dir(server.codex_home()).unwrap().count(), 0);
}

#[tokio::test]
async fn an_agent_that_does_not_say_is_offered_without_a_figure() {
    let (server, dir) = ready(true, "");
    control(
        &server.codex_home(),
        "codex",
        &json!({"usage":"signed_out"}),
    );
    control(&dir, "claude", &near());
    let mut client = server.client().await;
    let id = open(&mut client, &dir).await;
    send(&mut client, &id, "one").await;
    let (offer, _) = offer(&mut client).await;
    assert_eq!(about(&offer), None);
}

#[tokio::test]
async fn codex_at_its_limit_offers_claude() {
    let (server, dir) = ready(true, "default_backend = \"codex\"");
    control(&dir, "codex", &json!({"limit_turns":1}));
    let mut client = server.client().await;
    let id = open(&mut client, &dir).await;
    send(&mut client, &id, "one").await;
    let (offer, ended) = offer(&mut client).await;
    assert!(ended);
    assert_eq!(
        title(&offer),
        "Codex CLI has reached its usage limit. Switch this thread to Claude Code? \
         Your next message then sends the conversation to Anthropic."
    );
}

/// A thread that goes on with no window on it keeps its offer for the next
/// one.
#[tokio::test]
async fn an_offer_waits_for_somebody_to_see_it() {
    let (server, dir) = ready(true, "");
    let mut client = server.client().await;
    let id = open(&mut client, &dir).await;
    // A thread with a chat is kept when its window goes to another one.
    send(&mut client, &id, "one").await;
    client.events_until("turn_ended").await;
    let other = server.trusted_folder("other", "text.jsonl");
    open(&mut client, &other).await;
    control(&dir, "claude", &near());
    let before = turns(&dir);
    send(&mut client, &id, "two").await;
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let listed = client
            .request(json!({"type":"sessions.list"}))
            .await
            .unwrap();
        let all = listed["sessions"].as_array().unwrap();
        let thread = all.iter().find(|s| s["session_id"] == id.as_str()).unwrap();
        if thread["busy"] == false && turns(&dir) > before {
            break;
        }
        assert!(Instant::now() < deadline, "{thread}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    client
        .request(json!({"type":"session.open","session_id":id,"cwd":dir}))
        .await
        .unwrap();
    let (offer, _) = offer(&mut client).await;
    assert_eq!(offer["session_id"], id.as_str());
}

/// The limit is the account's: one thread asks for all of them, and its
/// answer outlives the server.
#[tokio::test]
async fn threads_at_the_same_limit_ask_once_between_them() {
    let (mut server, dir) = ready(true, "");
    let other = folder(&server, "other");
    control(&dir, "claude", &near());
    control(&other, "claude", &near());
    let mut client = server.client().await;
    let id = open(&mut client, &dir).await;
    send(&mut client, &id, "one").await;
    let (first, _) = offer(&mut client).await;
    choose(&mut client, &first, 0).await;

    let second = open(&mut client, &other).await;
    assert_eq!(no_offer(&mut client, &second, &other, "two").await, "ok");

    offer_kept(&server).await;
    // The server forgets what a thread heard, the plugin does not.
    drop(client);
    server.restart();
    let mut client = server.client().await;
    let id = open(&mut client, &dir).await;
    assert_eq!(no_offer(&mut client, &id, &dir, "three").await, "ok");

    // Reached is another matter, once.
    control(&other, "claude", &json!({"chat_ids":true,"limit_turns":9}));
    control(&dir, "claude", &json!({"chat_ids":true,"limit_turns":9}));
    send(&mut client, &id, "four").await;
    let (reached, _) = offer(&mut client).await;
    assert!(title(&reached).starts_with("Claude Code has reached its "));
    choose(&mut client, &reached, 0).await;
    let second = open(&mut client, &other).await;
    assert_eq!(no_offer(&mut client, &second, &other, "five").await, "ok");
}

/// Never two questions at once in a thread: the limit that is reached while
/// the warning is open is offered after the answer.
#[tokio::test]
async fn a_limit_reached_while_the_warning_is_open_waits_for_the_answer() {
    let (server, dir) = ready(true, "");
    control(&dir, "claude", &near());
    let mut client = server.client().await;
    let id = open(&mut client, &dir).await;
    send(&mut client, &id, "one").await;
    let (first, _) = offer(&mut client).await;
    control(&dir, "claude", &json!({"chat_ids":true,"limit_turns":9}));
    assert_eq!(no_offer(&mut client, &id, &dir, "two").await, "ok");
    choose(&mut client, &first, 0).await;
    let (second, _) = offer(&mut client).await;
    assert!(title(&second).starts_with("Claude Code has reached its "));
}

/// The user changed the agent by hand while the offer was open: a yes to it
/// has nothing left to do, and is no error.
#[tokio::test]
async fn an_offer_answered_after_a_change_by_hand_does_nothing() {
    let (server, dir) = ready(true, "");
    control(&dir, "claude", &near());
    let mut client = server.client().await;
    let id = open(&mut client, &dir).await;
    send(&mut client, &id, "one").await;
    let (first, _) = offer(&mut client).await;
    client
        .request(
            json!({"type":"command.run","cwd":dir,"name":"backend","args":"codex",
                        "session_id":id}),
        )
        .await
        .unwrap();
    on_codex(&mut client).await;
    choose(&mut client, &first, 1).await;
    // What the answer said, if anything, comes before the next turn's end.
    send(&mut client, &id, "two").await;
    loop {
        let message = client.next().await.expect("connection closed");
        assert_ne!(message["piece"]["kind"], "notice", "{message}");
        if message["event"]["kind"] == "turn_ended" {
            break;
        }
    }
    assert_eq!(codex_threads(&dir), 1);
}

/// An offer that was open until the limit reset no longer stands.
#[tokio::test]
async fn an_offer_answered_after_the_reset_changes_nothing() {
    let (server, dir) = ready(true, "");
    let now = || {
        let since = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
        since.as_secs()
    };
    let mut client = server.client().await;
    let id = open(&mut client, &dir).await;
    let resets = now() + 12;
    let mut soon = near();
    soon["rate_limit"]["resetsAt"] = resets.into();
    control(&dir, "claude", &soon);
    send(&mut client, &id, "one").await;
    let (first, _) = offer(&mut client).await;
    while now() <= resets {
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    choose(&mut client, &first, 1).await;
    loop {
        let message = client.next().await.expect("connection closed");
        if message["piece"]["kind"] == "notice" {
            let text = message["piece"]["text"].as_str().unwrap();
            assert!(text.contains("limit has reset meanwhile"), "{text}");
            break;
        }
    }
    still_on_claude(&mut client, &id, &dir).await;
}

/// Two windows on the thread both show the offer; the first answer counts.
#[tokio::test]
async fn the_first_of_two_windows_to_answer_decides() {
    let (server, dir) = ready(true, "");
    control(&dir, "claude", &near());
    let mut one = server.client().await;
    let id = open(&mut one, &dir).await;
    let mut two = server.client().await;
    two.request(json!({"type":"session.open","session_id":id,"cwd":dir}))
        .await
        .unwrap();
    send(&mut one, &id, "one").await;
    let (first, _) = offer(&mut one).await;
    let (second, _) = offer(&mut two).await;
    assert_eq!(first["ui_id"], second["ui_id"]);
    choose(&mut one, &first, 0).await;
    let late = two
        .request(json!({"type":"ui.reply","ui_id":second["ui_id"],"value":1}))
        .await
        .unwrap_err();
    assert_eq!(late["code"], "not_found");
    still_on_claude(&mut two, &id, &dir).await;
}
