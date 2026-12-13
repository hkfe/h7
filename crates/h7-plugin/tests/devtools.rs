#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support;

use h7_client::{Client, ConnectOptions};
use std::time::Duration;

use h7_protocol::devtools::{PluginDevParams, PluginLogLine, PluginLogsParams, PluginLogsResult};
use h7_protocol::methods::{ClientKind, capability, method};
use h7_protocol::plugin::{PluginApproveParams, PluginInfo, PluginListResult, PluginState};
use h7_protocol::rpc::code;
use support::{Harness, WAIT};

fn logs_params(name: &str, last: Option<usize>, follow: bool) -> serde_json::Value {
    serde_json::to_value(PluginLogsParams {
        name: name.into(),
        last,
        follow,
    })
    .unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn plugin_logs_returns_and_follows_a_plugins_lines() {
    let h = Harness::start(&["logger"]).await;
    assert!(h.client.has_capability(capability::PLUGIN_LOGS));
    let result: PluginLogsResult = h
        .request(method::PLUGIN_LOGS, logs_params("logger", None, false))
        .await
        .unwrap();
    assert_eq!(
        result
            .lines
            .iter()
            .map(|l| (l.plugin.as_str(), l.level.as_str(), l.text.as_str()))
            .collect::<Vec<_>>(),
        [("logger", "info", "loaded")]
    );

    // A second client follows, asking for none of the old lines.
    let mut follower = Client::connect(ConnectOptions {
        autostart: false,
        kind: ClientKind::Cli,
        capabilities: vec![],
    })
    .await
    .unwrap();
    let mut notes = follower.take_notifications().unwrap();
    let old: PluginLogsResult = follower
        .request(method::PLUGIN_LOGS, logs_params("logger", Some(0), true))
        .await
        .unwrap();
    assert!(old.lines.is_empty());
    let session = h.session().await;
    h.run_command(&session, "say", "hi").await.unwrap();
    let line = tokio::time::timeout(WAIT, async {
        loop {
            let n = notes.recv().await.unwrap();
            if n.method == method::PLUGIN_LOG {
                break serde_json::from_value::<PluginLogLine>(n.params).unwrap();
            }
        }
    })
    .await
    .unwrap();
    assert_eq!(
        (
            line.plugin.as_str(),
            line.level.as_str(),
            line.text.as_str()
        ),
        ("logger", "warn", "said hi")
    );

    // An unknown plugin is PLUGIN_NOT_FOUND, naming it.
    let error = h
        .request::<PluginLogsResult>(method::PLUGIN_LOGS, serde_json::json!({ "name": "nope" }))
        .await
        .unwrap_err();
    assert_eq!(error.code, code::PLUGIN_NOT_FOUND);
    assert!(error.message.contains("nope"), "{}", error.message);
    drop(follower);
    h.finish().await;
}

fn dev_folder(init: &str) -> (tempfile::TempDir, std::path::PathBuf) {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("devplug");
    std::fs::create_dir(&dir).unwrap();
    std::fs::write(dir.join("init.luau"), init).unwrap();
    (root, dir)
}

fn dev_params(dir: &std::path::Path) -> serde_json::Value {
    serde_json::to_value(PluginDevParams {
        dir: dir.to_path_buf(),
    })
    .unwrap()
}

const V1: &str = r#"h7.command("ver", function(_, ctx) ctx.notice("v1") end)"#;
const V2: &str = r#"h7.command("ver", function(_, ctx) ctx.notice("v2") end)"#;

async fn cli_client() -> Client {
    Client::connect(ConnectOptions {
        autostart: false,
        kind: ClientKind::Cli,
        capabilities: vec![],
    })
    .await
    .unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_dev_plugin_loads_reloads_on_save_and_goes_with_its_client() {
    let h = Harness::start(&[]).await;
    assert!(h.client.has_capability(capability::PLUGIN_DEV));
    let (_root, dir) = dev_folder(V1);
    let dev = cli_client().await;
    let info: PluginInfo = dev
        .request(method::PLUGIN_DEV, dev_params(&dir))
        .await
        .unwrap();
    assert_eq!(
        (info.name.as_str(), info.state),
        ("devplug", PluginState::Loaded)
    );

    let session = h.session().await;
    h.run_command(&session, "ver", "").await.unwrap();
    h.wait_notice(&session, |n| n == "v1").await;

    std::fs::write(dir.join("init.luau"), V2).unwrap();
    // The debounce plus the reload; the old version answers until then.
    let deadline = tokio::time::Instant::now() + WAIT;
    loop {
        h.run_command(&session, "ver", "").await.unwrap();
        tokio::time::sleep(Duration::from_millis(100)).await;
        if h.notices(&session).last().map(String::as_str) == Some("v2") {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "never reloaded: {:?}",
            h.notices(&session)
        );
    }
    // The reload is in the plugin's log.
    let logs: PluginLogsResult = h
        .request(method::PLUGIN_LOGS, logs_params("devplug", None, false))
        .await
        .unwrap();
    assert!(
        logs.lines.iter().any(|l| l.text.starts_with("reloaded")),
        "{:?}",
        logs.lines
    );

    drop(dev);
    let deadline = tokio::time::Instant::now() + WAIT;
    loop {
        let list: PluginListResult = h
            .request(method::PLUGIN_LIST, serde_json::json!({}))
            .await
            .unwrap();
        if list.plugins.iter().all(|p| p.name != "devplug") {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "the dev plugin outlived its client"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    h.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn plugin_dev_refuses_what_is_not_a_plugin_installed_names_and_a_second_load() {
    let h = Harness::start(&["logger"]).await;
    let refused = |error: h7_protocol::rpc::RpcError, part: &str| {
        assert_eq!(error.code, code::PLUGIN_DEV_INVALID, "{}", error.message);
        assert!(error.message.contains(part), "{}", error.message);
    };
    let empty = tempfile::tempdir().unwrap();
    let error = h
        .request::<PluginInfo>(method::PLUGIN_DEV, dev_params(empty.path()))
        .await
        .unwrap_err();
    refused(error, "init.luau");
    let error = h
        .request::<PluginInfo>(
            method::PLUGIN_DEV,
            dev_params(std::path::Path::new("relative").join("devplug").as_path()),
        )
        .await
        .unwrap_err();
    refused(error, "absolute");

    let root = tempfile::tempdir().unwrap();
    let clash = root.path().join("logger");
    std::fs::create_dir(&clash).unwrap();
    std::fs::write(clash.join("init.luau"), "").unwrap();
    let error = h
        .request::<PluginInfo>(method::PLUGIN_DEV, dev_params(&clash))
        .await
        .unwrap_err();
    refused(error, "installed");

    let badly_named = root.path().join("Bad Name");
    std::fs::create_dir(&badly_named).unwrap();
    std::fs::write(badly_named.join("init.luau"), "").unwrap();
    let error = h
        .request::<PluginInfo>(method::PLUGIN_DEV, dev_params(&badly_named))
        .await
        .unwrap_err();
    refused(error, "not a plugin name");

    let (_root, dir) = dev_folder(V1);
    let _: PluginInfo = h
        .request(method::PLUGIN_DEV, dev_params(&dir))
        .await
        .unwrap();
    let (_other_root, other) = dev_folder(V2);
    let error = h
        .request::<PluginInfo>(method::PLUGIN_DEV, dev_params(&other))
        .await
        .unwrap_err();
    refused(error, "already in dev mode");
    h.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_dev_plugin_that_fails_to_load_is_failed_and_a_save_retries() {
    let h = Harness::start(&[]).await;
    let (_root, dir) = dev_folder("this is not luau (");
    let info: PluginInfo = h
        .request(method::PLUGIN_DEV, dev_params(&dir))
        .await
        .unwrap();
    assert_eq!(info.state, PluginState::Failed, "{info:?}");
    std::fs::write(dir.join("init.luau"), V1).unwrap();
    let deadline = tokio::time::Instant::now() + WAIT;
    loop {
        let list: PluginListResult = h
            .request(method::PLUGIN_LIST, serde_json::json!({}))
            .await
            .unwrap();
        if list
            .plugins
            .iter()
            .any(|p| p.name == "devplug" && p.state == PluginState::Loaded)
        {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "a save did not reload it: {:?}",
            list.plugins
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    h.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_dev_plugin_asking_for_permissions_waits_for_approval() {
    let h = Harness::start(&[]).await;
    let (_root, dir) = dev_folder(V1);
    std::fs::write(
        dir.join("plugin.toml"),
        "[permissions]\nsessions = \"read\"\n",
    )
    .unwrap();
    let info: PluginInfo = h
        .request(method::PLUGIN_DEV, dev_params(&dir))
        .await
        .unwrap();
    assert_eq!(info.state, PluginState::NeedsApproval);
    let approved: PluginInfo = h
        .request(
            method::PLUGIN_APPROVE,
            serde_json::to_value(PluginApproveParams {
                name: "devplug".into(),
                permissions: info.permissions.unwrap(),
                approved: true,
            })
            .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(approved.state, PluginState::Loaded);
    h.finish().await;
}
