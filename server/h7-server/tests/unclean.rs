//! A server that ends without a clean stop (killed, crashed, the machine
//! went down) is noticed by the next one, which leaves a crash record of
//! kind `unclean_exit`. A clean stop leaves none.

#![allow(clippy::expect_used, clippy::unwrap_used)]

mod support;

use std::fs;
use std::path::Path;

use serde_json::{Value, json};
use support::{Client, Server};

fn unclean(home: &Path) -> Vec<Value> {
    fs::read_dir(home.join("crashes"))
        .map(|dir| {
            dir.flatten()
                .map(|e| serde_json::from_slice::<Value>(&fs::read(e.path()).unwrap()).unwrap())
                .filter(|c| c["kind"] == "unclean_exit")
                .collect()
        })
        .unwrap_or_default()
}

#[tokio::test]
async fn a_killed_server_is_noticed_by_the_next() {
    let mut server = Server::start();
    Client::connect(&server.endpoint).await.hello().await;
    assert!(unclean(&server.home).is_empty());
    // As a crash would end it.
    server.restart();
    Client::connect(&server.endpoint).await.hello().await;
    let found = unclean(&server.home);
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0]["component"], "server");
    assert_eq!(found[0]["recovered"], false);
    assert!(
        found[0]["message"]
            .as_str()
            .unwrap()
            .contains("ended without a clean stop"),
        "{}",
        found[0]
    );
    let state = fs::read_to_string(server.home.join("run.state")).unwrap();
    assert!(state.starts_with("running "), "{state}");
}

#[tokio::test]
async fn a_clean_stop_leaves_no_record() {
    let mut server = Server::start();
    let mut client = Client::connect(&server.endpoint).await;
    client.hello().await;
    client.request(json!({"type":"server.stop"})).await.unwrap();
    assert!(server.wait_exit().success());
    assert_eq!(
        fs::read_to_string(server.home.join("run.state")).unwrap(),
        "stopped\n"
    );
    server.restart();
    Client::connect(&server.endpoint).await.hello().await;
    assert!(unclean(&server.home).is_empty());
}
