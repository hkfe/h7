#![allow(clippy::unwrap_used, clippy::expect_used)]

//! Reload leaves nothing behind (plugin API v3, 16.1): every handle a
//! plugin holds goes with the incarnation that made it, so the host holds
//! one set however often the plugin reloads.

use crate::support;

use std::collections::BTreeSet;
use std::path::Path;
use std::time::Duration;

use h7_kernel::Address;
use h7_kernel::budget::RestartPolicy;
use h7_plugins_host::packages::lockfile;
use h7_plugins_host::testing::{FakeUiSink, Holds, UiWrite, fake_ui_sink, holds};
use h7_services_api::pb::common::{Call, Reply, call::Target, reply};
use h7_services_api::pb::plugin::{
    CommandReply, CommandRequest, InvokeReply, InvokeRequest, KeyReply, KeyRequest,
};
use h7_services_api::pb::plugins::RemoveRequest;
use h7_services_api::pb::tree::{PromptClosedEvent, PromptOpenEvent};
use prost::Message;
use support::{addr, fixture, start_host_in, start_host_ui, until};

const SVC: &str = "h7://you/laptop/svc/plugins";
const PLUGIN: &str = "reloads";
const RELOADS: usize = 10;

fn starts(h: &support::Host, name: &str) -> usize {
    (h.store.kinds(&addr(name)).iter())
        .filter(|k| *k == "plugins.started")
        .count()
}

fn mount() -> Address {
    format!("h7://you/laptop/plugin/{PLUGIN}/ui/count")
        .parse()
        .unwrap()
}

/// The mounts written and not removed since.
fn live(writes: &[UiWrite]) -> BTreeSet<Address> {
    let mut live = BTreeSet::new();
    for w in writes {
        match w {
            UiWrite::Set(a, _) => {
                live.insert(a.clone());
            }
            UiWrite::Remove(a) => {
                live.remove(a);
            }
        }
    }
    live
}

fn sets(writes: &[UiWrite], at: &Address) -> usize {
    (writes.iter())
        .filter(|w| matches!(w, UiWrite::Set(a, _) if a == at))
        .count()
}

/// Waits until the mount was written `want` times.
async fn drawn(ui: &FakeUiSink, want: usize) {
    ui.until(|w| (sets(w, &mount()) >= want).then_some(()))
        .await;
}

/// Calls `method` of `name`'s plugin service and returns its reply bytes.
async fn call(h: &support::Host, name: &str, method: &str, args: Vec<u8>) -> Vec<u8> {
    let call = Call {
        target: Some(Target::Method(method.into())),
        args,
    };
    match support::call(&h.kernel, &addr(name).to_string(), call).await {
        Reply {
            result: Some(reply::Result::Ok(ok)),
            ..
        } => ok,
        other => panic!("{other:?}"),
    }
}

async fn command(h: &support::Host, name: &str, which: &str, args: &str) -> bool {
    let req = CommandRequest {
        name: which.into(),
        args: args.into(),
        thread: None,
        caller: None,
        request: None,
    };
    let ok = call(h, name, "command", req.encode_to_vec()).await;
    CommandReply::decode(ok.as_slice()).unwrap().ran
}

async fn key(h: &support::Host, name: &str, action: &str) -> bool {
    let req = KeyRequest {
        action: action.into(),
        thread: None,
        caller: None,
        request: None,
    };
    let ok = call(h, name, "key", req.encode_to_vec()).await;
    KeyReply::decode(ok.as_slice()).unwrap().ran
}

/// The fixture's `State()`: how often its handlers ran.
async fn count(h: &support::Host) -> String {
    let req = InvokeRequest {
        function: "State".into(),
        args: "[]".into(),
        depth: 0,
    };
    let ok = call(h, PLUGIN, "invoke", req.encode_to_vec()).await;
    serde_json::from_str(&InvokeReply::decode(ok.as_slice()).unwrap().result).unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn ten_reloads_leave_one_set_of_handles() {
    let ui = fake_ui_sink();
    let h = start_host_ui(
        tempfile::tempdir().unwrap(),
        &[PLUGIN],
        RestartPolicy::plugin(),
        ui.clone(),
    )
    .await;
    let svc: Address = SVC.parse().unwrap();
    until("started", || (starts(&h, PLUGIN) == 1).then_some(())).await;
    for n in 0..RELOADS {
        // Each incarnation draws its mount before the next reload, so
        // each one has a mount to take away.
        drawn(&ui, n + 1).await;
        h.host.reload(PLUGIN).await.unwrap();
        until("started again", || {
            (starts(&h, PLUGIN) == n + 2).then_some(())
        })
        .await;
    }
    drawn(&ui, RELOADS + 1).await;

    // The cancels and removals of the old incarnations land after their
    // park; give the last ones time, then look.
    until("one subscription", || {
        (h.subs.count(&svc, "started") == 1).then_some(())
    })
    .await;
    // test-rules: allow(sleep): a leaked subscription is a later letter, so only time shows it
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(h.subs.count(&svc, "started"), 1, "one subscription");
    assert_eq!(live(&ui.writes()), BTreeSet::from([mount()]), "one mount");
    assert_eq!(holds(&h.host), Holds { vms: 1, prompts: 0 });
    assert_eq!(h.host.listings().borrow().len(), 1, "one catalog row");
    let chain = h.host.hooks().chain("tool.check");
    assert_eq!(chain.len(), 1, "one hook holder");
    assert!(!chain[0].lost, "the hook holder is live");

    // One command, one key: each runs once.
    assert!(command(&h, PLUGIN, "bump", "").await);
    assert!(key(&h, PLUGIN, "bump").await);
    assert_eq!(count(&h).await, "2");
}

/// Installs the fixture `name` as a default plugin: it is asked for a
/// consent the first time it needs one.
fn installed_default(home: &Path, name: &str) {
    let dir = home.join("plugins").join(name);
    std::fs::create_dir_all(dir.join("src")).unwrap();
    for file in ["plugin.toml", "src/init.luau"] {
        std::fs::copy(fixture(name).join(file), dir.join(file)).unwrap();
    }
    let mut lock = lockfile::read(home).unwrap();
    lock.plugins.insert(
        name.into(),
        lockfile::Entry {
            version: "1.0.0".into(),
            hash: String::new(),
            source: lockfile::FROM_DEFAULTS.into(),
            requires: Vec::new(),
            other: Default::default(),
        },
    );
    lockfile::write(home, &lock).unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn an_open_prompt_of_a_stopped_plugin_is_closed_cancelled() {
    let home = tempfile::tempdir().unwrap();
    installed_default(home.path(), "fetcher");
    let h = start_host_in(home, &[], RestartPolicy::plugin()).await;
    let svc: Address = SVC.parse().unwrap();
    until("started", || (starts(&h, "fetcher") == 1).then_some(())).await;

    // Its first git call asks the person, and nobody answers.
    assert!(command(&h, "fetcher", "fetch", "/proj").await);
    let open = until("the prompt", || h.store.last(&svc, "tree.prompt_open")).await;
    let open = PromptOpenEvent::decode(open.as_slice()).unwrap();
    assert_eq!(holds(&h.host).prompts, 1);

    h.host.reload("fetcher").await.unwrap();
    let closed = until("the prompt closed", || {
        h.store.last(&svc, "tree.prompt_closed")
    })
    .await;
    let closed = PromptClosedEvent::decode(closed.as_slice()).unwrap();
    assert_eq!(
        (closed.id.as_str(), closed.outcome.as_str()),
        (open.id.as_str(), "cancelled")
    );
    assert_eq!(holds(&h.host).prompts, 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_removed_lazy_plugin_leaves_no_trigger_subscription() {
    // listen-lazy: [load] on = ["event:plugins.started"]. svc/plugins
    // subscribes to its own started event for it.
    let home = tempfile::tempdir().unwrap();
    installed_default(home.path(), "listen-lazy");
    let h = start_host_in(home, &[], RestartPolicy::plugin()).await;
    let svc: Address = SVC.parse().unwrap();
    until("its trigger", || {
        (h.subs.count(&svc, "started") == 1).then_some(())
    })
    .await;

    let remove = Call {
        target: Some(Target::Method("remove".into())),
        args: RemoveRequest {
            name: "listen-lazy".into(),
        }
        .encode_to_vec(),
    };
    match support::call(&h.kernel, SVC, remove).await {
        Reply {
            result: Some(reply::Result::Ok(_)),
            ..
        } => {}
        other => panic!("{other:?}"),
    }
    until("no trigger", || {
        (h.subs.count(&svc, "started") == 0).then_some(())
    })
    .await;
}
