//! A thread that changed its agent in place, when something goes wrong: the
//! server stops or is killed at each stage of the swap, the new agent does
//! not start or dies, the disk is full, and the thread sleeps or is closed
//! in between. Each time it must come back as the thread it was, and the
//! next message must reach the right agent with what that agent lacks.
//!
//! `testkit-swap` (see `hotswap_hub.rs`) is the way in, so only a testkit
//! build has these tests, and the names start with `testkit_` for CI.

#![cfg(feature = "testkit")]
#![allow(clippy::expect_used, clippy::unwrap_used)]

mod support;

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use support::chaos::{home_is_sound, temps};
use support::{Client, Server, project_key};

/// The chat the fake Claude starts first in a folder.
const FIRST: &str = "fake-claude-chat";
/// The chats the fake Codex starts first and second.
const CODEX: &str = "fake-codex-thread";
const CODEX_2: &str = "fake-codex-thread-2";

const HELD: &str = "backend-threads.json";
const CLOSED: &str = "closed-threads.json";

/// What the notice of a turn cut short by the server's end starts with.
const CUT_SHORT: &str = "H7's server stopped while this thread was working";

/// How a server ends.
#[derive(Debug, Clone, Copy, PartialEq)]
enum How {
    /// As `h7 stop` does it: the server saves by itself.
    Stop,
    /// As a crash does it. Only what is on disk by then counts, so a test
    /// first waits for that.
    Kill,
}

const BOTH: [How; 2] = [How::Stop, How::Kill];

/// How far a thread got.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Stage {
    /// On Codex now, which was not sent anything yet.
    Swapped,
    /// Codex has the handoff, and its turn runs.
    FirstTurn,
    /// Codex answered.
    Settled,
    /// On Claude again, which was not sent anything yet.
    Back,
    /// Claude has what it missed, and its turn runs.
    BackFirstTurn,
    /// Claude answered.
    BackSettled,
}

/// A server with one thread on it, called "Mine", pinned, in `acceptEdits`
/// mode, on which Claude has answered "one".
struct Thread {
    server: Server,
    dir: PathBuf,
    client: Client,
    id: String,
    /// What the user and the agents said in it so far.
    said: Vec<String>,
}

impl Thread {
    async fn start() -> Thread {
        Thread::start_with(&[]).await
    }

    async fn start_with(env: &[(&str, &str)]) -> Thread {
        Thread::on(Server::start_with(env)).await
    }

    async fn on(server: Server) -> Thread {
        let path = server.home.join("config.toml");
        let claude = fs::read_to_string(&path).unwrap();
        let program = claude.trim_start_matches("claude =").trim();
        let codex = format!("{claude}[backends.codex]\nenabled = true\nprogram = {program}\n");
        fs::write(path, codex).unwrap();
        let dir = server.trusted_folder("app", "text.jsonl");
        fs::write(dir.join("fake-claude.no-store"), "").unwrap();
        // Any number of turns, and each chat with an id of its own.
        let script = dir.join("fake-claude.jsonl");
        let turn = fs::read_to_string(&script).unwrap();
        fs::write(&script, format!("{}\n", turn.trim_end()).repeat(5)).unwrap();
        fs::write(
            dir.join("fake-claude.control.json"),
            json!({"chat_ids":true}).to_string(),
        )
        .unwrap();
        // Claude's own file of the chat, which the fake does not write here. It
        // has less than what was said, so a test sees which one was read.
        let project = server.claude_dir().join("projects").join(project_key(&dir));
        fs::create_dir_all(&project).unwrap();
        let line = json!({"type":"user","cwd":dir,"sessionId":FIRST,
                          "message":{"role":"user","content":"Claude's file"}});
        fs::write(project.join(format!("{FIRST}.jsonl")), format!("{line}\n")).unwrap();
        // As `/rename` and `/pin` keep it.
        let extras = json!({FIRST: {"name":"Mine","pinned":true}});
        fs::write(server.home.join("chats.json"), extras.to_string()).unwrap();

        let mut client = server.client().await;
        let opened = client
            .request(json!({"type":"session.open","cwd":dir}))
            .await
            .unwrap();
        let id: String = opened["session"]["session_id"].as_str().unwrap().into();
        client
            .request(json!({"type":"session.set_mode","session_id":id,"mode":"acceptEdits"}))
            .await
            .unwrap();
        let mut thread = Thread {
            server,
            dir,
            client,
            id,
            said: Vec::new(),
        };
        thread.turn("one", "pong").await;
        thread.on_chat(FIRST).await;
        thread
    }

    /// Takes the thread from its start to `stage`.
    async fn reach(&mut self, stage: Stage) {
        self.swap("codex").await.unwrap();
        match stage {
            Stage::Swapped => return,
            Stage::FirstTurn => {
                self.send("approve").await.unwrap();
                self.client.events_until("approval_needed").await;
                self.note(&["approve", "Waiting for approval"]);
                return;
            }
            _ => self.turn("two", "Codex echo: two").await,
        }
        self.on_chat(CODEX).await;
        if stage == Stage::Settled {
            return;
        }
        // The chat's first process ended with the swap: the next one reads
        // the script again.
        if stage == Stage::BackFirstTurn {
            let fixtures =
                Path::new(env!("CARGO_MANIFEST_DIR")).join("../h7-claude/tests/fixtures");
            let script = self.dir.join("fake-claude.jsonl");
            fs::rename(&script, self.dir.join("script")).unwrap();
            fs::copy(fixtures.join("approval_allow.jsonl"), script).unwrap();
        }
        self.swap("claude").await.unwrap();
        match stage {
            Stage::BackFirstTurn => {
                self.send("three").await.unwrap();
                self.client.events_until("approval_needed").await;
                self.note(&["three"]);
                fs::rename(self.dir.join("script"), self.dir.join("fake-claude.jsonl")).unwrap();
            }
            Stage::BackSettled => {
                self.turn("three", "pong").await;
                self.on_chat(FIRST).await;
            }
            _ => {}
        }
    }

    fn note(&mut self, texts: &[&str]) {
        self.said.extend(texts.iter().map(|t| t.to_string()));
    }

    async fn send(&mut self, text: &str) -> Result<Value, Value> {
        self.client
            .request(json!({"type":"session.send","session_id":self.id,"text":text}))
            .await
    }

    /// Sends `text`, which the agent answers with `answer`.
    async fn turn(&mut self, text: &str, answer: &str) {
        self.send(text).await.unwrap();
        let end = self.end_of(text).await;
        assert_eq!(end["kind"], "turn_ended", "{end}");
        assert_ne!(end["is_error"], true, "{end}");
        self.note(&[text, answer]);
    }

    /// The event that ends the turn of message `text`: not one of a turn or
    /// a process before it.
    async fn end_of(&mut self, text: &str) -> Value {
        let mut sent = false;
        loop {
            let message = self.client.next().await.expect("connection closed");
            let event = &message["event"];
            match event["kind"].as_str() {
                Some("user") => sent |= event["text"] == text,
                Some("ended" | "turn_ended") if sent => return event.clone(),
                _ => {}
            }
        }
    }

    async fn swap(&mut self, to: &str) -> Result<Value, Value> {
        self.client
            .request(
                json!({"type":"command.run","cwd":"","session_id":self.id,"name":"testkit-swap",
                       "args":to}),
            )
            .await
    }

    /// The thread's record, the only one there is.
    async fn info(&mut self) -> Value {
        let all = self
            .client
            .request(json!({"type":"sessions.list"}))
            .await
            .unwrap();
        let all = all["sessions"].as_array().unwrap();
        assert_eq!(all.len(), 1, "{all:?}");
        assert_eq!(all[0]["session_id"], self.id.as_str(), "{all:?}");
        all[0].clone()
    }

    /// The thread's record, once `done` holds for it.
    async fn info_when(&mut self, what: &str, done: impl Fn(&Value) -> bool) -> Value {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let now = self.info().await;
            if done(&now) {
                return now;
            }
            assert!(Instant::now() < deadline, "{what}: {now}");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    async fn on_chat(&mut self, chat: &str) {
        self.info_when(&format!("not on {chat}"), |now| now["chat_id"] == chat)
            .await;
    }

    /// Opens `target` in a new window, which becomes the client. The
    /// thread's id and its transcript.
    async fn open(&mut self, target: Value) -> (String, Vec<Value>) {
        self.client = self.server.client().await;
        let mut request = json!({"type":"session.open","cwd":self.dir});
        (request.as_object_mut().unwrap()).extend(target.as_object().unwrap().clone());
        let opened = self.client.request(request).await.unwrap();
        let id = opened["session"]["session_id"].as_str().unwrap().into();
        (id, opened["transcript"].as_array().unwrap().clone())
    }

    /// Any chat id the thread ever had opens it, with all that was said.
    async fn found_by(&mut self, chat: &str) {
        let (id, transcript) = self.open(json!({"chat_id":chat})).await;
        assert_eq!(id, self.id, "opened by {chat}");
        assert_eq!(texts(&transcript), self.said, "opened by {chat}");
    }

    /// Opens the thread until it has all that was said.
    async fn has_all(&mut self) {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let (_, transcript) = self.open(json!({"session_id":self.id})).await;
            if texts(&transcript) == self.said {
                return;
            }
            assert!(
                Instant::now() < deadline,
                "not all is there: {transcript:?}"
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    /// Waits until the disk has all that was said, in a record for which
    /// `done` holds.
    fn saved(&self, done: impl Fn(&Value) -> bool) {
        wait(
            || {
                let held = threads(&self.server.home, HELD);
                (held.iter()).any(|t| t["id"] == self.id.as_str() && self.is_whole(t) && done(t))
            },
            || read(&self.server.home, HELD),
        );
    }

    /// The snapshot that `record` names has all that was said.
    fn is_whole(&self, record: &Value) -> bool {
        let file = record["transcript_file"].as_str().unwrap_or_default();
        let events: Vec<Value> =
            serde_json::from_str(&read(&self.server.home, file)).unwrap_or_default();
        texts(&events) == self.said
    }

    /// Ends the server and starts it again.
    async fn restart(&mut self, how: How) {
        self.end(how).await;
        self.server.restart();
        self.client = self.server.client().await;
    }

    async fn end(&mut self, how: How) {
        match how {
            How::Stop => {
                self.client
                    .request(json!({"type":"server.stop"}))
                    .await
                    .unwrap();
                self.server.wait_exit();
                home_is_sound(&self.server.home);
            }
            How::Kill => self.server.kill(),
        }
    }

    /// It is the thread it was: its name, its pin, its mode and its chat.
    async fn is_itself(&mut self, chat: &str) {
        let now = self.info().await;
        assert_eq!(
            json!([now["name"], now["pinned"], now["mode"], now["chat_id"]]),
            json!(["Mine", true, "acceptEdits", chat]),
            "{now}"
        );
    }

    /// `text` reaches Codex in chat `chat`, with the handoff of `handed`
    /// before it (none: as it is), and Codex answers.
    async fn reaches_codex(&mut self, text: &str, chat: &str, handed: Option<Handed<'_>>) {
        let before = (self.to_codex().len(), self.to_claude().len());
        self.turn(text, &format!("Codex echo: {text}")).await;
        let codex = self.to_codex();
        assert_eq!(
            (codex.len(), self.to_claude().len()),
            (before.0 + 1, before.1)
        );
        let (sent, on) = codex.last().unwrap();
        assert_eq!(on, chat);
        check(sent, text, handed);
        self.on_chat(chat).await;
    }

    /// The same for Claude, whose process resumed `chat`.
    async fn reaches_claude(&mut self, text: &str, chat: &str, handed: Option<Handed<'_>>) {
        let before = (self.to_codex().len(), self.to_claude().len());
        self.turn(text, "pong").await;
        let claude = self.to_claude();
        assert_eq!(
            (self.to_codex().len(), claude.len()),
            (before.0, before.1 + 1)
        );
        let (sent, resumed) = claude.last().unwrap();
        assert_eq!(resumed.as_deref(), Some(chat));
        check(sent, text, handed);
        self.on_chat(chat).await;
    }

    fn log(&self, agent: &str) -> Vec<Value> {
        read(&self.dir, &format!("fake-{agent}.log"))
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect()
    }

    /// Each message Codex was sent, whole, and the chat it was sent in.
    fn to_codex(&self) -> Vec<(String, String)> {
        let text = |v: &Value| v.as_str().unwrap().to_string();
        (self.log("codex").iter())
            .filter(|l| l["method"] == "turn/start")
            .map(|l| {
                let params = &l["params"];
                (text(&params["input"][0]["text"]), text(&params["threadId"]))
            })
            .collect()
    }

    /// Each message Claude was sent, whole, and the chat its process
    /// resumed.
    fn to_claude(&self) -> Vec<(String, Option<String>)> {
        let mut resumed = None;
        let mut sent = Vec::new();
        for line in self.log("claude") {
            if let Some(args) = line.as_array() {
                // Not those of a one-off call, such as the one for a title.
                if args.iter().any(|a| a == "--input-format") {
                    resumed = (args.windows(2))
                        .find(|w| w[0] == "--resume")
                        .map(|w| w[1].as_str().unwrap().to_string());
                }
            } else if line["type"] == "user" {
                let content = &line["message"]["content"];
                let text = content.as_str().map(String::from);
                sent.push((text.unwrap_or_else(|| content.to_string()), resumed.clone()));
            }
        }
        sent
    }

    /// The rows of the chat list in the thread's folder.
    async fn rows(&mut self) -> Vec<Value> {
        let listed = self
            .client
            .request(json!({"type":"chats.list","cwd":self.dir,"scope":"here"}))
            .await
            .unwrap();
        listed["chats"].as_array().unwrap().clone()
    }

    fn codex_control(&self, control: Value) {
        fs::write(
            self.dir.join("fake-codex.control.json"),
            control.to_string(),
        )
        .unwrap();
    }

    /// Sends `text`, which no agent answers: its process ends, or its turn
    /// fails. The thread has the message all the same.
    async fn fails(&mut self, text: &str) {
        self.send(text).await.unwrap();
        let end = self.end_of(text).await;
        assert!(end["kind"] == "ended" || end["is_error"] == true, "{end}");
        self.note(&[text]);
    }

    /// Leaves the thread, and waits until it sleeps.
    async fn asleep(&mut self) {
        self.client
            .request(json!({"type":"session.detach","session_id":self.id}))
            .await
            .unwrap();
        self.info_when("it does not sleep", |now| now["dormant"] == true)
            .await;
    }
}

/// Messages a handoff must have, and messages it must not have.
type Handed<'a> = (&'a [&'a str], &'a [&'a str]);

fn check(sent: &str, text: &str, handed: Option<Handed<'_>>) {
    let Some((has, lacks)) = handed else {
        assert_eq!(sent, text);
        return;
    };
    assert!(sent.starts_with("<h7-handoff>\n"), "{sent}");
    let (record, message) = sent.split_once("</h7-handoff>\n\n").unwrap();
    assert_eq!(message, text);
    for said in has {
        assert_eq!(record.matches(&format!("> {said}\n")).count(), 1, "{sent}");
    }
    for said in lacks {
        assert!(!record.contains(&format!("> {said}\n")), "{said}: {sent}");
    }
}

/// The user's and the agents' texts among `events`.
fn texts(events: &[Value]) -> Vec<String> {
    (events.iter())
        .filter(|e| e["kind"] == "user" || e["kind"] == "text")
        .map(|e| e["text"].as_str().unwrap().to_string())
        .collect()
}

/// How often `events` say that a turn was cut short.
fn cut_short(events: &[Value]) -> usize {
    let told = |e: &&Value| (e["text"].as_str()).is_some_and(|t| t.starts_with(CUT_SHORT));
    events.iter().filter(told).count()
}

fn read(dir: &Path, file: &str) -> String {
    fs::read_to_string(dir.join(file)).unwrap_or_default()
}

/// The threads that list `file` of the home has.
fn threads(home: &Path, file: &str) -> Vec<Value> {
    let list: Value = serde_json::from_str(&read(home, file)).unwrap_or_default();
    list["threads"].as_array().cloned().unwrap_or_default()
}

fn wait(mut done: impl FnMut() -> bool, now: impl Fn() -> String) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !done() {
        assert!(Instant::now() < deadline, "not so in time: {}", now());
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn pending(record: &Value) -> &Value {
    &record["swap"]["pending"]["backend"]
}

/// The server ends at `stage`, both ways.
async fn ends_at(stage: Stage) {
    for how in BOTH {
        eprintln!("{stage:?}, {how:?}");
        let mut thread = Thread::start().await;
        thread.reach(stage).await;
        let in_turn = matches!(stage, Stage::FirstTurn | Stage::BackFirstTurn);
        // The chat its record names: the last one that worked.
        let (chat, to) = match stage {
            Stage::Swapped | Stage::FirstTurn => (FIRST, json!("codex")),
            Stage::Settled => (CODEX, Value::Null),
            Stage::Back | Stage::BackFirstTurn => (CODEX, json!("claude")),
            Stage::BackSettled => (FIRST, Value::Null),
        };
        if how == How::Kill {
            thread.saved(|t| {
                t["chat_id"] == chat && *pending(t) == to && (t["interrupted"] == true) == in_turn
            });
        }
        thread.restart(how).await;

        thread.is_itself(chat).await;
        assert_eq!(thread.info().await["dormant"], true);
        // The first chat finds it, whichever agent it is on.
        let (id, transcript) = thread.open(json!({"chat_id":FIRST})).await;
        assert_eq!(id, thread.id);
        assert_eq!(texts(&transcript), thread.said);
        assert_eq!(cut_short(&transcript), usize::from(in_turn));
        // Its process is gone, so nobody can answer it.
        assert!(!transcript.iter().any(|e| e["kind"] == "approval_needed"));
        if stage != Stage::Swapped {
            thread.found_by(CODEX).await;
        }
        let rows = thread.rows().await;
        let listed: Vec<&Value> = rows.iter().map(|row| &row["id"]).collect();
        assert_eq!(listed, [chat]);

        let codex = matches!(stage, Stage::Swapped | Stage::FirstTurn | Stage::Settled);
        // Both name the agent that gets the next message.
        let on = if codex { json!("codex") } else { Value::Null };
        assert_eq!(rows[0]["backend"]["id"], on, "{rows:?}");
        assert_eq!(thread.info().await["backend"]["id"], on);
        let now = match stage {
            Stage::Swapped => {
                let handed: Handed = (&["one", "pong"], &[]);
                thread.reaches_codex("next", CODEX, Some(handed)).await;
                CODEX
            }
            // The chat of the turn that was cut short is given up.
            Stage::FirstTurn => {
                let handed: Handed = (&["one", "pong", "approve", "Waiting for approval"], &[]);
                thread.reaches_codex("next", CODEX_2, Some(handed)).await;
                CODEX_2
            }
            Stage::Settled => {
                thread.reaches_codex("next", CODEX, None).await;
                CODEX
            }
            Stage::Back => {
                let handed: Handed = (&["two", "Codex echo: two"], &["one", "pong"]);
                thread.reaches_claude("next", FIRST, Some(handed)).await;
                FIRST
            }
            Stage::BackFirstTurn => {
                let handed: Handed = (&["two", "Codex echo: two", "three"], &["one", "pong"]);
                thread.reaches_claude("next", FIRST, Some(handed)).await;
                FIRST
            }
            Stage::BackSettled => {
                thread.reaches_claude("next", FIRST, None).await;
                FIRST
            }
        };
        // The handoff goes once.
        match codex {
            true => thread.reaches_codex("last", now, None).await,
            false => thread.reaches_claude("last", now, None).await,
        }
        thread.is_itself(now).await;
        thread.found_by(FIRST).await;
        thread.found_by(CODEX).await;
    }
}

#[tokio::test]
async fn testkit_the_server_ends_right_after_a_swap() {
    ends_at(Stage::Swapped).await;
}

#[tokio::test]
async fn testkit_the_server_ends_in_the_first_turn_of_the_new_agent() {
    ends_at(Stage::FirstTurn).await;
}

#[tokio::test]
async fn testkit_the_server_ends_after_the_first_turn_of_the_new_agent() {
    ends_at(Stage::Settled).await;
}

#[tokio::test]
async fn testkit_the_server_ends_right_after_a_swap_back() {
    ends_at(Stage::Back).await;
}

#[tokio::test]
async fn testkit_the_server_ends_in_the_first_turn_after_a_swap_back() {
    ends_at(Stage::BackFirstTurn).await;
}

#[tokio::test]
async fn testkit_the_server_ends_after_a_swap_back_settled() {
    ends_at(Stage::BackSettled).await;
}

/// Killed at whatever moment comes: the thread is on the one agent or the
/// other, never on neither, and the next message works on either.
#[tokio::test]
async fn testkit_a_kill_with_the_swap_perhaps_not_saved_leaves_a_working_thread() {
    let mut thread = Thread::start().await;
    // So that its record is there at all.
    let home = thread.server.home.clone();
    wait(
        || (threads(&home, "threads.json").iter()).any(|t| t["chat_id"] == FIRST),
        || read(&home, "threads.json"),
    );
    thread.swap("codex").await.unwrap();
    thread.server.kill();
    let swapped = threads(&home, HELD).len() == 1;
    thread.server.restart();
    thread.client = thread.server.client().await;
    assert_eq!(thread.info().await["chat_id"], FIRST);
    let (id, transcript) = thread.open(json!({"chat_id":FIRST})).await;
    assert_eq!(id, thread.id);
    thread.said = texts(&transcript);
    if swapped {
        assert_eq!(thread.said, ["one", "pong"]);
        let handed: Handed = (&["one", "pong"], &[]);
        thread.reaches_codex("next", CODEX, Some(handed)).await;
    } else {
        thread.reaches_claude("next", FIRST, None).await;
    }
}

/// The server dies between the two lists it writes after a swap: the one
/// has the thread on its new agent, the other still as it was. It is one
/// thread, and it is swapped.
#[tokio::test]
async fn testkit_a_kill_between_the_two_lists_leaves_one_thread() {
    let env = [("H7_CHAOS", "kept.rename=pause")];
    let server = Server::start_with(&env);
    let home = server.home.clone();
    // Lets each write of `threads.json` go on, until it finds one that
    // comes after a swap was written to the other list.
    let gate = std::thread::spawn(move || {
        let reached = home.join("chaos.kept.rename.reached");
        let go = home.join("chaos.kept.rename.go");
        let step = || std::thread::sleep(Duration::from_millis(1));
        let deadline = Instant::now() + Duration::from_secs(60);
        loop {
            while !reached.exists() {
                assert!(Instant::now() < deadline, "no swap was written");
                step();
            }
            if threads(&home, HELD).iter().any(|t| *pending(t) == "codex") {
                return;
            }
            fs::remove_file(&reached).unwrap();
            fs::write(&go, "").unwrap();
            // The new list, whole beside the old one, takes its place: then
            // the gate is closed again for the next write.
            while (temps(&home).iter()).any(|t| t.starts_with("threads.json.")) {
                assert!(Instant::now() < deadline, "the write does not go on");
                step();
            }
            fs::remove_file(&go).unwrap();
        }
    });
    let mut thread = Thread::on(server).await;
    let home = thread.server.home.clone();
    wait(
        || (threads(&home, "threads.json").iter()).any(|t| t["chat_id"] == FIRST),
        || read(&home, "threads.json"),
    );
    let swap = json!({"id":900,"type":"command.run","cwd":"","session_id":thread.id,
                      "name":"testkit-swap","args":"codex"});
    // Its answer may wait for the save.
    thread.client.send_line(&format!("{swap}\n")).await;
    tokio::task::spawn_blocking(move || gate.join().unwrap())
        .await
        .unwrap();
    thread.server.kill();
    let plain = threads(&home, "threads.json");
    assert_eq!(plain[0]["id"], thread.id.as_str(), "{plain:?}");
    thread.server.clear_env();
    thread.server.restart();
    thread.client = thread.server.client().await;
    thread.is_itself(FIRST).await;
    thread.found_by(FIRST).await;
    let handed: Handed = (&["one", "pong"], &[]);
    thread.reaches_codex("next", CODEX, Some(handed)).await;
    thread.is_itself(CODEX).await;
}

/// Ways in which Codex does not get as far as its first answer.
fn codex_failures() -> [(&'static str, Value); 4] {
    [
        ("refuses", json!({"fail_start":"no thread for you"})),
        ("exits before", json!({"exit_before_start":true})),
        ("exits after", json!({"exit_after_start":true})),
        ("dies in the turn", json!({})),
    ]
}

/// Codex does not start, or dies on its first turn, twice. The thread stays
/// with its chat, and once Codex works the next message has the handoff,
/// with the messages that got no answer. With and without a restart.
#[tokio::test]
async fn testkit_a_codex_that_does_not_start_gets_the_handoff_later() {
    for (why, control) in codex_failures() {
        for between in [None, Some(How::Stop), Some(How::Kill)] {
            eprintln!("{why}, {between:?}");
            let mut thread = Thread::start().await;
            thread.swap("codex").await.unwrap();
            thread.codex_control(control.clone());
            let two = if control == json!({}) { "die" } else { "two" };
            thread.fails(two).await;
            thread.is_itself(FIRST).await;
            if let Some(how) = between {
                if how == How::Kill {
                    thread.saved(|t| *pending(t) == "codex" && t["interrupted"].is_null());
                }
                thread.restart(how).await;
                thread.is_itself(FIRST).await;
                thread.found_by(FIRST).await;
            }
            // It fails again: nothing is lost or said twice.
            thread.fails(two).await;
            thread.codex_control(json!({}));
            thread.turn("three", "Codex echo: three").await;
            let (sent, chat) = thread.to_codex().pop().unwrap();
            let handed: Handed = (&["one", "pong"], &[]);
            check(&sent, "three", Some(handed));
            // Both are there, or one with the other counted: H7 folds the
            // same message sent again right after a refusal.
            let said = sent.matches(&format!("> {two}\n")).count();
            let folded = "[H7 left out 1 earlier attempt to send this message.]";
            let counted = sent.matches(folded).count();
            assert!(said >= 1 && said + counted == 2, "{sent}");
            thread.on_chat(&chat).await;
            thread.is_itself(&chat).await;
            thread.found_by(FIRST).await;
            thread.reaches_codex("four", &chat, None).await;
            assert_eq!(thread.to_claude().len(), 1);
        }
    }
}

/// The program is gone: the message is refused, so the thread does not have
/// it, and the swap waits for the program to be back.
#[tokio::test]
async fn testkit_a_codex_that_cannot_be_run_refuses_the_message() {
    let mut thread = Thread::start().await;
    let config = thread.server.home.join("config.toml");
    let good = fs::read_to_string(&config).unwrap();
    let (claude, _) = good.split_once("[backends.codex]").unwrap();
    // Taken away after the swap, which looks at what is configured.
    let program = thread.server.temp.path().join("codex-program.exe");
    let server = Path::new(env!("CARGO_BIN_EXE_h7-server"));
    let suffix = std::env::consts::EXE_SUFFIX;
    let fake = server.with_file_name(format!("fake-claude{suffix}"));
    fs::copy(fake, &program).unwrap();
    let away = program.with_file_name("away.exe");
    let quoted = program.to_string_lossy().replace('\\', "\\\\");
    fs::write(
        &config,
        format!("{claude}[backends.codex]\nenabled = true\nprogram = \"{quoted}\"\n"),
    )
    .unwrap();
    thread.swap("codex").await.unwrap();
    fs::rename(&program, &away).unwrap();
    let refused = thread.send("two").await.unwrap_err();
    assert!(
        refused["message"].as_str().unwrap().contains("Codex"),
        "{refused}"
    );
    thread.is_itself(FIRST).await;
    thread.restart(How::Stop).await;
    thread.is_itself(FIRST).await;
    thread.found_by(FIRST).await;
    assert!(thread.send("two").await.is_err());
    fs::rename(&away, &program).unwrap();
    let handed: Handed = (&["one", "pong"], &["two"]);
    thread.reaches_codex("three", CODEX, Some(handed)).await;
    thread.found_by(FIRST).await;
}

/// Codex never answers, so the user goes back to Claude, over a restart:
/// Claude resumes its chat, and hears what it missed.
#[tokio::test]
async fn testkit_going_back_from_a_codex_that_never_answered() {
    for how in BOTH {
        let mut thread = Thread::start().await;
        thread.codex_control(json!({"fail_start":"no"}));
        thread.swap("codex").await.unwrap();
        thread.fails("two").await;
        thread.swap("claude").await.unwrap();
        if how == How::Kill {
            thread.saved(|t| *pending(t) == "claude" && t["chat_id"] == FIRST);
        }
        thread.restart(how).await;
        thread.is_itself(FIRST).await;
        thread.found_by(FIRST).await;
        let handed: Handed = (&["two"], &["one", "pong"]);
        thread.reaches_claude("three", FIRST, Some(handed)).await;
        thread.reaches_claude("four", FIRST, None).await;
    }
}

/// Codex cannot reopen the chat it had here. Once is not enough to give the
/// chat up; twice is, and then a new one gets the whole conversation, also
/// when the server ends before it does.
#[tokio::test]
async fn testkit_a_codex_chat_that_cannot_be_reopened() {
    for how in BOTH {
        for times in [1, 2] {
            eprintln!("{how:?}, {times}");
            let mut thread = Thread::start().await;
            thread.reach(Stage::BackSettled).await;
            thread.swap("codex").await.unwrap();
            thread.codex_control(json!({"fail_resume":"no such thread"}));
            for _ in 0..times {
                thread.fails("lost").await;
            }
            if how == How::Kill {
                thread.saved(|t| *pending(t) == "codex" && t["interrupted"].is_null());
                // The chat that was given up is no longer one to go back to.
                let given_up = |t: &Value| !t["swap"]["earlier"].to_string().contains(CODEX);
                thread.saved(|t| given_up(t) == (times == 2));
            }
            thread.restart(how).await;
            thread.is_itself(FIRST).await;
            thread.found_by(CODEX).await;
            thread.codex_control(json!({}));
            thread.turn("next", "Codex echo: next").await;
            let (sent, chat) = thread.to_codex().pop().unwrap();
            assert_eq!(sent.matches("> lost\n").count(), times, "{sent}");
            match times {
                1 => {
                    assert_eq!(chat, CODEX);
                    check(&sent, "next", Some((&["three"], &["one", "two"])));
                }
                _ => {
                    assert_eq!(chat, CODEX_2);
                    check(&sent, "next", Some((&["one", "two", "three"], &[])));
                }
            }
            thread.on_chat(&chat).await;
            thread.found_by(CODEX).await;
            thread.found_by(FIRST).await;
        }
    }
}

/// Claude, back on the thread, dies or hits its limit on the first turn:
/// it resumes its own chat again, and hears again what it missed.
#[tokio::test]
async fn testkit_a_claude_that_fails_after_a_swap_back_gets_it_again() {
    for dies in [true, false] {
        for how in BOTH {
            eprintln!("dies: {dies}, {how:?}");
            let mut thread = Thread::start().await;
            thread.reach(Stage::Back).await;
            let chaos = thread.dir.join("fake-claude.chaos.json");
            let control = json!({"chat_ids":true, "limit_turns":1, "limit_message":"Limit"});
            if dies {
                fs::write(&chaos, json!({"exit_after_lines":1}).to_string()).unwrap();
            } else {
                fs::write(
                    thread.dir.join("fake-claude.control.json"),
                    control.to_string(),
                )
                .unwrap();
            }
            thread.fails("lost").await;
            if dies {
                fs::remove_file(&chaos).unwrap();
            } else {
                thread.note(&["Limit"]);
            }
            thread.is_itself(CODEX).await;
            if how == How::Kill {
                thread.saved(|t| *pending(t) == "claude" && t["interrupted"].is_null());
            }
            thread.restart(how).await;
            thread.is_itself(CODEX).await;
            thread.found_by(FIRST).await;
            let handed: Handed = (&["two", "Codex echo: two", "lost"], &["one", "pong"]);
            thread.reaches_claude("next", FIRST, Some(handed)).await;
            thread.reaches_claude("last", FIRST, None).await;
            thread.is_itself(FIRST).await;
        }
    }
}

/// The new agent's chat takes the thread's name only once its record is
/// saved. If that fails, or the move itself, the name shows all the same,
/// and is there after a restart, there and back.
#[tokio::test]
async fn testkit_a_settled_swap_that_cannot_be_saved_keeps_the_name() {
    for point in ["hub.settled", "hub.move_chat"] {
        for how in BOTH {
            eprintln!("{point}, {how:?}");
            let mut thread = Thread::start_with(&[("H7_CHAOS", &format!("{point}=enospc"))]).await;
            thread.reach(Stage::Settled).await;
            thread.is_itself(CODEX).await;
            let extras = read(&thread.server.home, "chats.json");
            assert!(!extras.contains(CODEX), "the fault was not there: {extras}");
            // It goes on, and back, with the name where it was.
            thread.reaches_codex("more", CODEX, None).await;
            thread.is_itself(CODEX).await;
            if how == How::Kill {
                thread.saved(|t| t["chat_id"] == CODEX && t["interrupted"].is_null());
            }
            thread.end(how).await;
            thread.server.clear_env();
            thread.server.restart();
            thread.client = thread.server.client().await;
            thread.is_itself(CODEX).await;
            thread.found_by(FIRST).await;
            let extras: Value =
                serde_json::from_str(&read(&thread.server.home, "chats.json")).unwrap();
            assert_eq!(extras[CODEX]["name"], "Mine", "{extras}");
            thread.swap("claude").await.unwrap();
            let handed: Handed = (&["two", "more"], &["one"]);
            thread.reaches_claude("back", FIRST, Some(handed)).await;
            thread.is_itself(FIRST).await;
        }
    }
}

/// The swap itself fails: nothing changed, over a restart too, and it works
/// the next time.
#[tokio::test]
async fn testkit_a_swap_that_fails_leaves_the_thread_on_its_agent() {
    let mut thread = Thread::start_with(&[("H7_CHAOS", "hub.carry_mode=enospc")]).await;
    let refused = thread.swap("codex").await.unwrap_err();
    assert_eq!(refused["code"], "internal", "{refused}");
    thread.is_itself(FIRST).await;
    // By the process that ran, which has the whole conversation.
    thread.turn("two", "pong").await;
    let (sent, resumed) = thread.to_claude().pop().unwrap();
    assert_eq!((sent.as_str(), resumed), ("two", None));
    assert!(thread.to_codex().is_empty());
    thread.end(How::Stop).await;
    assert!(threads(&thread.server.home, HELD).is_empty());
    thread.server.clear_env();
    thread.server.restart();
    thread.client = thread.server.client().await;
    thread.is_itself(FIRST).await;
    // It is Claude's thread as ever: what is shown is what Claude's file has.
    let (id, transcript) = thread.open(json!({"chat_id":FIRST})).await;
    assert_eq!(id, thread.id);
    assert_eq!(texts(&transcript), ["Claude's file"]);
    thread.said = texts(&transcript);
    thread.swap("codex").await.unwrap();
    let handed: Handed = (&["Claude's file"], &[]);
    thread.reaches_codex("three", CODEX, Some(handed)).await;
    thread.is_itself(CODEX).await;
}

/// The disk is full from the swap on, for some saves: once it has room, the
/// next save has all of it.
#[tokio::test]
async fn testkit_a_disk_full_for_a_while_loses_nothing_of_a_swap() {
    // The first write is the start's own.
    let mut thread = Thread::start_with(&[("H7_CHAOS", "kept.write=enospc:2-12")]).await;
    thread.reach(Stage::Settled).await;
    thread.is_itself(CODEX).await;
    // Every change is one more try.
    let deadline = Instant::now() + Duration::from_secs(10);
    while !threads(&thread.server.home, HELD)
        .iter()
        .any(|t| t["chat_id"] == CODEX && t["mode"] == "acceptEdits")
    {
        assert!(Instant::now() < deadline, "it is never saved");
        for mode in ["plan", "acceptEdits"] {
            thread
                .client
                .request(json!({"type":"session.set_mode","session_id":thread.id,"mode":mode}))
                .await
                .unwrap();
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    // It failed until then, and the same error is said once.
    let log = read(&thread.server.home, "server.log");
    assert_eq!(log.matches("cannot keep the threads").count(), 1, "{log}");
    thread.saved(|t| t["chat_id"] == CODEX && t["mode"] == "acceptEdits");
    thread.server.kill();
    thread.server.clear_env();
    thread.server.restart();
    thread.client = thread.server.client().await;
    thread.is_itself(CODEX).await;
    thread.found_by(FIRST).await;
    thread.reaches_codex("next", CODEX, None).await;
}

/// The list of swapped threads cannot be written from some moment on, and
/// then the server is killed: the thread is as the last save has it, on an
/// agent and a chat that work.
#[tokio::test]
async fn testkit_a_kill_with_unsaved_changes_goes_back_to_the_last_save() {
    // Nothing of the swap was saved: it is on Claude, as if never swapped.
    let mut thread = Thread::start().await;
    let home = thread.server.home.clone();
    wait(
        || (threads(&home, "threads.json").iter()).any(|t| t["chat_id"] == FIRST),
        || read(&home, "threads.json"),
    );
    let blocked = Blocked::at(&home);
    thread.reach(Stage::Settled).await;
    thread.server.kill();
    blocked.clear();
    thread.server.restart();
    thread.client = thread.server.client().await;
    thread.is_itself(FIRST).await;
    let (id, transcript) = thread.open(json!({"chat_id":FIRST})).await;
    assert_eq!(id, thread.id);
    thread.said = texts(&transcript);
    assert_eq!(thread.said, ["Claude's file"]);
    thread.reaches_claude("next", FIRST, None).await;

    // The swap was saved, but not that it settled: Codex gets the handoff
    // once more, in a new chat.
    let mut thread = Thread::start().await;
    let home = thread.server.home.clone();
    thread.swap("codex").await.unwrap();
    thread.saved(|t| *pending(t) == "codex");
    let blocked = Blocked::at(&home);
    let before = thread.said.clone();
    thread.turn("two", "Codex echo: two").await;
    thread.on_chat(CODEX).await;
    // It could not be saved, and so its name did not move, but shows.
    thread.is_itself(CODEX).await;
    wait(
        || read(&home, "server.log").contains("its name and pin move at the next start"),
        || read(&home, "server.log"),
    );
    thread.server.kill();
    blocked.clear();
    thread.server.restart();
    thread.client = thread.server.client().await;
    thread.is_itself(FIRST).await;
    // What was said since is lost, and nothing else.
    thread.said = before;
    thread.found_by(FIRST).await;
    let handed: Handed = (&["one", "pong"], &["two"]);
    thread.reaches_codex("next", CODEX_2, Some(handed)).await;
    thread.is_itself(CODEX_2).await;
}

/// Saves fail and work again before the server stops: the stop has all.
#[tokio::test]
async fn testkit_a_stop_after_failed_saves_keeps_the_swap() {
    let mut thread = Thread::start().await;
    let blocked = Blocked::at(&thread.server.home);
    thread.reach(Stage::Settled).await;
    blocked.clear();
    thread.restart(How::Stop).await;
    thread.is_itself(CODEX).await;
    thread.found_by(FIRST).await;
    thread.reaches_codex("next", CODEX, None).await;
}

/// A folder in the place of the list of swapped threads: every save fails
/// from now on, from whatever thread of the server it comes.
struct Blocked {
    path: PathBuf,
    before: String,
}

impl Blocked {
    fn at(home: &Path) -> Blocked {
        let path = home.join(HELD);
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut before = String::new();
        // A save still under way may write the list once more.
        loop {
            before = fs::read_to_string(&path).unwrap_or(before);
            let _ = fs::remove_file(&path);
            if fs::create_dir(&path).is_ok() {
                return Blocked { path, before };
            }
            assert!(Instant::now() < deadline, "the list stays a file");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// The list is there again, as it was.
    fn clear(self) {
        fs::remove_dir(&self.path).unwrap();
        if !self.before.is_empty() {
            fs::write(self.path, self.before).unwrap();
        }
    }
}

/// A swapped thread sleeps, on Codex: a message alone wakes it, or a window,
/// or a window of the next server.
#[tokio::test]
async fn testkit_a_thread_on_its_new_agent_sleeps_and_wakes() {
    for stage in [Stage::Swapped, Stage::Settled] {
        for between in [None, Some(How::Stop), Some(How::Kill)] {
            for window in [true, false] {
                eprintln!("{stage:?}, {between:?}, window: {window}");
                let mut thread = Thread::start_with(&[("H7_IDLE_TIMEOUT_MS", "200")]).await;
                thread.reach(stage).await;
                let settled = stage == Stage::Settled;
                let chat = if settled { CODEX } else { FIRST };
                thread.asleep().await;
                thread.is_itself(chat).await;
                if between == Some(How::Kill) {
                    thread.saved(|t| t["chat_id"] == chat && pending(t).is_null() == settled);
                }
                if let Some(how) = between {
                    thread.restart(how).await;
                    thread.is_itself(chat).await;
                }
                let handed: Option<Handed> = (!settled).then_some((&["one", "pong"], &[]));
                if window {
                    thread.found_by(FIRST).await;
                    thread.reaches_codex("next", CODEX, handed).await;
                } else {
                    thread.send("next").await.unwrap();
                    thread.note(&["next", "Codex echo: next"]);
                    thread.has_all().await;
                    let sent = thread.to_codex();
                    assert_eq!(sent.len(), 1 + usize::from(settled));
                    let (sent, on) = sent.last().unwrap();
                    assert_eq!(on, CODEX);
                    check(sent, "next", handed);
                    thread.on_chat(CODEX).await;
                }
                thread.asleep().await;
                thread.found_by(FIRST).await;
                thread.is_itself(CODEX).await;
            }
        }
    }
}

/// Closed at any stage, and opened again by the chat it had first, at once
/// or on the next server: it goes on where it was.
#[tokio::test]
async fn testkit_a_swapped_thread_is_closed_and_opened_again() {
    for stage in [
        Stage::Swapped,
        Stage::Settled,
        Stage::Back,
        Stage::BackSettled,
    ] {
        for between in [None, Some(How::Stop), Some(How::Kill)] {
            eprintln!("{stage:?}, {between:?}");
            let mut thread = Thread::start().await;
            thread.reach(stage).await;
            thread
                .client
                .request(json!({"type":"session.close","session_id":thread.id}))
                .await
                .unwrap();
            let chat = match stage {
                Stage::Swapped | Stage::BackSettled => FIRST,
                _ => CODEX,
            };
            let home = thread.server.home.clone();
            if between == Some(How::Kill) {
                wait(
                    || {
                        let closed = threads(&home, CLOSED);
                        closed.len() == 1
                            && thread.is_whole(&closed[0])
                            && threads(&home, HELD).is_empty()
                            && threads(&home, "threads.json").is_empty()
                    },
                    || read(&home, CLOSED),
                );
            }
            if let Some(how) = between {
                thread.restart(how).await;
            }
            let rows = thread.rows().await;
            assert_eq!(rows.len(), 1, "{rows:?}");
            assert_eq!(
                json!([rows[0]["id"], rows[0]["title"], rows[0]["pinned"]]),
                json!([chat, "Mine", true])
            );

            let (id, transcript) = thread.open(json!({"chat_id":FIRST})).await;
            assert_ne!(id, thread.id, "the windows were told that it ended");
            thread.id = id;
            assert_eq!(texts(&transcript), thread.said);
            thread.is_itself(chat).await;
            if stage != Stage::Swapped {
                thread.found_by(CODEX).await;
            }
            match stage {
                Stage::Swapped => {
                    let handed: Handed = (&["one", "pong"], &[]);
                    thread.reaches_codex("next", CODEX, Some(handed)).await;
                }
                Stage::Settled => thread.reaches_codex("next", CODEX, None).await,
                Stage::Back => {
                    let handed: Handed = (&["two", "Codex echo: two"], &["one", "pong"]);
                    thread.reaches_claude("next", FIRST, Some(handed)).await;
                }
                _ => thread.reaches_claude("next", FIRST, None).await,
            }
            // Held again, and no longer closed, on the next server too.
            thread.restart(How::Stop).await;
            assert!(threads(&home, CLOSED).is_empty());
            thread.found_by(FIRST).await;
            thread.found_by(CODEX).await;
        }
    }
}

/// The folder of a thread is gone when the server starts: the thread is not
/// held, but only H7 has what was said in it, so it stays listed as a closed
/// one, also over more starts, and opens again once the folder is back.
#[tokio::test]
async fn testkit_a_thread_whose_folder_is_gone_keeps_its_transcript() {
    let mut thread = Thread::start().await;
    thread.reach(Stage::BackSettled).await;
    let home = thread.server.home.clone();
    thread.end(How::Stop).await;
    let away = thread.dir.with_extension("away");
    fs::rename(&thread.dir, &away).unwrap();
    for _ in 0..2 {
        thread.server.restart();
        thread.client = thread.server.client().await;
        wait(
            || {
                let closed = threads(&home, CLOSED);
                threads(&home, HELD).is_empty() && closed.len() == 1 && thread.is_whole(&closed[0])
            },
            || format!("{} {}", read(&home, HELD), read(&home, CLOSED)),
        );
        thread.end(How::Stop).await;
        assert!(thread.is_whole(&threads(&home, CLOSED)[0]));
    }

    fs::rename(&away, &thread.dir).unwrap();
    thread.server.restart();
    let (id, transcript) = thread.open(json!({"chat_id":FIRST})).await;
    thread.id = id;
    assert_eq!(texts(&transcript), thread.said);
    thread.is_itself(FIRST).await;
}

/// The transcript of a closed thread is there but cannot be read now: it is
/// not opened without it, which would have the next save remove it.
#[tokio::test]
async fn testkit_a_closed_thread_whose_transcript_cannot_be_read_stays_closed() {
    let mut thread = Thread::start().await;
    thread.reach(Stage::BackSettled).await;
    let home = thread.server.home.clone();
    thread
        .client
        .request(json!({"type":"session.close","session_id":thread.id}))
        .await
        .unwrap();
    wait(
        || {
            let closed = threads(&home, CLOSED);
            closed.len() == 1 && thread.is_whole(&closed[0]) && threads(&home, HELD).is_empty()
        },
        || read(&home, CLOSED),
    );
    let record = threads(&home, CLOSED).remove(0);
    let file = home.join(record["transcript_file"].as_str().unwrap());
    // A folder in its place cannot be read on any system.
    let aside = home.join("aside");
    fs::rename(&file, &aside).unwrap();
    fs::create_dir(&file).unwrap();
    let refused = thread
        .client
        .request(json!({"type":"session.open","cwd":thread.dir,"chat_id":FIRST}))
        .await
        .unwrap_err();
    let why = refused["message"].as_str().unwrap();
    assert!(why.contains("cannot read the thread's transcript"), "{why}");
    fs::remove_dir(&file).unwrap();
    fs::rename(&aside, &file).unwrap();
    // Any save removes what no record names.
    thread.restart(How::Stop).await;
    assert_eq!(threads(&home, CLOSED), [record]);

    let (id, transcript) = thread.open(json!({"chat_id":FIRST})).await;
    thread.id = id;
    assert_eq!(texts(&transcript), thread.said);
    thread.is_itself(FIRST).await;
}

/// The last words of a turn are not in the transcript yet when its end is
/// known, and the thread is saved for the last time then: they are waited
/// for.
#[tokio::test]
async fn testkit_the_last_words_of_a_turn_are_saved_with_its_end() {
    for close in [false, true] {
        let mut thread = Thread::start_with(&[("H7_CHAOS", "hub.user=pause:3-3")]).await;
        thread.reach(Stage::Settled).await;
        let home = thread.server.home.clone();
        thread.send("three").await.unwrap();
        wait(
            || home.join("chaos.hub.user.reached").exists(),
            || "the third message was not sent".into(),
        );
        // The turn ends meanwhile, which only the session knows.
        tokio::time::sleep(Duration::from_millis(300)).await;
        let go = home.join("chaos.hub.user.go");
        let going = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(300));
            fs::write(go, b"").unwrap();
        });
        thread.note(&["three", "Codex echo: three"]);
        if close {
            let ended = json!({"type":"session.close","session_id":thread.id});
            thread.client.request(ended).await.unwrap();
        }
        thread.end(How::Stop).await;
        going.join().unwrap();
        let list = if close { CLOSED } else { HELD };
        let record = threads(&home, list).remove(0);
        assert!(thread.is_whole(&record), "closed: {close}: {record}");
        assert_ne!(record["interrupted"], true);
    }
}

/// A turn that settles a swap has ended, but its words are not in the
/// transcript yet: the thread is not told, nor kept, as settled before.
#[tokio::test]
async fn testkit_a_swap_settles_once_the_transcript_has_the_answer() {
    let mut thread = Thread::start_with(&[("H7_CHAOS", "hub.user=pause:2-2")]).await;
    thread.reach(Stage::Swapped).await;
    let home = thread.server.home.clone();
    thread.send("two").await.unwrap();
    wait(
        || home.join("chaos.hub.user.reached").exists(),
        || "the second message was not sent".into(),
    );
    tokio::time::sleep(Duration::from_millis(300)).await;
    // Has the server look at every thread that moved on.
    let mode = json!({"type":"session.set_mode","session_id":thread.id,"mode":"plan"});
    thread.client.request(mode).await.unwrap();
    assert_eq!(thread.info().await["chat_id"], FIRST);
    for record in threads(&home, HELD) {
        assert!(!pending(&record).is_null(), "{record}");
    }
    fs::write(home.join("chaos.hub.user.go"), b"").unwrap();
    thread.note(&["two", "Codex echo: two"]);
    thread.on_chat(CODEX).await;
    thread.saved(|record| pending(record).is_null());
    thread.restart(How::Kill).await;
    thread.found_by(CODEX).await;
}
