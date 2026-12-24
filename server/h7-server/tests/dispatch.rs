//! The dispatch plugin (plugins/dispatch), on plugin API v2, in a real
//! server. Its specs (plugins/dispatch/tests) cover what it does on mock
//! services; here the server loads it from `<home>/scripts`, lists
//! `/dispatch` before it loads, and runs it with every service it needs.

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

/// The consent record an install of dispatch writes once the user agrees
/// (spec 4.5).
const CONSENT: &str = "[plugins.dispatch]\nversion = \"0.5.1\"\nitems = [\"secrets\", \"model\", \
    \"exec\", \"exec(programs=gh)\", \"exec(programs=git)\", \"agents\", \"agents:start\", \
    \"sessions\", \"sessions:bypass\", \"git\", \"git:write\", \"windows\", \"windows:drive\"]\n";

/// Reads until a toast containing `want` (a warning comes as a notice);
/// its text. A notice that the plugin did not load fails the test, with
/// the server's log.
async fn toast(client: &mut Client, want: &str, home: &Path) -> String {
    loop {
        let message = client.next().await.expect("a toast");
        let piece = &message["piece"];
        let text = match piece["kind"].as_str() {
            Some("action") if piece["name"] == "toast" => piece["arg"].as_str(),
            Some("notice") => piece["text"].as_str(),
            _ => None,
        }
        .unwrap_or_default();
        if text.contains("did not load") {
            let log = fs::read_to_string(home.join("server.log")).unwrap_or_default();
            panic!("{message}\n{log}");
        }
        if text.contains(want) {
            return text.to_string();
        }
    }
}

#[tokio::test]
async fn dispatch_loads_with_its_services_and_runs() {
    let registry = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../plugins/dispatch");
    let server = Server::start_prepared(&[], |home| {
        copy_dir(&registry, &home.join("scripts").join("dispatch"));
        fs::write(home.join("consent.toml"), CONSENT).unwrap();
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

    // No message: the usage, from the loaded plugin.
    let run = json!({"type":"command.run","cwd":here,"name":"dispatch","args":""});
    assert_eq!(client.request(run).await.unwrap(), json!({"handled": true}));
    let text = toast(&mut client, "usage: /dispatch", &server.home).await;
    assert!(text.contains("/dispatch status"), "{text}");

    // `/dispatch clean` waits on Git for its cleanup, which a Run cannot
    // do (H7 calls a Run, not as a task): the plugin hands the work to a
    // task, and says what it did.
    let run = json!({"type":"command.run","cwd":here,"name":"dispatch","args":"clean"});
    assert_eq!(client.request(run).await.unwrap(), json!({"handled": true}));
    let text = toast(&mut client, "Dispatch cleanup", &server.home).await;
    assert!(text.contains("no worktrees to clean"), "{text}");

    let log = fs::read_to_string(server.home.join("server.log")).unwrap_or_default();
    assert!(!log.contains("dispatch hit an error"), "{log}");
}
