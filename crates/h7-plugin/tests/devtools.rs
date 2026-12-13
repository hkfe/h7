#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support;

use h7_client::{Client, ConnectOptions};
use h7_protocol::devtools::{PluginLogLine, PluginLogsParams, PluginLogsResult};
use h7_protocol::methods::{ClientKind, capability, method};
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
