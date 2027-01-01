#![allow(clippy::unwrap_used, clippy::expect_used)]

//! Automatic rollback through the host (plugin API v3 17.1): an update
//! whose new version fails to load, or whose health() reports an `error`
//! of class `plugin`, moves back to the kept build once and raises
//! `h7/plugin_rolled_back`; an `error` of the world's class does not. A
//! second failure of the same version pins the old one.

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use h7_errors::codes;
use h7_kernel::budget::RestartPolicy;
use h7_plugins_host::consent::{Ask, BoxFuture, Consent};
use h7_plugins_host::health::rolls_back;
use h7_plugins_host::packages::Folder;
use h7_plugins_host::packages::install::Installer;
use h7_plugins_host::packages::lockfile;
use h7_services_api::pb::common::{Call, Reply, call::Target, reply};
use h7_services_api::pb::plugins::{
    RollbackReply, RollbackRequest, StartedEvent, UpdateReply, UpdateRequest,
};
use prost::Message;
use semver::{Version, VersionReq};

use crate::registry::Registry;
use crate::support::{self, Host, addr, start_host_reg, until};

const SVC: &str = "h7://you/laptop/svc/plugins";

/// Answers yes.
struct Yes;

impl Consent for Yes {
    fn ask<'a>(&'a self, _ask: Ask) -> BoxFuture<'a, bool> {
        Box::pin(async { true })
    }
}

/// An eager `flaky` at `version` with this manifest body and `init.luau`,
/// and a `health.luau` when one is given.
fn flaky(
    version: &str,
    body: &str,
    init: &str,
    health: Option<&str>,
) -> Vec<(&'static str, String)> {
    let mut files = vec![
        (
            "plugin.toml",
            format!(
                "schema = 4\nname = \"flaky\"\nversion = \"{version}\"\ndescription = \"test\"\n\
                 [load]\neager = true\n{body}"
            ),
        ),
        ("src/init.luau", init.to_string()),
    ];
    if let Some(health) = health {
        files.push(("src/health.luau", health.to_string()));
    }
    files
}

const FAILS_TO_LOAD: &str = "local x = nil\nreturn x.field\n";

/// A health() that reports one `error` item with the plugin's code `code`.
fn red(code: &str) -> String {
    format!(
        "return function()\n\treturn {{ {{ Level = \"error\", Text = \"down\", Code = \"{code}\" }} }}\nend\n"
    )
}

/// `[errors]` with `broken` (class plugin: the author's) and `offline`
/// (class network: the world's).
const ERRORS: &str = "[errors.broken]\ntitle = \"Broken\"\nmessage = \"broken\"\nnext = \"update it\"\n\
fix = \"fix the plugin\"\nclass = \"plugin\"\nseverity = \"error\"\nfixer = \"author\"\nretry = \"no\"\n\
[errors.offline]\ntitle = \"Offline\"\nmessage = \"offline\"\nnext = \"check your connection\"\n\
class = \"network\"\nseverity = \"error\"\nfixer = \"person\"\nretry = \"yes\"\n";

/// A host whose home has `flaky` 1.0.0 installed from the registry, which
/// also offers `next` as 1.1.0.
async fn host_with(next: Vec<(&'static str, String)>) -> Host {
    let (home, reg) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let r = Registry::new(reg.path()).add("flaky", "1.0.0", &[], &flaky("1.0.0", ERRORS, "", None));
    let inst = Installer::new(
        home.path(),
        Arc::new(Folder::new(reg.path())),
        r.write(),
        Version::new(0, 6, 0),
    );
    inst.install("flaky", &VersionReq::STAR, &Yes)
        .await
        .unwrap();
    let r = r.add("flaky", "1.1.0", &[], &next);
    let h = start_host_reg(home, reg, r, RestartPolicy::plugin()).await;
    until("flaky 1.0.0 started", || {
        started(&h).filter(|v| v == "1.0.0")
    })
    .await;
    h
}

/// The version of `flaky`'s last start.
fn started(h: &Host) -> Option<String> {
    let bytes = h.store.last(&addr("flaky"), "plugins.started")?;
    Some(StartedEvent::decode(bytes.as_slice()).unwrap().version)
}

/// The versions of `flaky`'s starts so far, oldest first.
fn starts(h: &Host) -> Vec<String> {
    let flaky = addr("flaky");
    (h.store.entries.lock().unwrap().iter())
        .filter(|(a, k, ..)| *a == flaky && k == "plugins.started")
        .map(|(.., p)| StartedEvent::decode(p.as_slice()).unwrap().version)
        .collect()
}

fn entry(home: &Path) -> lockfile::Entry {
    lockfile::read(home)
        .unwrap()
        .plugins
        .remove("flaky")
        .unwrap()
}

fn method(m: &str, args: Vec<u8>) -> Call {
    Call {
        target: Some(Target::Method(m.into())),
        args,
    }
}

fn ok(reply: Reply) -> Vec<u8> {
    match reply.result {
        Some(reply::Result::Ok(ok)) => ok,
        other => panic!("{other:?}"),
    }
}

async fn update(h: &Host) -> Vec<String> {
    let args = UpdateRequest {
        name: Some("flaky".into()),
    };
    let done = ok(support::call(&h.kernel, SVC, method("update", args.encode_to_vec())).await);
    UpdateReply::decode(done.as_slice()).unwrap().updated
}

/// The `h7/plugin_rolled_back` notices so far.
fn rolled_back(h: &Host) -> Vec<String> {
    (h.notices.0.lock().unwrap().iter())
        .filter(|n| n.code == codes::PLUGIN_ROLLED_BACK.as_str())
        .map(|n| n.detail.clone())
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_version_that_fails_to_load_rolls_back_and_a_second_failure_pins_the_old_one() {
    let h = host_with(flaky("1.1.0", ERRORS, FAILS_TO_LOAD, None)).await;
    let before = starts(&h).len();
    assert_eq!(update(&h).await, ["flaky"]);
    until("rolled back to 1.0.0", || {
        (entry(&h.home).version == "1.0.0").then_some(())
    })
    .await;
    // A new start of 1.0.0, after the update: 1.1.0 never started.
    until("1.0.0 runs again", || {
        (starts(&h)[before..].iter().any(|v| v == "1.0.0")).then_some(())
    })
    .await;
    assert!(!starts(&h).iter().any(|v| v == "1.1.0"));
    let notices = until("the notice", || {
        Some(rolled_back(&h)).filter(|n| !n.is_empty())
    })
    .await;
    assert!(
        notices[0].starts_with("flaky 1.1.0 was rolled back to 1.0.0: it failed to load"),
        "{notices:?}"
    );
    let e = entry(&h.home);
    assert!(e.rolled_back().contains("1.1.0"));
    assert_eq!(e.pinned(), None);
    // The next update tries 1.1.0 again; its second failure pins 1.0.0.
    assert_eq!(update(&h).await, ["flaky"]);
    until("pinned at 1.0.0", || {
        let e = entry(&h.home);
        (e.version == "1.0.0" && e.pinned() == Some("1.0.0")).then_some(())
    })
    .await;
    until("two notices", || {
        Some(rolled_back(&h)).filter(|n| n.len() == 2)
    })
    .await;
    assert!(
        update(&h).await.is_empty(),
        "a pinned plugin is passed over"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn an_author_class_error_in_health_rolls_back() {
    let h = host_with(flaky("1.1.0", ERRORS, "", Some(&red("broken")))).await;
    assert_eq!(update(&h).await, ["flaky"]);
    until("rolled back to 1.0.0", || {
        (entry(&h.home).version == "1.0.0").then_some(())
    })
    .await;
    let notices = until("the notice", || {
        Some(rolled_back(&h)).filter(|n| !n.is_empty())
    })
    .await;
    assert!(
        notices[0].ends_with("its health() reported flaky/broken"),
        "{notices:?}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn an_environment_class_error_in_health_never_rolls_back() {
    let h = host_with(flaky("1.1.0", ERRORS, "", Some(&red("offline")))).await;
    assert_eq!(update(&h).await, ["flaky"]);
    until("1.1.0 runs", || started(&h).filter(|v| v == "1.1.0")).await;
    // Run it on demand too: still the world's problem, not the author's.
    let list = h.host.health(Some("flaky")).await.unwrap();
    assert_eq!(list[0].health[0].class.as_deref(), Some("network"));
    assert!(rolls_back(&list[0].health).is_none());
    // A rollback would be spawned and land later: watch for a while.
    let end = Instant::now() + Duration::from_secs(1);
    while Instant::now() < end {
        let e = entry(&h.home);
        assert_eq!(e.version, "1.1.0");
        assert!(e.rolled_back().is_empty());
        assert!(rolled_back(&h).is_empty());
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn rollback_by_hand_through_svc_plugins() {
    let h = host_with(flaky("1.1.0", ERRORS, "", None)).await;
    assert_eq!(update(&h).await, ["flaky"]);
    until("1.1.0 runs", || started(&h).filter(|v| v == "1.1.0")).await;
    let args = RollbackRequest {
        name: "flaky".into(),
    };
    let done = ok(support::call(&h.kernel, SVC, method("rollback", args.encode_to_vec())).await);
    assert_eq!(
        RollbackReply::decode(done.as_slice()).unwrap().version,
        "1.0.0"
    );
    until("1.0.0 runs again", || started(&h).filter(|v| v == "1.0.0")).await;
    assert_eq!(entry(&h.home).version, "1.0.0");
    // By hand is not a failure: no notice, and nothing is held.
    assert!(rolled_back(&h).is_empty());
    assert_eq!(entry(&h.home).pinned(), None);
}
