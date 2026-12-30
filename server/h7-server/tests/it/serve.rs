#![allow(clippy::expect_used, clippy::unwrap_used)]

use crate::support;

use std::sync::Arc;

use h7_identity::{KeyKind, Keypair};
use h7_server::boot::boot;
use h7_server::serve::Server;
use h7_services_api::pb::commands::{RunReply, RunRequest, StopRequest};
use h7_services_api::pb::common::{Reply, reply::Result as ReplyResult};
use h7_wire::{Transport, WireConfig};
use prost::Message;
use support::{Client, endpoint, paired_server, paired_server_with};

#[tokio::test(flavor = "multi_thread")]
async fn a_paired_client_runs_a_command_over_the_pipe() {
    let (_home, server, client) = paired_server(7).await;
    let commands = server.node.child("svc", "commands").unwrap();
    let req = RunRequest {
        line: "/version".into(),
        thread: None,
        client: None,
        caller: None,
    }
    .encode_to_vec();
    let answer = client.call(&commands, "run", req).await;
    let Some(ReplyResult::Ok(bytes)) = Reply::decode(answer.payload.clone()).unwrap().result else {
        panic!("not ok: {answer:?}")
    };
    assert!(
        RunReply::decode(bytes.as_slice())
            .unwrap()
            .text
            .starts_with("H7 ")
    );
    server.stop().await;
}

async fn log_reply(client: &Client, server: &h7_server::serve::Server) -> Reply {
    let commands = server.node.child("svc", "commands").unwrap();
    let req = RunRequest {
        line: "/log".into(),
        thread: None,
        client: None,
        caller: None,
    }
    .encode_to_vec();
    let answer = client.call(&commands, "run", req).await;
    Reply::decode(answer.payload.clone()).unwrap()
}

/// `/log` needs `logs:read` beside `commands:run`: a client paired with the
/// default `*` (a paired device) is refused by the Warden, with a next step
/// that names the tool; the owner's `*,logs:read` pairing reads the log.
#[tokio::test(flavor = "multi_thread")]
async fn log_needs_logs_read_beside_the_star() {
    let (_home, server, client) = paired_server(21).await;
    let Some(ReplyResult::Error(e)) = log_reply(&client, &server).await.result else {
        panic!("/log was not refused at the default pairing")
    };
    assert_eq!(e.code, "h7/tool_not_granted", "{e:?}");
    assert!(e.next.contains("logs:read"), "{e:?}");
    server.stop().await;

    let (_home, server, client) = paired_server_with(22, Some("*,logs:read")).await;
    let Some(ReplyResult::Ok(bytes)) = log_reply(&client, &server).await.result else {
        panic!("/log failed with logs:read")
    };
    assert_eq!(
        RunReply::decode(bytes.as_slice()).unwrap().action(),
        h7_services_api::pb::commands::Action::Show
    );
    server.stop().await;
}

async fn stop_reply(client: &Client, server: &h7_server::serve::Server) -> Reply {
    let commands = server.node.child("svc", "commands").unwrap();
    let req = StopRequest { if_idle: true }.encode_to_vec();
    let answer = client.call(&commands, "stop", req).await;
    Reply::decode(answer.payload.clone()).unwrap()
}

/// `stop` (`h7 stop`) needs `server:stop`, which `*` leaves out: a client
/// paired with the default `*` (a paired device) is refused by the Warden
/// and the server keeps running; the owner's window, paired with
/// `*,server:stop`, stops it (an idle server stops with `if_idle` too).
#[tokio::test(flavor = "multi_thread")]
async fn stop_needs_server_stop_beside_the_star() {
    let (_home, server, client) = paired_server(23).await;
    let Some(ReplyResult::Error(e)) = stop_reply(&client, &server).await.result else {
        panic!("stop was not refused at the default pairing")
    };
    assert_eq!(e.code, "h7/tool_not_granted", "{e:?}");
    assert!(!server.stop_switch().requested());
    server.stop().await;

    let (_home, server, client) = paired_server_with(24, Some("*,server:stop")).await;
    let Some(ReplyResult::Ok(_)) = stop_reply(&client, &server).await.result else {
        panic!("stop failed with server:stop")
    };
    assert!(server.stop_switch().requested());
    server.stop().await;
}

/// `serve` ends a client's gateway session when its link goes down
/// (`NodeConfig::on_link_down`), so the same client on a new connection
/// attaches again and is not refused with `h7/gateway_already_attached`.
#[tokio::test(flavor = "multi_thread")]
async fn a_client_that_drops_and_links_again_can_attach_again() {
    let (_home, server, client) = paired_server(8).await;
    let me = client.me.clone();
    drop(client);
    let again = Client::connect(
        &server.endpoints[0],
        me,
        Keypair::from_seed(KeyKind::Client, &[8; 32]),
    )
    .await
    .unwrap();
    again
        .attach(&server.node.child("gateway", "main").unwrap())
        .await;
    server.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_unpaired_key_cannot_link_and_a_second_server_cannot_start() {
    let home = tempfile::tempdir().unwrap();
    let booted = boot(home.path(), false).unwrap();
    let server = Server::start(booted, vec![endpoint(home.path())])
        .await
        .unwrap();
    let stranger = Keypair::from_seed(KeyKind::Client, &[9; 32]);
    let me = server.node.child("client", "tui-1").unwrap();
    assert!(
        Client::connect(&server.endpoints[0], me, stranger)
            .await
            .is_err()
    );
    let again = Server::start(
        boot(home.path(), false).unwrap(),
        vec![endpoint(home.path())],
    )
    .await;
    let err = again.err().expect("one server per home");
    assert!(
        h7_errors::Coded::code(&err)
            .as_str()
            .starts_with("h7/store"),
        "{err}"
    );
    server.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failed_start_releases_the_home() {
    let home = tempfile::tempdir().unwrap();
    // A public WebSocket address is refused after the core opened: start must undo everything.
    let bad = Server::start(
        boot(home.path(), false).unwrap(),
        vec!["ws:0.0.0.0:0".into()],
    )
    .await;
    assert!(bad.is_err());
    let server = Server::start(
        boot(home.path(), false).unwrap(),
        vec![endpoint(home.path())],
    )
    .await
    .unwrap();
    server.stop().await;
}

#[test]
fn default_endpoints_are_local_only() {
    let eps = h7_server::serve::default_endpoints(std::path::Path::new("/h"));
    assert_eq!(eps.len(), 2);
    assert!(eps[0].starts_with("pipe:"));
    assert_eq!(eps[1], "ws:127.0.0.1:7457");
}

#[tokio::test]
async fn the_websocket_listener_refuses_a_public_address() {
    use h7_server::serve::ws::OriginWs;
    // No clients.toml: nobody is paired.
    let home = tempfile::tempdir().unwrap();
    let grants = Arc::new(h7_gateway::grants::ClientGrants::new(
        Arc::new(Keypair::generate(KeyKind::Node).unwrap()),
        h7_gateway::grants::client_limits("you", h7_identity::Tools::only(["gateway:attach"])),
        std::time::Duration::from_secs(60),
    ));
    let adm = Arc::new(
        h7_gateway::admit::LiveAdmission::load(
            &home.path().join("clients.toml"),
            grants,
            "you",
            &"h7://you/laptop".parse().unwrap(),
        )
        .unwrap(),
    );
    let t = OriginWs::new(adm, WireConfig::default().max_frame);
    let err = t
        .listen("0.0.0.0:0")
        .await
        .err()
        .expect("public listen refused");
    assert_eq!(err.code(), "h7/wire_public_listen");
}
