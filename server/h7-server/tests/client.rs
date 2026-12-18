//! The Rust client (`h7-client`) against a real server: the hello with the
//! home's key, requests matched by id, and events in order.

#![allow(clippy::expect_used, clippy::unwrap_used)]

mod support;

use std::time::Duration;

use h7_client::{Client, HelloOpts, ServerError};
use h7_protocol::{ErrorCode, ServerMessage, SessionResult, SessionsListResult};
use serde_json::{Value, json};
use support::Server;

async fn client(server: &Server) -> Client {
    let mut client = Client::connect_within(&server.endpoint, Duration::from_secs(10))
        .await
        .unwrap();
    let opts = HelloOpts::new("h7-client-test", "0")
        .key_of(&server.home)
        .unwrap();
    let hello = client.hello(opts).await.unwrap();
    assert_eq!(hello.protocol, h7_protocol::PROTOCOL);
    client
}

/// The events `client` gets until one of `kind`, as JSON.
async fn events_until(client: &mut Client, kind: &str) -> Vec<Value> {
    let mut events = Vec::new();
    loop {
        let message = client.next_value().await.unwrap();
        if message["type"] != "event" {
            continue;
        }
        let done = message["event"]["kind"] == kind;
        events.push(message);
        if done {
            return events;
        }
    }
}

#[tokio::test]
async fn two_clients_see_the_same_thread() {
    let server = Server::start();
    let dir = server.folder("chat", "text.jsonl");
    let mut a = client(&server).await;
    let mut b = client(&server).await;
    let opened: SessionResult = a
        .request(json!({"type":"session.open","cwd":dir}))
        .await
        .unwrap();
    let id = opened.session.session_id;
    let listed: SessionsListResult = b.request(json!({"type":"sessions.list"})).await.unwrap();
    assert!(listed.sessions.iter().any(|s| s.session_id == id));
    let _: SessionResult = b
        .request(json!({"type":"session.open","session_id":id,"cwd":""}))
        .await
        .unwrap();

    let _: Value = a
        .request(json!({"type":"session.send","session_id":id,"text":"hi"}))
        .await
        .unwrap();
    let since_send = |seen: Vec<Value>| -> Vec<Value> {
        let at = (seen.iter())
            .position(|e| e["event"]["kind"] == "user")
            .unwrap();
        seen[at..].to_vec()
    };
    let seen_a = since_send(events_until(&mut a, "turn_ended").await);
    let seen_b = since_send(events_until(&mut b, "turn_ended").await);
    assert_eq!(seen_a, seen_b);
    // Every event decodes as a protocol message, numbered in order (a
    // record's update shares the seq of the event that changed it).
    let seqs: Vec<u64> = (seen_a.into_iter())
        .map(|e| match serde_json::from_value(e).unwrap() {
            ServerMessage::Event { seq, .. } => seq,
            other => panic!("not an event: {other:?}"),
        })
        .collect();
    assert!(seqs.windows(2).all(|w| w[0] <= w[1]), "{seqs:?}");
}

#[tokio::test]
async fn a_refused_request_has_its_code_and_the_connection_goes_on() {
    let server = Server::start();
    let mut client = client(&server).await;
    let gone = client
        .request::<Value>(json!({"type":"session.close","session_id":"nope"}))
        .await
        .unwrap_err();
    assert_eq!(gone.code(), Some(ErrorCode::NotFound), "{gone}");
    let listed: SessionsListResult = client
        .request(json!({"type":"sessions.list"}))
        .await
        .unwrap();
    assert!(listed.sessions.is_empty());
}

#[tokio::test]
async fn a_hello_before_anything_else_and_a_wrong_protocol_is_refused() {
    let server = Server::start();
    let mut early = Client::connect_within(&server.endpoint, Duration::from_secs(10))
        .await
        .unwrap();
    let refused = early
        .request::<Value>(json!({"type":"sessions.list"}))
        .await
        .unwrap_err();
    assert_eq!(refused.code(), Some(ErrorCode::BadRequest));

    let mut old = Client::connect_within(&server.endpoint, Duration::from_secs(10))
        .await
        .unwrap();
    let mut opts = HelloOpts::new("h7-client-test", "0");
    opts.protocol = 99;
    let mismatch = old.hello(opts).await.unwrap_err();
    assert_eq!(mismatch.code(), Some(ErrorCode::ProtocolMismatch));
    assert!(matches!(
        old.next_value().await,
        Err(ServerError::Closed | ServerError::Io(_))
    ));
}
