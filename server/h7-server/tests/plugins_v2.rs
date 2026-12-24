//! Schema 3 plugins (the plugin API v2) in a running server: the v2
//! runtime finds them in `<home>/scripts`, runs each in its own VM, and
//! what they register works through the protocol. The test-only plugins
//! are in `tests/fixtures/plugins-v2`: `hello` (eager) draws a status
//! segment, adds `/hello`, `/soon`, `/boom` and the key f7, and uses Log
//! and Tasks; `later` (lazy) loads on `/later`. A v1 loose script also
//! named `hello` loses to the v2 plugin. A schema 3 folder with a bad
//! manifest, `refused`, is not loaded and says so once.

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

/// A server whose plugin folder holds the test v2 plugins, a v1 loose
/// script named as one of them, and a schema 3 folder v2 refuses.
fn server() -> Server {
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/plugins-v2");
    Server::start_prepared(&[], |home| {
        let scripts = home.join("scripts");
        copy_dir(&fixtures.join("hello"), &scripts.join("hello"));
        copy_dir(&fixtures.join("later"), &scripts.join("later"));
        let refused = scripts.join("refused");
        fs::create_dir_all(refused.join("src")).unwrap();
        fs::write(
            refused.join("plugin.toml"),
            "schema = 3\nname = \"refused\"\nversion = \"0.5.0\"\ndescription = \"d\"\n\
             [load]\non = [\"nope:x\"]\n",
        )
        .unwrap();
        fs::write(refused.join("src/init.luau"), "").unwrap();
        fs::write(
            scripts.join("hello.luau"),
            r#"h7.command("hello", "v1", function(args, ctx) ctx.notify("v1 ran") end)"#,
        )
        .unwrap();
    })
}

/// A window that draws segments.
fn declaration() -> Value {
    json!({"kind":"qa","name":"h7-qa","version":"0.5.0","caps":["view","ui.keys"],
           "instance":"0123456789abcdef",
           "view":{"components":["Text","Row"],"surfaces":["segment"]}})
}

/// The texts of a view tree, in order.
fn texts(node: &Value, out: &mut Vec<String>) {
    if let Some(text) = node["p"]["text"].as_str() {
        out.push(text.to_string());
    }
    for child in node["c"].as_array().into_iter().flatten() {
        texts(child, out);
    }
}

/// Reads until a `view.mount` or `view.patch` of a view starting with
/// `view` draws a text containing `want`; every text of the tree.
async fn drawn(client: &mut Client, view: &str, want: &str) -> Vec<String> {
    loop {
        let message = client.next().await.expect("a view message");
        let ours = message["view"]
            .as_str()
            .is_some_and(|v| v.starts_with(view));
        let tree = match message["type"].as_str() {
            Some("view.mount") if ours => message["tree"].clone(),
            Some("view.patch") if ours => message["ops"][0]["node"].clone(),
            _ => continue,
        };
        let mut all = Vec::new();
        texts(&tree, &mut all);
        if all.iter().any(|t| t.contains(want)) {
            return all;
        }
    }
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
async fn a_v2_plugins_command_key_and_status_segment_work_through_the_server() {
    let server = server();
    let mut client = Client::connect(&server.endpoint).await;
    let hello = client.hello_v8(declaration()).await.unwrap();
    let window = hello["conn"].as_u64().unwrap();
    let here = server.temp.path().join("here");
    fs::create_dir_all(&here).unwrap();

    // The status segment, drawn from the plugin's own module and a value.
    let view = format!("hello/count#w{window}");
    let texts = drawn(&mut client, &view, "hellos 0").await;
    assert_eq!(texts, ["v2-hello", "hellos 0"]);

    // `/hello` is listed once, as the v2 plugin's, and runs there.
    let list = client
        .request(json!({"type":"commands.list","cwd":here}))
        .await
        .unwrap();
    let hellos: Vec<&Value> = (list["commands"].as_array().unwrap().iter())
        .filter(|c| c["name"] == "hello")
        .collect();
    assert_eq!(hellos.len(), 1, "{list}");
    assert_eq!(hellos[0]["description"], "Count hellos: /hello [n]");
    let run = json!({"type":"command.run","cwd":here,"name":"hello","args":"2"});
    assert_eq!(client.request(run).await.unwrap(), json!({"handled": true}));
    drawn(&mut client, &view, "hellos 2").await;

    // Its key: bound in the window's keys, and pressing it runs the action.
    let load = client
        .request(json!({"type":"ui.load","cwd":here}))
        .await
        .unwrap();
    let keys: Vec<&Value> = (load["pieces"].as_array().unwrap().iter())
        .filter(|p| p["piece"]["kind"] == "keys")
        .flat_map(|p| p["piece"]["bindings"].as_array().unwrap().iter())
        .filter(|b| b["key"] == "f7")
        .collect();
    assert_eq!(keys.len(), 1, "{load}");
    assert_eq!(keys[0]["action"], "hello.bump");
    let press = json!({"type":"ui.key","cwd":here,"key":"f7","columns":80,"rows":24});
    assert_eq!(
        client.request(press).await.unwrap(),
        json!({"handled": true})
    );
    drawn(&mut client, &view, "hellos 3").await;

    // Tasks: a timer the plugin sets in `/soon` counts one more.
    let run = json!({"type":"command.run","cwd":here,"name":"soon","args":""});
    assert_eq!(client.request(run).await.unwrap(), json!({"handled": true}));
    drawn(&mut client, &view, "hellos 4").await;

    // Log: a problem the manifest declares shows as a notice.
    let run = json!({"type":"command.run","cwd":here,"name":"hello","args":"500"});
    assert_eq!(client.request(run).await.unwrap(), json!({"handled": true}));
    let text = notice(&mut client, "hello/too_many:").await;
    assert!(text.contains("hellos is too many. Say fewer."), "{text}");

    // A `Run` that throws was still taken, so the client sends nothing to
    // Claude; the window gets a short notice, and the error's text goes
    // only to the log.
    let run = json!({"type":"command.run","cwd":here,"name":"boom","args":""});
    assert_eq!(client.request(run).await.unwrap(), json!({"handled": true}));
    let text = notice(&mut client, "/boom failed").await;
    assert_eq!(
        text,
        "/boom failed: hello hit an error (details in server.log)"
    );

    // The lazy plugin's command is listed before it loads; running it
    // loads the plugin, whose winbar segment shows the run.
    let list = client
        .request(json!({"type":"commands.list","cwd":here}))
        .await
        .unwrap();
    assert!(
        (list["commands"].as_array().unwrap().iter()).any(|c| c["name"] == "later"),
        "{list}"
    );
    let run = json!({"type":"command.run","cwd":here,"name":"later","args":""});
    assert_eq!(client.request(run).await.unwrap(), json!({"handled": true}));
    drawn(&mut client, &format!("later/ran#w{window}"), "later ran 1").await;

    // The server says which plugin won the name.
    let log = fs::read_to_string(server.home.join("server.log")).unwrap_or_default();
    assert!(
        log.contains("hello: the v2 plugin wins over the v1 one"),
        "{log}"
    );
    assert!(log.contains("boom went the plugin"), "{log}");
}

#[tokio::test]
async fn v2_commands_and_keys_are_there_from_the_first_request() {
    let server = server();
    let mut client = Client::connect(&server.endpoint).await;
    client.hello_v8(declaration()).await.unwrap();
    let here = server.temp.path().join("here");
    fs::create_dir_all(&here).unwrap();
    // Asked at once, before any plugin has drawn: read at start.
    let load = client
        .request(json!({"type":"ui.load","cwd":here}))
        .await
        .unwrap();
    let bound = (load["pieces"].as_array().unwrap().iter())
        .filter(|p| p["piece"]["kind"] == "keys")
        .flat_map(|p| p["piece"]["bindings"].as_array().unwrap().iter())
        .any(|b| b["key"] == "f7" && b["action"] == "hello.bump");
    assert!(bound, "{load}");
    // The refused folder is said once, to the first window that loads.
    let refused = |load: &Value| {
        (load["pieces"].as_array().unwrap().iter())
            .filter(|p| p["piece"]["kind"] == "notice")
            .filter(|p| {
                (p["piece"]["text"].as_str()).is_some_and(|t| t.starts_with("plugin refused"))
            })
            .count()
    };
    assert_eq!(refused(&load), 1, "{load}");
    let again = client
        .request(json!({"type":"ui.load","cwd":here}))
        .await
        .unwrap();
    assert_eq!(refused(&again), 0, "{again}");
    let list = client
        .request(json!({"type":"commands.list","cwd":here}))
        .await
        .unwrap();
    let names: Vec<&str> = (list["commands"].as_array().unwrap().iter())
        .filter_map(|c| c["name"].as_str())
        .collect();
    for name in ["hello", "soon", "boom", "later"] {
        assert!(names.contains(&name), "{name}: {list}");
    }
}

/// A window that draws segments and screens.
fn screens() -> Value {
    json!({"kind":"qa","name":"h7-qa","version":"0.5.0","caps":["view","ui.keys"],
           "instance":"0123456789abcdef",
           "view":{"components":["Text","Row","Column"],"surfaces":["segment","screen"]}})
}

/// Reads until a message passes `done`: that message.
async fn until(client: &mut Client, what: &str, done: impl Fn(&Value) -> bool) -> Value {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
    loop {
        let left = deadline.saturating_duration_since(std::time::Instant::now());
        let message =
            (client.next_within(left).await).unwrap_or_else(|| panic!("no {what} in time"));
        if done(&message) {
            return message;
        }
    }
}

// The default saver and working plugins, seeded into every home: the
// saver's Input:Idle is the window's `idle` key, which opens its
// UI:Screen; any key closes it. Working's UI:SetWorkingWords is the
// words piece each window loads.
// parity: P-SAVER-01, P-WORKING-01
#[tokio::test]
async fn the_idle_key_opens_the_saver_screen_and_any_key_closes_it() {
    let server = Server::start();
    let mut client = Client::connect(&server.endpoint).await;
    let hello = client.hello_v8(screens()).await.unwrap();
    let window = hello["conn"].as_u64().unwrap();
    let here = server.temp.path().join("here");
    fs::create_dir_all(&here).unwrap();

    let load = client
        .request(json!({"type":"ui.load","cwd":here}))
        .await
        .unwrap();
    let pieces = load["pieces"].as_array().unwrap();
    // Five idle minutes, then the saver.
    let idle: Vec<&Value> = (pieces.iter())
        .filter(|p| p["piece"]["kind"] == "keys")
        .flat_map(|p| p["piece"]["bindings"].as_array().unwrap().iter())
        .filter(|b| b["key"] == "idle")
        .collect();
    assert_eq!(idle.len(), 1, "{load}");
    assert_eq!(idle[0]["after_ms"], 300_000, "{load}");
    assert_eq!(idle[0]["action"], "saver.idle", "{load}");
    // The working words, each fading in, a new one every 4 seconds: in
    // the load (the last words piece wins), or sent to every window once
    // the eager plugin has run, if it had not yet.
    let loaded = (pieces.iter())
        .rev()
        .find(|p| p["piece"]["kind"] == "words")
        .map(|p| p["piece"].clone())
        .filter(|w| w["words"].as_array().is_some_and(|w| !w.is_empty()));
    let words = match loaded {
        Some(words) => words,
        None => {
            let message = until(&mut client, "the working words", |m| {
                m["type"] == "ui"
                    && m["piece"]["kind"] == "words"
                    && (m["piece"]["words"].as_array()).is_some_and(|w| !w.is_empty())
            })
            .await;
            message["piece"].clone()
        }
    };
    assert_eq!(words["every_ms"], 4000, "{words}");
    assert_eq!(words["style"]["anim"]["preset"], "fade_in", "{words}");
    assert!(
        (words["words"].as_array().unwrap().iter()).any(|w| w == "Pondering"),
        "{words}"
    );

    // The idle key opens the screen, the caption in the middle.
    let press = json!({"type":"ui.key","cwd":here,"key":"idle","columns":60,"rows":20});
    assert_eq!(
        client.request(press).await.unwrap(),
        json!({"handled": true})
    );
    let view = format!("saver/saver#w{window}#float");
    let mounted = until(&mut client, "saver screen", |m| {
        m["type"] == "view.mount" && m["view"] == view
    })
    .await;
    assert_eq!(mounted["surface"]["kind"], "screen", "{mounted}");
    let mut shown = Vec::new();
    texts(&mounted["tree"], &mut shown);
    assert!(shown.iter().any(|t| t == "any key"), "{shown:?}");
    // Sized to the window the key said (60 by 20), less the screen's
    // title row: Window.Size follows the window's keys.
    let rows = mounted["tree"]["c"].as_array().map_or(0, Vec::len);
    assert_eq!(rows, 19, "{mounted}");
    let rev = mounted["rev"].as_u64().unwrap_or(0);

    // Any key, not just Esc, closes it.
    let key = json!({"type":"view.event","view":view,"node":[],"event":"key",
                     "value":"x","rev":rev});
    client.request(key).await.unwrap();
    until(&mut client, "saver close", |m| {
        m["type"] == "view.unmount" && m["view"] == view
    })
    .await;
}
