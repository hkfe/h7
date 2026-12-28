//! `h7 debug`'s tap over the real wire: only a client paired with
//! `debug:tap` reads it, and it sees what other clients send.
#![allow(clippy::expect_used, clippy::unwrap_used)]

use crate::support;

use std::time::Duration;

use h7_identity::{KeyKind, Keypair};
use h7_kernel::{Address, Kind};
use h7_server_06::boot::boot;
use h7_server_06::pair::{Pairing, pair};
use h7_server_06::serve::Server;
use h7_services_api::pb::commands::ListRequest;
use h7_services_api::pb::common::{Reply, reply::Result as ReplyResult};
use h7_services_api::pb::debug::{
    ClientsReply, ClientsRequest, Record, StateReply, StateRequest, TapReply, TapRequest,
};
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
    server.stop().await;
}
