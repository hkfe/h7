//! Plugin calls (h7.export, h7.plugins.call) and events between running plugins, against the manager alone.

#![allow(clippy::unwrap_used, clippy::expect_used)]

#[path = "support/peers_kit.rs"]
mod kit;

use h7_server::plugins::PluginHost;
use kit::*;

async fn tool(manager: &h7_plugin::manager::PluginManager, name: &str) -> String {
    let result = PluginHost::call_tool(manager, None, name, serde_json::json!({})).await;
    assert!(!result.is_error, "{}", result.text);
    result.text
}

#[tokio::test]
async fn one_plugin_calls_anothers_export_on_its_thread() {
    let home = h7_protocol::test_support::TempHome::new();
    fixture(&home, "calc");
    fixture(&home, "calc-user");
    approve_all(&home, &["calc", "calc-user"]);
    let manager = started().await;
    let added: serde_json::Value = serde_json::from_str(&tool(&manager, "add").await).unwrap();
    assert_eq!(
        added,
        serde_json::json!({ "sum": 5, "caller": "calc-user", "depth": 1 })
    );
    assert_eq!(tool(&manager, "div0").await, "failed: division by zero");
    assert_eq!(
        tool(&manager, "nope").await,
        "not_found: plugin calc exports no function nope"
    );
    assert_eq!(
        tool(&manager, "spin").await,
        "timeout: the call exceeded its time budget"
    );
    assert_eq!(
        tool(&manager, "ping").await,
        // The limit hits inside the chain; each export re-raises it as its own failure.
        "failed: h7.plugins.call: calls nest at most 4 deep"
    );
    // calc's stuck export counted one fault on calc, none on calc-user.
    let faults = manager.faults_of("calc");
    assert_eq!(faults, 1);
    assert_eq!(manager.faults_of("calc-user"), 0);
    PluginHost::stop(&*manager).await;
}

#[tokio::test]
async fn a_call_to_a_plugin_that_is_not_running_is_not_found() {
    let home = h7_protocol::test_support::TempHome::new();
    fixture(&home, "calc-user");
    approve_all(&home, &["calc-user"]);
    let manager = started().await;
    assert_eq!(
        tool(&manager, "add").await,
        "not_found: plugin calc is not running"
    );
    PluginHost::stop(&*manager).await;
}
