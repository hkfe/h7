#![allow(clippy::unwrap_used, clippy::expect_used)]

//! The host reads the signed revocation feed (plugin API v3 spec 17.4):
//! disable, warn, floor, dev origin, a bad signature, a lower seq, an
//! expired feed, and offline.

use crate::support;

use std::path::Path;

use h7_kernel::Presence;
use h7_kernel::budget::RestartPolicy;
use h7_plugins_host::packages::keys::Unsigned;
use h7_plugins_host::packages::revoked::{Offered, Refused};
use h7_services_api::pb::plugins::{HealthItem, PluginInfo};
use support::{addr, fixture, start_host, start_host_in, until};

const REVOKED: &str = "h7/plugin_revoked";
const LATER: &str = "2099-01-01T00:00:00Z";

/// Copies the fixture `hello` into `<home>/plugins/hello`: a registry
/// plugin, 1.0.0, eager.
fn installed_hello(home: &Path) {
    let dir = home.join("plugins").join("hello");
    std::fs::create_dir_all(dir.join("src")).unwrap();
    for file in ["plugin.toml", "src/init.luau"] {
        std::fs::copy(fixture("hello").join(file), dir.join(file)).unwrap();
    }
}

/// A host with `hello` installed from the registry, once it runs.
async fn host_with_hello() -> support::Host {
    let home = tempfile::tempdir().unwrap();
    installed_hello(home.path());
    let h = start_host_in(home, &[], RestartPolicy::plugin()).await;
    started(&h).await;
    h
}

async fn started(h: &support::Host) {
    until("hello started", || {
        h.store.last(&addr("hello"), "plugins.started")
    })
    .await;
}

fn entry(action: &str) -> serde_json::Value {
    serde_json::json!({
        "name": "hello", "versions": ">=1.0.0, <1.2.0", "floor": "1.2.0",
        "reason": "sends your text away", "action": action, "since": "2026-12-30",
    })
}

fn hello(h: &support::Host) -> PluginInfo {
    (h.host.list().into_iter())
        .find(|p| p.name == "hello")
        .expect("hello is listed")
}

fn revoked_notices(h: &support::Host) -> usize {
    (h.notices.0.lock().unwrap().iter())
        .filter(|n| n.code == REVOKED)
        .count()
}

fn item<'a>(p: &'a PluginInfo, text: &str) -> Option<&'a HealthItem> {
    p.health.iter().find(|i| i.text.contains(text))
}

fn taken(o: Option<Offered>) {
    // The host's own check at start may have taken it first.
    assert!(matches!(o, Some(Offered::Taken | Offered::Same)), "{o:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_disable_entry_stops_the_plugin_marks_it_broken_and_offers_the_floor() {
    let h = host_with_hello().await;
    h.registry
        .feed(8, LATER, serde_json::json!([entry("disable")]));
    taken(h.host.check_revocations().await);
    let p = hello(&h);
    assert_eq!((p.status.as_str(), p.code.as_str()), ("broken", REVOKED));
    assert!(p.message.contains("sends your text away"), "{}", p.message);
    assert_eq!(p.next, "update to 1.2.0 or newer: /plugin update hello");
    until("hello parked", || {
        (h.kernel.presence(&addr("hello")) != Presence::Live).then_some(())
    })
    .await;
    // It is never deleted.
    assert!(h.home.join("plugins/hello/plugin.toml").is_file());
    // One notice, with the floor, however often the feed is read.
    assert_eq!(revoked_notices(&h), 1);
    let detail = (h.notices.0.lock().unwrap().iter())
        .find(|n| n.code == REVOKED)
        .map(|n| n.detail.clone())
        .unwrap();
    assert!(detail.contains("update to 1.2.0"), "{detail}");
    assert_eq!(h.host.check_revocations().await, Some(Offered::Same));
    // A reload reads the folder again: the feed still stops it.
    h.host.reload("hello").await.unwrap();
    assert_eq!(hello(&h).status, "broken");
    assert_eq!(revoked_notices(&h), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_warn_entry_shows_in_the_plugin_list_and_the_plugin_keeps_running() {
    let h = host_with_hello().await;
    h.registry
        .feed(8, LATER, serde_json::json!([entry("warn")]));
    taken(h.host.check_revocations().await);
    let p = hello(&h);
    assert_eq!(p.status, "running");
    let warn = item(&p, "is revoked: sends your text away").expect("a revoked item");
    assert_eq!(warn.level, "warn");
    assert_eq!(warn.code.as_deref(), Some(REVOKED));
    assert!(warn.class.is_some(), "the code's class");
    assert_eq!(
        warn.next.as_deref(),
        Some("update to 1.2.0 or newer: /plugin update hello")
    );
    // `h7 plugin health` lists it too.
    let listed = h.host.health(Some("hello")).await.unwrap();
    assert!(item(&listed[0], "is revoked").is_some());
    assert_eq!(revoked_notices(&h), 0, "a warn entry raises no notice");
    h.host.check_revocations().await;
    let lines = (h.host.log("hello").unwrap().iter())
        .filter(|l| l.text.contains("is revoked"))
        .count();
    assert_eq!(lines, 1, "logged once");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_dev_plugin_is_only_warned() {
    let h = start_host(&["hello"], RestartPolicy::plugin()).await;
    started(&h).await;
    h.registry
        .feed(8, LATER, serde_json::json!([entry("disable")]));
    taken(h.host.check_revocations().await);
    let p = hello(&h);
    assert_eq!((p.status.as_str(), p.origin.as_str()), ("running", "dev"));
    let warn = item(&p, "is revoked").expect("a revoked item");
    assert_eq!(
        warn.next.as_deref(),
        Some("load a fixed version (1.2.0 or newer) of the folder: /plugin reload hello"),
        "a dev folder is not updated from the registry"
    );
    assert_eq!(revoked_notices(&h), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_later_feed_without_the_entry_lets_the_plugin_run_again() {
    let h = host_with_hello().await;
    h.registry
        .feed(8, LATER, serde_json::json!([entry("disable")]));
    taken(h.host.check_revocations().await);
    assert_eq!(hello(&h).status, "broken");
    // The revocation is lifted: the folder is read again and it runs.
    h.registry.feed(9, LATER, serde_json::json!([]));
    assert_eq!(h.host.check_revocations().await, Some(Offered::Taken));
    until("hello runs again", || {
        (hello(&h).status == "running").then_some(())
    })
    .await;
    // hello's undeclared greet command still shows while it runs.
    assert_ne!(hello(&h).code, REVOKED);
    // Revoked again: a new notice.
    h.registry
        .feed(10, LATER, serde_json::json!([entry("disable")]));
    assert_eq!(h.host.check_revocations().await, Some(Offered::Taken));
    assert_eq!(hello(&h).status, "broken");
    assert_eq!(revoked_notices(&h), 2);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_version_outside_the_range_is_left_alone() {
    let h = host_with_hello().await;
    let mut e = entry("disable");
    e["versions"] = serde_json::json!(">=2.0.0");
    h.registry.feed(8, LATER, serde_json::json!([e]));
    taken(h.host.check_revocations().await);
    let p = hello(&h);
    assert_eq!(p.status, "running");
    assert!(p.health.is_empty(), "{:?}", p.health);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_bad_signature_is_ignored_and_reported() {
    let h = host_with_hello().await;
    h.registry
        .bad_feed(8, LATER, serde_json::json!([entry("disable")]));
    assert_eq!(
        h.host.check_revocations().await,
        Some(Offered::Refused(Refused::Unsigned(Unsigned::Mismatch)))
    );
    let listed = h.host.health(None).await.unwrap();
    let p = listed.iter().find(|p| p.name == "hello").unwrap();
    assert_eq!(p.status, "running", "the feed is ignored");
    let refused = item(p, "the revocation feed was refused").expect("reported");
    assert_eq!(refused.level, "warn");
    assert_eq!(refused.code.as_deref(), Some("h7/registry_signature"));
    // A good feed again clears the report.
    h.registry.feed(9, LATER, serde_json::json!([]));
    taken(h.host.check_revocations().await);
    assert!(item(&hello(&h), "was refused").is_none());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_lower_seq_is_refused_and_the_feed_in_force_stays() {
    let h = host_with_hello().await;
    h.registry
        .feed(8, LATER, serde_json::json!([entry("disable")]));
    taken(h.host.check_revocations().await);
    assert_eq!(hello(&h).status, "broken");
    h.registry.feed(7, LATER, serde_json::json!([]));
    assert_eq!(
        h.host.check_revocations().await,
        Some(Offered::Refused(Refused::Older { got: 7, kept: 8 }))
    );
    assert_eq!(hello(&h).status, "broken");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_expired_feed_stays_in_force_and_is_reported_stale() {
    let h = host_with_hello().await;
    h.registry.feed(
        8,
        "2020-01-01T00:00:00Z",
        serde_json::json!([entry("warn")]),
    );
    taken(h.host.check_revocations().await);
    let p = hello(&h);
    assert!(item(&p, "is revoked").is_some(), "still in force");
    let stale = item(&p, "the revocation feed is stale").expect("reported stale");
    assert_eq!(stale.level, "warn");
}

#[tokio::test(flavor = "multi_thread")]
async fn offline_the_last_good_feed_is_kept_also_across_a_restart() {
    let h = host_with_hello().await;
    h.registry
        .feed(8, LATER, serde_json::json!([entry("disable")]));
    taken(h.host.check_revocations().await);
    h.registry.drop_feed();
    assert_eq!(h.host.check_revocations().await, None, "offline");
    assert_eq!(hello(&h).status, "broken");
    // A new host over a copy of the home, with no feed to fetch: the kept
    // one stops hello before it ever starts.
    let home = tempfile::tempdir().unwrap();
    installed_hello(home.path());
    std::fs::copy(
        h.home.join("plugins/revoked.json"),
        home.path().join("plugins/revoked.json"),
    )
    .unwrap();
    let again = start_host_in(home, &[], RestartPolicy::plugin()).await;
    assert_eq!(hello(&again).status, "broken");
    assert_eq!(hello(&again).code, REVOKED);
    assert!(
        again
            .store
            .last(&addr("hello"), "plugins.started")
            .is_none(),
        "it never started"
    );
}
