//! Changing a thread's agent in place, as the user lives it: Claude to
//! Codex and back in one thread, with the window on it all the while. What
//! each agent is told, what the window shows, what is refused, and what is
//! kept or reset. End to end over the socket, through the command only a
//! testkit build has (`testkit-swap`, its argument the backend).
//!
//! What is kept, named and listed of such a thread is in `hotswap_hub.rs`.

#![cfg(feature = "testkit")]
#![allow(clippy::expect_used, clippy::unwrap_used)]

mod support;

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use support::{Client, Server, project_key};

/// The first chat each agent has in a folder.
const CLAUDE: &str = "fake-claude-chat";
const CODEX: &str = "fake-codex-thread";

/// The most characters of the conversation an agent is given.
const CAP: usize = 60_000;

/// config.toml: `top`, then Codex on or off (run by the fake). The title
/// plugin is off: it would name threads, and call the fake Claude, at
/// moments of its own.
fn configure(server: &Server, top: &str, codex: bool) {
    let path = server.home.join("config.toml");
    let now = fs::read_to_string(&path).unwrap();
    let claude = now.lines().find(|l| l.starts_with("claude =")).unwrap();
    let program = claude.trim_start_matches("claude =").trim();
    let text = format!(
        "{claude}\n{top}\n\
         [plugins]\ndisabled = [\"autotitle\"]\n\
         [backends.codex]\nenabled = {codex}\nprogram = {program}\n\
         [backends.gemini]\nenabled = true\nprogram = {program}\n"
    );
    fs::write(path, text).unwrap();
}

/// Makes the fake Claude in `dir` play its script 40 times over, and give
/// each chat an id of its own.
fn many_turns(dir: &Path) {
    let script = dir.join("fake-claude.jsonl");
    let turn = fs::read_to_string(&script).unwrap();
    fs::write(&script, format!("{}\n", turn.trim_end()).repeat(40)).unwrap();
    let control = json!({"chat_ids":true}).to_string();
    fs::write(dir.join("fake-claude.control.json"), control).unwrap();
}

/// A trusted folder in which both agents answer: Claude with `fixture`.
/// Claude has its files of the first few chats there, so that it can go on
/// in them.
fn ready(server: &Server, fixture: &str) -> PathBuf {
    configure(server, "", true);
    let dir = server.trusted_folder("app", fixture);
    many_turns(&dir);
    claude_file(server, &dir, CLAUDE);
    dir
}

/// Claude's own file of chat `id`, which the fake does not write.
fn claude_file(server: &Server, dir: &Path, id: &str) {
    let project = server.claude_dir().join("projects").join(project_key(dir));
    fs::create_dir_all(&project).unwrap();
    let user = json!({"type":"user","cwd":dir,"sessionId":id,
                      "message":{"role":"user","content":"one"}});
    let reply = json!({"type":"assistant","message":{"role":"assistant",
                       "content":[{"type":"text","text":"pong"}]}});
    let file = project.join(format!("{id}.jsonl"));
    fs::write(file, format!("{user}\n{reply}\n")).unwrap();
}

async fn open(client: &mut Client, dir: &Path) -> String {
    let opened = client
        .request(json!({"type":"session.open","cwd":dir}))
        .await
        .unwrap();
    opened["session"]["session_id"].as_str().unwrap().into()
}

/// Puts another window on thread `id`; the transcript it gets.
async fn attach(client: &mut Client, id: &str) -> Vec<Value> {
    let opened = client
        .request(json!({"type":"session.open","session_id":id,"cwd":""}))
        .await
        .unwrap();
    assert_eq!(opened["session"]["session_id"], id);
    assert_ne!(opened["more"], true);
    no_handoff(&opened);
    opened["transcript"].as_array().unwrap().clone()
}

/// The user's and the agents' texts in a list of events.
fn texts<'a>(events: impl IntoIterator<Item = &'a Value>) -> Vec<String> {
    (events.into_iter())
        .filter(|e| e["kind"] == "user" || e["kind"] == "text")
        .map(|e| e["text"].as_str().unwrap().into())
        .collect()
}

/// What a window that comes to thread `id` now is shown as said in it.
async fn history(server: &Server, id: &str) -> Vec<String> {
    texts(&attach(&mut server.client().await, id).await)
}

/// The handoff is for the agent only: no window ever gets it.
fn no_handoff(message: &Value) {
    assert!(
        !message.to_string().contains("h7-handoff"),
        "a window got the handoff: {message}"
    );
}

/// The events of the window up to the next one of `kind`, without records.
async fn until(client: &mut Client, kind: &str) -> Vec<Value> {
    let messages = client.events_until(kind).await;
    messages.iter().for_each(no_handoff);
    (messages.into_iter())
        .filter(|m| m["event"]["kind"] != "session_updated")
        .collect()
}

async fn send(client: &mut Client, id: &str, text: &str) {
    client
        .request(json!({"type":"session.send","session_id":id,"text":text}))
        .await
        .unwrap();
}

/// Sends `text` and waits for the end of its turn; the window's events.
async fn turn(client: &mut Client, id: &str, text: &str) -> Vec<Value> {
    send(client, id, text).await;
    until(client, "turn_ended").await
}

async fn approve(client: &mut Client, id: &str, approval: &Value, how: Value) {
    let mut request = json!({"type":"session.approve","session_id":id,
                             "request_id":approval["event"]["request_id"]});
    (request.as_object_mut().unwrap()).extend(how.as_object().unwrap().clone());
    client.request(request).await.unwrap();
}

/// Asks for the swap; the message of the refusal if it is refused.
async fn try_swap(client: &mut Client, id: &str, to: &str) -> Result<(), String> {
    let asked = client
        .request(
            json!({"type":"command.run","cwd":"","session_id":id,"name":"testkit-swap",
                        "args":to}),
        )
        .await;
    match asked {
        Ok(ran) => {
            assert_eq!(ran["handled"], true, "{ran}");
            Ok(())
        }
        Err(error) => Err(error["message"].as_str().unwrap().into()),
    }
}

/// Swaps thread `id`; the window's events up to the notice of it.
async fn swap(client: &mut Client, id: &str, to: &str) -> Vec<Value> {
    try_swap(client, id, to).await.unwrap();
    until(client, "notice").await
}

/// The text of the notice that ends `events`.
fn notice(events: &[Value]) -> &str {
    events.last().unwrap()["event"]["text"].as_str().unwrap()
}

async fn record(client: &mut Client, id: &str) -> Value {
    let all = client
        .request(json!({"type":"sessions.list"}))
        .await
        .unwrap();
    no_handoff(&all);
    (all["sessions"].as_array().unwrap().iter())
        .find(|s| s["session_id"] == id)
        .unwrap_or_else(|| panic!("no {id} in {all}"))
        .clone()
}

/// The record of thread `id` once `done` holds for it.
async fn when(client: &mut Client, id: &str, what: &str, done: impl Fn(&Value) -> bool) -> Value {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let now = record(client, id).await;
        if done(&now) {
            return now;
        }
        assert!(Instant::now() < deadline, "never {what}: {now}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

async fn on_chat(client: &mut Client, id: &str, chat: &str) -> Value {
    when(client, id, chat, |s| {
        s["chat_id"] == chat && s["busy"] == false
    })
    .await
}

/// Runs plugin command `name`, once the plugins are loaded.
async fn command(client: &mut Client, id: &str, dir: &Path, name: &str, args: &str) {
    let deadline = Instant::now() + Duration::from_secs(10);
    let run = json!({"type":"command.run","cwd":dir,"session_id":id,"name":name,"args":args});
    while client.request(run.clone()).await.unwrap()["handled"] != true {
        assert!(Instant::now() < deadline, "/{name} is not there");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

async fn file_there(path: &Path) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !path.exists() {
        assert!(Instant::now() < deadline, "no {}", path.display());
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

fn log(dir: &Path, agent: &str) -> Vec<Value> {
    (fs::read_to_string(dir.join(format!("fake-{agent}.log"))).unwrap_or_default())
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}

/// The requests Codex got for `method`: their parameters.
fn asked(dir: &Path, method: &str) -> Vec<Value> {
    (log(dir, "codex").into_iter())
        .filter(|l| l["method"] == method)
        .map(|l| l["params"].clone())
        .collect()
}

/// The whole texts Codex was sent, the handoff included.
fn to_codex(dir: &Path) -> Vec<String> {
    (asked(dir, "turn/start").iter())
        .map(|p| p["input"][0]["text"].as_str().unwrap().into())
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

/// The arguments of each Claude process that had a chat.
fn launches(dir: &Path) -> Vec<Vec<String>> {
    (log(dir, "claude").into_iter())
        .filter_map(|l| serde_json::from_value::<Vec<String>>(l).ok())
        .filter(|args| args.iter().any(|a| a == "--input-format"))
        .collect()
}

/// What `args` has after `flag`.
fn flag<'a>(args: &'a [String], flag: &str) -> Option<&'a str> {
    (args.windows(2))
        .find(|w| w[0] == flag)
        .map(|w| w[1].as_str())
}

/// The record handed over in `sent`, and the user's message after it.
fn handed(sent: &str) -> (&str, &str) {
    assert!(sent.starts_with("<h7-handoff>\n"), "no handoff: {sent}");
    let (record, message) = sent.split_once("</h7-handoff>\n\n").unwrap();
    assert!(!message.contains("h7-handoff"), "two handoffs: {sent}");
    (record, message)
}

/// Whether `text` was said, as a record quotes it.
fn quotes(record: &str, text: &str) -> bool {
    record.lines().any(|l| l == format!("> {text}"))
}

/// A swap of thread `id` to `to` that is refused with `why`, and changes
/// nothing.
async fn refused(client: &mut Client, id: &str, to: &str, why: &str) {
    // Its revision counts records, which may still follow the last turn.
    let state = |mut now: Value| {
        now["rev"] = Value::Null;
        now["since_ms"] = Value::Null;
        now
    };
    let before = state(record(client, id).await);
    let error = try_swap(client, id, to).await.unwrap_err();
    assert!(error.contains(why), "to {to}: {error}");
    assert_eq!(state(record(client, id).await), before, "to {to}");
}

/// The main path. One window stays on one thread while its agent changes
/// twice: nothing is missed, nothing of the handoff is seen, and each agent
/// gets what it does not know, once.
#[tokio::test]
async fn testkit_there_and_back_under_an_open_window() {
    let server = Server::start();
    let dir = ready(&server, "text.jsonl");
    let mut client = server.client().await;
    let id = open(&mut client, &dir).await;
    let mut seen = turn(&mut client, &id, "one").await;
    on_chat(&mut client, &id, CLAUDE).await;
    command(&mut client, &id, &dir, "rename", "Mine").await;
    command(&mut client, &id, &dir, "pin", "").await;
    let before = when(&mut client, &id, "pinned", |s| s["pinned"] == true).await;
    assert_eq!(before["name"], "Mine");

    let there = swap(&mut client, &id, "codex").await;
    let told = notice(&there).to_string();
    // It says where the conversation goes, and nothing of a cut.
    assert!(told.contains("on Codex CLI now"), "{told}");
    assert!(told.contains("Codex CLI's provider"), "{told}");
    assert!(!told.contains("Left out"), "{told}");
    seen.extend(there);
    // Nothing runs before the user says something.
    assert!(!dir.join("fake-codex.log").exists());

    seen.extend(turn(&mut client, &id, "two").await);
    seen.extend(turn(&mut client, &id, "three").await);
    let now = on_chat(&mut client, &id, CODEX).await;
    for kept in ["title", "name", "pinned", "cwd", "attached_clients"] {
        assert_eq!(now[kept], before[kept], "{kept}");
    }
    let sent = to_codex(&dir);
    let (record, message) = handed(&sent[0]);
    assert_eq!(message, "two");
    assert!(quotes(record, "one") && quotes(record, "pong"), "{record}");
    assert_eq!(sent[1..], ["three"]);

    let back = swap(&mut client, &id, "claude").await;
    assert!(notice(&back).contains("earlier chat"), "{}", notice(&back));
    seen.extend(back);
    seen.extend(turn(&mut client, &id, "four").await);
    seen.extend(turn(&mut client, &id, "five").await);
    let now = on_chat(&mut client, &id, CLAUDE).await;
    for kept in ["title", "name", "pinned", "cwd", "attached_clients"] {
        assert_eq!(now[kept], before[kept], "{kept}");
    }
    let sent = to_claude(&dir);
    let (record, message) = handed(&sent[1]);
    assert_eq!(message, "four");
    for missed in ["two", "Codex echo: two", "three", "Codex echo: three"] {
        assert!(quotes(record, missed), "{missed}: {record}");
    }
    assert!(
        !quotes(record, "one") && !quotes(record, "pong"),
        "{record}"
    );
    assert_eq!((sent[0].as_str(), sent[2].as_str()), ("one", "five"));
    // One process of Claude's before, and one after, in the same chat.
    let launched = launches(&dir);
    let resumed: Vec<_> = launched.iter().map(|l| flag(l, "--resume")).collect();
    assert_eq!(resumed, [None, Some(CLAUDE)]);

    // The window followed all of it, live: every event, none twice, and no
    // word of an end.
    let seqs: Vec<u64> = seen.iter().map(|m| m["seq"].as_u64().unwrap()).collect();
    let all: Vec<u64> = (seqs[0]..seqs[0] + seqs.len() as u64).collect();
    assert_eq!(seqs, all);
    assert!(seen.iter().all(|m| m["session_id"] == id.as_str()));
    assert!(seen.iter().all(|m| m["event"]["kind"] != "ended"));
    let said = [
        "one",
        "pong",
        "two",
        "Codex echo: two",
        "three",
        "Codex echo: three",
        "four",
        "pong",
        "five",
        "pong",
    ];
    assert_eq!(texts(seen.iter().map(|m| &m["event"])), said);
    // And a window that comes later sees the same.
    assert_eq!(history(&server, &id).await, said);
}

/// A thread without a name keeps the title it has: what was first said in
/// it, never the handoff, and nothing an agent made of it.
#[tokio::test]
async fn testkit_a_thread_without_a_name_keeps_its_title() {
    let server = Server::start();
    let dir = ready(&server, "text.jsonl");
    let mut client = server.client().await;
    let id = open(&mut client, &dir).await;
    turn(&mut client, &id, "one").await;
    let title = on_chat(&mut client, &id, CLAUDE).await["title"].clone();
    assert_eq!(title, "one");
    for (to, chat) in [("codex", CODEX), ("claude", CLAUDE), ("codex", CODEX)] {
        swap(&mut client, &id, to).await;
        assert_eq!(record(&mut client, &id).await["title"], title, "to {to}");
        turn(&mut client, &id, "more").await;
        let now = on_chat(&mut client, &id, chat).await;
        assert_eq!(now["title"], title, "on {to}");
    }
}

/// Again and again: each agent goes on in its one chat, and each time gets
/// only what was said since it was left.
#[tokio::test]
async fn testkit_several_swaps_in_a_row() {
    let server = Server::start();
    let dir = ready(&server, "text.jsonl");
    let mut client = server.client().await;
    let id = open(&mut client, &dir).await;
    let mut said = vec!["start".to_string(), "pong".into()];
    turn(&mut client, &id, "start").await;
    for round in 1..=3 {
        for (to, chat) in [("codex", CODEX), ("claude", CLAUDE)] {
            swap(&mut client, &id, to).await;
            // Two messages: the first one with the handoff, the other not.
            for n in 1..=2 {
                let text = format!("{to} {round}.{n}");
                turn(&mut client, &id, &text).await;
                let answer = match to {
                    "codex" => format!("Codex echo: {text}"),
                    _ => "pong".into(),
                };
                said.extend([text, answer]);
            }
            on_chat(&mut client, &id, chat).await;
            let sent = match to {
                "codex" => to_codex(&dir),
                _ => to_claude(&dir),
            };
            let [.., first, second] = &sent[..] else {
                panic!("{sent:?}")
            };
            let (record, message) = handed(first);
            assert_eq!(message, format!("{to} {round}.1"));
            assert_eq!(*second, format!("{to} {round}.2"));
            // Of what the user wrote, just the two messages to the other.
            let (other, at) = match to {
                "codex" => ("claude", round - 1),
                _ => ("codex", round),
            };
            let missed: Vec<String> = match at {
                0 => vec!["start".into()],
                _ => (1..=2).map(|n| format!("{other} {at}.{n}")).collect(),
            };
            let quoted: Vec<String> = (record.split("\nUser:\n> ").skip(1))
                .map(|m| m.lines().next().unwrap().into())
                .collect();
            assert_eq!(quoted, missed, "{record}");
        }
    }
    assert_eq!(history(&server, &id).await, said);
    // One chat of each agent, resumed.
    assert_eq!(asked(&dir, "thread/start").len(), 1);
    let resumed = asked(&dir, "thread/resume");
    assert_eq!(resumed.len(), 2);
    assert!(resumed.iter().all(|p| p["threadId"] == CODEX));
    let launched = launches(&dir);
    let resumed: Vec<_> = launched.iter().map(|l| flag(l, "--resume")).collect();
    assert_eq!(resumed, [None, Some(CLAUDE), Some(CLAUDE), Some(CLAUDE)]);
}

/// Swapped, and swapped back before a word was said: as if nothing had
/// been. The agent in between never ran, and the one it is on is handed
/// nothing.
#[tokio::test]
async fn testkit_a_second_swap_before_any_message() {
    let server = Server::start();
    let dir = ready(&server, "text.jsonl");
    let mut client = server.client().await;
    let id = open(&mut client, &dir).await;
    turn(&mut client, &id, "one").await;
    on_chat(&mut client, &id, CLAUDE).await;
    swap(&mut client, &id, "codex").await;
    swap(&mut client, &id, "claude").await;
    turn(&mut client, &id, "two").await;
    let now = on_chat(&mut client, &id, CLAUDE).await;
    assert_eq!(now["aliases"], Value::Null);
    assert_eq!(to_claude(&dir), ["one", "two"]);
    assert_eq!(flag(&launches(&dir)[1], "--resume"), Some(CLAUDE));
    assert!(!dir.join("fake-codex.log").exists());

    // The same from the other side, with a chat of Claude's to return to.
    swap(&mut client, &id, "codex").await;
    turn(&mut client, &id, "three").await;
    on_chat(&mut client, &id, CODEX).await;
    swap(&mut client, &id, "claude").await;
    swap(&mut client, &id, "codex").await;
    turn(&mut client, &id, "four").await;
    on_chat(&mut client, &id, CODEX).await;
    assert_eq!(to_codex(&dir)[1], "four");
    assert_eq!(asked(&dir, "thread/resume")[0]["threadId"], CODEX);
    assert_eq!(to_claude(&dir).len(), 2);

    // Claude still gets all it missed, over the swaps that came to nothing.
    swap(&mut client, &id, "claude").await;
    turn(&mut client, &id, "five").await;
    let sent = to_claude(&dir);
    let (record, _) = handed(&sent[2]);
    assert!(
        quotes(record, "three") && quotes(record, "four"),
        "{record}"
    );
    assert!(!quotes(record, "two"), "{record}");
}

/// The other agent does not work either: the thread goes back to the first
/// one, which hears what the user tried there. A later swap starts afresh.
#[tokio::test]
async fn testkit_back_after_the_other_agent_failed() {
    let server = Server::start();
    let dir = ready(&server, "text.jsonl");
    let mut client = server.client().await;
    let id = open(&mut client, &dir).await;
    turn(&mut client, &id, "one").await;
    swap(&mut client, &id, "codex").await;
    let failed = turn(&mut client, &id, "fail").await;
    assert_eq!(failed.last().unwrap()["event"]["is_error"], true);

    swap(&mut client, &id, "claude").await;
    turn(&mut client, &id, "two").await;
    on_chat(&mut client, &id, CLAUDE).await;
    let sent = to_claude(&dir);
    let (record, message) = handed(&sent[1]);
    assert_eq!(message, "two");
    assert!(quotes(record, "fail") && !quotes(record, "one"), "{record}");
    assert_eq!(flag(&launches(&dir)[1], "--resume"), Some(CLAUDE));

    swap(&mut client, &id, "codex").await;
    turn(&mut client, &id, "three").await;
    on_chat(&mut client, &id, "fake-codex-thread-2").await;
    let sent = to_codex(&dir);
    let (record, _) = handed(&sent[1]);
    for text in ["one", "fail", "two"] {
        assert!(quotes(record, text), "{text}: {record}");
    }
}

/// What all of this is for: Claude is at its usage limit. The message it
/// did not answer goes to Codex with the rest.
#[tokio::test]
async fn testkit_a_thread_at_its_usage_limit_goes_on_with_codex() {
    let server = Server::start();
    let dir = ready(&server, "text.jsonl");
    let mut client = server.client().await;
    let id = open(&mut client, &dir).await;
    turn(&mut client, &id, "one").await;
    let limit = json!({"chat_ids":true,"limit_turns":1}).to_string();
    fs::write(dir.join("fake-claude.control.json"), limit).unwrap();
    let cut = turn(&mut client, &id, "fix the bug").await;
    assert_eq!(cut.last().unwrap()["event"]["is_error"], true);

    swap(&mut client, &id, "codex").await;
    let events = turn(&mut client, &id, "go on").await;
    assert!(texts(events.iter().map(|m| &m["event"])).contains(&"Codex echo: go on".into()));
    let sent = to_codex(&dir);
    let (record, message) = handed(&sent[0]);
    assert_eq!(message, "go on");
    assert!(quotes(record, "fix the bug"), "{record}");
    // The answer before it is still the last one, not what the limit said.
    assert!(quotes(record, "pong"), "{record}");
    assert!(!record.contains("hit your limit"), "{record}");
}

/// The user tries again and again at the limit: Codex hears it once, and
/// how often. The window still has every attempt.
#[tokio::test]
async fn testkit_attempts_at_the_limit_do_not_fill_the_handoff() {
    let server = Server::start();
    let dir = ready(&server, "text.jsonl");
    let mut client = server.client().await;
    let id = open(&mut client, &dir).await;
    turn(&mut client, &id, "one").await;
    // Whatever its words are.
    let limit = json!({"chat_ids":true,"limit_turns":4,"limit_message":"Come back later"});
    fs::write(dir.join("fake-claude.control.json"), limit.to_string()).unwrap();
    for text in ["fix the bug", "fix the bug", "fix the bug", "please"] {
        turn(&mut client, &id, text).await;
    }
    swap(&mut client, &id, "codex").await;
    turn(&mut client, &id, "go on").await;
    let sent = to_codex(&dir);
    let (record, _) = handed(&sent[0]);
    assert!(
        record.ends_with(
            "> pong\n\nUser:\n> fix the bug\n\
             [H7 left out 2 earlier attempts to send this message.]\n\nUser:\n> please\n"
        ),
        "{record}"
    );
    let all = history(&server, &id).await;
    assert_eq!(all.iter().filter(|t| *t == "fix the bug").count(), 3);
    assert_eq!(all.iter().filter(|t| *t == "Come back later").count(), 4);
}

/// The limit was hit before H7 had the chat, or before it slept: the log
/// comes from Claude's file, which does not say that the turn failed.
#[tokio::test]
async fn testkit_a_limit_in_a_stored_chat_is_no_answer() {
    let server = Server::start();
    let dir = ready(&server, "text.jsonl");
    let project = server.claude_dir().join("projects").join(project_key(&dir));
    let line = |kind: &str, text: &str| {
        json!({"type":kind,"cwd":dir,"sessionId":"stored","message":{"role":kind,
               "content":[{"type":"text","text":text}]}})
    };
    let limit = "You've hit your limit \u{b7} resets Jan 29 at 1pm (Europe/Berlin)";
    let lines = [
        line("user", "earlier question"),
        line("assistant", "earlier answer"),
        line("user", "fix the bug"),
        line("assistant", limit),
    ];
    let file = lines.map(|l| format!("{l}\n")).concat();
    fs::write(project.join("stored.jsonl"), file).unwrap();
    let mut client = server.client().await;
    let opened = client
        .request(json!({"type":"session.open","chat_id":"stored","cwd":dir}))
        .await
        .unwrap();
    let id = opened["session"]["session_id"].as_str().unwrap();
    swap(&mut client, id, "codex").await;
    turn(&mut client, id, "go on").await;
    let sent = to_codex(&dir);
    let (record, _) = handed(&sent[0]);
    let end = "> earlier answer\n\nUser:\n> fix the bug\n";
    assert!(record.ends_with(end), "{record}");
}

/// What was said on Codex goes to Claude only with the user's next message:
/// until a turn there worked, no plugin's model call takes it there, neither
/// one of its own nor the title plugin's. Then titles come again.
#[tokio::test]
async fn testkit_no_plugin_sends_the_conversation_before_the_user_does() {
    let mut server = Server::start();
    let dir = ready(&server, "text.jsonl");
    let home = server.home.clone();
    let config = server.home.join("config.toml");
    let text = fs::read_to_string(&config).unwrap().replace(
        "[plugins]\ndisabled = [\"autotitle\"]\n",
        "[plugins.allowed]\nmodel-check = ['model']\n",
    );
    fs::write(&config, format!("default_backend = \"codex\"\n{text}")).unwrap();
    let scripts = server.home.join("scripts");
    fs::create_dir_all(&scripts).unwrap();
    fs::write(
        scripts.join("model-check.luau"),
        "--! permissions: model\n\
         h7.command('model-check', '', function(_, ctx)\n\
           h7.complete({model='haiku', prompt='check', max_tokens=10}, function(answer)\n\
             ctx.notify('model: ' .. (answer.text or ('no: ' .. answer.error)))\n\
           end)\n\
         end)\n",
    )
    .unwrap();
    let control = |limit: u64| {
        let control = json!({"chat_ids":true,"complete":"A Claude title","limit_turns":limit});
        // A question a plugin asks for no thread runs in the H7 home.
        for at in [&dir, &home] {
            fs::write(at.join("fake-claude.control.json"), control.to_string()).unwrap();
        }
    };
    control(1);
    server.restart();
    // The prompts of one-off calls: Claude was asked for a plugin.
    let prompts = || -> Vec<String> {
        (log(&dir, "claude").iter().chain(&log(&home, "claude")))
            .filter_map(|l| l["prompt"].as_str().map(String::from))
            .collect()
    };
    let mut client = server.client().await;
    let id = open(&mut client, &dir).await;
    turn(&mut client, &id, "secret").await;
    on_chat(&mut client, &id, CODEX).await;
    swap(&mut client, &id, "claude").await;
    let no = "model: no: Plugin model calls are unavailable for this backend";
    assert_eq!(model_check(&mut client, &id, &dir).await, no);
    // The first turn fails: Claude may not have it yet. The title plugin
    // asked at its end, before the command ran.
    let failed = turn(&mut client, &id, "two").await;
    assert_eq!(failed.last().unwrap()["event"]["is_error"], true);
    assert_eq!(model_check(&mut client, &id, &dir).await, no);
    assert_eq!(prompts(), Vec::<String>::new());

    // The title plugin may count the first prompts one too high: then the
    // title comes a message later.
    for text in ["three", "four", "five"] {
        turn(&mut client, &id, text).await;
        let deadline = Instant::now() + Duration::from_secs(3);
        while prompts().is_empty() && Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        if !prompts().is_empty() {
            break;
        }
    }
    let named = when(&mut client, &id, "named", |s| s["name"] == "A Claude title").await;
    assert_ne!(named["chat_id"], CODEX);
    let asked = prompts();
    assert!(asked.len() == 1 && asked[0].contains("three"), "{asked:?}");
    let answer = model_check(&mut client, &id, &dir).await;
    assert_eq!(answer, "model: A Claude title");

    // On Codex again, it is refused again, also before a message.
    swap(&mut client, &id, "codex").await;
    assert_eq!(model_check(&mut client, &id, &dir).await, no);
}

/// The title plugin may still wait for its answer when the thread changes
/// agent and chat: the title is the thread's all the same, and the plugin
/// goes on with it.
#[tokio::test]
async fn testkit_a_title_that_comes_after_the_swap_is_the_thread_s() {
    let mut server = Server::start();
    let dir = ready(&server, "text.jsonl");
    let home = server.home.clone();
    let config = server.home.join("config.toml");
    let text = (fs::read_to_string(&config).unwrap())
        .replace("disabled = [\"autotitle\"]", "disabled = []");
    fs::write(
        &config,
        format!("{text}[plugins.autotitle]\nevery_prompts = 1\n"),
    )
    .unwrap();
    let control = |title: &str, secs: u64| {
        let control = json!({"chat_ids":true,"complete":title,"complete_hang":secs});
        // A question a plugin asks for no thread runs in the H7 home.
        for at in [&dir, &home] {
            fs::write(at.join("fake-claude.control.json"), control.to_string()).unwrap();
        }
    };
    control("First title", 4);
    server.restart();
    let mut client = server.client().await;
    let id = open(&mut client, &dir).await;
    turn(&mut client, &id, "one").await;
    let deadline = Instant::now() + Duration::from_secs(10);
    while !(log(&home, "claude").iter()).any(|l| l["prompt"].is_string()) {
        assert!(Instant::now() < deadline, "no title was asked for");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    swap(&mut client, &id, "codex").await;
    turn(&mut client, &id, "two").await;
    let settled = on_chat(&mut client, &id, CODEX).await;
    assert_ne!(settled["name"], "First title", "the title came too early");
    let named = when(&mut client, &id, "named", |s| s["name"] == "First title").await;
    assert_eq!(named["chat_id"], CODEX);

    // It is not taken for a name of the user's: back on Claude, the plugin
    // still looks after it.
    control("Second title", 0);
    swap(&mut client, &id, "claude").await;
    // The plugin may count the thread's first prompts one too high: the next
    // title can then come a message later.
    for text in ["three", "four", "five"] {
        turn(&mut client, &id, text).await;
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline {
            if record(&mut client, &id).await["name"] == "Second title" {
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }
    panic!("never named again: {}", record(&mut client, &id).await);
}

/// What a model call of the `model-check` plugin from thread `id` answered.
async fn model_check(client: &mut Client, id: &str, dir: &Path) -> String {
    command(client, id, dir, "model-check", "").await;
    loop {
        let message = client.next().await.expect("connection closed");
        let text = message["piece"]["text"].as_str().unwrap_or_default();
        if message["type"] == "ui" && text.starts_with("model: ") {
            return text.into();
        }
    }
}

/// A chat Claude had before H7 opened it: its history is handed over, and
/// stays in the window. Of a tool call, one line goes across.
#[tokio::test]
async fn testkit_a_stored_chat_with_a_tool_call_is_handed_over() {
    let server = Server::start();
    let dir = ready(&server, "tool.jsonl");
    let project = server.claude_dir().join("projects").join(project_key(&dir));
    let user = json!({"type":"user","cwd":dir,"sessionId":"stored",
                      "message":{"role":"user","content":"earlier question"}});
    let reply = json!({"type":"assistant","message":{"role":"assistant",
                       "content":[{"type":"text","text":"earlier answer"}]}});
    fs::write(project.join("stored.jsonl"), format!("{user}\n{reply}\n")).unwrap();
    let mut client = server.client().await;
    let opened = client
        .request(json!({"type":"session.open","chat_id":"stored","cwd":dir}))
        .await
        .unwrap();
    let id = opened["session"]["session_id"]
        .as_str()
        .unwrap()
        .to_string();
    turn(&mut client, &id, "read it").await;
    swap(&mut client, &id, "codex").await;
    turn(&mut client, &id, "go on").await;
    on_chat(&mut client, &id, CODEX).await;

    let sent = to_codex(&dir);
    let (record, _) = handed(&sent[0]);
    let mut from = 0;
    for part in [
        "> earlier question",
        "> earlier answer",
        "> read it",
        "\nTool: Read",
        "\nResult: ok",
        "> h7 fixture",
    ] {
        let at = record[from..].find(part);
        from += at.unwrap_or_else(|| panic!("no {part} in its place: {record}"));
    }
    let all = history(&server, &id).await;
    assert_eq!(all[..3], ["earlier question", "earlier answer", "read it"]);
    assert_eq!(all[all.len() - 2..], ["go on", "Codex echo: go on"]);
}

/// Refused while Claude works, and while a message waits for it to be done.
/// Neither is lost by asking, and once both are answered the swap works.
#[tokio::test]
async fn testkit_refused_while_a_turn_runs_or_a_message_waits() {
    let server = Server::start();
    let dir = ready(&server, "text.jsonl");
    fs::write(
        dir.join("fake-claude.chaos.json"),
        json!({"pause_after_lines":2}).to_string(),
    )
    .unwrap();
    let mut client = server.client().await;
    let id = open(&mut client, &dir).await;
    send(&mut client, &id, "one").await;
    file_there(&dir.join("fake-claude.reached")).await;
    when(&mut client, &id, "busy", |s| s["busy"] == true).await;
    on_started(&mut client, &id).await;
    refused(&mut client, &id, "codex", "a turn is running").await;

    send(&mut client, &id, "two").await;
    let queued = until(&mut client, "notice").await;
    assert!(notice(&queued).starts_with("Queued"));
    try_swap(&mut client, &id, "codex").await.unwrap_err();
    fs::write(dir.join("fake-claude.go"), "").unwrap();
    until(&mut client, "turn_ended").await;
    until(&mut client, "turn_ended").await;
    assert_eq!(to_claude(&dir), ["one", "two"]);
    assert_eq!(launches(&dir).len(), 1);

    swap(&mut client, &id, "codex").await;
    turn(&mut client, &id, "three").await;
    let sent = to_codex(&dir);
    let (record, _) = handed(&sent[0]);
    assert!(quotes(record, "one") && quotes(record, "two"), "{record}");
    assert_eq!(
        history(&server, &id).await,
        ["one", "pong", "two", "pong", "three", "Codex echo: three"]
    );
}

/// The record has the chat, so that it is not what changes next.
async fn on_started(client: &mut Client, id: &str) {
    when(client, id, "started", |s| s["chat_id"].is_string()).await;
}

/// Refused while an approval waits, on either agent. The request stays
/// open and is answered as ever. A message queued behind it, in the turn
/// that took the handoff, goes to the new agent without another one.
#[tokio::test]
async fn testkit_refused_while_an_approval_waits() {
    let server = Server::start();
    let dir = ready(&server, "approval_allow.jsonl");
    let mut client = server.client().await;
    let id = open(&mut client, &dir).await;
    send(&mut client, &id, "write it").await;
    let events = until(&mut client, "approval_needed").await;
    when(&mut client, &id, "waiting", |s| s["waiting"] == true).await;
    refused(&mut client, &id, "codex", "approval or question is open").await;
    let allow = json!({"decision":"allow"});
    approve(&mut client, &id, events.last().unwrap(), allow.clone()).await;
    until(&mut client, "turn_ended").await;

    swap(&mut client, &id, "codex").await;
    send(&mut client, &id, "approve").await;
    let events = until(&mut client, "approval_needed").await;
    when(&mut client, &id, "waiting", |s| s["waiting"] == true).await;
    refused(&mut client, &id, "claude", "approval or question is open").await;
    send(&mut client, &id, "next").await;
    until(&mut client, "notice").await;
    refused(&mut client, &id, "claude", "approval or question is open").await;
    approve(&mut client, &id, events.last().unwrap(), allow).await;
    until(&mut client, "turn_ended").await;
    until(&mut client, "turn_ended").await;
    on_chat(&mut client, &id, CODEX).await;
    let sent = to_codex(&dir);
    assert_eq!(handed(&sent[0]).1, "approve");
    assert_eq!(sent[1..], ["next"]);
    swap(&mut client, &id, "claude").await;
}

/// Refused while a subagent works on after the turn that started it. What
/// it said itself is not part of the conversation that is handed over.
#[tokio::test]
async fn testkit_refused_while_a_subagent_works() {
    let server = Server::start();
    let dir = ready(&server, "subagents_background.jsonl");
    // The recording stops with the subagent: end that turn too.
    let script = dir.join("fake-claude.jsonl");
    let lines = fs::read_to_string(&script).unwrap();
    let result = (lines.lines())
        .find(|l| l.contains(r#""type":"result""#))
        .unwrap();
    let part = lines.len() / 40;
    fs::write(&script, format!("{}{result}\n", &lines[..part])).unwrap();

    let mut client = server.client().await;
    let id = open(&mut client, &dir).await;
    turn(&mut client, &id, "audit it").await;
    on_chat(&mut client, &id, CLAUDE).await;
    refused(&mut client, &id, "codex", "a subagent is still working").await;
    send(&mut client, &id, "and then?").await;
    let events = until(&mut client, "approval_needed").await;
    try_swap(&mut client, &id, "codex").await.unwrap_err();
    let allow = json!({"decision":"allow"});
    approve(&mut client, &id, events.last().unwrap(), allow).await;
    until(&mut client, "turn_ended").await;

    swap(&mut client, &id, "codex").await;
    turn(&mut client, &id, "go on").await;
    let sent = to_codex(&dir);
    let (record, _) = handed(&sent[0]);
    assert!(quotes(record, "The audit runs in the background."));
    assert!(!record.contains("The auth module is fine."), "{record}");
}

/// Agents a thread cannot change to, each refused in words that say why.
/// The thread goes on where it is, in the same process.
#[tokio::test]
async fn testkit_refused_for_what_the_agent_is() {
    let server = Server::start();
    let dir = ready(&server, "text.jsonl");
    let mut client = server.client().await;
    let id = open(&mut client, &dir).await;
    turn(&mut client, &id, "one").await;
    on_chat(&mut client, &id, CLAUDE).await;

    refused(&mut client, &id, "claude", "on Claude Code already").await;
    // Enabled, but the conversation cannot go there.
    refused(&mut client, &id, "gemini", "only between claude and codex").await;
    refused(
        &mut client,
        &id,
        "opencode",
        "only between claude and codex",
    )
    .await;
    refused(&mut client, &id, "nope", "cannot change to 'nope'").await;
    refused(&mut client, &id, "", "cannot change to ''").await;
    configure(&server, "", false);
    refused(&mut client, &id, "codex", "'codex' is disabled").await;

    turn(&mut client, &id, "two").await;
    assert_eq!(to_claude(&dir), ["one", "two"]);
    assert_eq!(launches(&dir).len(), 1);
    assert!(!dir.join("fake-codex.log").exists());
    let kept = fs::read_to_string(server.home.join("backend-threads.json")).unwrap_or_default();
    assert!(!kept.contains(&id), "{kept}");

    // Turned on again it works, and asking for Codex twice is refused.
    configure(&server, "", true);
    swap(&mut client, &id, "codex").await;
    refused(&mut client, &id, "codex", "on Codex CLI already").await;
    turn(&mut client, &id, "three").await;
    refused(&mut client, &id, "codex", "on Codex CLI already").await;

    // No thread at all.
    let error = try_swap(&mut client, "s0-0", "codex").await.unwrap_err();
    assert!(error.contains("s0-0"), "{error}");
}

/// Codex reads the folder's own settings: it starts only where the user
/// trusts the folder, and a swap does not get round that.
#[tokio::test]
async fn testkit_refused_in_a_folder_that_is_not_trusted() {
    let server = Server::start();
    configure(&server, "", true);
    let dir = server.folder("app", "text.jsonl");
    many_turns(&dir);
    let mut client = server.client().await;
    let id = open(&mut client, &dir).await;
    // Neither empty nor with something said in it.
    refused(&mut client, &id, "codex", "trust the folder").await;
    turn(&mut client, &id, "one").await;
    on_chat(&mut client, &id, CLAUDE).await;
    refused(&mut client, &id, "codex", "trust the folder").await;
    turn(&mut client, &id, "two").await;
    assert_eq!(to_claude(&dir), ["one", "two"]);
    assert!(!dir.join("fake-codex.log").exists());
}

/// The next question or notice a window on the thread gets about trust.
async fn about_trust(client: &mut Client) -> Value {
    loop {
        let message = client.next().await.expect("connection closed");
        let said = message["piece"]["text"].as_str().unwrap_or_default();
        if message["type"] == "ui" && (message["piece"]["kind"] == "pick" || said.contains("trust"))
        {
            return message;
        }
    }
}

/// The refusal in a folder that is not trusted comes with the question
/// whether to trust it: an ordinary folder brings no other one. A no leaves
/// the thread on its agent; a yes changes it, with nothing more to do.
#[tokio::test]
async fn testkit_a_swap_asks_to_trust_the_folder() {
    let server = Server::start();
    configure(&server, "", true);
    let dir = server.folder("app", "text.jsonl");
    many_turns(&dir);
    let mut client = server.client().await;
    let id = open(&mut client, &dir).await;
    turn(&mut client, &id, "one").await;
    on_chat(&mut client, &id, CLAUDE).await;
    for (answer, says) in [(1, "until you trust it"), (0, "takes over the thread")] {
        refused(&mut client, &id, "codex", "trust the folder").await;
        let pick = about_trust(&mut client).await;
        let title = pick["piece"]["title"].as_str().unwrap();
        assert!(title.contains("app") && title.contains("Codex"), "{pick}");
        // An Enter meant for something else trusts nothing.
        assert_eq!(pick["piece"]["options"][1]["current"], true, "{pick}");
        let reply = json!({"type":"ui.reply","ui_id":pick["ui_id"],"value":answer});
        client.request(reply).await.unwrap();
        // A yes also brings the thread's own notice of the change.
        let (mut said, mut changed) = (false, answer == 1);
        while !(said && changed) {
            let message = client.next().await.expect("connection closed");
            let text = message["piece"]["text"].as_str().unwrap_or_default();
            said |= message["type"] == "ui" && text.contains(says);
            changed |= message["event"]["kind"] == "notice";
        }
    }
    turn(&mut client, &id, "two").await;
    on_chat(&mut client, &id, CODEX).await;
    assert_eq!(to_claude(&dir), ["one"]);
}

/// One yes answers for the folder: the other thread that waited for it
/// changes too, and its own question, still in its window, takes an answer.
#[tokio::test]
async fn testkit_one_yes_changes_every_thread_that_waits_for_the_folder() {
    let server = Server::start();
    configure(&server, "", true);
    let dir = server.folder("app", "text.jsonl");
    many_turns(&dir);
    let (mut a, mut b) = (server.client().await, server.client().await);
    let (on_a, on_b) = (open(&mut a, &dir).await, open(&mut b, &dir).await);
    refused(&mut a, &on_a, "codex", "trust the folder").await;
    refused(&mut b, &on_b, "codex", "trust the folder").await;
    let (first, second) = (about_trust(&mut a).await, about_trust(&mut b).await);
    let yes = |pick: &Value| json!({"type":"ui.reply","ui_id":pick["ui_id"],"value":0});
    a.request(yes(&first)).await.unwrap();
    // Each thread's own notice of its change.
    until(&mut a, "notice").await;
    until(&mut b, "notice").await;
    b.request(yes(&second)).await.unwrap();
}

/// The folder's ordinary question, about its Claude settings, leaves a
/// change of agent that waits: a no keeps its question, a yes finishes it.
#[tokio::test]
async fn testkit_the_folders_own_question_does_not_void_a_change() {
    for answer in [1, 0] {
        let server = Server::start();
        configure(&server, "", true);
        let dir = server.folder("app", "text.jsonl");
        fs::create_dir_all(dir.join(".claude")).unwrap();
        fs::write(dir.join(".claude/settings.json"), r#"{"hooks":{}}"#).unwrap();
        many_turns(&dir);
        let mut client = server.client().await;
        let id = open(&mut client, &dir).await;
        refused(&mut client, &id, "codex", "trust the folder").await;
        let change = about_trust(&mut client).await;
        let loaded = client
            .request(json!({"type":"ui.load","cwd":dir}))
            .await
            .unwrap();
        let ordinary = (loaded["pieces"].as_array().unwrap().iter())
            .find(|p| p["piece"]["kind"] == "pick")
            .unwrap_or_else(|| panic!("not asked: {loaded}"));
        let reply =
            |ui: &Value, value| json!({"type":"ui.reply","ui_id":ui["ui_id"],"value":value});
        client.request(reply(ordinary, answer)).await.unwrap();
        if answer == 1 {
            client.request(reply(&change, 0)).await.unwrap();
        }
        until(&mut client, "notice").await;
    }
}

/// A thread on an agent that is neither Claude nor Codex stays on it.
#[tokio::test]
async fn testkit_refused_for_a_thread_on_another_agent() {
    let server = Server::start();
    let dir = ready(&server, "text.jsonl");
    configure(&server, "default_backend = \"gemini\"", true);
    let mut client = server.client().await;
    let id = open(&mut client, &dir).await;
    for to in ["claude", "codex"] {
        refused(&mut client, &id, to, "a thread on 'gemini' cannot change").await;
    }
}

/// The permission mode goes along where both agents have it. Any other is
/// `default` from then on: not what config.toml says, which allows more
/// here, and approvals that were off are not off again on the way back.
#[tokio::test]
async fn testkit_only_a_mode_both_agents_have_goes_along() {
    for (mode, carried, sandbox) in [
        ("plan", "plan", "read-only"),
        ("acceptEdits", "acceptEdits", "workspace-write"),
        ("default", "default", "read-only"),
        ("auto", "default", "read-only"),
        ("bypassPermissions", "default", "read-only"),
    ] {
        let server = Server::start();
        let dir = ready(&server, "text.jsonl");
        configure(&server, "permission_mode = \"acceptEdits\"", true);
        let mut server = server;
        server.restart();
        let mut client = server.client().await;
        let id = open(&mut client, &dir).await;
        command(&mut client, &id, &dir, "mode", mode).await;
        when(&mut client, &id, mode, |s| s["mode"] == mode).await;
        turn(&mut client, &id, "one").await;
        assert_eq!(record(&mut client, &id).await["mode"], mode);

        let events = swap(&mut client, &id, "codex").await;
        let status = (events.iter().rev())
            .find(|m| m["event"]["kind"] == "status")
            .unwrap();
        assert_eq!(status["event"]["mode"], carried, "{mode}");
        turn(&mut client, &id, "two").await;
        assert_eq!(on_chat(&mut client, &id, CODEX).await["mode"], carried);
        let start = &asked(&dir, "thread/start")[0];
        assert_eq!(start["sandbox"], sandbox, "{mode}");
        assert_eq!(start["approvalPolicy"], "on-request", "{mode}");

        swap(&mut client, &id, "claude").await;
        turn(&mut client, &id, "three").await;
        assert_eq!(on_chat(&mut client, &id, CLAUDE).await["mode"], carried);
        let launched = launches(&dir).pop().unwrap();
        // Said to Claude, too: without it, its own settings would decide.
        assert_eq!(flag(&launched, "--permission-mode"), Some(carried));
        assert!(!launched.iter().any(|a| a.contains("dangerously")));
    }
}

/// Approvals turned off on Codex are on again on Claude, and stay on when
/// the thread returns to Codex.
#[tokio::test]
async fn testkit_bypass_on_codex_does_not_go_along_either() {
    let server = Server::start();
    let dir = ready(&server, "text.jsonl");
    let mut client = server.client().await;
    let id = open(&mut client, &dir).await;
    turn(&mut client, &id, "one").await;
    swap(&mut client, &id, "codex").await;
    command(&mut client, &id, &dir, "mode", "bypassPermissions").await;
    when(&mut client, &id, "bypass", |s| {
        s["mode"] == "bypassPermissions"
    })
    .await;
    turn(&mut client, &id, "two").await;
    assert_eq!(
        asked(&dir, "thread/start")[0]["sandbox"],
        "danger-full-access"
    );
    for (to, chat) in [("claude", CLAUDE), ("codex", CODEX)] {
        swap(&mut client, &id, to).await;
        turn(&mut client, &id, "more").await;
        assert_eq!(on_chat(&mut client, &id, chat).await["mode"], "default");
    }
    let launched = launches(&dir).pop().unwrap();
    assert_eq!(flag(&launched, "--permission-mode"), Some("default"));
    assert_eq!(asked(&dir, "thread/resume")[0]["sandbox"], "read-only");
}

/// "Don't ask again" for this session ends with the agent it was said to:
/// after a swap and back, each agent asks again.
#[tokio::test]
async fn testkit_session_rules_do_not_go_along() {
    let server = Server::start();
    let dir = ready(&server, "approval_always.jsonl");
    let mut client = server.client().await;
    let id = open(&mut client, &dir).await;
    let always = json!({"decision":"always"});
    let allow = json!({"decision":"allow"});

    // Claude asks for two commands that one rule covers.
    send(&mut client, &id, "test it").await;
    let events = until(&mut client, "approval_needed").await;
    approve(&mut client, &id, events.last().unwrap(), always.clone()).await;
    let rest = until(&mut client, "turn_ended").await;
    assert_eq!(asks(&rest), 0);

    // Codex asks for its command once.
    swap(&mut client, &id, "codex").await;
    send(&mut client, &id, "approve").await;
    let events = until(&mut client, "approval_needed").await;
    assert!(
        events.last().unwrap()["event"]["always"].is_string(),
        "{events:?}"
    );
    approve(&mut client, &id, events.last().unwrap(), always).await;
    until(&mut client, "turn_ended").await;
    assert_eq!(asks(&turn(&mut client, &id, "approve").await), 0);

    // Claude again: both of its commands are asked about.
    swap(&mut client, &id, "claude").await;
    send(&mut client, &id, "test it again").await;
    for _ in 0..2 {
        let events = until(&mut client, "approval_needed").await;
        approve(&mut client, &id, events.last().unwrap(), allow.clone()).await;
    }
    until(&mut client, "turn_ended").await;

    // And Codex again.
    swap(&mut client, &id, "codex").await;
    send(&mut client, &id, "approve").await;
    let events = until(&mut client, "approval_needed").await;
    approve(&mut client, &id, events.last().unwrap(), allow).await;
    until(&mut client, "turn_ended").await;
}

/// How many approvals `events` ask for.
fn asks(events: &[Value]) -> usize {
    (events.iter())
        .filter(|m| m["event"]["kind"] == "approval_needed")
        .count()
}

/// A rule the user keeps for the folder is not the session's: it holds
/// after the swaps as before.
#[tokio::test]
async fn testkit_a_rule_for_the_folder_stays() {
    let server = Server::start();
    let dir = ready(&server, "approval_always.jsonl");
    let mut client = server.client().await;
    let id = open(&mut client, &dir).await;
    send(&mut client, &id, "test it").await;
    let events = until(&mut client, "approval_needed").await;
    let folder = json!({"decision":"always","scope":"folder"});
    approve(&mut client, &id, events.last().unwrap(), folder).await;
    until(&mut client, "turn_ended").await;
    swap(&mut client, &id, "codex").await;
    turn(&mut client, &id, "two").await;
    swap(&mut client, &id, "claude").await;
    assert_eq!(asks(&turn(&mut client, &id, "test it again").await), 0);
}

/// Model and effort belong to the agent: the new one starts with what a new
/// thread on it gets. What the thread cost so far stays, and goes on.
#[tokio::test]
async fn testkit_model_and_effort_are_reset_and_the_cost_stays() {
    let mut server = Server::start();
    let dir = ready(&server, "text.jsonl");
    configure(&server, "model = \"haiku\"", true);
    server.restart();
    let mut client = server.client().await;
    let id = open(&mut client, &dir).await;
    command(&mut client, &id, &dir, "model", "opus high").await;
    when(&mut client, &id, "high", |s| s["effort"] == "high").await;
    let cost =
        |events: &[Value]| (events.last().unwrap()["event"]["cost_usd"].as_f64()).expect("a cost");
    let one = cost(&turn(&mut client, &id, "one").await);
    assert!(one > 0.0);
    let launched = launches(&dir).pop().unwrap();
    assert_eq!(flag(&launched, "--model"), Some("opus"));
    assert_eq!(flag(&launched, "--effort"), Some("high"));

    swap(&mut client, &id, "codex").await;
    let now = record(&mut client, &id).await;
    assert_eq!(now["effort"], Value::Null);
    assert_ne!(now["model"], "opus");
    // Codex tells no cost of its own.
    let two = cost(&turn(&mut client, &id, "two").await);
    assert!((two - one).abs() < 1e-9, "{one} became {two}");
    let start = &asked(&dir, "thread/start")[0];
    assert_eq!(start["model"], Value::Null, "{start}");
    assert!(!to_codex(&dir).is_empty() && !start.to_string().contains("high"));

    swap(&mut client, &id, "claude").await;
    let three = cost(&turn(&mut client, &id, "three").await);
    assert!((three - 2.0 * one).abs() < 1e-9, "{one} became {three}");
    let launched = launches(&dir).pop().unwrap();
    assert_eq!(flag(&launched, "--model"), Some("haiku"));
    assert_eq!(flag(&launched, "--effort"), None);
}

/// Two windows on the thread: both see the swap one asked for and all that
/// follows, in the same order, and either can go on. A refusal is told only
/// to the one that asked.
#[tokio::test]
async fn testkit_two_windows_see_the_same() {
    let server = Server::start();
    let dir = ready(&server, "text.jsonl");
    let mut a = server.client().await;
    let mut b = server.client().await;
    let id = open(&mut a, &dir).await;
    attach(&mut b, &id).await;
    let mut seen = [Vec::new(), Vec::new()];
    send(&mut a, &id, "one").await;
    for (client, seen) in [&mut a, &mut b].into_iter().zip(&mut seen) {
        seen.extend(until(client, "turn_ended").await);
    }
    try_swap(&mut a, &id, "nope").await.unwrap_err();
    try_swap(&mut b, &id, "codex").await.unwrap();
    for (client, seen) in [&mut a, &mut b].into_iter().zip(&mut seen) {
        let events = until(client, "notice").await;
        assert!(notice(&events).contains("Codex"), "{events:?}");
        seen.extend(events);
    }
    assert_eq!(record(&mut a, &id).await["attached_clients"], 2);

    // One asks, the other answers.
    send(&mut a, &id, "approve").await;
    for (client, seen) in [&mut a, &mut b].into_iter().zip(&mut seen) {
        seen.extend(until(client, "approval_needed").await);
    }
    let approval = seen[1].last().unwrap().clone();
    approve(&mut b, &id, &approval, json!({"decision":"allow"})).await;
    for (client, seen) in [&mut a, &mut b].into_iter().zip(&mut seen) {
        seen.extend(until(client, "turn_ended").await);
    }
    try_swap(&mut a, &id, "claude").await.unwrap();
    send(&mut b, &id, "two").await;
    for (client, seen) in [&mut a, &mut b].into_iter().zip(&mut seen) {
        seen.extend(until(client, "turn_ended").await);
    }
    assert_eq!(seen[0], seen[1]);
    assert_eq!(
        texts(seen[0].iter().map(|m| &m["event"])),
        history(&server, &id).await
    );
}

/// Both windows ask at once: the thread changes once, and the other is told
/// that it is on that agent already.
#[tokio::test]
async fn testkit_two_windows_that_swap_at_once_swap_once() {
    let server = Server::start();
    let dir = ready(&server, "text.jsonl");
    let mut a = server.client().await;
    let mut b = server.client().await;
    let id = open(&mut a, &dir).await;
    attach(&mut b, &id).await;
    turn(&mut a, &id, "one").await;
    for (to, name) in [
        ("codex", "Codex CLI"),
        ("claude", "Claude Code"),
        ("codex", "Codex CLI"),
    ] {
        let (one, other) = tokio::join!(try_swap(&mut a, &id, to), try_swap(&mut b, &id, to));
        let error = match (one, other) {
            (Ok(()), Err(e)) | (Err(e), Ok(())) => e,
            both => panic!("to {to}: {both:?}"),
        };
        assert!(error.contains(&format!("on {name} already")), "{error}");
    }
    turn(&mut a, &id, "two").await;
    let sent = to_codex(&dir);
    assert_eq!(sent.len(), 1);
    assert_eq!(handed(&sent[0]).1, "two");
}

/// One window sends while the other swaps. Whichever comes first, the
/// message goes to one agent, once, and is in the thread once; and nobody
/// misses it later.
#[tokio::test]
async fn testkit_a_message_that_meets_a_swap_is_sent_once() {
    let server = Server::start();
    let dir = ready(&server, "text.jsonl");
    let mut a = server.client().await;
    let mut b = server.client().await;
    let id = open(&mut a, &dir).await;
    attach(&mut b, &id).await;
    turn(&mut a, &id, "start").await;
    let mut on = "claude";
    for n in 0..8 {
        let other = if on == "claude" { "codex" } else { "claude" };
        let text = format!("message {n}.");
        let ((), swapped) = tokio::join!(send(&mut a, &id, &text), try_swap(&mut b, &id, other));
        match swapped {
            Ok(()) => on = other,
            Err(e) => assert!(
                e.contains("turn is running") || e.contains("meanwhile"),
                "{e}"
            ),
        }
        until(&mut a, "turn_ended").await;
        let own = |sent: Vec<String>| {
            (sent.iter())
                .filter(|s| **s == text || s.ends_with(&format!("\n\n{text}")))
                .count()
        };
        assert_eq!(own(to_codex(&dir)) + own(to_claude(&dir)), 1, "{text}");
        let shown = history(&server, &id).await;
        assert_eq!(shown.iter().filter(|t| **t == text).count(), 1);
        assert_eq!(shown.len(), 2 * (n + 2), "{shown:?}");
    }
}

/// A message of about 8,000 characters that shows whether all of it is
/// there.
fn long(n: usize) -> String {
    format!("begin-{n:02} {} end-{n:02}", "é".repeat(8_000))
}

/// The long messages in `record`, each of them whole.
fn whole(record: &str) -> Vec<usize> {
    let there: Vec<usize> = (1..=99)
        .filter(|n| record.contains(&format!("> begin-{n:02} ")))
        .collect();
    for n in &there {
        assert!(quotes(record, &long(*n)), "message {n} is cut");
    }
    let at: Vec<_> = (there.iter())
        .map(|n| record.find(&format!("> begin-{n:02} ")))
        .collect();
    assert!(at.is_sorted(), "out of order: {there:?}");
    there
}

/// The number before `what` in `text`.
fn number(text: &str, what: &str) -> usize {
    let before = (text.split(what).next()).filter(|b| b.len() < text.len());
    let before = before.unwrap_or_else(|| panic!("no '{what}'"));
    before.rsplit(' ').next().unwrap().parse().unwrap()
}

/// A thread too long to hand over whole: the agent gets the first message
/// and the latest turns, in order, and a line for the gap; the user is told
/// how much was left out, and still has all of it in the window. The same
/// cap holds for what an agent missed.
#[tokio::test]
async fn testkit_a_long_thread_is_handed_over_under_the_cap() {
    let server = Server::start();
    let dir = ready(&server, "text.jsonl");
    let mut client = server.client().await;
    let id = open(&mut client, &dir).await;
    let mut said = Vec::new();
    for n in 1..=12 {
        turn(&mut client, &id, &long(n)).await;
        said.extend([long(n), "pong".into()]);
    }
    let events = swap(&mut client, &id, "codex").await;
    let told = notice(&events).to_string();
    // The new message is the user's own: it is not cut, nor counted.
    let new = format!("now this {}", "x".repeat(70_000));
    turn(&mut client, &id, &new).await;
    said.extend([new.clone(), format!("Codex echo: {new}")]);

    let sent = to_codex(&dir);
    let (record, message) = handed(&sent[0]);
    assert!(message == new, "the new message was changed");
    let size = sent[0].chars().count() - new.chars().count();
    assert!((CAP - 10_000..=CAP).contains(&size), "{size} characters");
    let there = whole(record);
    let gap = 12 - there.len();
    assert!(gap > 0 && there[0] == 1, "{there:?}");
    assert_eq!(there[1..], (gap + 2..=12).collect::<Vec<_>>());
    // The first turn is there without its answer, so it counts too.
    assert_eq!(number(record, " older turns."), gap + 1);
    assert_eq!(number(&told, " older turns"), gap + 1, "{told}");

    // The way back, with more missed than fits.
    for n in 13..=20 {
        turn(&mut client, &id, &long(n)).await;
        said.extend([long(n), format!("Codex echo: {}", long(n))]);
    }
    let events = swap(&mut client, &id, "claude").await;
    assert!(notice(&events).contains("Left out"), "{}", notice(&events));
    turn(&mut client, &id, "back").await;
    said.extend(["back".into(), "pong".into()]);
    let sent = to_claude(&dir);
    let last = sent.last().unwrap();
    let (record, message) = handed(last);
    assert_eq!(message, "back");
    assert!(last.chars().count() - "back".len() <= CAP);
    let there = whole(record);
    // Only what it missed, and of that the latest: no first message.
    assert!(!there.is_empty() && there[0] > 13, "{there:?}");
    assert_eq!(there, (there[0]..=20).collect::<Vec<_>>());
    assert!(record.contains("[H7 left out "), "no gap shown");
    assert!(history(&server, &id).await == said, "the history changed");
}

/// One message alone is longer than the cap: its start and its end go
/// across, cut between characters, and the user is told.
#[tokio::test]
async fn testkit_one_huge_message_keeps_its_start_and_end() {
    let server = Server::start();
    let dir = ready(&server, "text.jsonl");
    let mut client = server.client().await;
    let id = open(&mut client, &dir).await;
    let huge = format!("begin {} end", "🦀é".repeat(50_000));
    turn(&mut client, &id, &huge).await;
    let events = swap(&mut client, &id, "codex").await;
    let told = notice(&events);
    assert!(told.contains("too long to send whole"), "{told}");
    turn(&mut client, &id, "two").await;
    let sent = to_codex(&dir);
    let (record, message) = handed(&sent[0]);
    assert_eq!(message, "two");
    assert!(sent[0].chars().count() - "two".len() <= CAP);
    assert!(record.contains("> begin 🦀é") && record.contains(" end\n"));
    let cut = number(record, " characters of this message.");
    let kept = record.matches(['🦀', 'é']).count();
    // The words at either end are kept, so all that is gone is crabs.
    assert_eq!(kept + cut, 100_000);
    assert!(quotes(record, "pong"));
    assert!(
        history(&server, &id).await[0] == huge,
        "the history changed"
    );

    // An answer as long fills what room there is: up to the cap, no more.
    turn(&mut client, &id, &huge).await;
    swap(&mut client, &id, "claude").await;
    turn(&mut client, &id, "three").await;
    let sent = to_claude(&dir);
    let (record, _) = handed(&sent[1]);
    assert!(record.contains("> Codex echo: begin 🦀é"));
    let size = sent[1].chars().count() - "three".len();
    // But for the room kept for the lines that say what is left out.
    assert!((CAP - 300..=CAP).contains(&size), "{size} characters");
}
