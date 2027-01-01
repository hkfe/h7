//! Send a message, see it recorded, reopen the store: the Codex fake's
//! `app-server` speaks JSON-RPC on stdio, its lines go through the real
//! `CodexParser` (via the contract's `Lines`), and a small adapter here
//! writes each finished event to the thread's hash-chained log in a
//! throwaway `H7_HOME`. The adapter leaves out live events (deltas), as the
//! 6B recorder will.
//!
//! Release layer only: every test is `#[ignore = "nightly"]`, and only the
//! release-checks job runs them (`cargo test -p h7-e2e -- --ignored`).
//!
//! The adapter is interim: it stands in for the 6B recorder, and this file
//! switches to the real `h7` binary with Plan 11b Task 12 (serve). Until
//! then the 6B rule "live events are never logged" is NOT covered here:
//! the adapter's own filter decides it, so no H7 code is under test for it.
//! What is covered: the real parser's events, the store's chain, its
//! reopen, and the child logs' addresses.
//!
//! Park and wake are not tested here: they are the kernel's contract, and
//! reopen-and-append is the store's. The recorded-head test checks only
//! that an append after a reopen continues the chain.
//!
//! No fault is injected into the store here (that is the store's own
//! contract): the "die" case kills the backend, not the store.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::Path;

use h7_backend_codex::CodexParser;
use h7_backend_contract::rpc::RpcId;
use h7_backend_contract::{BackendEvent, EventBody, Lines, StreamParser, TurnStatus, codes};
use h7_e2e::{Home, Proc, agent, fake_claude, thread};
use h7_kernel::{Address, LogEntry, MsgId};
use h7_store::StoreConfig;
use h7_store::frame::{self, ChainStart};
use h7_store::log::{LogOptions, LogStore, NewEntry};
use serde_json::{Map, Value, json};

/// The fake's echo of the message every scenario here sends.
const ECHO: &str = "Codex echo: hello e2e";

// ---------------------------------------------------------------------------
// The Codex side: requests H7 sends, and the fake read through the parser.
// ---------------------------------------------------------------------------

/// The JSON-RPC requests H7 sends to `codex app-server` (no `jsonrpc` key:
/// codex leaves it out). Test-local: the encoders belong to the 6B Codex
/// driver, which is not merged yet.
mod encode {
    use serde_json::{Value, json};

    pub fn initialize(id: i64) -> String {
        json!({"id": id, "method": "initialize", "params": {
            "clientInfo": {"name": "h7-e2e", "title": "H7 e2e", "version": "0.6.0"}
        }})
        .to_string()
    }

    pub fn thread_start(id: i64, cwd: &str) -> String {
        json!({"id": id, "method": "thread/start", "params": {
            "cwd": cwd, "approvalPolicy": "never", "sandbox": "read-only"
        }})
        .to_string()
    }

    pub fn turn_start(id: i64, thread: &str, text: &str) -> String {
        let input: Value = json!([{"type": "text", "text": text}]);
        json!({"id": id, "method": "turn/start", "params": {
            "threadId": thread, "input": input
        }})
        .to_string()
    }
}

/// How one turn ended, as the stream showed it.
#[derive(Debug, PartialEq, Eq)]
enum Ending {
    /// A `TurnEnded` arrived.
    Ended,
    /// stdout closed first: the process died mid-turn.
    Eof,
}

/// One running `fake-claude app-server` with its parser.
struct Codex {
    proc: Proc,
    parser: Lines<CodexParser>,
    next_id: i64,
    thread_id: String,
    /// Every event parsed so far, for the tests that look at the stream.
    seen: Vec<BackendEvent>,
}

impl Codex {
    /// Starts the fake in `chat`, then `initialize` and `thread/start`.
    async fn start(home: &Home, chat: &Path) -> Codex {
        let fake = fake_claude();
        let codex_home = home.path().join("codex");
        std::fs::create_dir_all(&codex_home).unwrap();
        let env = [home.env(), ("CODEX_HOME", codex_home.as_path())];
        let proc = Proc::spawn(&fake, ["app-server"], chat, &env).unwrap();
        let mut codex = Codex {
            proc,
            parser: Lines::new(CodexParser::new(None, 0)),
            next_id: 1,
            thread_id: String::new(),
            seen: Vec::new(),
        };
        let id = codex.id();
        codex
            .proc
            .write_line(&encode::initialize(id))
            .await
            .unwrap();
        let init = codex.until_response(id).await;
        assert!(init.is_ok(), "initialize failed: {init:?}");
        let id = codex.id();
        let cwd = chat.to_string_lossy().into_owned();
        codex
            .proc
            .write_line(&encode::thread_start(id, &cwd))
            .await
            .unwrap();
        let started = codex.until_response(id).await.expect("thread/start failed");
        codex.thread_id = started["thread"]["id"].as_str().unwrap().to_owned();
        assert_eq!(
            codex.parser.handler().thread_id(),
            Some(codex.thread_id.as_str()),
            "the parser learns its thread from the thread/start reply"
        );
        assert!(
            codex.seen.is_empty(),
            "no event before a turn: {:?}",
            codex.seen
        );
        codex
    }

    fn id(&mut self) -> i64 {
        let id = self.next_id;
        self.next_id += 1;
        id
    }

    /// Feeds one stdout line (and its newline) to the parser and writes
    /// back the replies the parser makes itself.
    async fn feed(&mut self, line: &str) -> Vec<BackendEvent> {
        let events = self.parser.feed(format!("{line}\n").as_bytes());
        for reply in self.parser.take_replies() {
            self.proc.write_line(&reply).await.unwrap();
        }
        self.seen.extend(events.iter().cloned());
        events
    }

    /// Reads lines until the reply to request `id`, which it gives.
    async fn until_response(&mut self, id: i64) -> Result<Value, String> {
        loop {
            let line = self.proc.next_line().await.unwrap().unwrap_or_else(|| {
                panic!("stdout ended before reply {id}: {}", self.proc.stderr())
            });
            self.feed(&line).await;
            for response in self.parser.take_responses() {
                if response.id == RpcId::Num(id) {
                    return response.result.map_err(|e| e.message);
                }
            }
        }
    }

    /// Sends a turn with `text` and gives every event up to its end (or to
    /// the end of stdout), in order.
    async fn turn(&mut self, text: &str) -> (Vec<BackendEvent>, Ending) {
        let id = self.id();
        let request = encode::turn_start(id, &self.thread_id, text);
        self.proc.write_line(&request).await.unwrap();
        let mut events = Vec::new();
        loop {
            let Some(line) = self.proc.next_line().await.unwrap() else {
                let rest = self.parser.finish();
                self.seen.extend(rest.iter().cloned());
                events.extend(rest);
                return (events, Ending::Eof);
            };
            let got = self.feed(&line).await;
            let ended = got
                .iter()
                .any(|e| e.agent.is_none() && matches!(e.body, EventBody::TurnEnded { .. }));
            events.extend(got);
            if ended {
                return (events, Ending::Ended);
            }
        }
    }
}

// ---------------------------------------------------------------------------
// The adapter: finished backend events as log entries.
// ---------------------------------------------------------------------------

/// Live events: shown while they stream, never logged (6B decision 4).
fn is_live(body: &EventBody) -> bool {
    matches!(
        body,
        EventBody::TextDelta { .. }
            | EventBody::ThinkingStarted
            | EventBody::ThinkingDelta { .. }
            | EventBody::ToolOutput { .. }
            | EventBody::ModelsOffered { .. }
    )
}

/// JSON with every object's keys sorted, whatever serde_json's map order
/// in this build (`preserve_order` may be on: see the root Cargo.toml).
fn sorted(value: &Value) -> Value {
    match value {
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            let mut out = Map::new();
            for key in keys {
                out.insert(key.clone(), sorted(&map[key]));
            }
            Value::Object(out)
        }
        Value::Array(items) => Value::Array(items.iter().map(sorted).collect()),
        other => other.clone(),
    }
}

/// The canonical JSON of an event body (its agent is the log it goes to).
fn canonical(body: &EventBody) -> String {
    sorted(&serde_json::to_value(body).unwrap()).to_string()
}

/// A stable kind per event: `backend.<serde tag>`.
fn kind_of(body: &EventBody) -> String {
    let value = serde_json::to_value(body).unwrap();
    format!("backend.{}", value["type"].as_str().unwrap())
}

/// The log an event goes to: the thread's for the main agent, else its
/// subagent's child log. Spawn and finish events carry the parent as their
/// agent, so they land in the parent's log.
fn log_of(thread: &Address, event: &BackendEvent) -> Address {
    match &event.agent {
        None => thread.clone(),
        Some(id) => agent(thread, id.as_str()).unwrap(),
    }
}

/// What the adapter wrote, per log, in order.
#[derive(Debug, Default)]
struct Recorded {
    /// (log, kind, payload) for every entry appended.
    entries: Vec<(Address, String, String)>,
}

impl Recorded {
    fn of(&self, log: &Address) -> Vec<(&str, &str)> {
        self.entries
            .iter()
            .filter(|(at, _, _)| at == log)
            .map(|(_, kind, payload)| (kind.as_str(), payload.as_str()))
            .collect()
    }
}

/// Appends each finished event of a turn caused by `cause`.
async fn record(
    store: &LogStore,
    thread: &Address,
    cause: MsgId,
    events: &[BackendEvent],
    out: &mut Recorded,
) {
    for event in events.iter().filter(|e| !is_live(&e.body)) {
        let log = log_of(thread, event);
        let (kind, payload) = (kind_of(&event.body), canonical(&event.body));
        let entry =
            NewEntry::new(log.clone(), kind.clone(), payload.clone().into_bytes()).caused_by(cause);
        let before = store.head(&log).await.unwrap().0;
        let at = store.append(&log, entry).await.unwrap();
        assert_eq!(at.seq, before + 1, "{kind} lands right after the head");
        out.entries.push((log, kind, payload));
    }
}

// ---------------------------------------------------------------------------
// The store side.
// ---------------------------------------------------------------------------

fn logs_dir(home: &Home) -> std::path::PathBuf {
    StoreConfig::new(home.path()).logs_dir()
}

async fn open(home: &Home) -> LogStore {
    let config = StoreConfig::new(home.path());
    let dir = config.logs_dir();
    let options = LogOptions::from(&config);
    // `open` may block up to 2 s for a just-dropped store's lock.
    tokio::task::spawn_blocking(move || LogStore::open(&dir, options))
        .await
        .unwrap()
        .unwrap()
}

/// Every entry of `log`'s file, read and verified straight from disk.
fn on_disk(home: &Home, store: &LogStore, log: &Address) -> Vec<LogEntry> {
    let path = store.path_for(log);
    assert!(path.starts_with(logs_dir(home)), "{}", path.display());
    let header = frame::read_header(&path).unwrap().expect("a log file");
    assert_eq!(header.address, log.to_string());
    let scan = frame::scan_file(
        &path,
        header.len,
        None,
        ChainStart::genesis(log),
        Some(0),
        usize::MAX,
    )
    .unwrap();
    assert!(!scan.torn, "{} has a torn tail", path.display());
    let len = std::fs::metadata(&path).unwrap().len();
    assert_eq!(scan.end, len, "bytes past the last whole frame");
    scan.entries.into_iter().map(|s| s.entry).collect()
}

/// Checks that the file holds exactly what the adapter appended to `log`,
/// as `actor`, caused by `cause`.
fn assert_holds(
    home: &Home,
    store: &LogStore,
    log: &Address,
    recorded: &Recorded,
    cause: Option<MsgId>,
) -> Vec<LogEntry> {
    let entries = on_disk(home, store, log);
    let want = recorded.of(log);
    assert_eq!(entries.len(), want.len(), "entries of {log}");
    for (n, (entry, (kind, payload))) in entries.iter().zip(&want).enumerate() {
        assert_eq!(entry.seq, n as u64 + 1);
        assert_eq!(&entry.actor, log, "actor of #{}", entry.seq);
        assert_eq!(entry.kind, *kind, "kind of #{}", entry.seq);
        assert_eq!(entry.payload.as_ref(), payload.as_bytes(), "#{}", entry.seq);
        if let Some(cause) = cause {
            assert_eq!(entry.cause, Some(cause), "cause of #{}", entry.seq);
        }
        let parsed: Value = serde_json::from_slice(&entry.payload).unwrap();
        assert_eq!(
            sorted(&parsed).to_string(),
            *payload,
            "payload is canonical"
        );
    }
    entries
}

/// Flushes, drops the store, reopens it and checks the head survived.
async fn reopen(home: &Home, store: LogStore, log: &Address) -> LogStore {
    store.flush_all().await.unwrap();
    let head = store.head(log).await.unwrap();
    assert_eq!(store.verify(log).await.unwrap(), head);
    assert_eq!(store.durable_head(log).await.unwrap(), head);
    drop(store);
    let store = open(home).await;
    assert_eq!(
        store.verify(log).await.unwrap(),
        head,
        "verify after reopen"
    );
    assert_eq!(store.head(log).await.unwrap(), head, "head after reopen");
    assert_eq!(store.torn_tails(), 0);
    assert_eq!(store.bad_logs(), 0);
    store
}

/// Starts the fake and records one turn of `text` on thread 1.
struct Run {
    home: Home,
    codex: Codex,
    store: LogStore,
    thread: Address,
    recorded: Recorded,
}

impl Run {
    async fn new(chat: &str) -> Run {
        let home = Home::new().unwrap();
        let folder = home.chat(chat).unwrap();
        let codex = Codex::start(&home, &folder).await;
        let store = open(&home).await;
        Run {
            home,
            codex,
            store,
            thread: thread(1).unwrap(),
            recorded: Recorded::default(),
        }
    }

    async fn turn(&mut self, text: &str) -> (MsgId, Vec<BackendEvent>, Ending) {
        let cause = MsgId::generate();
        let (events, ending) = self.codex.turn(text).await;
        record(
            &self.store,
            &self.thread,
            cause,
            &events,
            &mut self.recorded,
        )
        .await;
        (cause, events, ending)
    }
}

fn finished(events: &[BackendEvent]) -> usize {
    events.iter().filter(|e| !is_live(&e.body)).count()
}

// ---------------------------------------------------------------------------
// Scenarios.
// ---------------------------------------------------------------------------

/// One turn outcome: its chat, the message sent and how the turn ends.
/// The recorded-head test runs once per outcome.
struct Outcome {
    chat: &'static str,
    text: &'static str,
    status: TurnStatus,
    payload_status: &'static str,
}

const OUTCOMES: [Outcome; 2] = [
    Outcome {
        chat: "hello",
        text: "hello e2e",
        status: TurnStatus::Completed,
        payload_status: "completed",
    },
    Outcome {
        chat: "fail",
        text: "fail",
        status: TurnStatus::Failed,
        payload_status: "failed",
    },
];

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "nightly"]
async fn a_message_is_recorded_and_the_reopened_log_has_the_same_head() {
    for case in &OUTCOMES {
        let what = case.chat;
        let mut run = Run::new(case.chat).await;
        let (cause, events, ending) = run.turn(case.text).await;
        assert_eq!(ending, Ending::Ended, "{what}");
        let status = events
            .iter()
            .find_map(|e| match &e.body {
                EventBody::TurnEnded { status, .. } => Some(*status),
                _ => None,
            })
            .unwrap();
        assert_eq!(status, case.status, "{what}");

        let log = run.recorded.of(&run.thread);
        let kinds: Vec<&str> = log.iter().map(|(kind, _)| *kind).collect();
        assert_eq!(
            kinds.first(),
            Some(&"backend.turn_started"),
            "{what}: {kinds:?}"
        );
        assert_eq!(
            kinds.last(),
            Some(&"backend.turn_ended"),
            "{what}: {kinds:?}"
        );
        match case.status {
            TurnStatus::Completed => {
                assert!(
                    events
                        .iter()
                        .any(|e| matches!(&e.body, EventBody::TextDelta { .. })),
                    "the fake streams a delta: {events:?}"
                );
                let text = canonical(&EventBody::Text { text: ECHO.into() });
                assert!(
                    log.contains(&("backend.text", text.as_str())),
                    "the echo is recorded: {log:?}"
                );
            }
            _ => {
                let notice = log
                    .iter()
                    .find(|(kind, _)| *kind == "backend.notice")
                    .map(|(_, payload)| serde_json::from_str::<Value>(payload).unwrap())
                    .expect("the error is recorded");
                assert_eq!(notice["code"], json!(codes::BACKEND_ERROR));
                assert_eq!(notice["level"], json!("error"));
            }
        }

        // The thread goes on after the turn, whatever its outcome.
        let (_, more, ending) = run.turn("hello e2e").await;
        assert_eq!(ending, Ending::Ended, "{what}");
        let n = (finished(&events) + finished(&more)) as u64;
        let head = run.store.head(&run.thread).await.unwrap();
        assert_eq!(head.0, n, "{what}: one entry per finished event");

        let store = reopen(&run.home, run.store, &run.thread).await;
        let entries = assert_holds(&run.home, &store, &run.thread, &run.recorded, None);
        assert_eq!(entries.len() as u64, n, "{what}");
        let first_end = entries
            .iter()
            .find(|e| e.kind == "backend.turn_ended")
            .unwrap();
        assert_eq!(first_end.cause, Some(cause), "{what}");
        let payload: Value = serde_json::from_slice(&first_end.payload).unwrap();
        assert_eq!(payload["status"], json!(case.payload_status), "{what}");

        // An append after the reopen continues the hash chain.
        let next = NewEntry::new(run.thread.clone(), "backend.notice", b"{}".to_vec());
        let at = store.append(&run.thread, next).await.unwrap();
        assert_eq!(at.seq, head.0 + 1, "{what}");
        assert_eq!(store.verify(&run.thread).await.unwrap(), (at.seq, at.hash));
        store.flush(&run.thread).await.unwrap();
        run.recorded
            .entries
            .push((run.thread.clone(), "backend.notice".into(), "{}".into()));
        let entries = assert_holds(&run.home, &store, &run.thread, &run.recorded, None);
        assert_eq!(entries.last().unwrap().prev_hash, head.1, "{what}");

        // The fake is still fine after all that: it exits on end of input.
        let status = run.codex.proc.wait().await.unwrap();
        assert!(status.success(), "{what}: {}", run.codex.proc.stderr());
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "nightly"]
async fn subagent_events_go_to_child_logs_and_the_parent_keeps_start_and_end() {
    let mut run = Run::new("children").await;
    // `spawn` makes the fake run one collaboration agent on its own thread.
    let (_, events, ending) = run.turn("spawn").await;
    assert_eq!(ending, Ending::Ended);
    let children: Vec<_> = events
        .iter()
        .filter_map(|e| match &e.body {
            EventBody::SubagentSpawned { id, .. } => Some(id.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(children.len(), 1, "one agent is spawned: {events:?}");
    run.store.flush_all().await.unwrap();

    // Every entry lands in the thread's log or in the log of a subagent
    // the thread spawned: nothing goes to a log no spawn announced.
    let logs: Vec<Address> = std::iter::once(run.thread.clone())
        .chain(
            children
                .iter()
                .map(|id| agent(&run.thread, id.as_str()).unwrap()),
        )
        .collect();
    for (log, kind, _) in &run.recorded.entries {
        assert!(
            logs.contains(log),
            "{kind} went to {log}, which no spawn named"
        );
    }

    let parent = run.recorded.of(&run.thread);
    for id in &children {
        let child = agent(&run.thread, id.as_str()).unwrap();
        let about: Vec<&str> = parent
            .iter()
            .filter(|(_, payload)| {
                let v: Value = serde_json::from_str(payload).unwrap();
                v["id"] == json!(id.as_str())
            })
            .map(|(kind, _)| *kind)
            .collect();
        assert_eq!(
            about,
            ["backend.subagent_spawned", "backend.subagent_finished"],
            "the parent holds the start and the end of {id:?}, and nothing else"
        );
        let entries = assert_holds(&run.home, &run.store, &child, &run.recorded, None);
        let kinds: Vec<&str> = entries.iter().map(|e| e.kind.as_str()).collect();
        assert_eq!(
            kinds,
            ["backend.turn_started", "backend.text", "backend.turn_ended"],
            "the agent's own turn is in its own log"
        );
        let head = run.store.head(&child).await.unwrap();
        assert_eq!(run.store.verify(&child).await.unwrap(), head);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "nightly"]
async fn a_backend_that_dies_mid_turn_leaves_a_whole_log() {
    let mut run = Run::new("die").await;
    let (_, first, _) = run.turn("hello e2e").await;
    let (cause, events, ending) = run.turn("die").await;
    assert_eq!(ending, Ending::Eof, "the fake exits mid-turn: {events:?}");
    assert!(
        !events
            .iter()
            .any(|e| matches!(e.body, EventBody::TurnEnded { .. })),
        "{events:?}"
    );
    // The fake says why it went, on stderr, before it exits: `wait` returns
    // once it has exited and its stderr is read to the end.
    let status = run.codex.proc.wait().await.unwrap();
    assert!(!status.success());
    let stderr = run.codex.proc.stderr();
    assert!(stderr.contains("told to die"), "{stderr}");

    let n = (finished(&first) + finished(&events)) as u64;
    assert_eq!(run.store.head(&run.thread).await.unwrap().0, n);
    let store = reopen(&run.home, run.store, &run.thread).await;
    let entries = assert_holds(&run.home, &store, &run.thread, &run.recorded, None);
    // The open turn's start is there, whole, and nothing after it.
    let last = entries.last().unwrap();
    assert_eq!(last.kind, "backend.turn_started");
    assert_eq!(last.cause, Some(cause));
    assert_eq!(
        store.verify(&run.thread).await.unwrap(),
        store.head(&run.thread).await.unwrap()
    );
}
