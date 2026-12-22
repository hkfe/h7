//! The dispatch plugin (plugins/dispatch), on plugin API v2, in a real
//! server. Its specs (plugins/dispatch/tests) cover what it does on mock
//! services; here the server loads it from `<home>/scripts`, lists
//! `/dispatch` before it loads, and, while this build hosts too few of
//! the services it needs, says so in one notice instead of failing.

#![allow(clippy::expect_used, clippy::unwrap_used)]

mod support;

use std::fs;
use std::path::Path;

use serde_json::{Value, json};
use support::{Client, Server};

/// Copies the folder `from` to `to`.
fn copy_dir(from: &Path, to: &Path) {
    fs::create_dir_all(to).unwrap();
    for entry in fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let path = entry.path();
        if path.is_dir() {
            copy_dir(&path, &to.join(entry.file_name()));
        } else {
            fs::copy(&path, to.join(entry.file_name())).unwrap();
        }
    }
}

/// A window that draws segments.
fn declaration() -> Value {
    json!({"kind":"qa","name":"h7-qa","version":"0.5.0","caps":["view","ui.keys"],
           "instance":"0123456789abcdef",
           "view":{"components":["Text","Row"],"surfaces":["segment"]}})
}

/// Reads until a notice containing `want`; its text.
async fn notice(client: &mut Client, want: &str) -> String {
    loop {
        let message = client.next().await.expect("a notice");
        let text = message["piece"]["text"].as_str().unwrap_or_default();
        if message["piece"]["kind"] == "notice" && text.contains(want) {
            return text.to_string();
        }
    }
}

#[tokio::test]
async fn dispatch_loads_and_says_what_this_build_lacks() {
    let registry = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../plugins/dispatch");
    let server = Server::start_prepared(&[], |home| {
        copy_dir(&registry, &home.join("scripts").join("dispatch"));
    });
    let mut client = Client::connect(&server.endpoint).await;
    client.hello_v8(declaration()).await.unwrap();
    let here = server.temp.path().join("here");
    fs::create_dir_all(&here).unwrap();

    let list = client
        .request(json!({"type":"commands.list","cwd":here}))
        .await
        .unwrap();
    assert!(
        (list["commands"].as_array().unwrap().iter()).any(|c| c["name"] == "dispatch"),
        "{list}"
    );

    let run = json!({"type":"command.run","cwd":here,"name":"dispatch","args":"it broke"});
    assert_eq!(client.request(run).await.unwrap(), json!({"handled": true}));
    let text = notice(&mut client, "dispatch/unavailable:").await;
    assert!(
        text.contains("/dispatch needs ")
            && text.contains("which this build of H7 does not host yet"),
        "{text}"
    );

    let log = fs::read_to_string(server.home.join("server.log")).unwrap_or_default();
    assert!(!log.contains("dispatch hit an error"), "{log}");
}
