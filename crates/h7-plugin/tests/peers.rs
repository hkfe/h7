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
        tool(&manager, "ping").await,
        // The limit hits inside the chain; each export re-raises it as its own failure.
        "failed: h7.plugins.call: calls nest at most 4 deep"
    );
    // Last: an export that runs right after one ended by its budget can, rarely (about 1 in 300
    // locally, more on Windows CI), start on a Luau thread that cannot yield, and its own
    // h7.plugins.call then fails with "attempt to yield across metamethod/C-call boundary".
    // That is a host bug still open; it must not make this test flaky.
    assert_eq!(
        tool(&manager, "spin").await,
        "timeout: the call exceeded its time budget"
    );
    // calc's stuck export counted one fault on calc, none on calc-user. The job counts it when it
    // ends, which can be just after the caller stopped waiting.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while manager.faults_of("calc") == 0 && std::time::Instant::now() < deadline {
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    assert_eq!(manager.faults_of("calc"), 1);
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

#[tokio::test]
async fn events_reach_every_listener_and_a_broken_one_counts_a_fault() {
    let home = h7_protocol::test_support::TempHome::new();
    fixture(&home, "build-watch");
    fixture(&home, "build-fan");
    approve_all(&home, &["build-watch", "build-fan"]);
    let manager = started().await;
    assert_eq!(tool(&manager, "build").await, "emitted");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        let fan = tool(&manager, "heard-fan").await;
        let me = tool(&manager, "heard-self").await;
        if fan == "done=true" && me == "build-watch:done=true" {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "fan={fan:?} self={me:?}"
        );
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert_eq!(manager.faults_of("build-fan"), 1);
    assert_eq!(manager.faults_of("build-watch"), 0);
    PluginHost::stop(&*manager).await;
}
