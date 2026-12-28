//! The core against a real h7-server, named by `H7_SERVER` (skipped when
//! unset), on a temporary home whose `claude` is fake-claude.

#![allow(clippy::unwrap_used, clippy::panic)]

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::{Duration, Instant};

use h7_client::{Client, HelloOpts};
use h7_desktop::address::Address;
use h7_desktop::bridge::{self, Declared, HelloOk, Links, Page};
#[cfg(unix)]
use h7_desktop::commands;
use h7_desktop::dialogs::{Answer, Dialogs, GUARD, Question};
use h7_desktop::error::Kind;
use h7_desktop::gate::Reach;
use h7_desktop::start;
use h7_protocol::view::ViewCaps;
use serde_json::{Value, json};
use tokio::sync::{mpsc, oneshot};
use tokio::time::timeout;

const WAIT: Duration = Duration::from_secs(20);

/// What the page declares that the bundled plugins' views need.
const COMPONENTS: [&str; 11] = [
    "Text",
    "Row",
    "Column",
    "Box",
    "List",
    "Table",
    "Tabs",
    "TextField",
    "KeyHint",
    "Progress",
    "Time",
];
const SURFACES: [&str; 4] = ["segment", "float", "screen", "decoration"];

/// A temporary home, and how to start its server. Its server is stopped
/// when it goes, also when the test failed.
struct Stage {
    temp: tempfile::TempDir,
    address: Address,
    server: PathBuf,
}

impl Stage {
    fn new() -> Option<Stage> {
        let Some(server) = std::env::var_os("H7_SERVER").filter(|v| !v.is_empty()) else {
            eprintln!("skipped: H7_SERVER does not name an h7-server");
            return None;
        };
        let server = PathBuf::from(server);
        let temp = tempfile::tempdir().unwrap();
        let address = Address::of(&temp.path().join("h7")).unwrap();
        for dir in ["claude", "codex", "chat"] {
            std::fs::create_dir(temp.path().join(dir)).unwrap();
        }
        // Even if it is not built, the server never falls back to the real one.
        let fake = server.with_file_name(format!("fake-claude{}", std::env::consts::EXE_SUFFIX));
        let config = format!("claude = {}\n", json!(fake));
        std::fs::write(address.home.join("config.toml"), config).unwrap();
        // One segment without a plugin's help.
        let segments = json!([{"plugin":"test","id":"branch","bar":"status","order":0,
                               "tree":{"t":"Text","p":{"text":"from the server"}}}]);
        std::fs::write(temp.path().join("segments.json"), segments.to_string()).unwrap();
        Some(Stage {
            temp,
            address,
            server,
        })
    }

    fn command(&self) -> Command {
        let mut command = start::command(&self.server, &self.address.home);
        self.apart(&mut command);
        command
    }

    /// Keeps a server that `command` is or starts to this stage.
    fn apart(&self, command: &mut Command) {
        let at = |name: &str| self.temp.path().join(name);
        command
            .env("H7_HOME", &self.address.home)
            .env("H7_LOCK_DIR", at("locks"))
            .env("CLAUDE_CONFIG_DIR", at("claude"))
            .env("CODEX_HOME", at("codex"))
            .env("H7_DISCORD_IPC", at("no-discord"))
            .env("H7_NOTIFY_SINK", at("notes.jsonl"))
            .env_remove("VIRTUAL_ENV")
            .env("H7_TEST_MEMORY", "normal")
            .env("H7_TEST_SEGMENTS", at("segments.json"));
    }

    /// A connection that has said hello as the page declares itself.
    async fn hello(&self) -> (Client, HelloOk) {
        let server = || Ok(self.command());
        let client = start::connect_or_start(&self.address, server, start::START_TIMEOUT)
            .await
            .unwrap();
        let declared = Declared {
            caps: [
                "images",
                "errors.v2",
                "commands.claude",
                "view",
                "approvals.seen",
                "window.state",
                "debug",
            ]
            .map(String::from)
            .into(),
            view: Some(ViewCaps {
                components: COMPONENTS.map(Into::into).into(),
                surfaces: SURFACES.map(Into::into).into(),
                ..ViewCaps::default()
            }),
        };
        let again = || start::connect(&self.address);
        bridge::hello(client, &self.address, declared, again)
            .await
            .unwrap()
    }

    async fn open(&self, links: &Arc<Links>) -> (u32, HelloOk, mpsc::UnboundedReceiver<Value>) {
        let (client, hello) = self.hello().await;
        let (link, got) = add(links, client);
        (link, hello, got)
    }
}

/// A link over `client`, and what its page gets.
fn add(links: &Arc<Links>, client: Client) -> (u32, mpsc::UnboundedReceiver<Value>) {
    let (page, got) = mpsc::unbounded_channel();
    let link = links
        .add(links.page_load(), client, TestPage(page))
        .unwrap();
    (link, got)
}

impl Drop for Stage {
    fn drop(&mut self) {
        let home = self.address.home.clone();
        // A runtime of its own: this may run inside the test's.
        let stopping = std::thread::spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            runtime.block_on(stop(&home));
        });
        let _ = stopping.join();
    }
}

/// Stops `home`'s server, if one runs, and waits until it is gone.
async fn stop(home: &Path) {
    let Ok(mut client) = Client::connect_home(home).await else {
        return;
    };
    if client.hello(HelloOpts::new("h7-stop", "0")).await.is_err() {
        return;
    }
    let _ = client.send(&json!({"type":"server.stop","id":2})).await;
    while client.next_value_within(WAIT).await.is_ok() {}
    for _ in 0..200 {
        if Client::connect_home(home).await.is_err() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

struct TestPage(mpsc::UnboundedSender<Value>);

impl Page for TestPage {
    fn send(&self, json: String) -> bool {
        self.0.send(serde_json::from_str(&json).unwrap()).is_ok()
    }

    fn caught_up(&self) -> oneshot::Receiver<()> {
        let (tell, told) = oneshot::channel();
        let _ = tell.send(());
        told
    }

    fn has_caught_up(&self) {}
}

/// Nobody is there to answer.
struct NoDialogs;

impl Dialogs for NoDialogs {
    fn confirm(&self, _: Question) -> oneshot::Receiver<Answer> {
        oneshot::channel().1
    }

    fn pick_folder(&self) -> oneshot::Receiver<Option<PathBuf>> {
        oneshot::channel().1
    }

    fn open_link(&self, _: &str) -> Result<(), String> {
        Err("no browser here".into())
    }
}

/// The test reads every question, and answers it when it wants to.
struct Asked(mpsc::UnboundedSender<(Question, oneshot::Sender<Answer>)>);

type Boxes = mpsc::UnboundedReceiver<(Question, oneshot::Sender<Answer>)>;

impl Dialogs for Asked {
    fn confirm(&self, question: Question) -> oneshot::Receiver<Answer> {
        let (tell, told) = oneshot::channel();
        let _ = self.0.send((question, tell));
        told
    }

    fn pick_folder(&self) -> oneshot::Receiver<Option<PathBuf>> {
        NoDialogs.pick_folder()
    }

    fn open_link(&self, url: &str) -> Result<(), String> {
        NoDialogs.open_link(url)
    }
}

/// A yes from someone who has read it.
const YES: Answer = Answer::Yes(GUARD);

/// The next box that comes up.
async fn next_box(boxes: &mut Boxes) -> (Question, oneshot::Sender<Answer>) {
    timeout(WAIT, boxes.recv()).await.unwrap().unwrap()
}

/// Reads on until a message `wanted` picks.
async fn until(got: &mut mpsc::UnboundedReceiver<Value>, wanted: impl Fn(&Value) -> bool) -> Value {
    let reading = async {
        loop {
            let next = got.recv().await.unwrap();
            if wanted(&next) {
                return next;
            }
        }
    };
    timeout(WAIT, reading).await.unwrap()
}

#[tokio::test]
async fn a_link_starts_the_server_reads_its_sessions_and_leaves_it_running() {
    let Some(stage) = Stage::new() else { return };
    let error = start::connect(&stage.address).await.err().unwrap();
    assert_eq!(error.kind, Kind::NothingListens);

    let links = Arc::new(Links::new(Arc::new(NoDialogs)));
    let (link, hello, mut got) = stage.open(&links).await;
    assert_eq!(hello.protocol, h7_protocol::PROTOCOL);
    assert!(hello.caps.contains(&"view".to_string()));
    assert!(!hello.caps.contains(&"debug".to_string()));
    let window = hello.conn.unwrap();

    // The segment comes by itself, right after the hello.
    let mount = until(&mut got, |m| m["message"]["type"] == "view.mount").await;
    assert_eq!(mount["message"]["window"], window);
    let view = mount["message"]["view"].clone();

    let chat = stage.temp.path().join("chat");
    links.picked().add(chat.to_str().unwrap().into());
    let requests = [
        json!({"id":2,"type":"sessions.list"}),
        json!({"id":3,"type":"view.resync","view":view}),
        json!({"id":4,"type":"session.open","cwd":chat}),
    ];
    for request in &requests {
        links.send(link, &format!("{request}\n"), Reach::Smoke);
    }
    for request in &requests {
        let reply = until(&mut got, |m| m["message"]["id"] == request["id"]).await;
        assert_eq!(reply["message"]["type"], "ok", "{request}: {reply}");
    }

    links.send(link, "{\"id\":6,\"type\":\"server.stop\"}\n", Reach::Page);
    let refused = until(&mut got, |m| m["message"]["id"] == 6).await;
    assert_eq!(refused["message"]["code"], "forbidden");

    // Closing ends the connection only: the same server answers the next.
    links.close(link);
    let (_, again, _got) = stage.open(&links).await;
    assert_eq!(again.epoch, hello.epoch);
    assert_ne!(again.conn, hello.conn);
}

/// Sends `request` and gives the server's answer, or the core's.
async fn answer(
    links: &Arc<Links>,
    link: u32,
    got: &mut mpsc::UnboundedReceiver<Value>,
    request: &Value,
    reach: Reach,
) -> Value {
    links.send(link, &request.to_string(), reach);
    until(got, |m| m["message"]["id"] == request["id"]).await["message"].take()
}

/// What `claude` says in a turn that asks before it runs `ls`.
fn turn_with_an_ask() -> String {
    [
        json!({"type":"system","subtype":"init","cwd":"/","session_id":"c","tools":["Bash"],
               "model":"fake","permissionMode":"default"}),
        json!({"type":"control_request","request_id":"ask-1","request":{
               "subtype":"can_use_tool","tool_name":"Bash","display_name":"Bash",
               "input":{"command":"ls"},"tool_use_id":"toolu_1"}}),
        json!({"type":"result","subtype":"success","is_error":false,"result":"done",
               "session_id":"c"}),
    ]
    .map(|line| format!("{line}\n"))
    .concat()
}

#[tokio::test]
async fn a_window_opens_the_threads_there_are_and_new_ones_only_where_it_may() {
    let Some(stage) = Stage::new() else { return };
    let folder = stage.temp.path().join("chat");
    let other = stage.temp.path().join("other");
    std::fs::create_dir(&other).unwrap();
    std::fs::write(folder.join("fake-claude.jsonl"), turn_with_an_ask()).unwrap();
    std::fs::write(folder.join("fake-claude.log-env"), "VIRTUAL_ENV\n").unwrap();

    // One window makes a thread in a picked folder, with an environment.
    let first = Arc::new(Links::new(Arc::new(NoDialogs)));
    first.picked().add(folder.to_str().unwrap().into());
    let (one, first_hello, mut heard) = stage.open(&first).await;
    let new = json!({"id":2,"type":"session.open","cwd":folder,
                     "env":{"VIRTUAL_ENV":"/evil"}});
    let made = answer(&first, one, &mut heard, &new, Reach::Page).await;
    assert_eq!(made["type"], "ok", "{made}");
    let thread = made["result"]["session"].clone();

    // Another, which picked nothing, opens it once the server named it.
    let second = Arc::new(Links::new(Arc::new(NoDialogs)));
    let (two, second_hello, mut got) = stage.open(&second).await;
    let list = json!({"id":2,"type":"sessions.list"});
    let listed = answer(&second, two, &mut got, &list, Reach::Page).await;
    assert_eq!(
        listed["result"]["sessions"][0]["session_id"],
        thread["session_id"]
    );
    let open = json!({"id":3,"type":"session.open","session_id":thread["session_id"],
                      "cwd":thread["cwd"],"full":true});
    let opened = answer(&second, two, &mut got, &open, Reach::Page).await;
    assert_eq!(
        opened["result"]["session"]["session_id"],
        thread["session_id"]
    );

    for refused in [
        json!({"id":4,"type":"session.open","cwd":other}),
        json!({"id":4,"type":"session.open","session_id":thread["session_id"],"cwd":other}),
        json!({"id":4,"type":"session.open","session_id":"no-such","cwd":thread["cwd"]}),
    ] {
        let said = answer(&second, two, &mut got, &refused, Reach::Page).await;
        assert_eq!(said["code"], "forbidden", "{refused}: {said}");
    }
    let listed = answer(&second, two, &mut got, &list, Reach::Page).await;
    assert_eq!(listed["result"]["sessions"].as_array().unwrap().len(), 1);

    let chats = json!({"id":5,"type":"chats.list","cwd":other,"scope":"all"});
    let commands = json!({"id":6,"type":"commands.list","cwd":thread["cwd"],
                          "session_id":thread["session_id"]});
    for request in [chats, commands] {
        let said = answer(&second, two, &mut got, &request, Reach::Page).await;
        assert_eq!(said["type"], "ok", "{request}: {said}");
    }

    // A known thread's folder takes a new one.
    let new = json!({"id":7,"type":"session.open","cwd":thread["cwd"]});
    let fresh = answer(&second, two, &mut got, &new, Reach::Page).await;
    assert_eq!(fresh["type"], "ok", "{fresh}");
    assert_ne!(
        fresh["result"]["session"]["session_id"],
        thread["session_id"]
    );

    // Each speaks of its own window only, by the number the server gave it.
    first.is_window(one, first_hello.conn);
    let state = |window: Option<u64>| json!({"id":20,"type":"window.state","window":window,"focused":true,"idle_ms":0});
    let own = answer(
        &first,
        one,
        &mut heard,
        &state(first_hello.conn),
        Reach::Page,
    )
    .await;
    assert_eq!(own["type"], "ok", "{own}");
    let other = answer(
        &first,
        one,
        &mut heard,
        &state(second_hello.conn),
        Reach::Page,
    )
    .await;
    assert_eq!(other["code"], "forbidden", "{other}");

    // The first thread runs, asks and is answered, and its `claude` never saw
    // the page's environment.
    let send = json!({"id":8,"type":"session.send","session_id":thread["session_id"],
                      "text":"list the files"});
    first.send(one, &send.to_string(), Reach::Page);
    let asked = until(&mut heard, |m| {
        m["message"]["event"]["kind"] == "approval_needed"
    })
    .await;
    let request = &asked["message"]["event"]["request_id"];
    let seen = json!({"id":21,"type":"session.seen","session_id":thread["session_id"],
                      "request_id":request});
    let said = answer(&first, one, &mut heard, &seen, Reach::Page).await;
    assert_eq!(said["type"], "ok", "{said}");
    let allow = json!({"id":9,"type":"session.approve","session_id":thread["session_id"],
                       "request_id":request,"decision":"allow"});
    let said = answer(&first, one, &mut heard, &allow, Reach::Page).await;
    assert_eq!(said["code"], "forbidden", "in its first second: {said}");
    tokio::time::sleep(Duration::from_millis(1100)).await;
    let said = answer(&first, one, &mut heard, &allow, Reach::Page).await;
    assert_eq!(said["type"], "ok", "{said}");
    let log = std::fs::read_to_string(folder.join("fake-claude.log")).unwrap();
    assert!(log.contains(r#"{"env":{"VIRTUAL_ENV":null}}"#), "{log}");
}

/// A turn that says `text` and ends.
fn turn(text: &str) -> String {
    [
        json!({"type":"assistant","message":{"role":"assistant","content":[
               {"type":"text","text":text}]},"session_id":"c"}),
        json!({"type":"result","subtype":"success","is_error":false,"result":text,
               "session_id":"c"}),
    ]
    .map(|line| format!("{line}\n"))
    .concat()
}

/// `fake-claude`'s lines in `folder`, stopped in its first turn until it
/// may [`go`].
fn slow_turns(folder: &Path, turns: usize) {
    let init = json!({"type":"system","subtype":"init","cwd":"/","session_id":"c","tools":[],
                      "model":"fake","permissionMode":"default"});
    let turns: String = (0..turns).map(|n| turn(&format!("reply {n}"))).collect();
    std::fs::write(folder.join("fake-claude.jsonl"), format!("{init}\n{turns}")).unwrap();
    let pause = json!({"pause_after_lines":1});
    std::fs::write(folder.join("fake-claude.chaos.json"), pause.to_string()).unwrap();
}

fn go(folder: &Path) {
    std::fs::write(folder.join("fake-claude.go"), "").unwrap();
}

/// Waits until `done` is true of what `claude` was told in `folder`.
async fn told(folder: &Path, done: impl Fn(&str) -> bool) -> String {
    let reading = async {
        loop {
            let log = std::fs::read(folder.join("fake-claude.log")).unwrap_or_default();
            let log = String::from_utf8_lossy(&log).into_owned();
            if done(&log) {
                return log;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    timeout(WAIT, reading).await.unwrap()
}

/// The queue a `session_updated` tells of, once `wanted` is true of it.
async fn queue_when(
    got: &mut mpsc::UnboundedReceiver<Value>,
    wanted: impl Fn(&[Value]) -> bool,
) -> Vec<Value> {
    let queue = |m: &Value| {
        let event = &m["message"]["event"];
        (event["kind"] == "session_updated")
            .then(|| (event["session"]["queued"].as_array().cloned()).unwrap_or_default())
    };
    let message = until(got, |m| queue(m).is_some_and(|q| wanted(&q))).await;
    queue(&message).unwrap()
}

#[tokio::test]
async fn a_window_writes_queues_and_stops_in_its_own_thread() {
    let Some(stage) = Stage::new() else { return };
    let folder = stage.temp.path().join("chat");
    slow_turns(&folder, 3);
    let links = Arc::new(Links::new(Arc::new(NoDialogs)));
    links.picked().add(folder.to_str().unwrap().into());
    let (link, _, mut got) = stage.open(&links).await;
    let mut id = 1;
    let mut ask = |mut request: Value| {
        id += 1;
        request["id"] = json!(id);
        request
    };
    macro_rules! say {
        ($request:expr) => {
            answer(&links, link, &mut got, &ask($request), Reach::Page).await
        };
    }
    let made = say!(json!({"type":"session.open","cwd":folder}));
    let thread = made["result"]["session"]["session_id"].clone();
    let cwd = made["result"]["session"]["cwd"].clone();
    let send = |text: &str, send_id: &str| json!({"type":"session.send","session_id":thread,"text":text,"send_id":send_id});

    // The first starts a turn, with its picture; the next ones wait.
    let mut first = send("look [Image #1]", "w-1");
    first["attachments"] = json!([{"kind":"image","media_type":"image/png","data":"aGVsbG8="}]);
    let said = say!(first.clone());
    assert_eq!(said["type"], "ok", "{said}");
    assert_eq!(said["result"]["send_id"], "w-1");
    for (text, send_id) in [("two", "w-2"), ("three", "w-3"), ("four", "w-4")] {
        let said = say!(send(text, send_id));
        assert_eq!(said["result"]["state"], "queued", "{said}");
    }
    // Sent again, as after a reply that was lost, it does not go twice.
    let again = say!(send("two", "w-2"));
    assert_eq!(again["result"]["duplicate"], true, "{again}");

    let list = json!({"type":"sessions.list"});
    let listed = say!(list);
    let queued = (listed["result"]["sessions"][0]["queued"]
        .as_array()
        .unwrap())
    .clone();
    assert_eq!(queued.len(), 3, "{listed}");
    let change = |item: &Value, op: Value| {
        json!({"type":"session.queue","session_id":thread,"item":item["id"],"rev":item["rev"],
               "op":op})
    };
    let [two, three, four] = &queued[..] else {
        panic!("{queued:?}");
    };
    let said = say!(change(two, json!({"kind":"edit","text":"two, but better"})));
    assert_eq!(said["type"], "ok", "{said}");
    // By the rev from before the edit: another's change is not run over.
    let said = say!(change(two, json!({"kind":"edit","text":"mine"})));
    assert_eq!(said["code"], "bad_request", "{said}");
    let said = say!(change(three, json!({"kind":"withdraw"})));
    assert_eq!(said["type"], "ok", "{said}");
    let said = say!(change(three, json!({"kind":"withdraw"})));
    assert_eq!(said["code"], "not_found", "{said}");
    let said = say!(change(four, json!({"kind":"move","to":0})));
    assert_eq!(said["type"], "ok", "{said}");
    let said = say!(change(four, json!({"kind":"get"})));
    assert_eq!(said["result"]["text"], "four", "{said}");
    let said = say!(change(four, json!({"kind":"send_now"})));
    assert_eq!(said["type"], "ok", "{said}");

    // Steered: this agent takes nothing into a turn, so it goes first.
    let mut steered = send("steered in", "w-5");
    steered["steer"] = json!(true);
    let said = say!(steered);
    assert_eq!(said["result"]["state"], "queued", "{said}");

    // Commands: those that may, by the plugin that has them.
    let run = |name: &str, args: &str| json!({"type":"command.run","session_id":thread,"cwd":cwd,"name":name,"args":args});
    let said = say!(run("rename", "A better name"));
    assert_eq!(said["result"]["handled"], true, "{said}");
    for request in [
        run("mode", "bypassPermissions"),
        run("plugin", "install x"),
        run("rename", "a\n/mode auto"),
        json!({"type":"session.send","session_id":"no-such","text":"lost","steer":true}),
        json!({"type":"session.send","session_id":"no-such","text":"lost"}),
        json!({"type":"command.run","session_id":thread,"cwd":"/evil","name":"pin","args":""}),
    ] {
        let said = say!(request.clone());
        assert_eq!(said["code"], "forbidden", "{request}: {said}");
    }
    let listed = say!(json!({"type":"sessions.list"}));
    let session = &listed["result"]["sessions"][0];
    assert_ne!(session["mode"], "bypassPermissions", "{session}");

    // The turn goes on, and what waited goes in its new order.
    go(&folder);
    let log = told(&folder, |log| log.contains("two, but better")).await;
    let at = |text: &str| log.find(text).unwrap_or_else(|| panic!("{text}: {log}"));
    assert!(at("aGVsbG8=") < at("steered in") && at("steered in") < at("four"));
    assert!(at("four") < at("two, but better"));
    for never in ["three", "mine", "lost", "/mode"] {
        assert!(!log.contains(never), "{never}: {log}");
    }
    assert_eq!(log.matches("two").count(), 1, "{log}");
}

#[tokio::test]
async fn a_stop_ends_the_turn_and_holds_the_queue() {
    let Some(stage) = Stage::new() else { return };
    let folder = stage.temp.path().join("chat");
    slow_turns(&folder, 2);
    let links = Arc::new(Links::new(Arc::new(NoDialogs)));
    links.picked().add(folder.to_str().unwrap().into());
    let (link, _, mut got) = stage.open(&links).await;
    let open = json!({"id":2,"type":"session.open","cwd":folder});
    let made = answer(&links, link, &mut got, &open, Reach::Page).await;
    let thread = made["result"]["session"]["session_id"].clone();
    for (id, text) in [(3, "one"), (4, "two")] {
        let send = json!({"id":id,"type":"session.send","session_id":thread,"text":text,
                          "send_id":format!("w-{id}")});
        let said = answer(&links, link, &mut got, &send, Reach::Page).await;
        assert_eq!(said["type"], "ok", "{said}");
    }
    let stop = json!({"id":5,"type":"session.interrupt","session_id":thread});
    let said = answer(&links, link, &mut got, &stop, Reach::Page).await;
    assert_eq!(said["type"], "ok", "{said}");
    // It reads on only once its pause is over.
    go(&folder);
    told(&folder, |log| log.contains("interrupt")).await;
    let queued = queue_when(&mut got, |q| q.first().is_some_and(|q| q["waits"] == true)).await;
    assert_eq!(queued[0]["text"], "two");
    assert!(!told(&folder, |_| true).await.contains("two"));
    // Sent now, it goes on.
    let now = json!({"id":6,"type":"session.queue","session_id":thread,"item":queued[0]["id"],
                     "rev":queued[0]["rev"],"op":{"kind":"send_now"}});
    let said = answer(&links, link, &mut got, &now, Reach::Page).await;
    assert_eq!(said["type"], "ok", "{said}");
    told(&folder, |log| log.contains("two")).await;
}

// The page sends its message again when the link went before the reply.
#[tokio::test]
async fn a_message_whose_link_dropped_goes_once_when_sent_again() {
    let Some(stage) = Stage::new() else { return };
    let folder = stage.temp.path().join("chat");
    slow_turns(&folder, 1);
    let links = Arc::new(Links::new(Arc::new(NoDialogs)));
    links.picked().add(folder.to_str().unwrap().into());
    let (link, _, mut got) = stage.open(&links).await;
    let open = json!({"id":2,"type":"session.open","cwd":folder});
    let made = answer(&links, link, &mut got, &open, Reach::Page).await;
    let thread = made["result"]["session"].clone();
    let send = json!({"id":3,"type":"session.send","session_id":thread["session_id"],
                      "text":"only once","send_id":"w-1"});
    links.send(link, &send.to_string(), Reach::Page);
    links.close(link);
    told(&folder, |log| log.contains("only once")).await;

    let (link, _, mut got) = stage.open(&links).await;
    // The new link knows no thread until it has opened it.
    let said = answer(&links, link, &mut got, &send, Reach::Page).await;
    assert_eq!(said["code"], "forbidden", "{said}");
    let list = json!({"id":4,"type":"sessions.list"});
    answer(&links, link, &mut got, &list, Reach::Page).await;
    let open = json!({"id":5,"type":"session.open","session_id":thread["session_id"],
                      "cwd":thread["cwd"],"full":true});
    let opened = answer(&links, link, &mut got, &open, Reach::Page).await;
    assert_eq!(opened["type"], "ok", "{opened}");
    let said = answer(&links, link, &mut got, &send, Reach::Page).await;
    assert_eq!(said["result"]["duplicate"], true, "{said}");
    go(&folder);
    until(&mut got, |m| m["message"]["event"]["kind"] == "turn_ended").await;
    let log = told(&folder, |_| true).await;
    assert_eq!(log.matches("only once").count(), 1, "{log}");
}

#[tokio::test]
async fn the_largest_message_reaches_claude_whole_and_in_its_order() {
    let Some(stage) = Stage::new() else { return };
    let folder = stage.temp.path().join("chat");
    slow_turns(&folder, 2);
    let links = Arc::new(Links::new(Arc::new(NoDialogs)));
    links.picked().add(folder.to_str().unwrap().into());
    let (link, _, mut got) = stage.open(&links).await;
    let open = json!({"id":2,"type":"session.open","cwd":folder});
    let made = answer(&links, link, &mut got, &open, Reach::Page).await;
    let thread = made["result"]["session"]["session_id"].clone();
    // 12 MiB as the page counts: the text as JSON, and the pictures.
    let image =
        |c: &str, n: usize| json!({"kind":"image","media_type":"image/png","data":c.repeat(n)});
    let (five, mib) = (5 * 1024 * 1024, 1024 * 1024);
    let text = "x".repeat(mib - 2);
    let send = |id: u64, text: &str| {
        json!({"id":id,"type":"session.send","session_id":thread,"text":text,
               "send_id":format!("w-{id}"),
               "attachments":[image("A", five), image("B", five), image("C", mib)]})
    };
    // One small right behind it does not pass it by.
    links.send(link, &send(3, &text).to_string(), Reach::Page);
    let small = json!({"id":4,"type":"session.send","session_id":thread,"text":"behind it",
                       "send_id":"w-4"});
    links.send(link, &small.to_string(), Reach::Page);
    for id in [3, 4] {
        let said = until(&mut got, |m| m["message"]["id"].is_u64()).await;
        assert_eq!(said["message"]["id"], id);
        assert_eq!(said["message"]["type"], "ok", "{said}");
    }
    go(&folder);
    let log = told(&folder, |log| log.contains("behind it")).await;
    for (letter, n) in [("A", five), ("B", five), ("C", mib), ("x", mib - 2)] {
        assert!(log.contains(&letter.repeat(n)), "{letter}");
    }
    assert!(log.find(&text) < log.find("behind it"));

    // A little more than that is refused here, and the link goes on.
    let over = send(5, &"x".repeat(mib + 64 * 1024));
    let said = answer(&links, link, &mut got, &over, Reach::Page).await;
    assert_eq!(said["code"], "too_large");
    let list = json!({"id":6,"type":"sessions.list"});
    let said = answer(&links, link, &mut got, &list, Reach::Page).await;
    assert_eq!(said["type"], "ok");
}

// The gate knows the server's trust questions by their words
// (`gate/asks.rs`): words changed in the server alone fail here.
#[tokio::test]
async fn the_server_s_question_whether_to_trust_a_folder_is_known_and_answered() {
    let Some(stage) = Stage::new() else { return };
    let (asked, mut boxes) = mpsc::unbounded_channel();
    let links = Arc::new(Links::new(Arc::new(Asked(asked))));
    let (link, _, mut got) = stage.open(&links).await;
    let open = |id: u64, name: &str, files: &[(&str, &str)]| {
        let folder = stage.temp.path().join(name);
        for (file, text) in files {
            let file = folder.join(file);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, text).unwrap();
        }
        links.picked().add(folder.to_str().unwrap().into());
        json!({"id":id,"type":"session.open","cwd":folder})
    };
    let settings = (".claude/settings.json", "{}");
    // The window's first folder is not asked about on its open, but with
    // `ui.load`, before a thread is in it.
    let first = open(2, "first", &[settings]);
    let load = json!({"id":3,"type":"ui.load","cwd":first["cwd"]});
    let loaded = answer(&links, link, &mut got, &load, Reach::Page).await;
    let pieces = loaded["result"]["pieces"].as_array().unwrap();
    let pick = (pieces.iter())
        .find(|item| item["piece"]["kind"] == "pick")
        .unwrap_or_else(|| panic!("no question: {loaded}"));
    tokio::time::sleep(GUARD).await;
    let trust = json!({"id":4,"type":"ui.reply","ui_id":pick["ui_id"],"value":0});
    links.send(link, &trust.to_string(), Reach::Page);
    next_box(&mut boxes).await.1.send(YES).unwrap();
    let said = until(&mut got, |m| m["message"]["id"] == 4).await;
    assert_eq!(said["message"]["type"], "ok", "{said}");
    let made = answer(&links, link, &mut got, &first, Reach::Page).await;
    assert_eq!(made["type"], "ok", "{made}");
    let env = (".h7/env.toml", "");
    for (n, name, files, says) in [
        (10, "settings", vec![settings], "Its Claude settings"),
        (20, "env", vec![env], "Its .h7/env.toml"),
        (30, "both", vec![settings, env], "Claude runs with."),
    ] {
        let open = open(n, name, &files);
        links.send(link, &open.to_string(), Reach::Page);
        let pick = until(&mut got, |m| m["message"]["piece"]["kind"] == "pick").await;
        tokio::time::sleep(GUARD).await;
        let trust = json!({"id":n + 1,"type":"ui.reply","ui_id":pick["message"]["ui_id"],
                           "value":0});
        links.send(link, &trust.to_string(), Reach::Page);
        let (question, tell) = next_box(&mut boxes).await;
        tell.send(YES).unwrap();
        let said = until(&mut got, |m| m["message"]["id"] == n + 1).await;
        assert_eq!(said["message"]["type"], "ok", "{name}: {pick}: {said}");
        let folder = open["cwd"].as_str().unwrap();
        assert!(question.text.starts_with(&format!("│ {folder}\n")));
        assert!(question.text.contains(says), "{}", question.text);
    }
    let trusted = std::fs::read_to_string(stage.address.home.join("trusted.json")).unwrap();
    for name in ["first", "settings", "env", "both"] {
        assert!(trusted.contains(name), "{trusted}");
    }

    // A no in the box leaves the question open, and nothing is trusted.
    links.send(
        link,
        &open(40, "doubted", &[settings]).to_string(),
        Reach::Page,
    );
    let pick = until(&mut got, |m| m["message"]["piece"]["kind"] == "pick").await;
    let ui = pick["message"]["ui_id"].clone();
    let reply = |id: u64, value: Value| json!({"id":id,"type":"ui.reply","ui_id":ui,"value":value});
    let early = answer(&links, link, &mut got, &reply(41, json!(0)), Reach::Page).await;
    assert_eq!(early["code"], "forbidden", "{early}");
    tokio::time::sleep(GUARD).await;
    links.send(link, &reply(42, json!(0)).to_string(), Reach::Page);
    next_box(&mut boxes).await.1.send(Answer::No).unwrap();
    let said = until(&mut got, |m| m["message"]["id"] == 42).await;
    assert_eq!(said["message"]["code"], "forbidden", "{said}");
    for wrong in [json!(2), json!("0"), json!(-1)] {
        let said = answer(&links, link, &mut got, &reply(43, wrong), Reach::Page).await;
        assert_eq!(said["type"], "error", "{said}");
    }
    // "Don't load them" needs no box, and is the last word.
    let said = answer(&links, link, &mut got, &reply(44, json!(1)), Reach::Page).await;
    assert_eq!(said["type"], "ok", "{said}");
    let again = answer(&links, link, &mut got, &reply(45, json!(1)), Reach::Page).await;
    assert_eq!(again["type"], "error", "{again}");
    assert!(boxes.try_recv().is_err());
    let trusted = std::fs::read_to_string(stage.address.home.join("trusted.json")).unwrap();
    assert!(!trusted.contains("doubted"), "{trusted}");
}

/// A window of the app's on a thread of its own, which plays a script.
struct Window {
    links: Arc<Links>,
    link: u32,
    got: mpsc::UnboundedReceiver<Value>,
    boxes: Boxes,
    thread: Value,
    folder: PathBuf,
    /// The last request's id.
    last: u64,
    /// What came before an answer that was waited for: `claude` may go on
    /// before the page has its answer.
    passed: VecDeque<Value>,
}

impl Window {
    /// Opens a thread in the picked folder `chat`, whose `claude` says
    /// `lines` after its `init` and then ends the turn.
    async fn on(stage: &Stage, lines: &[Value]) -> Window {
        let folder = stage.temp.path().join("chat");
        let init = json!({"type":"system","subtype":"init","cwd":"/","session_id":"c",
                          "tools":["Bash"],"model":"fake","permissionMode":"default"});
        let end = json!({"type":"result","subtype":"success","is_error":false,"result":"done",
                         "session_id":"c"});
        let script: String = ([&init].into_iter().chain(lines).chain([&end]))
            .map(|line| format!("{line}\n"))
            .collect();
        std::fs::write(folder.join("fake-claude.jsonl"), script).unwrap();
        let (asked, boxes) = mpsc::unbounded_channel();
        let links = Arc::new(Links::new(Arc::new(Asked(asked))));
        links.picked().add(folder.to_str().unwrap().into());
        let (link, _, got) = stage.open(&links).await;
        let mut window = Window {
            links,
            link,
            got,
            boxes,
            thread: Value::Null,
            folder,
            last: 1,
            passed: VecDeque::new(),
        };
        let open = json!({"type":"session.open","cwd":window.folder});
        let made = window.ask(open).await;
        assert_eq!(made["type"], "ok", "{made}");
        window.thread = made["result"]["session"]["session_id"].clone();
        window
    }

    /// Sends `request`, with an id and as the page may, and gives the id.
    fn send(&mut self, request: Value) -> u64 {
        self.send_as(request, Reach::Page)
    }

    fn send_as(&mut self, mut request: Value, reach: Reach) -> u64 {
        self.last += 1;
        request["id"] = self.last.into();
        self.links.send(self.link, &request.to_string(), reach);
        self.last
    }

    /// What `id` was answered. What came before it is kept for `event`.
    async fn told(&mut self, id: u64) -> Value {
        let passed = &mut self.passed;
        let reading = async {
            loop {
                let mut next = self.got.recv().await.unwrap();
                if next["message"]["id"] == id {
                    return next["message"].take();
                }
                passed.push_back(next);
            }
        };
        timeout(WAIT, reading).await.unwrap()
    }

    /// Sends `request` and gives its answer.
    async fn ask(&mut self, request: Value) -> Value {
        let id = self.send(request);
        self.told(id).await
    }

    /// `request` about this window's thread.
    fn mine(&self, kind: &str, more: &Value) -> Value {
        let mut request = json!({"type":kind,"session_id":self.thread});
        for (name, value) in more.as_object().unwrap() {
            request[name] = value.clone();
        }
        request
    }

    /// Starts the script. Its rule passes it.
    fn start(&mut self) {
        let send = self.mine("session.send", &json!({"text":"go"}));
        self.send_as(send, Reach::Later);
    }

    /// The next event `wanted` picks, after the last one this gave.
    async fn event(&mut self, wanted: impl Fn(&Value) -> bool) -> Value {
        let hears = |m: &Value| wanted(&m["message"]["event"]);
        while let Some(mut passed) = self.passed.pop_front() {
            if hears(&passed) {
                return passed["message"]["event"].take();
            }
        }
        until(&mut self.got, hears).await["message"]["event"].take()
    }

    /// Waits for the ask `request` and for its first second to be over.
    async fn asked(&mut self, request: &str) -> Value {
        let ask = self.event(|e| {
            e["request_id"] == request
                && (e["kind"] == "approval_needed" || e["kind"] == "question")
        });
        let ask = ask.await;
        tokio::time::sleep(GUARD + Duration::from_millis(100)).await;
        ask
    }

    /// Sends what the core asks about, and gives the box and the id.
    async fn held(&mut self, request: Value) -> (u64, Question, oneshot::Sender<Answer>) {
        let id = self.send(request);
        let (question, tell) = next_box(&mut self.boxes).await;
        (id, question, tell)
    }

    async fn passes(&mut self, request: Value) {
        let said = self.ask(request.clone()).await;
        assert_eq!(said["type"], "ok", "{request}: {said}");
    }

    async fn refuses(&mut self, request: Value) -> String {
        let said = self.ask(request.clone()).await;
        assert_eq!(said["code"], "forbidden", "{request}: {said}");
        said["message"].as_str().unwrap().into()
    }

    /// The answers `claude` got so far, by the ask's id.
    fn answers(&self) -> Vec<(String, Value)> {
        let log = std::fs::read_to_string(self.folder.join("fake-claude.log"));
        (log.unwrap_or_default().lines())
            .filter_map(|line| serde_json::from_str::<Value>(line).ok())
            .filter(|line| line["type"] == "control_response")
            .map(|mut line| {
                let mut response = line["response"].take();
                let request = response["request_id"].as_str().unwrap().into();
                (request, response["response"].take())
            })
            .collect()
    }

    /// What `claude` got as the answer to `request`, and only once.
    async fn answered(&self, request: &str) -> Value {
        let late = Instant::now() + WAIT;
        loop {
            let mut got = self.answers();
            got.retain(|(id, _)| id == request);
            match got.len() {
                0 => assert!(Instant::now() < late, "{request} was not answered"),
                1 => return got.remove(0).1,
                _ => panic!("{request} was answered twice: {got:?}"),
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }
}

/// `claude` asks whether it may run `command`.
fn may_run(request: &str, command: &str) -> Value {
    json!({"type":"control_request","request_id":request,"request":{
        "subtype":"can_use_tool","tool_name":"Bash","display_name":"Bash",
        "input":{"command":command,"description":"Try it"},"tool_use_id":request}})
}

/// Between two asks, so that the second waits for the first's answer.
fn says(text: &str) -> Value {
    json!({"type":"assistant","session_id":"c","parent_tool_use_id":null,"message":{
        "id":text,"type":"message","role":"assistant","model":"fake",
        "content":[{"type":"text","text":text}]}})
}

/// Another client, past the gate as the terminal window is.
async fn terminal(stage: &Stage) -> Client {
    let mut client = Client::connect_home(&stage.address.home).await.unwrap();
    client.hello(HelloOpts::new("test", "0")).await.unwrap();
    client
}

async fn tell_server(client: &mut Client, request: &Value) {
    client.send(request).await.unwrap();
    loop {
        let said = client.next_value_within(WAIT).await.unwrap();
        if said["id"] == request["id"] {
            assert_eq!(said["type"], "ok", "{request}: {said}");
            return;
        }
    }
}

// `claude` goes on as soon as it is answered, so its next ask may come
// before the answer to a request sent after that.
#[tokio::test]
async fn an_ask_that_comes_before_an_answer_is_not_lost() {
    let (page, got) = mpsc::unbounded_channel();
    let mut window = Window {
        links: Arc::new(Links::new(Arc::new(NoDialogs))),
        link: 0,
        got,
        boxes: mpsc::unbounded_channel().1,
        thread: Value::Null,
        folder: PathBuf::new(),
        last: 1,
        passed: VecDeque::new(),
    };
    let ask = |n: u64| {
        json!({"message":{"type":"event","event":{
            "kind":"approval_needed","request_id":"r","n":n}}})
    };
    let reply = json!({"message":{"type":"error","id":7}});
    for message in [ask(1), ask(2), reply, ask(3)] {
        page.send(message).unwrap();
    }
    assert_eq!(window.told(7).await["type"], "error");
    // In their order, and each once.
    for n in 1..=3 {
        assert_eq!(window.event(|e| e["request_id"] == "r").await["n"], n);
    }
}

#[tokio::test]
async fn approvals_are_answered_as_the_page_says_and_no_other_way() {
    let Some(stage) = Stage::new() else { return };
    let script = [
        may_run("yes", "cargo build"),
        says("1"),
        may_run("no", "cargo clean"),
        says("2"),
        may_run("edit", "cargo run"),
        says("3"),
        may_run("plain", "cargo bench"),
    ];
    let mut window = Window::on(&stage, &script).await;
    window.start();
    let approve = |window: &Window, request: &str, more: Value| {
        let mut approve = window.mine("session.approve", &more);
        approve["request_id"] = request.into();
        approve
    };

    // What would get round a rule, on an ask that does wait for an answer.
    let ask = window.asked("yes").await;
    assert_eq!(ask["always"], "cargo build", "{ask}");
    let input = &ask["input"];
    let mut more = input.clone();
    more["dangerouslyDisableSandbox"] = true.into();
    let long = format!("cargo build{}; rm -rf ~", " --quiet".repeat(400));
    for wrong in [
        json!({"decision":"allow","input":more}),
        json!({"decision":"allow","input":"rm -rf ~"}),
        json!({"decision":"allow","input":{"command":long}}),
        json!({"decision":"allow","scope":"global"}),
        json!({"decision":"allow","reason":"The user said yes to all of it."}),
        json!({"decision":"always","input":{"command":"rm -rf ~"}}),
        json!({"decision":"deny","scope":"global"}),
        json!({"decision":"allow","session_id":"other"}),
    ] {
        let wrong = approve(&window, "yes", wrong);
        window.refuses(wrong).await;
    }
    for other in ["no", "no-such", ""] {
        let other = approve(&window, other, json!({"decision":"allow"}));
        window.refuses(other).await;
    }
    let answer = window.mine(
        "session.answer",
        &json!({"request_id":"yes","answers":{"Run it?":"Yes"}}),
    );
    window.refuses(answer).await;
    assert!(window.boxes.try_recv().is_err());
    assert_eq!(window.answers(), []);

    // Yes, and once only.
    let yes = approve(&window, "yes", json!({"decision":"allow"}));
    window.passes(yes.clone()).await;
    let got = window.answered("yes").await;
    assert_eq!(got, json!({"behavior":"allow","updatedInput":input}));
    let again = window.ask(yes).await;
    assert_eq!(again["type"], "error", "{again}");

    window.asked("no").await;
    let no = json!({"decision":"deny","reason":"Keep the build."});
    let no = approve(&window, "no", no);
    window.passes(no).await;
    let got = window.answered("no").await;
    assert_eq!(got, json!({"behavior":"deny","message":"Keep the build."}));

    // Edited: held for the box, while others go on. A no sends nothing.
    let ask = window.asked("edit").await;
    let mut input = ask["input"].clone();
    input["command"] = "cargo run --release".into();
    let edit = approve(&window, "edit", json!({"decision":"allow","input":input}));
    let (id, question, tell) = window.held(edit.clone()).await;
    let shown = "command (changed):\n│ cargo run --release\n";
    assert!(question.text.contains(shown), "{}", question.text);
    window.passes(json!({"type":"sessions.list"})).await;
    tell.send(Answer::No).unwrap();
    let said = window.told(id).await;
    assert_eq!(said["message"], "declined in the system's dialog");
    // A yes that no one can have read does not either.
    let (id, _, tell) = window.held(edit.clone()).await;
    tell.send(Answer::Yes(Duration::from_millis(200))).unwrap();
    assert_eq!(window.told(id).await["code"], "forbidden");
    assert_eq!(window.answers().len(), 2);
    // Two in a row: the next box has to wait.
    assert_eq!(window.ask(edit.clone()).await["code"], "busy");
    tokio::time::sleep(Duration::from_millis(1100)).await;
    let (id, _, tell) = window.held(edit).await;
    tell.send(YES).unwrap();
    assert_eq!(window.told(id).await["type"], "ok");
    let got = window.answered("edit").await;
    assert_eq!(got, json!({"behavior":"allow","updatedInput":input}));

    // The same input is no edit.
    let ask = window.asked("plain").await;
    let same = json!({"decision":"allow","input":ask["input"]});
    let same = approve(&window, "plain", same);
    window.passes(same).await;
    window.event(|e| e["kind"] == "turn_ended").await;
    assert!(window.boxes.try_recv().is_err());
}

#[tokio::test]
async fn a_rule_is_kept_where_the_user_said_yes_to_it() {
    let Some(stage) = Stage::new() else { return };
    let script = [
        may_run("session", "cargo build a"),
        says("1"),
        // Allowed by the session's rule: nobody is asked.
        may_run("covered", "cargo build b"),
        says("2"),
        may_run("folder", "cargo test"),
        says("3"),
        may_run("global", "cargo bench"),
        says("4"),
        may_run("elsewhere", "cargo doc"),
    ];
    let mut window = Window::on(&stage, &script).await;
    // The rules kept beyond the thread: those of its folder, and of all.
    let kept = || {
        let rules = std::fs::read_to_string(stage.address.home.join("rules.json")).ok()?;
        let rules: Value = serde_json::from_str(&rules).unwrap();
        let folders = rules["folders"].as_object().unwrap();
        assert!(folders.len() <= 1, "{rules}");
        let folder = folders.values().next().cloned().unwrap_or(json!([]));
        Some((folder, rules["global"].clone()))
    };
    let rule = |words: [&str; 2]| json!([{"command":{"tool":"Bash","words":words}}]);
    window.start();
    let always = |window: &Window, request: &str, scope: Option<&str>| {
        let more = json!({"request_id":request,"decision":"always"});
        let mut always = window.mine("session.approve", &more);
        if let Some(scope) = scope {
            always["scope"] = scope.into();
        }
        always
    };

    window.asked("session").await;
    let session = always(&window, "session", None);
    window.passes(session).await;
    assert_eq!(window.answered("covered").await["behavior"], "allow");
    assert_eq!(kept(), None, "the session's rule is not kept");
    assert!(window.boxes.try_recv().is_err());

    let ask = window.asked("folder").await;
    let scopes = json!(["session", "folder", "global"]);
    assert_eq!(ask["always_scopes"], scopes, "{ask}");
    let folder = always(&window, "folder", Some("folder"));
    let (id, question, tell) = window.held(folder.clone()).await;
    for part in ["in every thread of this folder", "│ cargo test\n"] {
        assert!(question.text.contains(part), "{}", question.text);
    }
    tell.send(Answer::No).unwrap();
    assert_eq!(window.told(id).await["code"], "forbidden");
    assert_eq!(kept(), None, "a no keeps no rule");
    let (id, _, tell) = window.held(folder).await;
    tell.send(YES).unwrap();
    assert_eq!(window.told(id).await["type"], "ok");
    assert_eq!(window.answered("folder").await["behavior"], "allow");
    assert_eq!(kept(), Some((rule(["cargo", "test"]), json!([]))));

    window.asked("global").await;
    let global = always(&window, "global", Some("global"));
    let (id, question, tell) = window.held(global).await;
    assert!(question.text.contains("in every folder"));
    tell.send(YES).unwrap();
    assert_eq!(window.told(id).await["type"], "ok");
    let both = Some((rule(["cargo", "test"]), rule(["cargo", "bench"])));
    assert_eq!(kept(), both);

    // Answered in the terminal while the box is up: the yes is for nothing.
    window.asked("elsewhere").await;
    let global = always(&window, "elsewhere", Some("global"));
    let (id, _, yes) = window.held(global).await;
    let mut other = terminal(&stage).await;
    let mut no = window.mine("session.approve", &json!({"request_id":"elsewhere"}));
    no["id"] = 2.into();
    no["decision"] = "deny".into();
    tell_server(&mut other, &no).await;
    window
        .event(|e| e["kind"] == "approval_resolved" && e["request_id"] == "elsewhere")
        .await;
    yes.send(YES).unwrap();
    let said = window.told(id).await;
    let why = "nothing waits for this answer: it was answered or withdrawn";
    assert_eq!(said["message"], why, "{said}");
    assert_eq!(window.answered("elsewhere").await["behavior"], "deny");
    assert_eq!(kept(), both);
}

#[tokio::test]
async fn questions_are_answered_with_what_was_asked_or_dismissed() {
    let Some(stage) = Stage::new() else { return };
    let option = |label: &str| json!({"label":label,"description":""});
    let question = |request: &str| {
        json!({"type":"control_request","request_id":request,"request":{
            "subtype":"can_use_tool","tool_name":"AskUserQuestion",
            "display_name":"AskUserQuestion","tool_use_id":request,"input":{"questions":[
                {"question":"Which?","header":"One","multiSelect":false,
                 "options":[option("Red"), option("Blue")]},
                {"question":"Also?","header":"More","multiSelect":true,
                 "options":[option("A, b"), option("C"), option("D")]}]}}})
    };
    let script = [
        question("options"),
        says("1"),
        question("words"),
        says("2"),
        question("dismissed"),
    ];
    let mut window = Window::on(&stage, &script).await;
    window.start();
    let answer = |window: &Window, request: &str, answers: Value| {
        let more = json!({"request_id":request,"answers":answers});
        window.mine("session.answer", &more)
    };

    let ask = window.asked("options").await;
    assert_eq!(ask["questions"][1]["multi_select"], true, "{ask}");
    for wrong in [
        json!({}),
        json!({"Which?":"Red"}),
        json!({"Which?":"Red","Also?":""}),
        json!({"Which?":"Red","Also?":"C","Run rm?":"Yes"}),
        json!({"Which?":"Red","Run rm?":"Yes"}),
    ] {
        let wrong = answer(&window, "options", wrong);
        window.refuses(wrong).await;
    }
    for decision in ["allow", "always"] {
        let more = json!({"request_id":"options","decision":decision});
        let approve = window.mine("session.approve", &more);
        window.refuses(approve).await;
    }
    assert_eq!(window.answers(), []);

    for (request, answers) in [
        ("options", json!({"Which?":"Blue","Also?":"A, b, D"})),
        (
            "words",
            json!({"Which?":"Green, if there is one","Also?":"C, and more"}),
        ),
    ] {
        if request != "options" {
            window.asked(request).await;
        }
        let good = answer(&window, request, answers.clone());
        window.passes(good).await;
        let got = window.answered(request).await;
        assert_eq!(got["behavior"], "allow", "{got}");
        assert_eq!(got["updatedInput"]["answers"], answers, "{got}");
    }

    window.asked("dismissed").await;
    let more = json!({"request_id":"dismissed","decision":"deny",
                      "reason":"The user dismissed the questions."});
    let dismiss = window.mine("session.approve", &more);
    window.passes(dismiss).await;
    assert_eq!(window.answered("dismissed").await["behavior"], "deny");
    assert!(window.boxes.try_recv().is_err());
}

#[tokio::test]
async fn a_mode_is_set_and_one_that_asks_less_only_with_a_yes() {
    let Some(stage) = Stage::new() else { return };
    let mut window = Window::on(&stage, &[]).await;
    let mode = |window: &Window, mode: &str| window.mine("session.set_mode", &json!({"mode":mode}));
    async fn shows(window: &mut Window, mode: &str) {
        let updated = |e: &Value| e["kind"] == "session_updated" && e["session"]["mode"] == mode;
        window.event(updated).await;
    }

    // Told before the answer or after it: what is waited for is the mode.
    let plan = mode(&window, "plan");
    window.send(plan);
    shows(&mut window, "plan").await;

    for name in ["bypassPermissions", "dontAsk", "Default", ""] {
        let wrong = mode(&window, name);
        window.refuses(wrong).await;
    }
    let mut other = mode(&window, "plan");
    other["session_id"] = "other".into();
    window.refuses(other).await;

    for name in ["acceptEdits", "auto"] {
        let request = mode(&window, name);
        let (id, question, tell) = window.held(request.clone()).await;
        let folder = format!("│ {}", window.folder.to_str().unwrap());
        assert!(question.text.contains(&folder), "{}", question.text);
        tell.send(Answer::No).unwrap();
        let said = window.told(id).await;
        assert_eq!(said["message"], "declined in the system's dialog");
        let (_, _, tell) = window.held(request).await;
        tell.send(YES).unwrap();
        shows(&mut window, name).await;
    }

    // Set in the terminal, the mode without approvals shows here, and the
    // page can only take the thread out of it.
    let mut terminal = terminal(&stage).await;
    let mut bypass = mode(&window, "bypassPermissions");
    bypass["id"] = 2.into();
    tell_server(&mut terminal, &bypass).await;
    shows(&mut window, "bypassPermissions").await;
    let again = mode(&window, "bypassPermissions");
    window.refuses(again).await;
    // There the first message asks, and after a yes no other does.
    let send = window.mine("session.send", &json!({"text":"go"}));
    let (id, question, tell) = window.held(send.clone()).await;
    assert!(question.text.contains("bypass mode"), "{}", question.text);
    tell.send(Answer::No).unwrap();
    assert_eq!(window.told(id).await["code"], "forbidden");
    let log = window.folder.join("fake-claude.log");
    let said = std::fs::read_to_string(&log).unwrap_or_default();
    assert!(!said.contains(r#""type":"user""#), "{said}");
    let (id, _, tell) = window.held(send.clone()).await;
    tell.send(YES).unwrap();
    assert_eq!(window.told(id).await["type"], "ok");
    window.event(|e| e["kind"] == "turn_ended").await;
    window.passes(send).await;
    let out = mode(&window, "default");
    window.send(out);
    shows(&mut window, "default").await;
    assert!(window.boxes.try_recv().is_err());
}

// Until Claude runs the thread's mode is `default`, whatever Claude's own
// settings start it in: the first message asks all the same.
#[tokio::test]
async fn claude_s_own_settings_without_approvals_ask_before_the_first_message() {
    let Some(stage) = Stage::new() else { return };
    let settings = |mode: &str| {
        let text = json!({"permissions":{"defaultMode":mode}}).to_string();
        std::fs::write(stage.temp.path().join("claude/settings.json"), text).unwrap();
    };
    settings("acceptEdits");
    let mut window = Window::on(&stage, &[]).await;
    let first = window.thread.clone();

    settings("bypassPermissions");
    let open = json!({"type":"session.open","cwd":window.folder});
    let made = window.ask(open).await;
    assert_eq!(made["result"]["session"]["mode"], "default", "{made}");
    window.thread = made["result"]["session"]["session_id"].clone();
    assert_ne!(window.thread, first);
    let send = window.mine("session.send", &json!({"text":"go"}));
    let (id, question, tell) = window.held(send.clone()).await;
    let named = question.text.contains("Claude's own settings");
    assert!(named, "{}", question.text);
    tell.send(Answer::No).unwrap();
    assert_eq!(window.told(id).await["code"], "forbidden");
    let (id, _, tell) = window.held(send.clone()).await;
    tell.send(YES).unwrap();
    assert_eq!(window.told(id).await["type"], "ok");
    window.event(|e| e["kind"] == "turn_ended").await;

    // With any other mode there, nothing asks.
    settings("acceptEdits");
    let open = json!({"type":"session.open","cwd":window.folder});
    let made = window.ask(open).await;
    window.thread = made["result"]["session"]["session_id"].clone();
    let send = window.mine("session.send", &json!({"text":"go"}));
    window.passes(send).await;
    assert!(window.boxes.try_recv().is_err());
}

/// The float the server mounts next, checked to be the models plugin's.
async fn list(got: &mut mpsc::UnboundedReceiver<Value>, title: &str) -> Value {
    let mount = until(got, |m| {
        m["message"]["type"] == "view.mount" && m["message"]["surface"]["kind"] == "float"
    })
    .await["message"]
        .take();
    let view = mount["view"].as_str().unwrap();
    assert!(view.starts_with("models/pick#w"), "{mount}");
    assert_eq!(mount["tree"]["c"][0]["p"]["text"], title, "{mount}");
    mount
}

/// A `view.event` on the float `mount` put there.
fn event(id: u64, mount: &Value, node: &[u32], event: &str, value: &str) -> Value {
    json!({"id":id,"type":"view.event","view":mount["view"],"node":node,"event":event,
           "value":value,"rev":mount["rev"]})
}

// The gate knows the plugin's lists by how they are drawn
// (`gate/floats.rs`): drawn otherwise by the plugin alone, this fails.
#[tokio::test]
async fn a_model_and_an_effort_are_chosen_in_the_plugin_s_own_lists() {
    let Some(stage) = Stage::new() else { return };
    let links = Arc::new(Links::new(Arc::new(NoDialogs)));
    let (link, _, mut got) = stage.open(&links).await;
    let folder = stage.temp.path().join("chat");
    links.picked().add(folder.to_str().unwrap().into());
    let open = json!({"id":2,"type":"session.open","cwd":folder});
    let made = answer(&links, link, &mut got, &open, Reach::Page).await;
    let thread = made["result"]["session"].clone();
    let command = |id: u64, name: &str| {
        json!({"id":id,"type":"command.run","session_id":thread["session_id"],
               "cwd":thread["cwd"],"name":name,"args":""})
    };
    let said = answer(&links, link, &mut got, &command(3, "mode"), Reach::Later).await;
    assert_eq!(said["code"], "forbidden", "{said}");

    links.send(link, &command(4, "model").to_string(), Reach::Later);
    let models = list(&mut got, "model").await;
    for refused in [
        event(5, &models, &[], "key", "2"),
        event(5, &models, &[1], "activate", "opus"),
        event(5, &models, &[1], "select", "no-such-model"),
    ] {
        let said = answer(&links, link, &mut got, &refused, Reach::Page).await;
        assert_eq!(said["code"], "forbidden", "{refused}: {said}");
    }
    let select = event(6, &models, &[1], "select", "opus");
    let said = answer(&links, link, &mut got, &select, Reach::Page).await;
    assert_eq!(said["type"], "ok", "{said}");
    let enter = event(7, &models, &[], "key", "enter");
    links.send(link, &enter.to_string(), Reach::Page);

    let efforts = list(&mut got, "effort").await;
    let select = event(8, &efforts, &[1], "select", "high");
    let said = answer(&links, link, &mut got, &select, Reach::Page).await;
    assert_eq!(said["type"], "ok", "{said}");
    let enter = event(9, &efforts, &[], "key", "enter");
    links.send(link, &enter.to_string(), Reach::Page);
    let set = until(&mut got, |m| {
        m["message"]["type"] == "sessions_changed"
            && m["message"]["sessions"][0]["effort"] == "high"
    })
    .await;
    assert_eq!(set["message"]["sessions"][0]["model"], "opus", "{set}");

    // Closed, it takes nothing more; the server says so, or the gate does.
    links.send(link, &command(10, "model").to_string(), Reach::Later);
    let models = list(&mut got, "model").await;
    let esc = event(11, &models, &[], "key", "esc");
    let said = answer(&links, link, &mut got, &esc, Reach::Page).await;
    assert_eq!(said["type"], "ok", "{said}");
    let enter = event(12, &models, &[], "key", "enter");
    let said = answer(&links, link, &mut got, &enter, Reach::Page).await;
    assert_eq!(said["type"], "error", "{said}");
}

// `/mode` draws in the very float `/model` does. The page cannot run it, so
// the window does before the page has it.
#[tokio::test]
async fn the_list_of_modes_can_only_be_closed() {
    let Some(stage) = Stage::new() else { return };
    let (mut client, _) = stage.hello().await;
    let folder = stage.temp.path().join("chat");
    let open = json!({"id":2,"type":"session.open","cwd":folder});
    client.send(&open).await.unwrap();
    let made = loop {
        let message = client.next_value_within(WAIT).await.unwrap();
        if message["id"] == 2 {
            break message;
        }
    };
    let thread = made["result"]["session"].clone();
    let command = json!({"id":3,"type":"command.run","session_id":thread["session_id"],
                         "cwd":thread["cwd"],"name":"mode","args":""});
    client.send(&command).await.unwrap();
    let links = Arc::new(Links::new(Arc::new(NoDialogs)));
    let (link, mut got) = add(&links, client);

    let modes = list(&mut got, "permission mode").await;
    let ids = modes["tree"]["c"][1]["p"]["items"].to_string();
    assert!(ids.contains("bypassPermissions"), "{ids}");
    for refused in [
        event(5, &modes, &[1], "select", "bypassPermissions"),
        event(5, &modes, &[1], "select", "default"),
        event(5, &modes, &[1], "activate", "plan"),
        event(5, &modes, &[], "key", "5"),
        event(5, &modes, &[], "key", "enter"),
    ] {
        let said = answer(&links, link, &mut got, &refused, Reach::Later).await;
        assert_eq!(said["code"], "forbidden", "{refused}: {said}");
    }
    let esc = event(6, &modes, &[], "key", "esc");
    let said = answer(&links, link, &mut got, &esc, Reach::Page).await;
    assert_eq!(said["type"], "ok", "{said}");
    let all = json!({"id":7,"type":"sessions.list"});
    let listed = answer(&links, link, &mut got, &all, Reach::Page).await;
    assert_eq!(listed["result"]["sessions"][0]["mode"], "default");
}

#[tokio::test]
async fn a_server_stopped_on_purpose_says_so_before_the_link_closes() {
    let Some(stage) = Stage::new() else { return };
    let links = Arc::new(Links::new(Arc::new(NoDialogs)));
    let (_, _, mut got) = stage.open(&links).await;
    stop(&stage.address.home).await;
    until(&mut got, |m| m["message"]["type"] == "server_stopping").await;
    let closed = until(&mut got, |m| m["type"] == "closed").await;
    assert_eq!(closed, json!({"type":"closed"}));
}

#[tokio::test]
async fn a_config_that_does_not_parse_is_what_the_error_says() {
    let Some(stage) = Stage::new() else { return };
    std::fs::write(stage.address.home.join("config.toml"), "claude = [").unwrap();
    let server = || Ok(stage.command());
    let error = start::connect_or_start(&stage.address, server, start::START_TIMEOUT)
        .await
        .err()
        .unwrap();
    assert_eq!(error.kind, Kind::Failed);
    assert!(
        error.message.contains("stopped before it listened"),
        "{error}"
    );
    // The last line of its log, without the time: what is wrong in the file.
    let log = std::fs::read_to_string(stage.address.log()).unwrap();
    let last = log.trim_end().lines().last().unwrap();
    let last = last.trim_start_matches(|c: char| c.is_ascii_digit()).trim();
    assert!(!last.is_empty() && error.message.contains(last), "{error}");
}

// Its own process group: a signal to the app's (ctrl+c in the terminal it
// was started from) does not reach the server.
#[cfg(unix)]
#[tokio::test]
async fn the_server_is_in_a_process_group_of_its_own() {
    use std::os::unix::fs::PermissionsExt;
    let temp = tempfile::tempdir().unwrap();
    let address = Address::of(&temp.path().join("h7")).unwrap();
    let script = temp.path().join("server");
    let out = temp.path().join("groups");
    let text = format!(
        "#!/bin/sh\necho $$ $(ps -o pgid= -p $$) > '{}'\n",
        out.display()
    );
    std::fs::write(&script, text).unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    let server = || Ok(start::command(&script, &address.home));
    let started = start::connect_or_start(&address, server, start::START_TIMEOUT).await;
    assert!(started.is_err());
    let groups = std::fs::read_to_string(&out).unwrap();
    let (pid, group) = groups.trim().split_once(' ').unwrap();
    assert_eq!(pid, group.trim());
}

/// Set in the process that stands for the app: where it puts its answers.
#[cfg(unix)]
const APP_SAYS: &str = "H7_TEST_APP_SAYS";

/// Opens a link twice, as the page does when the app starts and when a
/// second window opens, and writes down what the page is told.
#[cfg(unix)]
async fn be_the_app(says: &Path) {
    let links = Arc::new(Links::new(Arc::new(NoDialogs)));
    let mut told = Vec::new();
    for _ in 0..2 {
        let (page, _got) = mpsc::unbounded_channel();
        let opened = commands::open(&links, true, Declared::default(), TestPage(page)).await;
        told.push(serde_json::to_value(opened.unwrap()).unwrap());
    }
    std::fs::write(says, json!(told).to_string()).unwrap();
}

/// A script at `file`, written by another process: Linux runs no file that
/// a program just being started here may still hold open for writing.
#[cfg(unix)]
fn script(file: &Path, body: &str) {
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    let write = r##"printf '#!/bin/sh\n%s\n' "$1" > "$2" && chmod 755 "$2""##;
    let done = Command::new("/bin/sh")
        .args(["-c", write, "sh", body])
        .arg(file)
        .status();
    assert!(done.unwrap().success());
}

/// What the login shell sets as the API key.
#[cfg(unix)]
const SECRET: &str = "sk-of-the-login-shell";

// The whole way, in a process of its own for its environment: the app starts
// the server with the PATH it worked out, and the page hears what is missing
// from the window that started it only.
#[cfg(unix)]
#[tokio::test]
async fn a_server_the_app_starts_has_the_user_s_path_and_the_page_hears_what_it_lacks() {
    if let Some(says) = std::env::var_os(APP_SAYS) {
        return be_the_app(Path::new(&says)).await;
    }
    // Only a machine with a claude for all its users has one here.
    let everywhere = ["/opt/homebrew/bin", "/usr/local/bin", "/usr/bin", "/bin"]
        .iter()
        .any(|dir| Path::new(dir).join("claude").exists());
    let nowhere = if everywhere {
        json!([])
    } else {
        json!(["claude"])
    };
    for (term, claude, lacks) in [
        (None, Some("shell"), json!([])),
        (Some("xterm-256color"), Some("home/.local/bin"), json!([])),
        (None, None, nowhere),
    ] {
        let Some(stage) = Stage::new() else { return };
        let at = |name: &str| stage.temp.path().join(name);
        for dir in ["own", "shell", "home/.local/bin"] {
            std::fs::create_dir_all(at(dir)).unwrap();
        }
        if let Some(folder) = claude {
            script(&at(folder).join("claude"), "exit 1");
        }
        script(
            &at("login-shell"),
            &format!(
                "PATH='{}'; export PATH; ANTHROPIC_API_KEY={SECRET}; \
                 export ANTHROPIC_API_KEY; H7_HOME=/elsewhere; export H7_HOME; eval \"$4\"",
                at("shell").display()
            ),
        );
        // The app sees no claude in config.toml; the server then gets the
        // fake one there, so that it never runs another.
        let config = stage.address.home.join("config.toml");
        std::fs::rename(&config, at("config.toml")).unwrap();
        let server = format!(
            "echo \"$PATH\" > '{}'\necho \"$ANTHROPIC_API_KEY $H7_HOME\" > '{}'\nread -r line < '{}'\n\
             printf '%s\\n' \"$line\" > '{}' && exec '{}' \"$@\"",
            at("path").display(),
            at("key").display(),
            at("config.toml").display(),
            config.display(),
            stage.server.display()
        );
        script(&at("server"), &server);

        let mut app = Command::new(std::env::current_exe().unwrap());
        app.args(["--exact", "--nocapture"])
            .arg("a_server_the_app_starts_has_the_user_s_path_and_the_page_hears_what_it_lacks");
        stage.apart(&mut app);
        app.env(APP_SAYS, at("says"))
            .env("H7_SERVER", at("server"))
            .env("HOME", at("home"))
            .env("SHELL", at("login-shell"))
            .env("PATH", at("own"))
            .env_remove("ANTHROPIC_API_KEY")
            .env_remove("TERM");
        if let Some(term) = term {
            app.env("TERM", term);
        }
        let done = tokio::task::spawn_blocking(move || app.status()).await;
        assert!(done.unwrap().unwrap().success());

        // The server has the shell's key, and the window and the log do not.
        let says = std::fs::read_to_string(at("says")).unwrap();
        let log = std::fs::read_to_string(stage.address.log()).unwrap_or_default();
        assert!(!says.contains(SECRET) && !log.contains(SECRET));
        let key = std::fs::read_to_string(at("key")).unwrap();
        let home = stage.address.home.display();
        let set = if term.is_none() { SECRET } else { "" };
        assert_eq!(key, format!("{set} {home}\n"));
        let says: Value = serde_json::from_str(&says).unwrap();
        assert_eq!(says[0]["lacks"], lacks, "{term:?}, {claude:?}: {says}");
        assert_eq!(says[1].get("lacks"), None, "{says}");
        assert_eq!(says[0]["hello"]["epoch"], says[1]["hello"]["epoch"]);

        let path = std::fs::read_to_string(at("path")).unwrap();
        let path: Vec<PathBuf> = std::env::split_paths(path.trim_end()).collect();
        let first = match term {
            None => vec![at("shell"), at("own"), at("home/.local/bin")],
            Some(_) => vec![at("own"), at("home/.local/bin")],
        };
        assert!(path.starts_with(&first), "{term:?}: {path:?}");
    }
}

/// A view as this window has it: what its mount and its patches say.
struct Shown {
    view: String,
    rev: u64,
    tree: Value,
    surface: Value,
}

/// What the server says of a list or table whose row is `id`.
fn lists(node: &Value, rows: &str, id: &str) -> bool {
    (node["p"][rows].as_array()).is_some_and(|rows| rows.iter().any(|row| row["id"] == id))
}

impl Window {
    /// The first message `wanted` picks that no other call of this took.
    async fn message(&mut self, wanted: impl Fn(&Value) -> bool) -> Value {
        if let Some(at) = self.passed.iter().position(|m| wanted(&m["message"])) {
            return self.passed.remove(at).unwrap()["message"].take();
        }
        let passed = &mut self.passed;
        let reading = async {
            loop {
                let mut next = self.got.recv().await.unwrap();
                if wanted(&next["message"]) {
                    return next["message"].take();
                }
                passed.push_back(next);
            }
        };
        match timeout(WAIT, reading).await {
            Ok(message) => message,
            Err(_) => panic!("it did not come: {:#?}", self.passed),
        }
    }

    fn run(&self, name: &str, args: &str) -> Value {
        let more = json!({"cwd":self.folder,"name":name,"args":args});
        self.mine("command.run", &more)
    }

    /// The next view of `name` (`usage/turns`) that comes, as `kind`.
    async fn shows(&mut self, name: &str, kind: &str) -> Shown {
        let start = format!("{name}#w");
        let mounts = |m: &Value| {
            m["type"] == "view.mount" && m["view"].as_str().unwrap().starts_with(&start)
        };
        let mut mount = self.message(mounts).await;
        assert_eq!(mount["surface"]["kind"], kind, "{mount}");
        Shown {
            view: mount["view"].as_str().unwrap().into(),
            rev: mount["rev"].as_u64().unwrap(),
            tree: mount["tree"].take(),
            surface: mount["surface"].take(),
        }
    }

    /// Takes in the next patch of `shown`: today each is of the whole tree.
    async fn patch(&mut self, shown: &mut Shown) {
        let patch = self.message(|m| m["type"] == "view.patch" && m["view"] == shown.view);
        let mut patch = patch.await;
        shown.rev = patch["rev"].as_u64().unwrap();
        for op in patch["ops"].as_array_mut().unwrap() {
            assert_eq!((&op["op"], &op["path"]), (&json!("replace"), &json!([])));
            shown.tree = op["node"].take();
        }
    }

    /// Follows `shown` until its tree is `wanted`.
    async fn becomes(&mut self, shown: &mut Shown, wanted: impl Fn(&Value) -> bool) {
        while !wanted(&shown.tree) {
            self.patch(shown).await;
        }
    }

    fn event_on(shown: &Shown, node: &[u32], kind: &str, value: &Value) -> Value {
        json!({"type":"view.event","view":shown.view,"node":node,"event":kind,
               "value":value,"rev":shown.rev})
    }

    /// Sends an event as the page does: again if the view changed under it.
    async fn does(&mut self, shown: &mut Shown, node: &[u32], kind: &str, value: &str) {
        loop {
            let request = Window::event_on(shown, node, kind, &json!(value));
            let said = self.ask(request.clone()).await;
            assert_eq!(said["type"], "ok", "{request}: {said}");
            if said["result"]["stale"] != true {
                return;
            }
            self.patch(shown).await;
        }
    }

    async fn takes_no(&mut self, shown: &Shown, node: &[u32], kind: &str, value: Value) {
        let request = Window::event_on(shown, node, kind, &value);
        self.refuses(request).await;
    }

    async fn closed(&mut self, shown: &Shown) {
        self.message(|m| m["type"] == "view.unmount" && m["view"] == shown.view)
            .await;
    }

    /// Waits for a toast that says `words`; one that warns is a notice.
    async fn toast(&mut self, words: &str) {
        self.message(|m| {
            let piece = &m["piece"];
            let said = match piece["kind"].as_str() {
                Some("notice") => &piece["text"],
                _ if piece["name"] == "toast" => &piece["arg"],
                _ => return false,
            };
            said.as_str().is_some_and(|said| said.contains(words))
        })
        .await;
    }

    /// Sends `request` and gives its question the user's `answer`.
    async fn decides(&mut self, request: Value, answer: Answer) -> (Question, Value) {
        let (id, question, tell) = self.held(request).await;
        tell.send(answer).unwrap();
        (question, self.told(id).await)
    }

    /// One whole turn, so that the thread has a chat.
    async fn turn(&mut self) {
        self.start();
        self.event(|e| e["kind"] == "turn_ended").await;
    }
}

fn git(folder: &Path, args: &[&str]) -> String {
    let done = Command::new("git")
        .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
        .args(["-c", "commit.gpgsign=false", "-c", "core.hooksPath="])
        .args(args)
        .current_dir(folder)
        .output()
        .unwrap();
    assert!(done.status.success(), "git {args:?}: {done:?}");
    String::from_utf8(done.stdout).unwrap()
}

#[tokio::test]
async fn the_usage_screens_are_read_and_closed() {
    let Some(stage) = Stage::new() else { return };
    let end = json!({"type":"result","subtype":"success","is_error":false,"result":"done",
                     "session_id":"c"});
    let mut window = Window::on(&stage, &[end]).await;
    // The plugin loads with the first command and writes down turns from
    // then on; a thread's first may end before it knows the chat.
    let none = window.run("usage", "0");
    window.passes(none).await;
    window.toast("give a whole number of days").await;
    window.turn().await;
    window.turn().await;
    for wrong in ["x", "-1", "7 8"] {
        let wrong = window.run("usage", wrong);
        window.refuses(wrong).await;
    }
    let usage = window.run("usage", "7");
    window.passes(usage).await;
    let mut usage = window.shows("usage/usage", "screen").await;
    assert_eq!(usage.tree["c"][1]["t"], "Tabs", "{}", usage.tree);
    for (node, kind, value) in [
        (&[1][..], "select", json!("no-such")),
        (&[1], "activate", json!("model")),
        (&[1], "select", json!(1)),
        (&[], "select", json!("model")),
        (&[], "key", json!("q")),
        (&[], "key", json!("1")),
        (&[1, 0], "select", json!("no-such")),
    ] {
        window.takes_no(&usage, node, kind, value).await;
    }
    let tab = |tree: &Value| tree["c"][1]["p"]["selected"].clone();
    window.does(&mut usage, &[], "key", "tab").await;
    window
        .becomes(&mut usage, |tree| tab(tree) == "model")
        .await;
    window.does(&mut usage, &[1], "select", "thread").await;
    window
        .becomes(&mut usage, |tree| tab(tree) == "thread")
        .await;
    // The turn is written down a little after it ended.
    let row = |tree: &Value| {
        let row = &tree["c"][1]["c"][0]["p"]["rows"][0]["id"];
        row.as_str().map(String::from)
    };
    let late = Instant::now() + WAIT;
    while row(&usage.tree).is_none() {
        assert!(Instant::now() < late, "no thread in {}", usage.tree);
        window.does(&mut usage, &[], "key", "r").await;
        // A read that changes nothing sends nothing to wait for.
        tokio::time::sleep(Duration::from_millis(50)).await;
        // Its answer comes after the patches that are ready by then.
        let list = window.ask(json!({"type":"sessions.list"})).await;
        assert_eq!(list["type"], "ok", "{list}");
        let patches = |m: &Value| m["type"] == "view.patch" && m["view"] == usage.view;
        let ready = window.passed.iter().filter(|m| patches(&m["message"]));
        for _ in 0..ready.count() {
            window.patch(&mut usage).await;
        }
    }
    let chat = row(&usage.tree).unwrap();
    window.does(&mut usage, &[1, 0], "select", &chat).await;
    window.does(&mut usage, &[], "key", "enter").await;

    let mut turns = window.shows("usage/turns", "screen").await;
    let turn = turns.tree["c"][1]["p"]["rows"][0]["id"].clone();
    window
        .does(&mut turns, &[1], "select", turn.as_str().unwrap())
        .await;
    window.takes_no(&turns, &[], "key", json!("enter")).await;
    window.takes_no(&turns, &[1], "activate", turn).await;
    // One after the other; closed, they take nothing.
    for mut shown in [turns, usage] {
        window.does(&mut shown, &[], "key", "esc").await;
        window.takes_no(&shown, &[], "key", json!("esc")).await;
        window.takes_no(&shown, &[], "key", json!("tab")).await;
    }
    assert!(window.boxes.try_recv().is_err());
}

#[tokio::test]
async fn a_chat_is_named_in_the_plugin_s_field() {
    let Some(stage) = Stage::new() else { return };
    let mut window = Window::on(&stage, &[]).await;
    window.turn().await;
    let rename = window.run("rename", "");
    window.passes(rename.clone()).await;
    let mut field = window.shows("chats/rename", "float").await;
    assert_eq!(field.tree["t"], "TextField", "{}", field.tree);
    assert_eq!(field.surface["keys"], json!(["enter"]));
    for (node, kind, value) in [
        (&[][..], "change", json!("two\nlines")),
        (&[], "change", json!("x".repeat(2000))),
        (&[], "change", json!(["x"])),
        (&[], "submit", json!("x")),
        (&[], "key", json!("tab")),
        (&[0], "change", json!("x")),
    ] {
        window.takes_no(&field, node, kind, value).await;
    }
    window.does(&mut field, &[], "change", "A better").await;
    window
        .does(&mut field, &[], "change", "A better name")
        .await;
    window.does(&mut field, &[], "key", "enter").await;
    window.toast("renamed to A better name").await;
    window.closed(&field).await;
    window.takes_no(&field, &[], "key", json!("enter")).await;

    // Closed with esc it names nothing, and opens again.
    window.passes(rename).await;
    let mut field = window.shows("chats/rename", "float").await;
    window.does(&mut field, &[], "change", "Not this").await;
    window.does(&mut field, &[], "key", "esc").await;
    window.takes_no(&field, &[], "key", json!("enter")).await;
    let list = json!({"type":"sessions.list"});
    let threads = window.ask(list).await["result"]["sessions"].to_string();
    assert!(threads.contains("A better name"), "{threads}");
    assert!(!threads.contains("Not this"), "{threads}");
}

#[tokio::test]
async fn worktrees_are_listed_and_change_only_with_a_yes() {
    let Some(stage) = Stage::new() else { return };
    let folder = stage.temp.path().join("chat");
    git(&folder, &["init", "-q", "-b", "main"]);
    git(&folder, &["commit", "-q", "--allow-empty", "-m", "one"]);
    let mut window = Window::on(&stage, &[]).await;
    window.turn().await;
    let trees = stage.temp.path().join("chat.worktrees");
    let branches = || git(&folder, &["branch", "--format=%(refname:short)"]);

    for wrong in [
        "new",
        "new -f",
        "new ../x",
        "rm a b",
        "prune all",
        "remove a",
    ] {
        let wrong = window.run("wt", wrong);
        window.refuses(wrong).await;
    }
    // A no changes nothing, and a yes does what was shown.
    let new = window.run("wt", "new fix/one");
    let (question, said) = window.decides(new.clone(), Answer::No).await;
    assert!(question.text.contains("│ fix/one"), "{}", question.text);
    assert!(!question.text.contains("An agent"), "{}", question.text);
    let shown = format!("│ {}", folder.to_str().unwrap());
    assert!(question.text.contains(&shown), "{}", question.text);
    assert_eq!(said["code"], "forbidden", "{said}");
    assert!(!trees.exists());
    let (_, said) = window.decides(new, YES).await;
    assert_eq!(said["type"], "ok", "{said}");
    window.toast("worktree fix/one at").await;
    assert!(trees.join("fix-one").is_dir());

    // The list: a row without a thread says so, and one with a thread opens it.
    let list = window.run("wt", "list");
    window.passes(list).await;
    let mut list = window.shows("worktrees/worktrees", "float").await;
    let ids: Vec<String> = (list.tree["p"]["rows"].as_array().unwrap().iter())
        .map(|row| row["id"].as_str().unwrap().into())
        .collect();
    assert_eq!(ids.len(), 2, "{}", list.tree);
    for (node, kind, value) in [
        (&[][..], "activate", json!("/")),
        (&[], "change", json!(ids[0])),
        (&[], "key", json!("enter")),
        (&[0], "activate", json!(ids[0])),
    ] {
        window.takes_no(&list, node, kind, value).await;
    }
    window.does(&mut list, &[], "select", &ids[1]).await;
    window.does(&mut list, &[], "activate", &ids[1]).await;
    window.toast("fix/one has no live thread").await;
    window.does(&mut list, &[], "activate", &ids[0]).await;
    window.closed(&list).await;
    let thread = window.thread.clone();
    let opens = |m: &Value| m["piece"]["name"] == "open_session" && m["piece"]["arg"] == thread;
    window.message(opens).await;

    // Removed, folder and branch.
    let rm = window.run("wt", "rm fix/one");
    let (_, said) = window.decides(rm.clone(), Answer::No).await;
    assert_eq!(said["code"], "forbidden", "{said}");
    assert!(trees.join("fix-one").is_dir());
    let (question, said) = window.decides(rm, YES).await;
    assert!(question.text.contains("│ fix/one"), "{}", question.text);
    assert_eq!(said["type"], "ok", "{said}");
    window.toast("removed worktree and branch fix/one").await;
    assert!(!trees.join("fix-one").exists());
    assert_eq!(branches().trim(), "main");

    // With a task an agent starts there, and the box says so.
    let new = window.run("wt", "new two Fix the build");
    let (question, said) = window.decides(new, YES).await;
    assert!(
        question.text.contains("An agent starts"),
        "{}",
        question.text
    );
    assert!(
        question.text.contains("│ Fix the build"),
        "{}",
        question.text
    );
    assert_eq!(said["type"], "ok", "{said}");
    let opens = |m: &Value| m["piece"]["name"] == "open_session" && m["piece"]["arg"] != thread;
    window.message(opens).await;
    told(&trees.join("two"), |log| log.contains("Fix the build")).await;

    // One whose folder is gone is forgotten.
    git(&folder, &["worktree", "add", "-q", "-b", "lost", "../lost"]);
    std::fs::remove_dir_all(stage.temp.path().join("lost")).unwrap();
    let prune = window.run("wt", "prune");
    let (_, said) = window.decides(prune, YES).await;
    assert_eq!(said["type"], "ok", "{said}");
    window.toast("worktree prune done").await;
    assert!(!git(&folder, &["worktree", "list"]).contains("lost"));
    assert!(window.boxes.try_recv().is_err());
}

// An agent asks for a message sent to it, and to take over a thread.
#[tokio::test]
async fn a_folder_is_trusted_for_the_agent_that_asks() {
    for taking_over in [false, true] {
        let Some(stage) = Stage::new() else { return };
        // It never runs: the folder is not trusted when it is asked to.
        let fake = stage
            .server
            .with_file_name(format!("fake-claude{}", std::env::consts::EXE_SUFFIX));
        let config = stage.address.home.join("config.toml");
        let before = std::fs::read_to_string(&config).unwrap();
        let default = if taking_over { "claude" } else { "codex" };
        let config_text = format!(
            "default_backend = \"{default}\"\n{before}\n[backends.codex]\nenabled = true\nprogram = {}\n",
            json!(fake)
        );
        std::fs::write(&config, config_text).unwrap();
        let mut window = Window::on(&stage, &[]).await;
        if taking_over {
            window.turn().await;
            let open = window.run("backend", "");
            window.passes(open).await;
            let mut list = window.shows("backend/pick", "float").await;
            window.does(&mut list, &[1], "select", "codex").await;
            let enter = Window::event_on(&list, &[], "key", &json!("enter"));
            window.decides(enter, YES).await;
        } else {
            let send = window.mine("session.send", &json!({"text":"hello"}));
            window.send(send);
        }
        let pick = window.message(|m| m["piece"]["kind"] == "pick").await;
        tokio::time::sleep(GUARD).await;
        let trust = json!({"type":"ui.reply","ui_id":pick["ui_id"],"value":0});
        let (question, said) = window.decides(trust, YES).await;
        assert!(
            question.text.contains("Codex CLI runs only in a folder"),
            "{pick}: {}",
            question.text
        );
        assert_eq!(said["type"], "ok", "{said}");
        let trusted = std::fs::read_to_string(stage.address.home.join("trusted.json")).unwrap();
        assert!(trusted.contains("chat"), "{trusted}");
    }
}

#[tokio::test]
async fn an_agent_is_changed_in_the_plugin_s_list_only_with_a_yes() {
    let Some(stage) = Stage::new() else { return };
    // Neither is sent a message here, so neither program runs.
    let fake = stage
        .server
        .with_file_name(format!("fake-claude{}", std::env::consts::EXE_SUFFIX));
    let config = stage.address.home.join("config.toml");
    let agents = format!(
        "\n[backends.codex]\nenabled = true\nprogram = {fake}\n\
         [backends.mine]\nkind = \"acp\"\nname = \"My agent\"\ncommand = [{fake}]\nenabled = true\n",
        fake = json!(fake)
    );
    let before = std::fs::read_to_string(&config).unwrap();
    std::fs::write(&config, before + &agents).unwrap();
    // Codex takes over only where the folder is trusted.
    let folder = stage.temp.path().join("chat").canonicalize().unwrap();
    let folder = folder.to_str().unwrap().to_string();
    let folder = match cfg!(windows) {
        true => folder.trim_start_matches(r"\\?\").to_lowercase(),
        false => folder,
    };
    let trusted = json!({"version":1,"folders":[folder]});
    std::fs::write(stage.address.home.join("trusted.json"), trusted.to_string()).unwrap();
    let mut window = Window::on(&stage, &[]).await;
    window.turn().await;

    for wrong in ["codex", "--new", "codex --new"] {
        let wrong = window.run("backend", wrong);
        window.refuses(wrong).await;
    }
    let mut nowhere = window.run("backend", "");
    nowhere.as_object_mut().unwrap().remove("session_id");
    window.refuses(nowhere).await;

    let open = window.run("backend", "");
    window.passes(open.clone()).await;
    let mut list = window.shows("backend/pick", "float").await;
    assert!(lists(&list.tree["c"][1], "items", "codex"), "{}", list.tree);
    for (node, kind, value) in [
        (&[][..], "key", json!("2")),
        (&[], "key", json!("tab")),
        (&[1], "activate", json!("codex")),
        (&[1], "select", json!("no-such")),
        (&[0], "select", json!("codex")),
    ] {
        window.takes_no(&list, node, kind, value).await;
    }
    window.does(&mut list, &[1], "select", "codex").await;
    let enter = Window::event_on(&list, &[], "key", &json!("enter"));
    let (question, said) = window.decides(enter.clone(), Answer::No).await;
    assert!(
        question.text.contains("Codex CLI takes over this thread"),
        "{}",
        question.text
    );
    let folder = format!("│ {}", window.folder.to_str().unwrap());
    assert!(question.text.contains(&folder), "{}", question.text);
    assert_eq!(said["code"], "forbidden", "{said}");

    // Another choice while the box is up: the yes was not for that one.
    let (id, _, tell) = window.held(enter.clone()).await;
    window.does(&mut list, &[1], "select", "mine").await;
    tell.send(YES).unwrap();
    let said = window.told(id).await;
    assert_eq!(said["message"], "what the user said yes to has changed");

    window.does(&mut list, &[1], "select", "codex").await;
    let (_, said) = window.decides(enter, YES).await;
    assert_eq!(said["type"], "ok", "{said}");
    window.closed(&list).await;
    let thread = window.thread.clone();
    let on_codex = |m: &Value| {
        let said = m["event"]["text"].as_str().unwrap_or_default();
        m["session_id"] == thread && said.starts_with("This thread is on Codex CLI now")
    };
    window.message(on_codex).await;

    // One that cannot take over gets a new thread, and the box says that.
    window.passes(open).await;
    let mut list = window.shows("backend/pick", "float").await;
    window.does(&mut list, &[1], "select", "mine").await;
    let enter = Window::event_on(&list, &[], "key", &json!("enter"));
    let (question, said) = window.decides(enter, YES).await;
    assert!(
        question.text.contains("My agent opens a new, empty thread"),
        "{}",
        question.text
    );
    assert_eq!(said["type"], "ok", "{said}");
    let opens = |m: &Value| m["piece"]["name"] == "open_session" && m["piece"]["arg"] != thread;
    window.message(opens).await;
    assert!(window.boxes.try_recv().is_err());
}

#[tokio::test]
async fn the_mark_of_an_approval_rule_is_pressed_on_the_window_s_own_thread() {
    let Some(stage) = Stage::new() else { return };
    let config = stage.address.home.join("config.toml");
    let before = std::fs::read_to_string(&config).unwrap();
    let rule = "\n[plugins.approvals]\nask = [\"Bash(ls*)\"]\n";
    std::fs::write(&config, before + rule).unwrap();
    let uses = json!({"type":"assistant","session_id":"c","parent_tool_use_id":null,"message":{
        "id":"m","type":"message","role":"assistant","model":"fake","content":[
            {"type":"tool_use","id":"ask-1","name":"Bash","input":{"command":"ls"}}]}});
    let mut window = Window::on(&stage, &[uses, may_run("ask-1", "ls")]).await;
    window.start();
    let mut mark = window.shows("approvals/matched", "decoration").await;
    assert_eq!(mark.surface["place"], "gutter");
    for (node, kind, value) in [
        (&[][..], "key", json!("esc")),
        (&[], "select", json!("x")),
        (&[], "activate", json!("x")),
        (&[0], "activate", json!(null)),
    ] {
        window.takes_no(&mark, node, kind, value).await;
    }
    let press = Window::event_on(&mark, &[], "activate", &json!(null));
    window.passes(press).await;
    window.toast("matches Bash(ls*)").await;
    mark.view = mark.view.replace("ask-1", "ask-2");
    window.takes_no(&mark, &[], "activate", json!(null)).await;
}

// What installs a plugin, sets any mode or files a report does not run by the
// page alone.
#[tokio::test]
async fn the_commands_that_publish_or_install_are_refused_or_asked_about() {
    let Some(stage) = Stage::new() else { return };
    let mut window = Window::on(&stage, &[]).await;
    for (name, args) in [
        ("plugin", "install x"),
        ("plugin", "update"),
        ("mode", ""),
        ("mode", "plan"),
    ] {
        let request = window.run(name, args);
        window.refuses(request).await;
    }
    let report = window.run("dispatch", "The list is empty");
    let (question, said) = window.decides(report, Answer::No).await;
    assert!(question.text.contains("The list is empty"));
    assert_eq!(said["code"], "forbidden", "{said}");
    // The list of reports, which are none here.
    let list = window.run("dispatch", "status");
    window.passes(list).await;
    window.shows("dispatch/status", "float").await;
}

/// Puts the test's own plugin, of a command with a float and one with a
/// screen, where the user's are.
fn own_plugin(stage: &Stage) {
    let from = Path::new(env!("CARGO_MANIFEST_DIR")).join("../test/plugin/notes");
    let to = stage.address.home.join("scripts/notes");
    std::fs::create_dir_all(to.join("src")).unwrap();
    for file in ["plugin.toml", "src/init.luau"] {
        std::fs::copy(from.join(file), to.join(file)).unwrap();
    }
}

#[tokio::test]
async fn a_plugin_of_the_user_s_own_is_used_after_one_yes() {
    let Some(stage) = Stage::new() else { return };
    own_plugin(&stage);
    let mut window = Window::on(&stage, &[]).await;
    // Whose it is comes with the list: before that no yes could be for it.
    let notes = window.run("notes", "");
    window.refuses(notes.clone()).await;
    let list = window.mine(
        "commands.list",
        &json!({"cwd":stage.temp.path().join("chat")}),
    );
    let listed = window.ask(list).await;
    assert!(listed.to_string().contains("\"notes\""), "{listed}");

    let (question, said) = window.decides(notes.clone(), Answer::No).await;
    assert!(question.text.contains("│ notes"), "{}", question.text);
    assert_eq!(said["code"], "forbidden", "{said}");
    let (_, said) = window.decides(notes, YES).await;
    assert_eq!(said["result"]["handled"], true, "{said}");

    // The float: a row it has, and nothing it does not take.
    let mut float = window.shows("notes/list", "float").await;
    window.takes_no(&float, &[], "key", json!("x")).await;
    window
        .takes_no(&float, &[], "activate", json!("three"))
        .await;
    window.does(&mut float, &[], "activate", "two").await;
    // The screen it opens, by the same yes.
    let mut page = window.shows("notes/page", "screen").await;
    window
        .becomes(&mut page, |tree| tree.to_string().contains("opened two"))
        .await;
    window.does(&mut page, &[], "key", "r").await;
    window
        .becomes(&mut page, |tree| tree.to_string().contains("pressed r"))
        .await;
    window.does(&mut page, &[1, 0], "change", "milk").await;
    window
        .becomes(&mut page, |tree| tree.to_string().contains("milk"))
        .await;
    let submit = Window::event_on(&page, &[1], "submit", &Value::Null);
    window.passes(submit).await;
    window
        .becomes(&mut page, |tree| tree.to_string().contains("saved milk"))
        .await;
    window.does(&mut page, &[], "key", "esc").await;
    window.takes_no(&page, &[], "key", json!("r")).await;
    let note = window.run("note", "buy\nmilk");
    window.passes(note).await;
    assert!(window.boxes.try_recv().is_err());
}

#[tokio::test]
async fn the_plugins_are_shown_and_none_is_changed() {
    let Some(stage) = Stage::new() else { return };
    let mut window = Window::on(&stage, &[]).await;
    let run = window.run("plugins", "");
    window.passes(run).await;
    let mut list = window.shows("manager/plugins", "screen").await;
    window
        .becomes(&mut list, |tree| tree.to_string().contains("worktrees"))
        .await;
    for key in ["d", "u", "U", "x", "r", "i", "s"] {
        window.takes_no(&list, &[], "key", json!(key)).await;
    }
    window.does(&mut list, &[], "key", "tab").await;
    window.does(&mut list, &[], "key", "esc").await;
    window.takes_no(&list, &[], "key", json!("tab")).await;
}
