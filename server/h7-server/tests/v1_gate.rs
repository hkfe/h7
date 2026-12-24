//! The v1 gate in a running server (design spec 20.1): plugin API v1
//! code does not load. A mixed plugin folder (a v2 plugin, the user's v1
//! plugins and the seeded defaults) loads the v2 plugin and the Official
//! plugins whose ports have not landed (the temporary allow-list,
//! `plugins::v1_allowed`), and nothing else: each refused plugin is
//! logged once, with `h7/needs_migrate` and the `h7 plugin migrate`
//! command, and `/plugin list` marks it. The server starts as usual.

#![allow(clippy::expect_used, clippy::unwrap_used)]

mod support;

use std::fs;
use std::path::Path;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use support::{Client, Server};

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

/// A server with the gate on (as any non-test build has it), whose plugin
/// folder holds the v2 test plugin `hello`, a v1 folder `oldie`, a schema
/// 2 folder `two` and a loose script `loose.luau`, besides the defaults
/// it seeds.
fn server() -> Server {
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/plugins-v2");
    Server::start_prepared(&[("H7_TEST_V1_PLUGINS", "refuse")], |home| {
        let scripts = home.join("scripts");
        copy_dir(&fixtures.join("hello"), &scripts.join("hello"));
        fs::create_dir_all(scripts.join("oldie")).unwrap();
        fs::write(
            scripts.join("oldie/init.luau"),
            r#"h7.command("oldie", "v1", function(args, ctx) ctx.notify("oldie ran") end)"#,
        )
        .unwrap();
        fs::create_dir_all(scripts.join("two")).unwrap();
        fs::write(
            scripts.join("two/plugin.toml"),
            "schema = 2\nname = \"two\"\nversion = \"1.0.0\"\ndescription = \"d\"\n\n[h7]\napi = \"^1\"\n",
        )
        .unwrap();
        fs::write(
            scripts.join("two/init.luau"),
            r#"h7.command("two", "v1", function(args, ctx) ctx.notify("two ran") end)"#,
        )
        .unwrap();
        fs::write(
            scripts.join("loose.luau"),
            r#"h7.command("loose", "v1", function(args, ctx) ctx.notify("loose ran") end)"#,
        )
        .unwrap();
    })
}

fn declaration() -> Value {
    json!({"kind":"qa","name":"h7-qa","version":"0.5.0","caps":["view","ui.keys"],
           "instance":"0123456789abcdef",
           "view":{"components":["Text","Row"],"surfaces":["segment"]}})
}

/// The names `commands.list` gives for `here`.
async fn command_names(client: &mut Client, here: &Path) -> Vec<String> {
    let list = client
        .request(json!({"type":"commands.list","cwd":here}))
        .await
        .unwrap();
    (list["commands"].as_array().unwrap().iter())
        .filter_map(|c| c["name"].as_str().map(str::to_string))
        .collect()
}

#[tokio::test]
async fn a_mixed_plugin_folder_loads_only_v2_and_the_official_plugins_not_yet_ported() {
    let server = server();
    let mut client = Client::connect(&server.endpoint).await;
    client.hello_v8(declaration()).await.unwrap();
    let here = server.temp.path().join("here");
    fs::create_dir_all(&here).unwrap();

    // The v1 defaults load (manager's /plugins); wait for them.
    let deadline = Instant::now() + Duration::from_secs(20);
    let names = loop {
        let names = command_names(&mut client, &here).await;
        if names.iter().any(|n| n == "plugins") {
            break names;
        }
        assert!(
            Instant::now() < deadline,
            "the defaults did not load: {names:?}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    // The v2 plugin's commands are there; the user's v1 plugins' are not.
    for name in ["hello", "soon", "boom", "model", "plugins"] {
        assert!(names.iter().any(|n| n == name), "{name}: {names:?}");
    }
    for name in ["oldie", "two", "loose"] {
        assert!(!names.iter().any(|n| n == name), "{name}: {names:?}");
        let run = json!({"type":"command.run","cwd":here,"name":name,"args":""});
        let answer = client.request(run).await.unwrap();
        assert_eq!(answer, json!({"handled": false}), "/{name}");
    }

    // Each refused plugin is logged once, with the code and the command.
    let scripts = server.home.join("scripts");
    let log = fs::read_to_string(server.home.join("server.log")).unwrap_or_default();
    for name in ["oldie", "two", "loose"] {
        let lines: Vec<&str> = (log.lines())
            .filter(|l| l.contains(&format!("plugin {name}: not loaded: h7/needs_migrate")))
            .collect();
        assert_eq!(lines.len(), 1, "{name}:\n{log}");
        let folder = scripts.join(name);
        assert!(
            lines[0].contains(&format!("h7 plugin migrate {}", folder.display())),
            "{}",
            lines[0]
        );
    }
    // None of the seeded defaults, nor the v2 plugin, is refused.
    let refused: Vec<&str> = (log.lines())
        .filter(|l| l.contains("h7/needs_migrate"))
        .collect();
    assert_eq!(refused.len(), 3, "{log}");
    assert!(!log.contains("plugin hello: not loaded"), "{log}");

    // `/plugin list` marks the refused ones, and only those.
    let run = json!({"type":"command.run","cwd":here,"name":"plugin","args":"list"});
    assert_eq!(client.request(run).await.unwrap(), json!({"handled": true}));
    // Each line comes as a notice; the loose script's is the last.
    let mut listed = String::new();
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        let message = client.next_within(left).await.expect("connection closed");
        if message["type"] != "ui" || message["piece"]["kind"] != "notice" {
            continue;
        }
        let text = message["piece"]["text"].as_str().unwrap_or_default();
        if text.starts_with("/plugin needs Python") {
            eprintln!("skipped /plugin list: no Python here");
            return;
        }
        listed.push_str(text);
        listed.push('\n');
        if text.starts_with("loose ") {
            break;
        }
    }
    let marked: Vec<&str> = (listed.lines())
        .filter(|l| l.contains("needs migrate"))
        .collect();
    for name in ["oldie", "two", "loose"] {
        assert!(
            marked.iter().any(|l| l.starts_with(name)),
            "{name}:\n{listed}"
        );
    }
    assert_eq!(marked.len(), 3, "{listed}");
}
