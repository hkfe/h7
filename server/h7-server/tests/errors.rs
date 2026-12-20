//! Typed errors (`errors.v2`): the codes after `internal`, and `retry`,
//! `after_ms` and `details`, reach only a client that declared the
//! capability; any other gets a code it knows and none of the rest.

#![allow(clippy::expect_used, clippy::unwrap_used)]

mod support;

use h7_protocol::framing::MAX_LINE;
use serde_json::{Value, json};
use support::{Client, Server};

fn declaration(caps: &[&str]) -> Value {
    json!({"kind":"qa","name":"h7-qa","version":"0.3.0","caps":caps,
           "instance":"0123456789abcdef"})
}

/// A request one line too long for the server: it answers by its id.
fn too_long() -> Value {
    json!({"type":"sessions.list","pad":"x".repeat(MAX_LINE)})
}

#[tokio::test]
async fn new_codes_only_reach_clients_that_declared_errors_v2() {
    let server = Server::start();
    let mut v2 = Client::connect(&server.endpoint).await;
    v2.hello_v7(declaration(&["errors.v2"])).await.unwrap();
    let error = v2.request(too_long()).await.unwrap_err();
    assert_eq!(error["code"], "too_large", "{error}");
    assert_eq!(error["details"]["limit"], MAX_LINE as u64, "{error}");

    let mut v7 = Client::connect(&server.endpoint).await;
    v7.hello_v7(declaration(&["ui.keys"])).await.unwrap();
    let error = v7.request(too_long()).await.unwrap_err();
    assert_eq!(error["code"], "bad_request", "{error}");
    assert!(error.get("details").is_none(), "{error}");

    let mut v6 = Client::connect(&server.endpoint).await;
    v6.hello().await;
    let error = v6.request(too_long()).await.unwrap_err();
    assert_eq!(error["code"], "bad_request", "{error}");
    assert!(error.get("details").is_none(), "{error}");
    // Each connection goes on.
    for client in [&mut v2, &mut v7, &mut v6] {
        client
            .request(json!({"type":"sessions.list"}))
            .await
            .unwrap();
    }
}

#[tokio::test]
async fn a_mismatch_has_both_ranges_in_details() {
    let server = Server::start();
    let mut client = Client::connect(&server.endpoint).await;
    let hello = json!({"type":"hello","protocol":99,"min_protocol":98,"client":"t","version":"0"});
    let error = client.request(hello).await.unwrap_err();
    assert_eq!(error["code"], "protocol_mismatch", "{error}");
    assert_eq!(error["details"]["server"], json!([6, 7]), "{error}");
    assert_eq!(error["details"]["client"], json!([98, 99]), "{error}");
}
