//! The core against a real h7-server, named by `H7_SERVER` (skipped when
//! unset), on a temporary home whose `claude` is fake-claude.

#![allow(clippy::unwrap_used, clippy::panic)]

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::Duration;

use h7_client::{Client, HelloOpts};
use h7_desktop::address::Address;
use h7_desktop::bridge::{self, Declared, HelloOk, Links, Page};
use h7_desktop::commands::{ALLOWED, SMOKE_ALLOWED};
use h7_desktop::error::Kind;
use h7_desktop::start;
use h7_protocol::view::ViewCaps;
use serde_json::{Value, json};
use tokio::sync::{mpsc, oneshot};
use tokio::time::timeout;

const WAIT: Duration = Duration::from_secs(20);

/// A temporary home, and how to start its server. Its server is stopped
/// when it goes, also when the test failed.
struct Stage {
    temp: tempfile::TempDir,
    address: Address,
    server: PathBuf,
}

impl Stage {
    fn new() -> Option<Stage> {
        let Some(server) = std::env::var_os("H7_SERVER").filter(|v| !v.is_empty()) else {
            eprintln!("skipped: H7_SERVER does not name an h7-server");
            return None;
        };
        let server = PathBuf::from(server);
        let temp = tempfile::tempdir().unwrap();
        let address = Address::of(&temp.path().join("h7")).unwrap();
        for dir in ["claude", "codex", "chat"] {
            std::fs::create_dir(temp.path().join(dir)).unwrap();
        }
        // Even if it is not built, the server never falls back to the real one.
        let fake = server.with_file_name(format!("fake-claude{}", std::env::consts::EXE_SUFFIX));
        let config = format!("claude = {}\n", json!(fake));
        std::fs::write(address.home.join("config.toml"), config).unwrap();
        // One segment without a plugin's help.
        let segments = json!([{"plugin":"test","id":"branch","bar":"status","order":0,
                               "tree":{"t":"Text","p":{"text":"from the server"}}}]);
        std::fs::write(temp.path().join("segments.json"), segments.to_string()).unwrap();
        Some(Stage {
            temp,
            address,
            server,
        })
    }

    fn command(&self) -> Command {
        let at = |name: &str| self.temp.path().join(name);
        let mut command = start::command(&self.server, &self.address.home);
        command
            .env("H7_HOME", &self.address.home)
            .env("H7_LOCK_DIR", at("locks"))
            .env("CLAUDE_CONFIG_DIR", at("claude"))
            .env("CODEX_HOME", at("codex"))
            .env("H7_DISCORD_IPC", at("no-discord"))
            .env("H7_NOTIFY_SINK", at("notes.jsonl"))
            .env("H7_TEST_MEMORY", "normal")
            .env("H7_TEST_SEGMENTS", at("segments.json"));
        command
    }

    async fn open(&self, links: &Arc<Links>) -> (u32, HelloOk, mpsc::UnboundedReceiver<Value>) {
        let server = || Ok(self.command());
        let client = start::connect_or_start(&self.address, server, start::START_TIMEOUT)
            .await
            .unwrap();
        let declared = Declared {
            caps: vec!["errors.v2".into(), "view".into(), "debug".into()],
            view: Some(ViewCaps {
                components: vec!["Text".into(), "Row".into()],
                surfaces: vec!["segment".into()],
                ..ViewCaps::default()
            }),
        };
        let again = || start::connect(&self.address);
        let (client, hello) = bridge::hello(client, &self.address, declared, again)
            .await
            .unwrap();
        let (page, got) = mpsc::unbounded_channel();
        let link = links
            .add(links.page_load(), client, TestPage(page))
            .unwrap();
        (link, hello, got)
    }
}

impl Drop for Stage {
    fn drop(&mut self) {
        let home = self.address.home.clone();
        // A runtime of its own: this may run inside the test's.
        let stopping = std::thread::spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            runtime.block_on(stop(&home));
        });
        let _ = stopping.join();
    }
}

/// Stops `home`'s server, if one runs, and waits until it is gone.
async fn stop(home: &Path) {
    let Ok(mut client) = Client::connect_home(home).await else {
        return;
    };
    if client.hello(HelloOpts::new("h7-stop", "0")).await.is_err() {
        return;
    }
    let _ = client.send(&json!({"type":"server.stop","id":2})).await;
    while client.next_value_within(WAIT).await.is_ok() {}
    for _ in 0..200 {
        if Client::connect_home(home).await.is_err() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

struct TestPage(mpsc::UnboundedSender<Value>);

impl Page for TestPage {
    fn send(&self, json: String) -> bool {
        self.0.send(serde_json::from_str(&json).unwrap()).is_ok()
    }

    fn caught_up(&self) -> oneshot::Receiver<()> {
        let (tell, told) = oneshot::channel();
        let _ = tell.send(());
        told
    }

    fn has_caught_up(&self) {}
}

/// Reads on until a message `wanted` picks.
async fn until(got: &mut mpsc::UnboundedReceiver<Value>, wanted: impl Fn(&Value) -> bool) -> Value {
    let reading = async {
        loop {
            let next = got.recv().await.unwrap();
            if wanted(&next) {
                return next;
            }
        }
    };
    timeout(WAIT, reading).await.unwrap()
}

#[tokio::test]
async fn a_link_starts_the_server_reads_its_sessions_and_leaves_it_running() {
    let Some(stage) = Stage::new() else { return };
    let error = start::connect(&stage.address).await.err().unwrap();
    assert_eq!(error.kind, Kind::NothingListens);

    let links = Arc::new(Links::default());
    let (link, hello, mut got) = stage.open(&links).await;
    assert_eq!(hello.protocol, h7_protocol::PROTOCOL);
    assert!(hello.caps.contains(&"view".to_string()));
    assert!(!hello.caps.contains(&"debug".to_string()));
    let window = hello.conn.unwrap();

    // The segment comes by itself, right after the hello.
    let mount = until(&mut got, |m| m["message"]["type"] == "view.mount").await;
    assert_eq!(mount["message"]["window"], window);
    let view = mount["message"]["view"].clone();

    let chat = stage.temp.path().join("chat");
    let requests = [
        json!({"id":2,"type":"sessions.list"}),
        json!({"id":3,"type":"view.resync","view":view}),
        json!({"id":4,"type":"session.open","cwd":chat}),
    ];
    for request in &requests {
        links.send(link, &format!("{request}\n"), SMOKE_ALLOWED);
    }
    for request in &requests {
        let reply = until(&mut got, |m| m["message"]["id"] == request["id"]).await;
        assert_eq!(reply["message"]["type"], "ok", "{request}: {reply}");
    }

    links.send(link, "{\"id\":6,\"type\":\"server.stop\"}\n", ALLOWED);
    let refused = until(&mut got, |m| m["message"]["id"] == 6).await;
    assert_eq!(refused["message"]["code"], "forbidden");

    // Closing ends the connection only: the same server answers the next.
    links.close(link);
    let (_, again, _got) = stage.open(&links).await;
    assert_eq!(again.epoch, hello.epoch);
    assert_ne!(again.conn, hello.conn);
}

#[tokio::test]
async fn a_server_stopped_on_purpose_says_so_before_the_link_closes() {
    let Some(stage) = Stage::new() else { return };
    let links = Arc::new(Links::default());
    let (_, _, mut got) = stage.open(&links).await;
    stop(&stage.address.home).await;
    until(&mut got, |m| m["message"]["type"] == "server_stopping").await;
    let closed = until(&mut got, |m| m["type"] == "closed").await;
    assert_eq!(closed, json!({"type":"closed"}));
}

#[tokio::test]
async fn a_config_that_does_not_parse_is_what_the_error_says() {
    let Some(stage) = Stage::new() else { return };
    std::fs::write(stage.address.home.join("config.toml"), "claude = [").unwrap();
    let server = || Ok(stage.command());
    let error = start::connect_or_start(&stage.address, server, start::START_TIMEOUT)
        .await
        .err()
        .unwrap();
    assert_eq!(error.kind, Kind::Failed);
    assert!(
        error.message.contains("stopped before it listened"),
        "{error}"
    );
    // The last line of its log, without the time: what is wrong in the file.
    let log = std::fs::read_to_string(stage.address.log()).unwrap();
    let last = log.trim_end().lines().last().unwrap();
    let last = last.trim_start_matches(|c: char| c.is_ascii_digit()).trim();
    assert!(!last.is_empty() && error.message.contains(last), "{error}");
}

// Its own process group: a signal to the app's (ctrl+c in the terminal it
// was started from) does not reach the server.
#[cfg(unix)]
#[tokio::test]
async fn the_server_is_in_a_process_group_of_its_own() {
    use std::os::unix::fs::PermissionsExt;
    let temp = tempfile::tempdir().unwrap();
    let address = Address::of(&temp.path().join("h7")).unwrap();
    let script = temp.path().join("server");
    let out = temp.path().join("groups");
    let text = format!(
        "#!/bin/sh\necho $$ $(ps -o pgid= -p $$) > '{}'\n",
        out.display()
    );
    std::fs::write(&script, text).unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    let server = || Ok(start::command(&script, &address.home));
    let started = start::connect_or_start(&address, server, start::START_TIMEOUT).await;
    assert!(started.is_err());
    let groups = std::fs::read_to_string(&out).unwrap();
    let (pid, group) = groups.trim().split_once(' ').unwrap();
    assert_eq!(pid, group.trim());
}
