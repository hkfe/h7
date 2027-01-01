#![allow(clippy::unwrap_used, clippy::expect_used)]

//! The accounts file and the shipped backend manifests together: a folder
//! H7 makes for an account is one its backend starts in.

use crate::providers;
use crate::support;

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::time::Duration;

use bytes::Bytes;
use h7_accounts::{AccountsFile, Around, NewAccount, is_main};
use h7_backend_runtime::SessionStart;
use h7_config::{Isolation, Level};
use h7_identity::{KeyKind, Keypair};
use h7_kernel::store::{ActorStore, NewEntry};
use h7_kernel::{Address, Envelope, Kind};
use h7_server::boot::boot;
use h7_server::pair::{Pairing, pair};
use h7_server::serve::Server;
use h7_server::systems::services::backend_manifests;
use h7_services_api::pb::commands::{RunReply, RunRequest};
use h7_services_api::pb::common::{Reply, reply::Result as ReplyResult};
use h7_services_api::pb::gateway as g;
use h7_services_api::pb::thread::{self as t, SendRequest};
use h7_services_api::pb::usage::LimitsReply;
use h7_services_host::now_ms;
use h7_store::StoreConfig;
use h7_store::store::Store;
use h7_threads::grants::root_limits;
use h7_threads::msg::{CreateThread, ThreadKind};
use h7_threads::state::encode_created;
use prost::Message;
use providers::Machine;
use support::{Client, endpoint, paired_server, paired_server_with};

#[test]
fn each_backend_with_accounts_starts_in_the_folder_the_file_names() {
    let home = tempfile::tempdir().unwrap();
    let file = AccountsFile::new(home.path());
    let mut with_accounts = Vec::new();
    for manifest in backend_manifests().unwrap() {
        let backend = manifest.backend.id.as_str();
        assert!(is_main(backend), "{backend}");
        let Some(accounts) = &manifest.accounts else {
            continue;
        };
        with_accounts.push(backend.to_owned());
        let mut folders = BTreeSet::new();
        for name in ["Work", "Lab"] {
            let new = NewAccount {
                backend,
                name,
                folder: None,
                main: None,
                around: Around::default(),
            };
            let id = file.add(&new).unwrap().id;
            let list = file.read().unwrap();
            // Its login is not confirmed yet.
            assert!(list.usable(id.as_str()).is_err());
            let account = list.with_folder(id.as_str()).unwrap();

            let mut start = SessionStart::new(id.as_str(), home.path());
            start.model = Some("chosen".into());
            let inherited = [accounts.folder_env.as_str(), "PATH"];
            let (on, left_out) = start
                .on_account(&manifest, &account.folder, inherited)
                .unwrap();
            let folder = on.env[&accounts.folder_env].clone().map(PathBuf::from);
            assert_eq!(folder.as_ref(), Some(&account.folder));
            assert!(left_out.is_empty() && !on.env.contains_key("PATH"));
            assert_eq!((on.backend, on.model), (start.backend, start.model));
            // Whatever else the account keeps lies in its own folder.
            for name in accounts.set_env.keys() {
                let path = on.env[name].clone().map(PathBuf::from).unwrap();
                assert!(path.starts_with(&account.folder), "{name}");
            }
            folders.insert(account.folder.clone());
        }
        assert_eq!(folders.len(), 2);
    }
    assert_eq!(with_accounts, ["claude", "codex"]);
}

/// The store of a server that has just stopped: a read it had begun on
/// another thread can hold the store for a moment longer.
async fn open_store(home: &Path) -> Store {
    for _ in 0..500 {
        match Store::open(StoreConfig::new(home)) {
            // The store's own lock, or the one of its search index.
            Err(e)
                if e.to_string().contains("already open")
                    || format!("{e:?}").contains("LockBusy") =>
            {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            opened => return opened.unwrap(),
        }
    }
    panic!("the store never closed");
}

/// Writes the log of a thread on `backend` into the home of a server that is
/// stopped: its creation, then `more`.
async fn write_thread(home: &Path, at: &Address, backend: &str, more: Vec<(&str, Vec<u8>)>) {
    let isolation = Isolation {
        default: Level::I0,
        swarm_workers: Level::I0,
        max: Level::I0,
    };
    let now = now_ms() / 1000;
    let created = CreateThread {
        kind: ThreadKind::Thread,
        title: "one".into(),
        backend: backend.to_owned(),
        model: None,
        mode: None,
        cwd: home.to_owned(),
        background: false,
        mirrored: false,
        chain: vec![root_limits(at.owner(), None, &isolation, now).unwrap()],
        seen: Vec::new(),
    };
    let entry = encode_created(&created, at, None).unwrap();
    let store = open_store(home).await;
    let first = [("thread.created", entry)];
    for (kind, payload) in first.into_iter().chain(more) {
        let entry = NewEntry::new(at.clone(), kind, Bytes::from(payload));
        ActorStore::append(store.logs(), at, &entry).await.unwrap();
    }
    // Its lock on the home goes with it.
    store.close().await.unwrap();
}

async fn start_again(home: &Path) -> Server {
    let booted = boot(home, false).unwrap();
    let server = Server::start(booted, vec![endpoint(home)]).await;
    server.unwrap()
}

/// The user turned Codex on: a thread may move there.
fn with_codex(home: &Path) {
    let on = "[backends.codex]\nenabled = true\n";
    std::fs::write(home.join("config.toml"), on).unwrap();
}

/// The client that `paired_server` paired with `seed`.
async fn connect(server: &Server, seed: u8) -> Client {
    let key = Keypair::from_seed(KeyKind::Client, &[seed; 32]);
    let me = server.node.child("client", "tui-1").unwrap();
    let client = Client::connect(&server.endpoints[0], me, key).await;
    let client = client.unwrap();
    let gateway = server.node.child("gateway", "main").unwrap();
    client.attach(&gateway).await;
    client
}

pub async fn answered<M: Message + Default>(
    client: &Client,
    at: &Address,
    method: &str,
    args: Vec<u8>,
) -> M {
    let answer = client.call(at, method, args).await;
    match Reply::decode(answer.payload.as_ref()).unwrap().result {
        Some(ReplyResult::Ok(body)) => M::decode(body.as_ref()).unwrap(),
        other => panic!("{method}: {other:?}"),
    }
}

/// The provider and the model that a tree stream shows as selected.
fn selection(chunks: &[Envelope]) -> [Option<String>; 2] {
    let mut shown = [None, None];
    for chunk in chunks {
        let reply = Reply::decode(chunk.payload.as_ref()).unwrap();
        let Some(ReplyResult::Ok(item)) = reply.result else {
            continue;
        };
        let event = g::ServerEvent::decode(item.as_ref()).unwrap();
        let deltas = event.tree.map(|t| t.deltas);
        for set in deltas.into_iter().flatten().filter_map(|d| d.set) {
            if set.node_type == "Selection" && (1..=2).contains(&set.prop) {
                shown[set.prop as usize - 1] = set.value.and_then(|v| v.text);
            }
        }
    }
    shown
}

/// `use_account` in the running server, and all that reads the thread's log
/// after it. Between main logins no program is asked who is signed in, so
/// none runs here.
#[tokio::test(flavor = "multi_thread")]
async fn a_move_reaches_the_plan_limits_and_the_model_shown() {
    let (home, server, client) = paired_server_with(36, Some("*,accounts:use")).await;
    let node = server.node.clone();
    drop(client);
    server.stop().await;
    let at = node.child("thread", "t1").unwrap();
    let said = t::UserMessageEvent {
        text: "hi".into(),
        ..Default::default()
    };
    let limits = t::LimitsEvent {
        limited: true,
        resets_at_ms: Some(now_ms() + 3_600_000),
        ..Default::default()
    };
    let more = vec![
        ("thread.user_message", said.encode_to_vec()),
        ("thread.limits", limits.encode_to_vec()),
    ];
    with_codex(home.path());
    write_thread(home.path(), &at, "claude", more).await;

    let server = start_again(home.path()).await;
    let client = connect(&server, 36).await;
    let to = t::UseAccountRequest {
        account: "codex".into(),
        ..Default::default()
    };
    let moved: t::UseAccountReply = answered(&client, &at, "use_account", to.encode_to_vec()).await;
    assert!(moved.moved && moved.needs_ok.is_empty(), "{moved:?}");
    let model = t::SetModelRequest {
        model: "gpt-x".into(),
    };
    let _: t::SetModelReply = answered(&client, &at, "set_model", model.encode_to_vec()).await;

    // The report stays with the login that made it.
    let usage = node.child("svc", "usage").unwrap();
    let mut limited = Vec::new();
    for _ in 0..500 {
        let got: LimitsReply = answered(&client, &usage, "limits", Vec::new()).await;
        limited = got.limits.into_iter().map(|l| l.backend).collect();
        if !limited.is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(limited, ["claude"]);

    // What a client's tree shows of the thread's model.
    let tree = g::TreeRequest {
        pattern: "**".into(),
        ..Default::default()
    };
    let gateway = node.child("gateway", "main").unwrap();
    let stream = client
        .send(Kind::StreamOpen, &gateway, "tree", tree.encode_to_vec())
        .await;
    let want = ["codex", "gpt-x"].map(|v| Some(v.to_owned()));
    let mut shown = [None, None];
    for _ in 0..500 {
        shown = selection(&client.answers(stream));
        if shown == want {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(shown, want);
    drop(client);
    server.stop().await;
}

/// The server checks the account a thread is on before it starts anything:
/// here its login is not finished, so no program runs. The account is newer
/// than the server's start.
#[tokio::test(flavor = "multi_thread")]
async fn the_server_starts_nothing_on_an_account_that_is_not_ready() {
    let (home, server, client) = paired_server(33).await;
    let node = server.node.clone();
    drop(client);
    server.stop().await;

    // Its id as the file gives it; the entry waits until the server runs.
    let file = AccountsFile::new(home.path());
    let new = NewAccount {
        backend: "claude",
        name: "Work",
        folder: None,
        main: None,
        around: Around::default(),
    };
    let id = file.add(&new).unwrap().id;
    let later = home.path().join("later");
    std::fs::rename(file.path(), &later).unwrap();

    let at = node.child("thread", "t1").unwrap();
    write_thread(home.path(), &at, id.as_str(), Vec::new()).await;

    let server = start_again(home.path()).await;
    std::fs::rename(&later, file.path()).unwrap();
    let client = connect(&server, 33).await;
    let send = SendRequest {
        text: "hi".into(),
        images: vec![],
    };
    let answer = client.call(&at, "send", send.encode_to_vec()).await;
    match Reply::decode(answer.payload.as_ref()).unwrap().result {
        Some(ReplyResult::Error(e)) => {
            assert_eq!(e.code, "h7/account_not_ready", "{e:?}");
            assert!(e.next.contains("h7 account login claude Work"), "{e:?}");
        }
        other => panic!("not refused: {other:?}"),
    }
    drop(client);
    server.stop().await;
}

/// What `/account` answers in the window of `client`: the text to show, or
/// the refusal's message and next step.
pub async fn types(client: &Client, at: &Address, line: &str) -> Result<String, String> {
    let req = RunRequest {
        line: line.to_owned(),
        thread: Some(at.to_string()),
        client: None,
        caller: None,
    };
    let commands = at.node_address().child("svc", "commands").unwrap();
    let answer = client.call(&commands, "run", req.encode_to_vec()).await;
    match Reply::decode(answer.payload.as_ref()).unwrap().result {
        Some(ReplyResult::Ok(body)) => Ok(RunReply::decode(body.as_ref()).unwrap().text),
        Some(ReplyResult::Error(e)) => Err(format!("{} {}", e.message, e.next)),
        None => panic!("{answer:?}"),
    }
}

/// `/account` with the services, the threads and the Warden of a server.
/// Only a device without `accounts:use` asks for the list, and the thread
/// moves between main logins, so no program is asked who is signed in.
#[tokio::test(flavor = "multi_thread")]
async fn account_as_text_moves_a_thread_for_a_device_that_may() {
    for (seed, tools) in [(37, None), (38, Some("*,accounts:use"))] {
        let (home, server, client) = paired_server_with(seed, tools).await;
        let node = server.node.clone();
        drop(client);
        server.stop().await;
        let new = NewAccount {
            backend: "claude",
            name: "Big Client",
            folder: None,
            main: None,
            around: Around::default(),
        };
        AccountsFile::new(home.path()).add(&new).unwrap();
        let at = node.child("thread", "t1").unwrap();
        let said = t::UserMessageEvent {
            text: "hi".into(),
            ..Default::default()
        };
        let more = vec![("thread.user_message", said.encode_to_vec())];
        with_codex(home.path());
        write_thread(home.path(), &at, "claude", more).await;
        let server = start_again(home.path()).await;
        let client = connect(&server, seed).await;

        if tools.is_none() {
            let list = types(&client, &at, "/account").await.unwrap();
            assert!(list.contains("> Main"), "{list}");
            assert!(list.contains("  Big Client  not ready"), "{list}");
            let e = types(&client, &at, "/account codex main").await;
            let e = e.unwrap_err();
            assert!(e.starts_with("This device may not change accounts."), "{e}");
            assert!(e.contains("--tools '*,accounts:use'"), "{e}");
        } else {
            let moved = types(&client, &at, "/account codex main").await;
            assert_eq!(moved.unwrap(), "");
            // The thread's provider is another one now.
            let e = types(&client, &at, "/account big client").await;
            let e = e.unwrap_err();
            assert!(e.ends_with("type /account claude Big Client"), "{e}");
            // Its login was never finished: refused before a program runs.
            let e = types(&client, &at, "/account claude big client").await;
            let e = e.unwrap_err();
            assert!(
                e.starts_with("The login of Big Client is not finished."),
                "{e}"
            );
        }
        let on = if tools.is_some() { "codex" } else { "claude" };
        let got: t::AccountReply = answered(&client, &at, "account", Vec::new()).await;
        assert_eq!(got.account, on);
        drop(client);
        server.stop().await;
    }
}

/// From the added login to the moved thread, in the real server process with
/// fake providers: the programs are asked who is signed in, the question
/// comes once for each direction, and nothing but the user's line moves the
/// thread or starts a session.
#[tokio::test(flavor = "multi_thread")]
async fn a_conversation_goes_to_an_added_account_after_a_yes() {
    let m = Machine::new();
    m.sign_in_main("claude");
    for name in ["Work", "Big Client"] {
        m.run(&["add", "claude", name], "n\ny\n").ok();
    }
    let home = m.home();
    let key = Keypair::from_seed(KeyKind::Client, &[39; 32]);
    let key = key.public().to_hex();
    let tools = Some("*,accounts:use");
    pair(&home, &Pairing::new("tui-1", &key, tools, None).unwrap()).unwrap();
    // Once for the node's name and its key.
    let server = start_again(&home).await;
    let node = server.node.clone();
    server.stop().await;
    let at = node.child("thread", "t1").unwrap();
    let said = t::UserMessageEvent {
        text: "hi".into(),
        ..Default::default()
    };
    let more = vec![("thread.user_message", said.encode_to_vec())];
    write_thread(&home, &at, "claude", more).await;
    m.forget_calls("claude");

    let pipe = endpoint(&home);
    let serving = m.serve(&pipe);
    let key = Keypair::from_seed(KeyKind::Client, &[39; 32]);
    let me = node.child("client", "tui-1").unwrap();
    let client = Client::connect(&pipe, me, key).await.unwrap();
    client.attach(&node.child("gateway", "main").unwrap()).await;

    let list = types(&client, &at, "/account").await.unwrap();
    for row in [
        "> Main        login saved",
        "  Work        login saved",
        "  Big Client  login saved",
    ] {
        assert!(list.contains(row), "{list}");
    }
    let asks = types(&client, &at, "/account work").await.unwrap();
    assert!(asks.contains("from Main to Work"), "{asks}");
    assert!(
        asks.ends_with("Type /account Work yes to move it."),
        "{asks}"
    );
    let on = || answered::<t::AccountReply>(&client, &at, "account", Vec::new());
    assert_eq!(on().await.account, "claude");
    assert_eq!(types(&client, &at, "/account work yes").await.unwrap(), "");
    let work = on().await.account;
    assert!(work.starts_with("claude."), "{work}");
    // Nothing was said on Work, so its text is still Main's only.
    let asks = types(&client, &at, "/account big client").await.unwrap();
    assert!(asks.contains("from Main to Big Client"), "{asks}");
    // The way back needs no question, and neither does the agreed one.
    for line in ["/account main", "/account work"] {
        assert_eq!(types(&client, &at, line).await.unwrap(), "", "{line}");
    }
    assert_eq!(on().await.account, work);
    // Work signs out behind H7's back: the thread cannot go there.
    types(&client, &at, "/account main").await.unwrap();
    let folder = AccountsFile::new(&home).read().unwrap();
    let folder = folder.with_folder(&work).unwrap().folder.clone();
    std::fs::remove_file(folder.join(".credentials.json")).unwrap();
    let e = types(&client, &at, "/account work").await.unwrap_err();
    assert!(e.starts_with("Work is signed out."), "{e}");
    assert!(e.ends_with("h7 account login claude Work"), "{e}");
    assert_eq!(on().await.account, "claude");
    drop((client, serving));

    // The server asks Main for its models once, when it starts; that can run
    // beside the rest, so the fake's notes of the two may mix, but not the
    // lines with the arguments. A session for the thread would be another.
    let runs = m.commands("claude");
    let sessions = runs.iter().filter(|args| args.starts_with("-p "));
    assert!(sessions.count() <= 1, "{runs:?}");
}
