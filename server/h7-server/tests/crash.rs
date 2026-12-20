//! A request whose handler panics leaves a private crash record and an
//! error for its client; the server goes on. Needs the `testkit` feature
//! (`H7_CHAOS=request.panic=<n>`).

#![cfg(feature = "testkit")]
#![allow(clippy::expect_used, clippy::unwrap_used)]

mod support;

use std::fs;
use std::path::Path;

use serde_json::{Value, json};
use support::{Client, Server};

fn records(home: &Path) -> Vec<Value> {
    let mut found: Vec<Value> = fs::read_dir(home.join("crashes"))
        .map(|dir| {
            dir.flatten()
                .filter(|e| e.file_name().to_string_lossy().ends_with(".json"))
                .map(|e| serde_json::from_slice(&fs::read(e.path()).unwrap()).unwrap())
                .collect()
        })
        .unwrap_or_default();
    found.sort_by_key(|c: &Value| c["id"].as_str().unwrap_or_default().to_string());
    found
}

// chats.list runs apart from the connection's other requests, and
// sessions.list in turn: both panics are caught, recorded and answered.
#[tokio::test]
async fn a_panicking_request_is_recorded_and_answered() {
    let mut server = Server::start_with(&[("H7_CHAOS", "request.panic=2")]);
    let mut client = Client::connect(&server.endpoint).await;
    client.hello().await;
    let dir = server.home.to_string_lossy().into_owned();
    let listed = client
        .request(json!({"type":"chats.list","cwd":dir,"scope":"here"}))
        .await;
    assert_eq!(listed.unwrap_err()["code"], "internal");
    let sessions = client.request(json!({"type":"sessions.list"})).await;
    assert_eq!(sessions.unwrap_err()["code"], "internal");
    // The third request is served: the server went on.
    client
        .request(json!({"type":"chats.list","cwd":dir,"scope":"here"}))
        .await
        .unwrap();

    let found = records(&server.home);
    assert_eq!(found.len(), 2, "{found:?}");
    assert_ne!(found[0]["id"], found[1]["id"]);
    for crash in &found {
        assert_eq!(crash["v"], 1);
        assert_eq!(crash["component"], "server");
        assert_eq!(crash["kind"], "panic");
        assert_eq!(crash["recovered"], true, "{crash}");
        assert_eq!(crash["message"], "H7_CHAOS: request.panic");
        assert!(
            crash["location"].as_str().unwrap().contains("testkit.rs"),
            "{crash}"
        );
        assert!(!crash["backtrace"].as_array().unwrap().is_empty());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        for entry in fs::read_dir(server.home.join("crashes")).unwrap().flatten() {
            let mode = entry.metadata().unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600, "{:?}", entry.path());
        }
    }
    server.kill();
}
