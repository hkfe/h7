//! `h7 debug`'s tap over the real wire: only a client paired with
//! `debug:tap` reads it, and it sees what other clients send.
#![allow(clippy::expect_used, clippy::unwrap_used)]

use crate::support;

use std::time::Duration;

use h7_identity::{KeyKind, Keypair};
use h7_kernel::{Address, Kind};
use h7_server::boot::boot;
use h7_server::pair::{Pairing, pair};
use h7_server::serve::Server;
use h7_services_api::pb::commands::ListRequest;
use h7_services_api::pb::common::{Reply, reply::Result as ReplyResult};
use h7_services_api::pb::debug::{
    ClientsReply, ClientsRequest, Record, Ring, SinceReply, SinceRequest, StateReply, StateRequest,
    TapReply, TapRequest,
};
use h7_services_api::pb::thread as t;
use h7_services_api::pb::threads as th;
use h7_services_host::own_log::read_all;
use h7_store::StoreConfig;
use h7_store::store::Store;
use prost::Message;
use support::{Client, endpoint};

const POLLS: usize = 500;

async fn linked(server: &Server, name: &str, seed: u8) -> Client {
    let node = server.node.clone();
    let client = Client::connect(
        &server.endpoints[0],
        node.child("client", name).unwrap(),
        Keypair::from_seed(KeyKind::Client, &[seed; 32]),
    )
    .await
    .unwrap();
    client.attach(&node.child("gateway", "main").unwrap()).await;
    client
}

fn pair_with(home: &std::path::Path, name: &str, seed: u8, tools: Option<&str>) {
    let key = Keypair::from_seed(KeyKind::Client, &[seed; 32]);
    pair(
        home,
        &Pairing::new(name, &key.public().to_hex(), tools, None).unwrap(),
    )
    .unwrap();
}

fn reply(payload: &[u8]) -> ReplyResult {
    Reply::decode(payload).unwrap().result.unwrap()
}

/// The records a tap stream has sent so far.
fn records(tapper: &Client, tap: h7_kernel::MsgId) -> Vec<Record> {
    tapper
        .answers(tap)
        .into_iter()
        .filter(|e| e.kind == Kind::StreamChunk)
        .filter_map(|e| match reply(&e.payload) {
            ReplyResult::Ok(bytes) => TapReply::decode(bytes.as_slice()).unwrap().record,
            ReplyResult::Error(e) => panic!("the tap failed: {e:?}"),
        })
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn only_a_debug_tap_client_taps_and_it_sees_the_other_clients_calls() {
    let home = tempfile::tempdir().unwrap();
    pair_with(home.path(), "tui-1", 41, None);
    pair_with(
        home.path(),
        "tui-1-debug",
        42,
        Some("gateway:attach,debug:tap"),
    );
    let booted = boot(home.path(), false).unwrap();
    let server = Server::start(booted, vec![endpoint(home.path())])
        .await
        .unwrap();
    let svc = server.node.child("svc", "debug").unwrap();
    let commands = server.node.child("svc", "commands").unwrap();
    let window = linked(&server, "tui-1", 41).await;

    // `*` does not cover debug:tap.
    let refused = window
        .call(&svc, "clients", ClientsRequest {}.encode_to_vec())
        .await;
    let ReplyResult::Error(e) = reply(&refused.payload) else {
        panic!("a `*` client read debug.clients")
    };
    assert_eq!(e.code, "h7/tool_not_granted", "{e:?}");

    let tapper = linked(&server, "tui-1-debug", 42).await;
    let listed = tapper
        .call(&svc, "clients", ClientsRequest {}.encode_to_vec())
        .await;
    let ReplyResult::Ok(bytes) = reply(&listed.payload) else {
        panic!("debug.clients failed: {listed:?}")
    };
    let clients = ClientsReply::decode(bytes.as_slice()).unwrap().clients;
    let window_link = clients
        .iter()
        .find(|c| c.address == window.me.to_string())
        .and_then(|c| c.link)
        .unwrap();
    assert!(
        clients.iter().all(|c| c.since.is_some_and(|s| s > 0)),
        "{clients:?}"
    );
    let mut addresses: Vec<String> = clients.into_iter().map(|c| c.address).collect();
    addresses.sort();
    let mut want = [tapper.me.to_string(), window.me.to_string()];
    want.sort();
    assert_eq!(addresses, want);

    let tap = tapper
        .send(
            Kind::StreamOpen,
            &svc,
            "tap",
            TapRequest::default().encode_to_vec(),
        )
        .await;
    // The stream opens a moment after the open is sent: call until it sees one.
    let seen = |rs: &[Record]| {
        rs.iter().any(|r| {
            r.kind == "in" && r.name == "call commands.list" && r.client == window.me.to_string()
        })
    };
    let mut got = Vec::new();
    for _ in 0..POLLS {
        window
            .call(&commands, "list", ListRequest {}.encode_to_vec())
            .await;
        got = records(&tapper, tap);
        if seen(&got) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(
        seen(&got),
        "the tap never showed the window's call: {got:?}"
    );
    let me: Address = tapper.me.clone();
    assert!(
        got.iter().all(|r| r.client != me.to_string()),
        "the tap showed its own link: {got:?}"
    );
    let call = got.iter().find(|r| r.name == "call commands.list").unwrap();
    assert_eq!(call.link, Some(window_link), "{call:?}");

    // The state names this server and the stream that taps.
    let state = tapper
        .call(&svc, "state", StateRequest {}.encode_to_vec())
        .await;
    let ReplyResult::Ok(bytes) = reply(&state.payload) else {
        panic!("debug.state failed: {state:?}")
    };
    let state = StateReply::decode(bytes.as_slice()).unwrap();
    let info = state.server.unwrap();
    assert_eq!(info.node, server.node.to_string());
    assert_eq!(info.pid, std::process::id());
    assert_eq!(info.tappers, [me.to_string()]);
    assert_eq!(state.clients.len(), 2);

    // The replay ring kept the window's call, and says how far back it holds.
    let mut replayed = (None, Vec::new());
    for _ in 0..POLLS {
        replayed = since(&tapper, &svc).await;
        if seen(&replayed.1) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let (ring, kept) = replayed;
    assert!(
        seen(&kept),
        "the ring never kept the window's call: {kept:?}"
    );
    let ring = ring.expect("the first reply says what the ring holds");
    assert_eq!(ring.keep_ms, 10 * 60 * 1000);
    assert!(ring.from.is_some_and(|from| from > 0), "{ring:?}");
    assert!(
        kept.iter().all(|r| r.client != me.to_string()),
        "the ring gave the caller its own link: {kept:?}"
    );
    server.stop().await;
}

/// `debug.since` for all the ring holds: what it holds, then its records.
async fn since(tapper: &Client, svc: &Address) -> (Option<Ring>, Vec<Record>) {
    let open = tapper
        .send(
            Kind::StreamOpen,
            svc,
            "since",
            SinceRequest::default().encode_to_vec(),
        )
        .await;
    let mut ring = None;
    let mut records = Vec::new();
    for _ in 0..POLLS {
        let answers = tapper.answers(open);
        if answers.iter().any(|e| e.kind == Kind::StreamClose) {
            for e in answers.iter().filter(|e| e.kind == Kind::StreamChunk) {
                let ReplyResult::Ok(bytes) = reply(&e.payload) else {
                    panic!("debug.since failed: {e:?}")
                };
                let got = SinceReply::decode(bytes.as_slice()).unwrap();
                ring = ring.or(got.ring);
                records.extend(got.record);
            }
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    (ring, records)
}

/// Contract spec 8.5: one request's id is the cause at every hop it takes
/// in a recorded run. `threads.create` goes client, threads service,
/// thread; `send` goes client, thread, backend. Each entry it leads to
/// names the client's call, which `h7 debug --cause` follows.
#[tokio::test(flavor = "multi_thread")]
async fn one_requests_id_is_the_cause_at_every_hop() {
    let chat = support::engines::fake_chat_factory("claude");
    let (home, server, client) = support::paired_server_on(43, vec![chat]).await;
    let threads = server.node.child("svc", "threads").unwrap();

    let create = th::CreateRequest {
        title: Some("hops".into()),
        backend: "claude".into(),
        model: None,
        cwd: home.path().display().to_string(),
    };
    let made = client
        .call(&threads, "create", create.encode_to_vec())
        .await;
    let created_by = made.cause.unwrap();
    let ReplyResult::Ok(bytes) = reply(&made.payload) else {
        panic!("threads.create failed: {made:?}")
    };
    let thread: Address = th::CreateReply::decode(bytes.as_slice())
        .unwrap()
        .thread
        .parse()
        .unwrap();

    let send = t::SendRequest {
        text: "hi".into(),
        images: vec![],
    };
    let sent = client.call(&thread, "send", send.encode_to_vec()).await;
    let sent_by = sent.cause.unwrap();
    assert!(
        matches!(reply(&sent.payload), ReplyResult::Ok(_)),
        "{sent:?}"
    );
    crate::thread_calls::until_logged(&client, &threads, &thread, "thread.text", "echo: hi").await;
    server.stop().await;

    let store = Store::open(StoreConfig::new(home.path())).unwrap();
    let log = read_all(&store, &thread, 10_000).await.unwrap();
    let cause_of = |kind: &str| {
        log.iter()
            .find(|e| e.entry.kind == kind)
            .map(|e| e.entry.cause)
            .unwrap_or_else(|| panic!("no {kind} in the log"))
    };
    // The thread's own entry, from the threads service's call.
    assert_eq!(cause_of("thread.created"), Some(created_by));
    // The backend's entries, from the thread's input.
    assert_eq!(cause_of("thread.user_message"), Some(sent_by));
    assert_eq!(cause_of("thread.text"), Some(sent_by));
}
