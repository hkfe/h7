#![allow(clippy::unwrap_used, clippy::expect_used)]

//! A person's whole way through accounts, on a real h7-server process with
//! fake providers: the window pairs as the TUI does, makes a thread, chats,
//! moves it to an added account by hand, and moves it back.

use std::fs;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use h7_accounts::AccountsFile;
use h7_identity::{KeyKind, Keypair};
use h7_kernel::Address;
use h7_server::node::NodeName;
use h7_services_api::pb::catalog as c;
use h7_services_api::pb::common::{Reply, reply::Result as ReplyResult};
use h7_services_api::pb::thread as t;
use h7_services_api::pb::threads as th;
use prost::Message;

use crate::accounts::{answered, types};
use crate::providers::Machine;
use crate::support::{Client, endpoint};
use crate::thread_calls::transcript;

/// What the TUI pairs its window with (`LOCAL_TOOLS`, `LOCAL_ISOLATION` in
/// clients/tui/src/connection/sdk/identity.ts).
const WINDOW: [&str; 4] = [
    "--tools",
    "*,logs:read,server:stop,accounts:use",
    "--isolation",
    "I0",
];

/// One turn of fake-claude.
const SCRIPT: &str = r#"{"type":"system","subtype":"init","session_id":"s","model":"opus","cwd":".","tools":[]}
{"type":"assistant","session_id":"s","message":{"id":"m1","role":"assistant","model":"opus","content":[{"type":"text","text":"an answer"}]}}
{"type":"result","subtype":"success","is_error":false,"session_id":"s","result":"an answer","usage":{"input_tokens":1,"output_tokens":1}}
"#;

struct Window<'a> {
    client: &'a Client,
    threads: Address,
    at: Address,
}

impl Window<'_> {
    /// Sends `text` and waits for the end of its turn, the `turn`th of the
    /// thread.
    async fn say(&self, text: &str, turn: usize) {
        let send = t::SendRequest {
            text: text.into(),
            images: vec![],
        };
        let args = send.encode_to_vec();
        let _: t::SendReply = answered(self.client, &self.at, "send", args).await;
        for _ in 0..1000 {
            let log = transcript(self.client, &self.threads, &self.at).await;
            let ended = log.iter().filter(|(_, k, _)| k == "thread.turn_ended");
            if ended.count() >= turn {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let log = transcript(self.client, &self.threads, &self.at).await;
        panic!("turn {turn} never ended: {log:?}");
    }

    async fn types(&self, line: &str) -> String {
        types(self.client, &self.at, line).await.unwrap()
    }
}

/// What one fake process of the thread got: the login folder of its
/// environment, its arguments, and the texts it was sent.
#[derive(Debug, Default)]
struct Got {
    folder: Option<PathBuf>,
    args: Vec<String>,
    texts: Vec<String>,
}

/// The processes that ran in `project`, from fake-claude's log.
fn processes(project: &std::path::Path) -> Vec<Got> {
    let log = fs::read_to_string(project.join("fake-claude.log")).unwrap();
    let mut all: Vec<Got> = Vec::new();
    for line in log.lines() {
        let line: serde_json::Value = serde_json::from_str(line).unwrap();
        if let Some(args) = line.as_array() {
            let args = args.iter().map(|a| a.as_str().unwrap().to_owned());
            all.push(Got {
                args: args.collect(),
                ..Got::default()
            });
            continue;
        }
        let got = all.last_mut().unwrap();
        if let Some(folder) = line["env"]["CLAUDE_CONFIG_DIR"].as_str() {
            got.folder = Some(folder.into());
        }
        if line["type"] == "user" {
            got.texts.push(line["message"]["content"].to_string());
        }
    }
    all
}

#[tokio::test(flavor = "multi_thread")]
async fn a_paired_window_makes_a_thread_chats_and_moves_it_there_and_back() {
    let m = Machine::new();
    m.sign_in_main("claude");
    m.run(&["add", "claude", "Work"], "n\ny\n").ok();
    m.claude_talks();
    let project = m.user().join("project");
    fs::create_dir_all(&project).unwrap();
    fs::write(project.join("fake-claude.jsonl"), SCRIPT).unwrap();
    fs::write(
        project.join("fake-claude.control.json"),
        r#"{"chat_ids":true}"#,
    )
    .unwrap();
    fs::write(project.join("fake-claude.log-env"), "CLAUDE_CONFIG_DIR\n").unwrap();

    let key = || Keypair::from_seed(KeyKind::Client, &[41; 32]);
    let hex = key().public().to_hex();
    m.pair(&[&["tui-1", &hex][..], &WINDOW].concat());
    let pipe = endpoint(&m.home());
    let _serving = m.serve(&pipe);
    let node = NodeName::load_or_create(&m.home()).unwrap();
    let node = node.address().unwrap();
    let me = node.child("client", "tui-1").unwrap();
    let client = Client::connect(&pipe, me, key()).await.unwrap();
    client.attach(&node.child("gateway", "main").unwrap()).await;

    let threads = node.child("svc", "threads").unwrap();
    let create = th::CreateRequest {
        title: None,
        backend: "claude".into(),
        model: None,
        cwd: project.display().to_string(),
    };
    let args = create.encode_to_vec();
    let made: th::CreateReply = answered(&client, &threads, "create", args).await;
    let w = Window {
        client: &client,
        at: made.thread.parse().unwrap(),
        threads,
    };
    let on = || async {
        let got: t::AccountReply = answered(&client, &w.at, "account", Vec::new()).await;
        got.account
    };

    w.say("remember APPLE", 1).await;
    assert_eq!(on().await, "claude");
    let asks = w.types("/account work").await;
    assert!(
        asks.ends_with("Type /account Work yes to move it."),
        "{asks}"
    );
    assert_eq!(on().await, "claude", "a question moves nothing");
    assert_eq!(w.types("/account work yes").await, "");
    let work = on().await;
    w.say("remember BANANA", 2).await;
    let asks = w.types("/account main").await;
    assert!(asks.contains("from Work to Main"), "{asks}");
    assert_eq!(w.types("/account main yes").await, "");
    assert_eq!(on().await, "claude");
    w.say("remember CHERRY", 3).await;

    let folder = AccountsFile::new(&m.home()).read().unwrap();
    let folder = folder.with_folder(&work).unwrap().folder.clone();
    let ran = processes(&project);
    let folders: Vec<_> = ran.iter().map(|got| got.folder.clone()).collect();
    assert_eq!(folders, [None, Some(folder), None], "{ran:?}");
    let said = |n: usize, word: &str| ran[n].texts.join(" ").contains(word);
    assert!(said(0, "APPLE"));
    // Work gets the conversation with its first message.
    assert!(said(1, "APPLE") && said(1, "BANANA"));
    // Main goes on in its own chat, and gets only what it missed.
    assert!(ran[2].args.contains(&"--resume".to_owned()), "{ran:?}");
    assert!(!said(2, "APPLE") && said(2, "BANANA") && said(2, "CHERRY"));
}

/// fake-claude's answer to who asks for its models.
const MODELS: &str = r#"{"initialize":{"models":[
{"value":"opus","displayName":"Opus","supportsEffort":true,"supportedEffortLevels":["low","high"]},
{"value":"sonnet","displayName":"Sonnet","supportsEffort":true,"supportedEffortLevels":["low","high"]}
],"commands":[]}}"#;

/// A pick that names no account never leaves the one a new thread started
/// on, through the real catalog.
#[tokio::test(flavor = "multi_thread")]
async fn a_pick_in_a_thread_on_the_default_account_leaves_it_there() {
    let m = Machine::new();
    m.sign_in_main("claude");
    m.run(&["add", "claude", "Work"], "n\ny\n").ok();
    m.run(&["default", "work"], "").ok();
    m.claude_talks();
    // The server asks for the models in its home as it starts.
    fs::write(m.home().join("fake-claude.control.json"), MODELS).unwrap();
    let project = m.user().join("project");
    fs::create_dir_all(&project).unwrap();

    let key = || Keypair::from_seed(KeyKind::Client, &[41; 32]);
    let hex = key().public().to_hex();
    m.pair(&[&["tui-1", &hex][..], &WINDOW].concat());
    let pipe = endpoint(&m.home());
    let _serving = m.serve(&pipe);
    let node = NodeName::load_or_create(&m.home()).unwrap();
    let node = node.address().unwrap();
    let me = node.child("client", "tui-1").unwrap();
    let client = Client::connect(&pipe, me, key()).await.unwrap();
    client.attach(&node.child("gateway", "main").unwrap()).await;

    let threads = node.child("svc", "threads").unwrap();
    let create = th::CreateRequest {
        title: None,
        backend: "claude".into(),
        model: None,
        cwd: project.display().to_string(),
    };
    let args = create.encode_to_vec();
    let made: th::CreateReply = answered(&client, &threads, "create", args).await;
    let at: Address = made.thread.parse().unwrap();
    let on = || async {
        let got: t::AccountReply = answered(&client, &at, "account", Vec::new()).await;
        got.account
    };
    let work = AccountsFile::new(&m.home()).read().unwrap();
    let work = work.of("claude").next().unwrap().id.to_string();
    assert_eq!(on().await, work);
    let catalog = node.child("svc", "catalog").unwrap();
    let pick = |model: Option<&str>, option: Option<(&str, &str)>, account: Option<&str>| {
        let options = option.map(|(id, value)| (id.to_owned(), value.to_owned()));
        c::SelectRequest {
            thread: at.to_string(),
            provider: Some("claude".into()),
            model: model.map(Into::into),
            options: options.into_iter().collect(),
            account: account.map(Into::into),
            caller: None,
            keep_login: None,
        }
        .encode_to_vec()
    };
    // Refused until the server has the models.
    let end = Instant::now() + Duration::from_secs(20);
    loop {
        let args = pick(Some("opus"), None, None);
        let answer = client.call(&catalog, "select", args).await;
        match Reply::decode(answer.payload.as_ref()).unwrap().result {
            Some(ReplyResult::Ok(_)) => break,
            other => assert!(Instant::now() < end, "no models: {other:?}"),
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(on().await, work);
    for args in [
        pick(Some("sonnet"), None, None),
        pick(None, Some(("effort", "high")), None),
        pick(None, Some(("mode", "plan")), None),
    ] {
        let _: c::SelectReply = answered(&client, &catalog, "select", args).await;
        assert_eq!(on().await, work);
    }
    let args = pick(None, None, Some(""));
    let _: c::SelectReply = answered(&client, &catalog, "select", args).await;
    assert_eq!(on().await, "claude", "an empty account names Main");
}

/// What the real program prints when its login was revoked.
const REVOKED: &str = r#"{"type":"system","subtype":"init","session_id":"s","model":"opus","cwd":".","tools":[]}
{"type":"assistant","session_id":"s","error":"authentication_failed","message":{"id":"m1","role":"assistant","model":"<synthetic>","content":[{"type":"text","text":"Failed to authenticate. API Error: 401 Invalid authentication credentials"}]}}
{"type":"result","subtype":"success","is_error":true,"session_id":"s","result":"Failed to authenticate. API Error: 401 Invalid authentication credentials","usage":{"input_tokens":0,"output_tokens":0}}
"#;

#[tokio::test(flavor = "multi_thread")]
async fn a_revoked_login_is_told_with_the_command_that_signs_in() {
    let m = Machine::new();
    m.sign_in_main("claude");
    m.run(&["add", "claude", "Work"], "n\ny\n").ok();
    m.claude_talks();
    let project = m.user().join("project");
    fs::create_dir_all(&project).unwrap();
    fs::write(project.join("fake-claude.jsonl"), REVOKED).unwrap();
    fs::write(
        project.join("fake-claude.control.json"),
        r#"{"chat_ids":true}"#,
    )
    .unwrap();
    fs::write(project.join("fake-claude.log-env"), "CLAUDE_CONFIG_DIR\n").unwrap();

    let key = || Keypair::from_seed(KeyKind::Client, &[41; 32]);
    let hex = key().public().to_hex();
    m.pair(&[&["tui-1", &hex][..], &WINDOW].concat());
    let pipe = endpoint(&m.home());
    let _serving = m.serve(&pipe);
    let node = NodeName::load_or_create(&m.home()).unwrap();
    let node = node.address().unwrap();
    let me = node.child("client", "tui-1").unwrap();
    let client = Client::connect(&pipe, me, key()).await.unwrap();
    client.attach(&node.child("gateway", "main").unwrap()).await;

    let threads = node.child("svc", "threads").unwrap();
    let create = th::CreateRequest {
        title: None,
        backend: "claude".into(),
        model: None,
        cwd: project.display().to_string(),
    };
    let args = create.encode_to_vec();
    let made: th::CreateReply = answered(&client, &threads, "create", args).await;
    let w = Window {
        client: &client,
        at: made.thread.parse().unwrap(),
        threads,
    };
    assert_eq!(w.types("/account work").await, "");
    w.say("hello", 1).await;
    let mut told = Vec::new();
    for _ in 0..200 {
        let log = transcript(&client, &w.threads, &w.at).await;
        told = log.into_iter().filter(|e| e.1 == "thread.notice").collect();
        if told.iter().any(|e| e.2.contains("h7 account login")) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("no sign-in command: {told:?}");
}

/// `config.toml` names the program, and none is on the PATH: before a move
/// the server asks the one it would start.
#[tokio::test(flavor = "multi_thread")]
async fn a_move_asks_the_program_the_config_names_who_is_signed_in() {
    let mut m = Machine::new();
    m.sign_in_main("claude");
    m.run(&["add", "claude", "Work"], "n\ny\n").ok();
    let name = if cfg!(windows) {
        "claude.cmd"
    } else {
        "claude"
    };
    let program = m.programs().join(name).display().to_string();
    let config = format!("[backends.claude]\nprogram = '{program}'\n");
    fs::write(m.home().join("config.toml"), config).unwrap();
    m.without_programs();
    let accounts = AccountsFile::new(&m.home()).read().unwrap();
    let work = accounts.of("claude").next().unwrap().folder.clone();
    fs::remove_file(work.join(".credentials.json")).unwrap();
    let project = m.user().join("project");
    fs::create_dir_all(&project).unwrap();

    let key = || Keypair::from_seed(KeyKind::Client, &[41; 32]);
    let hex = key().public().to_hex();
    m.pair(&[&["tui-1", &hex][..], &WINDOW].concat());
    let pipe = endpoint(&m.home());
    let _serving = m.serve(&pipe);
    let node = NodeName::load_or_create(&m.home()).unwrap();
    let node = node.address().unwrap();
    let me = node.child("client", "tui-1").unwrap();
    let client = Client::connect(&pipe, me, key()).await.unwrap();
    client.attach(&node.child("gateway", "main").unwrap()).await;
    let threads = node.child("svc", "threads").unwrap();
    let create = th::CreateRequest {
        title: None,
        backend: "claude".into(),
        model: None,
        cwd: project.display().to_string(),
    };
    let args = create.encode_to_vec();
    let made: th::CreateReply = answered(&client, &threads, "create", args).await;
    let w = Window {
        client: &client,
        at: made.thread.parse().unwrap(),
        threads,
    };
    let said = types(w.client, &w.at, "/account work").await;
    assert!(said.unwrap_err().contains("Work is signed out"));
}

/// The keychain of the desktop opens for this terminal, not for the server
/// (started over SSH).
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn a_login_the_server_cannot_read_is_said() {
    let mut m = Machine::new();
    let program = m.programs().join("claude");
    let text = fs::read_to_string(&program).unwrap();
    let locked = "#!/bin/sh\nif [ \"$*\" = \"auth status\" ] && [ -z \"$KEYCHAIN_OPEN\" ]; \
                  then echo '{\"loggedIn\": false}'; exit 1; fi\n";
    fs::write(&program, text.replacen("#!/bin/sh\n", locked, 1)).unwrap();
    let pipe = endpoint(&m.home());
    let _serving = m.serve(&pipe);
    m.set("KEYCHAIN_OPEN", "1");
    let ran = m.run(&["add", "claude", "Work"], "n\ny\n").ok();
    ran.says("is ready");
    ran.says("the H7 server cannot read it");
}
