#![allow(clippy::unwrap_used, clippy::expect_used)]

//! A plugin's `health()` (plugin API v3 16.3): the host runs
//! `src/health.luau` after load and on demand, gives each item its class,
//! writes the items to the plugin's log for its node, and turns a run past
//! its deadline into an `error` item of class `plugin`.

use crate::support;

use h7_errors::codes;
use h7_kernel::budget::RestartPolicy;
use h7_plugins_host::health::{DEADLINE, rolls_back, timeout_item};
use h7_services_api::pb::common::{Call, call::Target, reply};
use h7_services_api::pb::plugin::{HealthReply, HealthRequest};
use h7_services_api::pb::plugins::{HealthItem, HealthSetEvent};
use prost::Message;
use support::{addr, start, start_host, until};

fn item(level: &str, text: &str) -> HealthItem {
    HealthItem {
        level: level.into(),
        text: text.into(),
        ..HealthItem::default()
    }
}

/// What the `health` fixture's health() gives, with the classes the host
/// adds.
fn expected() -> Vec<HealthItem> {
    let repo = h7_errors::global()
        .by_text("h7/git_not_repo")
        .map(|s| s.class.as_str().to_string());
    vec![
        item("ok", "ready"),
        HealthItem {
            next: Some("check your connection".into()),
            code: Some("health/offline".into()),
            class: Some("network".into()),
            ..item("error", "offline")
        },
        HealthItem {
            code: Some("h7/git_not_repo".into()),
            class: repo,
            ..item("warn", "not a repo")
        },
        // A code nobody declares keeps no class.
        HealthItem {
            code: Some("health/nobody".into()),
            ..item("info", "a code nobody declares")
        },
    ]
}

fn health_call() -> Call {
    Call {
        target: Some(Target::Method("health".into())),
        args: HealthRequest {}.encode_to_vec(),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn items_reach_the_node_with_their_class_after_load() {
    let fx = start(&["health"]);
    let registry = fx.shared.health.clone();
    fx.kernel.ensure(&addr("health")).await.unwrap();
    let checked = until("the first health() run", || registry.last("health")).await;
    assert_eq!(checked.items, expected());
    let store = fx.store.clone();
    let written = until("plugins.health_set is written", || {
        store.last(&addr("health"), "plugins.health_set")
    })
    .await;
    let ev = HealthSetEvent::decode(written.as_slice()).unwrap();
    assert_eq!(ev.name, "health");
    assert_eq!(ev.items, expected());
}

#[tokio::test(flavor = "multi_thread")]
async fn the_plugin_service_runs_it_on_demand() {
    let fx = start(&["health"]);
    fx.kernel.ensure(&addr("health")).await.unwrap();
    let r = support::call(&fx.kernel, "h7://you/laptop/plugin/health", health_call()).await;
    let Some(reply::Result::Ok(bytes)) = r.result else {
        panic!("plugin.health failed: {r:?}")
    };
    let h = HealthReply::decode(bytes.as_slice()).unwrap();
    assert_eq!(h.items, expected());
    assert!(h.at_ms.is_some());
}

/// `plugins.health` (`/plugin`, `h7 plugin health`) shows the run it just
/// did, even right after the plugin started.
#[tokio::test(flavor = "multi_thread")]
async fn the_plugins_service_shows_the_run_it_just_did() {
    let h = start_host(&["health"], RestartPolicy::plugin()).await;
    // The fixture is lazy: start it as a first call would.
    h.kernel.ensure(&addr("health")).await.unwrap();
    until("started", || {
        h.store.last(&addr("health"), "plugins.started")
    })
    .await;
    let list = h.host.health(Some("health")).await.unwrap();
    assert_eq!(list.len(), 1, "{list:?}");
    assert_eq!(list[0].health, expected());
    assert!(list[0].health_ms.is_some());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_timeout_is_an_error_item_of_class_plugin() {
    let fx = start(&["health-slow"]);
    let registry = fx.shared.health.clone();
    fx.kernel.ensure(&addr("health-slow")).await.unwrap();
    let started = std::time::Instant::now();
    let checked = registry.check("health-slow").await.unwrap();
    assert!(started.elapsed() >= DEADLINE);
    assert_eq!(checked.items, [timeout_item("health-slow")]);
    let t = &checked.items[0];
    assert_eq!(t.level, "error");
    assert_eq!(t.class.as_deref(), Some("plugin"));
    assert_eq!(
        t.code.as_deref(),
        Some(codes::PLUGIN_HEALTH_TIMEOUT.as_str())
    );
    // The plugin keeps running: a slow health() is no fault.
    let r = support::call(
        &fx.kernel,
        "h7://you/laptop/plugin/health-slow",
        health_call(),
    )
    .await;
    let Some(reply::Result::Ok(bytes)) = r.result else {
        panic!("plugin.health failed: {r:?}")
    };
    let h = HealthReply::decode(bytes.as_slice()).unwrap();
    assert_eq!(h.items, [timeout_item("health-slow")]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_plugin_without_health_reports_nothing() {
    let fx = start(&["hello"]);
    fx.kernel.ensure(&addr("hello")).await.unwrap();
    assert!(fx.shared.health.check("hello").await.is_none());
    let r = support::call(&fx.kernel, "h7://you/laptop/plugin/hello", health_call()).await;
    let Some(reply::Result::Ok(bytes)) = r.result else {
        panic!("plugin.health failed: {r:?}")
    };
    assert_eq!(
        HealthReply::decode(bytes.as_slice()).unwrap(),
        HealthReply::default()
    );
}

/// Which red items roll a fresh update back (plugin API v3 17.1): an
/// `error` of class `plugin` or `h7`, the timeout among them; never one of
/// the world's classes, one with no code, or a `warn`.
#[test]
fn only_an_author_or_h7_error_rolls_back() {
    let with = |level: &str, class: Option<&str>| HealthItem {
        code: class.map(|_| "p/x".to_string()),
        class: class.map(str::to_string),
        ..item(level, "t")
    };
    assert_eq!(rolls_back(&[timeout_item("p")]), Some(&timeout_item("p")));
    for class in ["plugin", "h7"] {
        let items = [item("ok", "fine"), with("error", Some(class))];
        assert_eq!(rolls_back(&items), Some(&items[1]), "{class}");
    }
    for (level, class) in [
        ("error", Some("network")),
        ("error", Some("setup")),
        ("error", Some("config")),
        ("error", None),
        ("warn", Some("plugin")),
    ] {
        assert_eq!(rolls_back(&[with(level, class)]), None, "{level} {class:?}");
    }
    // The fixture's own `error` is class network: it never rolls back.
    assert_eq!(rolls_back(&expected()), None);
}
