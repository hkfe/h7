//! `backends.list`: the agent CLIs a thread can run on, from
//! `config.toml`, read at each request.

#![allow(clippy::expect_used, clippy::unwrap_used)]

mod support;

use std::fs;

use serde_json::{Value, json};
use support::{Client, Server};

fn ids(listed: &Value) -> Vec<(String, bool)> {
    (listed["backends"].as_array().unwrap().iter())
        .map(|b| (b["id"].as_str().unwrap().to_string(), b["enabled"] == true))
        .collect()
}

#[tokio::test]
async fn claude_code_is_listed_first_and_others_only_when_enabled() {
    let server = Server::start();
    let mut client = Client::connect(&server.endpoint).await;
    client.hello().await;
    let listed = client
        .request(json!({"type":"backends.list"}))
        .await
        .unwrap();
    let first = &listed["backends"][0];
    assert_eq!(first["id"], "claude");
    assert_eq!(first["enabled"], true);
    assert_eq!(first["experimental"], false);
    assert!(ids(&listed).iter().skip(1).all(|(_, on)| !on), "{listed}");

    // Read again at the next request: no restart.
    let config = server.home.join("config.toml");
    let before = fs::read_to_string(&config).unwrap_or_default();
    fs::write(
        &config,
        format!("{before}\n[backends.codex]\nenabled = true\n"),
    )
    .unwrap();
    let listed = client
        .request(json!({"type":"backends.list"}))
        .await
        .unwrap();
    assert!(
        ids(&listed).contains(&("codex".to_string(), true)),
        "{listed}"
    );
    let codex = (listed["backends"].as_array().unwrap().iter())
        .find(|b| b["id"] == "codex")
        .unwrap();
    assert_eq!(codex["experimental"], true);
}
