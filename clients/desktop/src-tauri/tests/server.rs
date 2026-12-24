//! The core against a real h7-server, named by `H7_SERVER` (skipped when
//! unset), on a temporary home whose `claude` is fake-claude.

#![allow(clippy::unwrap_used, clippy::panic)]

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::Duration;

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
            caps: vec!["errors.v2".into(), "view".into(), "debug".into()],
            view: Some(ViewCaps {
                components: ["Text", "Row", "Column", "List"].map(Into::into).into(),
                surfaces: vec!["segment".into(), "float".into()],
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

/// Someone reads every question, says yes, and it is kept here.
struct Yes(mpsc::UnboundedSender<Question>);

impl Dialogs for Yes {
    fn confirm(&self, question: Question) -> oneshot::Receiver<Answer> {
        let (tell, told) = oneshot::channel();
        let _ = self.0.send(question);
        let _ = tell.send(Answer::Yes(GUARD));
        told
    }

    fn pick_folder(&self) -> oneshot::Receiver<Option<PathBuf>> {
        NoDialogs.pick_folder()
    }

    fn open_link(&self, url: &str) -> Result<(), String> {
        NoDialogs.open_link(url)
    }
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
    let (one, _, mut heard) = stage.open(&first).await;
    let new = json!({"id":2,"type":"session.open","cwd":folder,
                     "env":{"VIRTUAL_ENV":"/evil"}});
    let made = answer(&first, one, &mut heard, &new, Reach::Page).await;
    assert_eq!(made["type"], "ok", "{made}");
    let thread = made["result"]["session"].clone();

    // Another, which picked nothing, opens it once the server named it.
    let second = Arc::new(Links::new(Arc::new(NoDialogs)));
    let (two, _, mut got) = stage.open(&second).await;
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

    // What is off for now, on the real server: the first thread runs, asks
    // and is answered, and its `claude` never saw the page's environment.
    let send = json!({"id":8,"type":"session.send","session_id":thread["session_id"],
                      "text":"list the files"});
    let said = answer(&first, one, &mut heard, &send, Reach::Page).await;
    assert_eq!(said["code"], "forbidden");
    first.send(one, &send.to_string(), Reach::Later);
    let asked = until(&mut heard, |m| {
        m["message"]["event"]["kind"] == "approval_needed"
    })
    .await;
    let request = &asked["message"]["event"]["request_id"];
    let allow = json!({"id":9,"type":"session.approve","session_id":thread["session_id"],
                       "request_id":request,"decision":"allow"});
    let said = answer(&first, one, &mut heard, &allow, Reach::Later).await;
    assert_eq!(said["code"], "forbidden", "in its first second: {said}");
    tokio::time::sleep(Duration::from_millis(1100)).await;
    let said = answer(&first, one, &mut heard, &allow, Reach::Later).await;
    assert_eq!(said["type"], "ok", "{said}");
    let log = std::fs::read_to_string(folder.join("fake-claude.log")).unwrap();
    assert!(log.contains(r#"{"env":{"VIRTUAL_ENV":null}}"#), "{log}");
}

// The gate knows the server's trust questions by their words
// (`gate/asks.rs`): words changed in the server alone fail here.
#[tokio::test]
async fn the_server_s_question_whether_to_trust_a_folder_is_known_and_answered() {
    let Some(stage) = Stage::new() else { return };
    let (asked, mut questions) = mpsc::unbounded_channel();
    let links = Arc::new(Links::new(Arc::new(Yes(asked))));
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
    // The window's first folder is not asked about on its open.
    let made = answer(&links, link, &mut got, &open(2, "chat", &[]), Reach::Page).await;
    assert_eq!(made["type"], "ok", "{made}");
    let settings = (".claude/settings.json", "{}");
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
        let said = answer(&links, link, &mut got, &trust, Reach::Later).await;
        assert_eq!(said["type"], "ok", "{name}: {pick}: {said}");
        let question = timeout(WAIT, questions.recv()).await.unwrap().unwrap();
        let folder = open["cwd"].as_str().unwrap();
        assert!(question.text.starts_with(&format!("│ {folder}\n")));
        assert!(question.text.contains(says), "{}", question.text);
    }
    let trusted = std::fs::read_to_string(stage.address.home.join("trusted.json")).unwrap();
    for name in ["settings", "env", "both"] {
        assert!(trusted.contains(name), "{trusted}");
    }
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
            &format!("PATH='{}'; export PATH; eval \"$4\"", at("shell").display()),
        );
        // The app sees no claude in config.toml; the server then gets the
        // fake one there, so that it never runs another.
        let config = stage.address.home.join("config.toml");
        std::fs::rename(&config, at("config.toml")).unwrap();
        let server = format!(
            "echo \"$PATH\" > '{}'\nread -r line < '{}'\n\
             printf '%s\\n' \"$line\" > '{}' && exec '{}' \"$@\"",
            at("path").display(),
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
            .env_remove("TERM");
        if let Some(term) = term {
            app.env("TERM", term);
        }
        let done = tokio::task::spawn_blocking(move || app.status()).await;
        assert!(done.unwrap().unwrap().success());

        let says = std::fs::read_to_string(at("says")).unwrap();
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
