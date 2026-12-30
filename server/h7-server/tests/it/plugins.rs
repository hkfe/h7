#![allow(clippy::expect_used, clippy::unwrap_used)]

use crate::support;

use std::sync::Arc;

use bytes::Bytes;
use h7_kernel::{Address, Body, Envelope, Kind, Letter};
use h7_server::boot::boot;
use h7_server::systems::plugins::{PLUGINS_CLASSIFY, PluginsSystem};
use h7_server::systems::{System, all};
use h7_services_api::pb::commands::{RunReply, RunRequest};
use h7_services_api::pb::common::{Call, Reply, call::Target, reply::Result as ReplyResult};
use h7_services_api::pb::tree::{NoticeClearedEvent, NoticeEvent};
use h7_services_host::own_log::read_all;
use h7_statetree::derive::Derivers;
use h7_store::StoreConfig;
use h7_store::store::Store;
use h7_warden::{Action, Classify};
use prost::Message;
use support::{paired_server, paired_server_in};

fn call(to: &str, method: &str) -> Letter {
    let body = Call {
        target: Some(Target::Method(method.into())),
        args: Vec::new(),
    };
    Envelope::new(
        Kind::Call,
        "h7://o/n/client/t".parse::<Address>().unwrap(),
        to.parse().unwrap(),
        Body::wire(Bytes::from(body.encode_to_vec())),
    )
}

fn tool(env: &Letter) -> String {
    let Action::Tool { name, .. } = PLUGINS_CLASSIFY.action(env) else {
        panic!("not a tool: {env:?}")
    };
    name
}

#[test]
fn the_plugins_system_adds_its_deriver_and_is_wired_last() {
    let home = tempfile::tempdir().unwrap();
    let booted = boot(home.path(), false).unwrap();
    let sys = PluginsSystem::new(&booted, Arc::default());
    let mut d = Derivers::new();
    sys.derivers(&mut d);
    assert!(d.handles("plugins.started"));
    assert!(d.handles("plugins.stopped"));
    assert_eq!(all(&booted).last().map(|s| s.name()), Some("plugins"));
    // Building the systems writes nothing into the home (the store lock is not held yet).
    assert!(!home.path().join("plugins").exists());
}

#[test]
fn plugin_calls_are_classified_without_the_services_system() {
    assert_eq!(
        tool(&call("h7://o/n/svc/plugins", "reload")),
        "plugins:manage"
    );
    assert_eq!(tool(&call("h7://o/n/svc/plugins", "list")), "plugins:read");
    assert_eq!(
        tool(&call("h7://o/n/plugin/manager", "command")),
        "plugin:command"
    );
    // A deeper plugin address (a view node) still routes by its first pair.
    assert_eq!(
        tool(&call("h7://o/n/plugin/manager/view/main", "key")),
        "plugin:key"
    );
    // The prompt desk's answer to a plugin's ask, with the desk's grant.
    assert_eq!(
        tool(&call("h7://o/n/plugin/manager", "reply")),
        "prompt:reply"
    );
}

async fn run(client: &support::Client, commands: &Address, line: &str) -> Reply {
    let req = RunRequest {
        line: line.into(),
        thread: None,
        client: None,
        caller: None,
    }
    .encode_to_vec();
    let answer = client.call(commands, "run", req).await;
    Reply::decode(answer.payload.as_ref()).unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_default_pairing_lists_and_manages_plugins_through_the_command() {
    let (home, server, client) = paired_server(13).await;
    // The host made the plugins folder once the store lock was held.
    assert!(home.path().join("plugins").is_dir());
    let commands = server.node.child("svc", "commands").unwrap();
    let reply = run(&client, &commands, "/plugin").await;
    let Some(ReplyResult::Ok(bytes)) = reply.result else {
        panic!("/plugin failed: {reply:?}")
    };
    assert_eq!(
        RunReply::decode(bytes.as_slice()).unwrap().text,
        "no plugins installed"
    );
    // A managing call passes the Warden at the default I1 pairing (decision 18) and
    // reaches Plan 10's service, which answers with its own code for an unknown plugin.
    let reply = run(&client, &commands, "/plugin reload nope").await;
    let Some(ReplyResult::Error(e)) = reply.result else {
        panic!("reload did not fail: {reply:?}")
    };
    assert_eq!(e.code, "h7/plugin_unknown", "{e:?}");
    server.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn config_dev_folders_load_at_start() {
    let home = tempfile::tempdir().unwrap();
    // A relative dev folder is relative to config.toml.
    let dir = home.path().join("dev").join("hi");
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::write(
        dir.join("plugin.toml"),
        "schema = 3\nname = \"hi\"\nversion = \"1.0.0\"\ndescription = \"test\"\n[load]\neager = true\n",
    )
    .unwrap();
    std::fs::write(dir.join("src").join("init.luau"), "").unwrap();
    std::fs::write(
        home.path().join("config.toml"),
        "[plugins]\ndev = [\"dev/hi\"]\n",
    )
    .unwrap();
    let (_home, server, client) = paired_server_in(home, 14, None, &[]).await;
    let commands = server.node.child("svc", "commands").unwrap();
    let reply = run(&client, &commands, "/plugin").await;
    let Some(ReplyResult::Ok(bytes)) = reply.result else {
        panic!("/plugin failed: {reply:?}")
    };
    let text = RunReply::decode(bytes.as_slice()).unwrap().text;
    assert!(text.starts_with("hi  1.0.0"), "{text}");
    assert!(!text.contains("broken"), "{text}");
    server.stop().await;
}

/// The codes of the notices `log` has open in the home of a stopped server.
async fn open_notices(home: &std::path::Path, log: &Address) -> Vec<String> {
    let store = Store::open(StoreConfig::new(home)).unwrap();
    let entries = read_all(&store, log, 10_000).await.unwrap();
    let mut open: Vec<(String, String)> = Vec::new();
    for entry in entries {
        let payload = entry.entry.payload.as_ref();
        match entry.entry.kind.as_str() {
            "tree.notice" => {
                let n = NoticeEvent::decode(payload).unwrap();
                if n.code.starts_with("h7/plugin") {
                    open.push((n.id, n.code));
                }
            }
            "tree.notice_cleared" => {
                let cleared = NoticeClearedEvent::decode(payload).unwrap();
                open.retain(|(id, _)| *id != cleared.id);
            }
            _ => {}
        }
    }
    open.into_iter().map(|(_, code)| code).collect()
}

/// Both logs that keep the kernel's notices drop a plugin's once it runs.
#[tokio::test(flavor = "multi_thread")]
async fn a_plugin_that_runs_again_has_no_notice_left_from_the_run_before() {
    let home = tempfile::tempdir().unwrap();
    let dir = home.path().join("dev").join("hi");
    std::fs::create_dir_all(dir.join("src")).unwrap();
    let manifest = "schema = 3\nname = \"hi\"\nversion = \"1.0.0\"\ndescription = \"test\"\n[load]\neager = true\n";
    std::fs::write(dir.join("plugin.toml"), manifest).unwrap();
    std::fs::write(dir.join("src").join("init.luau"), "error(\"no\")").unwrap();
    let config = "[plugins]\ndev = [\"dev/hi\"]\n";
    std::fs::write(home.path().join("config.toml"), config).unwrap();
    // The keeper writes once a second.
    let written = std::time::Duration::from_millis(2_500);

    let (home, server, _client) = paired_server_in(home, 15, None, &[]).await;
    let logs = [("svc", "notices"), ("limits", "main")].map(|(k, i)| server.node.child(k, i));
    let logs = logs.map(Result::unwrap);
    tokio::time::sleep(written).await;
    server.stop().await;
    for log in &logs {
        assert_eq!(open_notices(home.path(), log).await, ["h7/plugin_error"]);
    }

    std::fs::write(dir.join("src").join("init.luau"), "").unwrap();
    let (home, server, _client) = paired_server_in(home, 15, None, &[]).await;
    tokio::time::sleep(written).await;
    server.stop().await;
    for log in &logs {
        assert!(open_notices(home.path(), log).await.is_empty(), "{log}");
    }
}
