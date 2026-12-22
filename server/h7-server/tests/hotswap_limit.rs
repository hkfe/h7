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
    ready_in(codex, top, "20000")
}

/// [`ready`], with the time an agent has to say how much is left (ms).
fn ready_in(codex: bool, top: &str, check_ms: &str) -> (Server, PathBuf) {
    let mut server = Server::start_with(&[("H7_USAGE_CHECK_MS", check_ms)]);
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
    assert_eq!(picks(&until_ended(client).await), 0);
    quiet(client, id, dir).await
}

/// How many offers are among `messages`.
fn picks(messages: &[Value]) -> usize {
    (messages.iter())
        .filter(|m| m["piece"]["kind"] == "pick")
        .count()
}

/// Asks how much Codex has left, and checks that no offer comes until the
/// answer does.
async fn quiet(client: &mut Client, id: &str, dir: &Path) -> String {
    client
        .request(json!({"type":"command.run","cwd":dir,"name":"ask","args":"","session_id":id}))
        .await
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        let message = client.next_within(left).await.expect("an answer in time");
        let text = message["piece"]["text"].as_str().unwrap_or_default();
        if let Some(answer) = text.strip_prefix("asked: ") {
            return answer.into();
        }
        assert_ne!(message["piece"]["kind"], "pick", "{message}");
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

/// Codex is near its five-hour limit.
fn codex_near() -> Value {
    json!({"tell_limits":{"limitId":"codex", "primary":{
        "usedPercent":93, "windowDurationMins":300, "resetsAt":RESET}}})
}

/// All until the turn ends, offers and notices too.
async fn until_ended(client: &mut Client) -> Vec<Value> {
    let mut seen = Vec::new();
    loop {
        let message = client.next().await.expect("connection closed");
        let ended = message["event"]["kind"] == "turn_ended";
        seen.push(message);
        if ended {
            return seen;
        }
    }
}

/// The next thing a plugin says with `part` in it.
async fn told(client: &mut Client, part: &str) -> String {
    loop {
        let message = client.next().await.expect("connection closed");
        let text = message["piece"]["text"].as_str().unwrap_or_default();
        if message["piece"]["kind"] == "notice" && text.contains(part) {
            return text.into();
        }
    }
}

/// Waits for the notice that the thread is on `agent`.
async fn now_on(client: &mut Client, agent: &str) {
    let start = format!("This thread is on {agent} now.");
    loop {
        let events = client.events_until("notice").await;
        let text = events.last().unwrap()["event"]["text"].clone();
        if text.as_str().is_some_and(|t| t.starts_with(&start)) {
            return;
        }
    }
}

fn log(dir: &Path, agent: &str) -> Vec<Value> {
    (fs::read_to_string(dir.join(format!("fake-{agent}.log"))).unwrap_or_default())
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

/// The whole texts Codex was sent, the handoff included.
fn to_codex(dir: &Path) -> Vec<String> {
    (log(dir, "codex").iter())
        .filter(|l| l["method"] == "turn/start")
        .map(|l| l["params"]["input"][0]["text"].as_str().unwrap().into())
        .collect()
}

/// The same for Claude.
fn to_claude(dir: &Path) -> Vec<String> {
    (log(dir, "claude").iter())
        .filter(|l| l["type"] == "user")
        .map(|l| {
            let content = &l["message"]["content"];
            let text = content.as_str().or_else(|| content[0]["text"].as_str());
            text.unwrap().into()
        })
        .collect()
}

/// The record handed over in `sent`, and the user's message after it.
fn handed(sent: &str) -> (&str, &str) {
    assert!(sent.starts_with("<h7-handoff>\n"), "no handoff: {sent}");
    sent.split_once("</h7-handoff>\n\n").unwrap()
}

/// Whether `text` was said, as a record quotes it.
fn quotes(record: &str, text: &str) -> bool {
    record.lines().any(|line| line == format!("> {text}"))
}

/// Makes the fake Claude in `dir` stop after line `n` of its script, until
/// [`go_on`].
fn pause_after(dir: &Path, n: usize) {
    let chaos = json!({"pause_after_lines":n}).to_string();
    fs::write(dir.join("fake-claude.chaos.json"), chaos).unwrap();
}

async fn paused(dir: &Path) {
    let file = dir.join("fake-claude.reached");
    let deadline = Instant::now() + Duration::from_secs(20);
    while !file.exists() {
        assert!(Instant::now() < deadline, "no {}", file.display());
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

fn go_on(dir: &Path) {
    fs::write(dir.join("fake-claude.go"), "").unwrap();
}

/// How many lines one turn of `text.jsonl` has.
const TURN: usize = 4;

/// Yes at the limit: the message Claude did not answer goes to Codex with
/// the next one, what the limit said does not, and the window shows only
/// what the user wrote.
#[tokio::test]
async fn yes_at_the_limit_hands_over_the_message_that_was_not_answered() {
    let (server, dir) = ready(true, "");
    let mut client = server.client().await;
    let id = open(&mut client, &dir).await;
    send(&mut client, &id, "one").await;
    client.events_until("turn_ended").await;
    control(&dir, "claude", &json!({"chat_ids":true,"limit_turns":1}));
    send(&mut client, &id, "fix the bug").await;
    let (offer, ended) = offer(&mut client).await;
    assert!(ended);
    assert!(title(&offer).starts_with("Claude Code has reached its 5-hour limit (resets on "));
    choose(&mut client, &offer, 1).await;
    now_on(&mut client, "Codex CLI").await;
    // Nothing leaves before the user writes.
    assert_eq!(to_codex(&dir).len(), 0);

    send(&mut client, &id, "go on").await;
    let events = client.events_until("turn_ended").await;
    let wrote: Vec<&Value> = (events.iter())
        .filter(|m| m["event"]["kind"] == "user")
        .map(|m| &m["event"]["text"])
        .collect();
    assert_eq!(wrote, ["go on"]);
    let sent = to_codex(&dir);
    let (record, message) = handed(&sent[0]);
    assert_eq!(message, "go on");
    assert!(quotes(record, "one") && quotes(record, "pong"), "{record}");
    assert!(quotes(record, "fix the bug"), "{record}");
    assert!(!record.contains("hit your limit"), "{record}");
    // Claude was not asked again.
    assert_eq!(to_claude(&dir), ["one", "fix the bug"]);
}

/// The other direction, first near and then at the limit. What Claude has
/// left is what it last said in another thread.
#[tokio::test]
async fn codex_offers_claude_near_and_at_its_limit() {
    let (server, dir) = ready(true, "");
    let mut client = server.client().await;
    let other = folder(&server, "other");
    control(&other, "claude", &near());
    let claude = open(&mut client, &other).await;
    send(&mut client, &claude, "hello").await;
    let (from_claude, _) = offer(&mut client).await;
    choose(&mut client, &from_claude, 0).await;

    // New threads are on Codex from here on.
    let config = server.home.join("config.toml");
    let text = fs::read_to_string(&config).unwrap();
    fs::write(&config, format!("default_backend = \"codex\"\n{text}")).unwrap();
    control(&dir, "codex", &codex_near());
    let id = open(&mut client, &dir).await;
    send(&mut client, &id, "one").await;
    let (first, ended) = offer(&mut client).await;
    assert!(ended);
    let text = title(&first);
    assert!(
        text.starts_with("Codex CLI has used 93% of its 5-hour limit (resets on ")
            && text.ends_with(
                "). Switch this thread to Claude Code? \
                 Your next message then sends the conversation to Anthropic."
            ),
        "{text}"
    );
    assert_eq!(about(&first), Some("9% of its limit left"));
    assert_eq!(first["piece"]["options"][0]["label"], "Stay on Codex CLI");
    choose(&mut client, &first, 0).await;

    let mut reached = codex_near();
    reached["limit_turns"] = 1.into();
    control(&dir, "codex", &reached);
    send(&mut client, &id, "fix the bug").await;
    let (second, ended) = offer(&mut client).await;
    assert!(ended);
    assert!(title(&second).starts_with("Codex CLI has reached its "));
    choose(&mut client, &second, 1).await;
    now_on(&mut client, "Claude Code").await;
    assert_eq!(to_claude(&dir).len(), 0);
    send(&mut client, &id, "go on").await;
    client.events_until("turn_ended").await;
    let sent = to_claude(&dir);
    assert_eq!(sent.len(), 1);
    let (record, message) = handed(&sent[0]);
    assert_eq!(message, "go on");
    assert!(quotes(record, "Codex echo: one"), "{record}");
    assert!(quotes(record, "fix the bug"), "{record}");
    assert!(!record.contains("hit your usage limit"), "{record}");
}

/// Both used up: a thread that went to Codex at Claude's limit is not sent
/// back to it when Codex reaches its own.
#[tokio::test]
async fn an_agent_known_to_be_at_its_limit_is_not_offered_back() {
    let (server, dir) = ready(true, "");
    control(&dir, "claude", &json!({"chat_ids":true,"limit_turns":1}));
    let mut client = server.client().await;
    let id = open(&mut client, &dir).await;
    send(&mut client, &id, "one").await;
    let (offer, _) = offer(&mut client).await;
    choose(&mut client, &offer, 1).await;
    now_on(&mut client, "Codex CLI").await;
    control(&dir, "codex", &json!({"limit_turns":1}));
    send(&mut client, &id, "two").await;
    let seen = until_ended(&mut client).await;
    assert_eq!(seen.last().unwrap()["event"]["is_error"], true);
    assert_eq!(picks(&seen), 0);
    quiet(&mut client, &id, &dir).await;
    assert_eq!(to_claude(&dir), ["one"]);
}

/// Codex does not answer for a while: the thread takes messages meanwhile,
/// and the offer comes without a figure once it is given up.
#[tokio::test]
async fn a_slow_answer_about_usage_holds_up_no_message() {
    let (server, dir) = ready_in(true, "", "4000");
    control(&server.codex_home(), "codex", &json!({"usage":"slow"}));
    control(&dir, "claude", &near());
    let mut client = server.client().await;
    let id = open(&mut client, &dir).await;
    for text in ["one", "two", "three"] {
        send(&mut client, &id, text).await;
        assert_eq!(picks(&until_ended(&mut client).await), 0, "{text}");
    }
    assert_eq!(to_claude(&dir), ["one", "two", "three"]);
    let (offer, _) = offer(&mut client).await;
    assert_eq!(about(&offer), None);
}

/// The answer about Codex comes while the user's next message is worked on:
/// the offer waits for the end of that turn.
#[tokio::test]
async fn an_answer_in_the_middle_of_the_next_turn_waits_for_its_end() {
    let (server, dir) = ready_in(true, "", "1500");
    control(&server.codex_home(), "codex", &json!({"usage":"slow"}));
    control(&dir, "claude", &near());
    pause_after(&dir, TURN + 2);
    let mut client = server.client().await;
    let id = open(&mut client, &dir).await;
    send(&mut client, &id, "one").await;
    assert_eq!(picks(&until_ended(&mut client).await), 0);
    send(&mut client, &id, "two").await;
    paused(&dir).await;
    assert_eq!(quiet(&mut client, &id, &dir).await, "unknown");
    go_on(&dir);
    let (_, ended) = offer(&mut client).await;
    assert!(ended);
}

/// The warning comes at the start of a turn that goes on, and then waits
/// for an approval: neither is disturbed.
#[tokio::test]
async fn a_warning_in_the_middle_of_a_turn_waits_for_its_end() {
    let (server, dir) = ready(true, "");
    pause_after(&dir, 3);
    control(&dir, "claude", &near());
    let mut client = server.client().await;
    let id = open(&mut client, &dir).await;
    send(&mut client, &id, "one").await;
    paused(&dir).await;
    assert_eq!(quiet(&mut client, &id, &dir).await, "ok");
    go_on(&dir);
    let (first, ended) = offer(&mut client).await;
    assert!(ended);
    assert!(title(&first).starts_with("Claude Code has used 91% "));

    let (server, _) = ready(true, "");
    let dir = server.trusted_folder("asks", "approval_allow.jsonl");
    control(&dir, "claude", &near());
    let mut client = server.client().await;
    let id = open(&mut client, &dir).await;
    send(&mut client, &id, "write it").await;
    let events = client.events_until("approval_needed").await;
    assert_eq!(quiet(&mut client, &id, &dir).await, "ok");
    let request = &events.last().unwrap()["event"]["request_id"];
    client
        .request(json!({"type":"session.approve","session_id":id,
                        "request_id":request,"decision":"allow"}))
        .await
        .unwrap();
    let (_, ended) = offer(&mut client).await;
    assert!(ended);
}

/// A subagent works on after the turn: a swap would be refused, so the
/// offer waits for it.
#[tokio::test]
async fn an_offer_waits_for_a_subagent() {
    let (server, _) = ready(true, "");
    let dir = server.trusted_folder("audit", "subagents_background.jsonl");
    // The recording stops with the subagent: end that turn too.
    let script = dir.join("fake-claude.jsonl");
    let lines = fs::read_to_string(&script).unwrap();
    let result = (lines.lines())
        .find(|l| l.contains(r#""type":"result""#))
        .unwrap();
    fs::write(&script, format!("{}\n{result}\n", lines.trim_end())).unwrap();
    control(&dir, "claude", &near());
    let mut client = server.client().await;
    let id = open(&mut client, &dir).await;
    assert_eq!(no_offer(&mut client, &id, &dir, "audit it").await, "ok");
    send(&mut client, &id, "and then?").await;
    let events = client.events_until("approval_needed").await;
    let request = &events.last().unwrap()["event"]["request_id"];
    client
        .request(json!({"type":"session.approve","session_id":id,
                        "request_id":request,"decision":"allow"}))
        .await
        .unwrap();
    let (_, ended) = offer(&mut client).await;
    assert!(ended);
}

/// Yes while a turn runs (another window sent a message): H7 says why not,
/// the turn goes on, and the thread stays.
#[tokio::test]
async fn yes_while_a_turn_runs_is_refused_in_words() {
    let (server, dir) = ready(true, "");
    control(&dir, "claude", &near());
    pause_after(&dir, TURN + 2);
    let mut client = server.client().await;
    let id = open(&mut client, &dir).await;
    send(&mut client, &id, "one").await;
    let (offer, _) = offer(&mut client).await;
    send(&mut client, &id, "two").await;
    paused(&dir).await;
    client
        .request(json!({"type":"ui.reply","ui_id":offer["ui_id"],"value":1}))
        .await
        .unwrap();
    told(&mut client, "a turn is running").await;
    go_on(&dir);
    client.events_until("turn_ended").await;
    still_on_claude(&mut client, &id, &dir).await;
}

/// Threads that hear of the limit in the same moment, and all wait for the
/// same answer about Codex: one of them asks.
#[tokio::test]
async fn threads_that_hear_of_the_limit_at_once_ask_once() {
    let (server, _) = ready_in(true, "", "2000");
    control(&server.codex_home(), "codex", &json!({"usage":"slow"}));
    let mut windows = Vec::new();
    for name in ["a", "b", "c", "d"] {
        let dir = folder(&server, name);
        control(&dir, "claude", &near());
        let mut client = server.client().await;
        let id = open(&mut client, &dir).await;
        windows.push((client, id, dir));
    }
    for (client, id, _) in &mut windows {
        send(client, id, "one").await;
    }
    let mut offers = 0;
    for (client, id, dir) in &mut windows {
        offers += picks(&until_ended(client).await);
        client
            .request(json!({"type":"command.run","cwd":dir,"name":"ask","args":"","session_id":id}))
            .await
            .unwrap();
        loop {
            let message = client.next().await.expect("connection closed");
            offers += picks(std::slice::from_ref(&message));
            if message["piece"]["text"] == "asked: unknown" {
                break;
            }
        }
    }
    assert_eq!(offers, 1);
}

/// The server is killed with the offer open: the old question is void, the
/// same one does not come back, and the next stage and `/backend` still do.
#[tokio::test]
async fn a_restart_with_an_offer_open_changes_nothing() {
    let (mut server, dir) = ready(true, "");
    control(&dir, "claude", &near());
    let mut client = server.client().await;
    let id = open(&mut client, &dir).await;
    send(&mut client, &id, "one").await;
    let (first, _) = offer(&mut client).await;
    offer_kept(&server).await;
    drop(client);
    server.restart();

    let mut client = server.client().await;
    let id = open(&mut client, &dir).await;
    let late = client
        .request(json!({"type":"ui.reply","ui_id":first["ui_id"],"value":1}))
        .await;
    assert_eq!(late.unwrap_err()["code"], "not_found");
    assert_eq!(no_offer(&mut client, &id, &dir, "two").await, "ok");
    assert_eq!(codex_threads(&dir), 0);

    control(&dir, "claude", &json!({"chat_ids":true,"limit_turns":1}));
    send(&mut client, &id, "three").await;
    let (second, _) = offer(&mut client).await;
    assert!(title(&second).starts_with("Claude Code has reached its "));
    choose(&mut client, &second, 1).await;
    now_on(&mut client, "Codex CLI").await;
}

/// The only window leaves with the offer open. The next one is still
/// offered Codex once the limit is reached.
#[tokio::test]
async fn an_offer_left_behind_does_not_hold_back_the_next() {
    let (server, dir) = ready(true, "");
    control(&dir, "claude", &near());
    let mut client = server.client().await;
    let id = open(&mut client, &dir).await;
    send(&mut client, &id, "one").await;
    offer(&mut client).await;
    drop(client);
    let mut client = server.client().await;
    until_windows(&mut client, &id, 0).await;
    attach(&mut client, &id, &dir).await;
    control(&dir, "claude", &json!({"chat_ids":true,"limit_turns":1}));
    send(&mut client, &id, "two").await;
    let (second, _) = offer(&mut client).await;
    assert!(title(&second).starts_with("Claude Code has reached its "));
}

/// The same, but the second window comes before the first one leaves. It
/// was never shown the open offer, so nobody can answer that one.
#[tokio::test]
async fn an_offer_left_to_a_window_that_never_saw_it_does_not_hold_back_the_next() {
    let (server, dir) = ready(true, "");
    control(&dir, "claude", &near());
    let mut one = server.client().await;
    let id = open(&mut one, &dir).await;
    send(&mut one, &id, "one").await;
    offer(&mut one).await;
    let mut two = server.client().await;
    attach(&mut two, &id, &dir).await;
    quiet(&mut two, &id, &dir).await;
    drop(one);
    until_windows(&mut two, &id, 1).await;
    control(&dir, "claude", &json!({"chat_ids":true,"limit_turns":1}));
    send(&mut two, &id, "two").await;
    let mut seen = until_ended(&mut two).await;
    // The offer follows the turn, once Codex has answered.
    two.request(json!({"type":"command.run","cwd":dir,"name":"ask","args":"","session_id":id}))
        .await
        .unwrap();
    loop {
        let message = two.next().await.expect("connection closed");
        let done = message["piece"]["text"] == "asked: ok";
        seen.push(message);
        if done {
            break;
        }
    }
    assert_eq!(
        picks(&seen),
        1,
        "the limit is reached and nothing is offered"
    );
}

async fn attach(client: &mut Client, id: &str, dir: &Path) {
    client
        .request(json!({"type":"session.open","session_id":id,"cwd":dir}))
        .await
        .unwrap();
}

/// Waits until `n` windows are on thread `id`.
async fn until_windows(client: &mut Client, id: &str, n: u64) {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let listed = client
            .request(json!({"type":"sessions.list"}))
            .await
            .unwrap();
        let all = listed["sessions"].as_array().unwrap();
        let thread = all.iter().find(|s| s["session_id"] == id).unwrap();
        if thread["attached_clients"] == n {
            return;
        }
        assert!(Instant::now() < deadline, "{thread}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// A no holds for that limit only: the weekly one, and the next five
/// hours, are asked about.
#[tokio::test]
async fn another_limit_is_another_offer() {
    let (server, dir) = ready(true, "");
    let mut client = server.client().await;
    let id = open(&mut client, &dir).await;
    let mut weekly = near();
    weekly["rate_limit"]["rateLimitType"] = "seven_day".into();
    let mut later = near();
    later["rate_limit"]["resetsAt"] = (RESET + 5 * 60 * 60).into();
    for (limit, what) in [
        (near(), "5-hour limit"),
        (weekly, "weekly limit"),
        (later, "5-hour limit"),
    ] {
        control(&dir, "claude", &limit);
        send(&mut client, &id, "again").await;
        let (offer, _) = offer(&mut client).await;
        assert!(title(&offer).contains(what), "{}", title(&offer));
        choose(&mut client, &offer, 0).await;
        assert_eq!(no_offer(&mut client, &id, &dir, "again").await, "ok");
    }
    assert_eq!(codex_threads(&dir), 0);
}

/// Codex is off and Claude used up: no offer, and Codex is not even run to
/// ask it.
#[tokio::test]
async fn an_agent_that_is_off_is_not_run_at_the_limit_either() {
    let (server, dir) = ready(false, "");
    control(&dir, "claude", &json!({"chat_ids":true,"limit_turns":2}));
    let mut client = server.client().await;
    let id = open(&mut client, &dir).await;
    for text in ["one", "two"] {
        assert_eq!(no_offer(&mut client, &id, &dir, text).await, "unknown");
    }
    assert_eq!(fs::read_dir(server.codex_home()).unwrap().count(), 0);
    assert!(!dir.join("fake-codex.log").exists());
}

/// All of Codex's plan is used, though it does not say that it refuses.
#[tokio::test]
async fn an_agent_with_nothing_left_is_not_offered() {
    let (server, dir) = ready(true, "");
    let window = json!({"usedPercent":100, "windowDurationMins":300, "resetsAt":RESET});
    let usage = json!({"rateLimits":{"limitId":"codex", "primary":window},
                       "ordinaryUsageAllowed":true});
    control(
        &server.codex_home(),
        "codex",
        &json!({"usage":{"result":usage}}),
    );
    control(&dir, "claude", &near());
    let mut client = server.client().await;
    let id = open(&mut client, &dir).await;
    let state = no_offer(&mut client, &id, &dir, "one").await;
    assert_ne!(state, "reached", "this is not the case the test is for");
}

/// In a folder the user did not trust Codex may not start: it is neither
/// asked nor offered there, and the one offer for the limit is left for a
/// thread that can take it.
#[tokio::test]
async fn a_folder_that_is_not_trusted_brings_no_offer_and_uses_none_up() {
    let (server, trusted) = ready(true, "");
    let dir = server.folder("untrusted", "text.jsonl");
    let script = dir.join("fake-claude.jsonl");
    let turn = fs::read_to_string(&script).unwrap();
    fs::write(&script, format!("{}\n", turn.trim_end()).repeat(5)).unwrap();
    control(&dir, "claude", &near());
    control(&trusted, "claude", &near());
    let mut client = server.client().await;
    let id = open(&mut client, &dir).await;
    send(&mut client, &id, "one").await;
    assert_eq!(picks(&until_ended(&mut client).await), 0);
    // Time for the plugin to have asked.
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(fs::read_dir(server.codex_home()).unwrap().count(), 0);
    assert_eq!(no_offer(&mut client, &id, &dir, "two").await, "ok");
    still_on_claude(&mut client, &id, &dir).await;

    let second = open(&mut client, &trusted).await;
    send(&mut client, &second, "three").await;
    let (offer, _) = offer(&mut client).await;
    assert_eq!(offer["session_id"], second.as_str());
}

/// The folder is no longer trusted once the user says yes: refused with the
/// reason, the thread goes on where it is, and another one may still offer.
#[tokio::test]
async fn yes_in_a_folder_that_is_not_trusted_any_more_changes_nothing() {
    let (server, dir) = ready(true, "");
    let other = folder(&server, "other");
    control(&dir, "claude", &near());
    control(&other, "claude", &near());
    let mut client = server.client().await;
    let id = open(&mut client, &dir).await;
    send(&mut client, &id, "one").await;
    let (first, _) = offer(&mut client).await;
    let trusted = json!({"version":1, "folders":[h7_core::folder_key(&other)]});
    fs::write(server.home.join("trusted.json"), trusted.to_string()).unwrap();
    choose(&mut client, &first, 1).await;
    told(&mut client, "trust").await;
    still_on_claude(&mut client, &id, &dir).await;
    assert!(!dir.join("fake-codex.log").exists());

    let second = open(&mut client, &other).await;
    send(&mut client, &second, "two").await;
    let (offer, _) = offer(&mut client).await;
    assert_eq!(offer["session_id"], second.as_str());
}
