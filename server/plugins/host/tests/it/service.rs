#![allow(clippy::unwrap_used, clippy::expect_used)]

//! The `plugins` service at `svc/plugins` (Plan 10 Task 16): calls, the
//! install prompt, and event triggers through a subscription.

use crate::support;

use h7_kernel::Address;
use h7_kernel::budget::RestartPolicy;
use h7_plugins_host::packages::lockfile;
use h7_services_api::pb::common::{Call, Reply, call::Target, reply};
use h7_services_api::pb::plugins::{
    InstallReply, InstallRequest, ListReply, PinReply, PinRequest, ReloadRequest, RemoveRequest,
    UnpinRequest, UpdateReply, UpdateRequest,
};
use h7_services_api::pb::prompt::ReplyRequest;
use h7_services_api::pb::tree::{PromptClosedEvent, PromptOpenEvent};
use prost::Message;
use support::{addr, start_host, until};

const SVC: &str = "h7://you/laptop/svc/plugins";
/// The gateway's prompt desk (Plan 8 decision 11): any `gateway/..`
/// address on this node. One per call (each call registers a route).
const DESK: &str = "h7://you/laptop/gateway/desk-1";
const DESK_2: &str = "h7://you/laptop/gateway/desk-2";

fn ok(reply: Reply) -> Vec<u8> {
    match reply {
        Reply {
            result: Some(reply::Result::Ok(ok)),
            ..
        } => ok,
        other => panic!("{other:?}"),
    }
}

fn error_code(reply: Reply) -> String {
    match reply {
        Reply {
            result: Some(reply::Result::Error(e)),
            ..
        } => e.code,
        other => panic!("{other:?}"),
    }
}

fn install_later(h: &support::Host) -> tokio::task::JoinHandle<Reply> {
    let install = InstallRequest {
        name: "later".into(),
        version: None,
    };
    support::call_later(&h.kernel, SVC, method("install", install.encode_to_vec()))
}

/// Waits for the newest prompt `svc/plugins` opened.
async fn prompt(h: &support::Host) -> PromptOpenEvent {
    let svc: Address = SVC.parse().unwrap();
    let open = until("the prompt", || h.store.last(&svc, "tree.prompt_open")).await;
    PromptOpenEvent::decode(open.as_slice()).unwrap()
}

fn answer(id: &str, choice: &str) -> Call {
    let r = ReplyRequest {
        prompt: format!("{SVC}/prompt/{id}"),
        answer: Some(choice.into()),
        by: Some("h7://you/laptop/client/tui".into()),
        timed_out: false,
    };
    method("reply", r.encode_to_vec())
}

fn statuses(h: &support::Host, name: &str) -> Option<(String, String, String)> {
    (h.host.list().into_iter())
        .find(|p| p.name == name)
        .map(|p| (p.status, p.origin, p.version))
}

fn opens(h: &support::Host, svc: &Address) -> usize {
    (h.store.kinds(svc).iter())
        .filter(|k| *k == "tree.prompt_open")
        .count()
}

fn method(m: &str, args: Vec<u8>) -> Call {
    Call {
        target: Some(Target::Method(m.into())),
        args,
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn list_and_reload_answer_through_svc_plugins() {
    let h = start_host(&["hello"], RestartPolicy::plugin()).await;
    until("started", || {
        h.store.last(&addr("hello"), "plugins.started")
    })
    .await;
    let reply = support::call(&h.kernel, SVC, method("list", vec![])).await;
    let Reply {
        result: Some(reply::Result::Ok(ok)),
        ..
    } = reply
    else {
        panic!("{reply:?}")
    };
    assert_eq!(
        ListReply::decode(ok.as_slice()).unwrap().plugins[0].name,
        "hello"
    );
    let reload = ReloadRequest {
        name: "nope".into(),
    };
    let reply = support::call(&h.kernel, SVC, method("reload", reload.encode_to_vec())).await;
    let Reply {
        result: Some(reply::Result::Error(e)),
        ..
    } = reply
    else {
        panic!("{reply:?}")
    };
    assert_eq!(e.code, "h7/plugin_unknown");
    assert!(!e.next.is_empty(), "spec 10.2: a next step");
}

#[tokio::test(flavor = "multi_thread")]
async fn install_opens_a_prompt_and_a_cancel_reply_declines() {
    let h = start_host(&[], RestartPolicy::plugin()).await;
    let svc: Address = SVC.parse().unwrap();
    let install = InstallRequest {
        name: "later".into(),
        version: None,
    };
    let pending = support::call_later(&h.kernel, SVC, method("install", install.encode_to_vec()));
    let open = until("the prompt", || h.store.last(&svc, "tree.prompt_open")).await;
    let open = PromptOpenEvent::decode(open.as_slice()).unwrap();
    assert!(
        open.question.starts_with("Install later 1.0.0"),
        "{}",
        open.question
    );
    assert_eq!(open.choices, ["install", "cancel"]);
    // The desk sends the prompt node's address; its last segment is the id.
    let answer = ReplyRequest {
        prompt: format!("{SVC}/prompt/{}", open.id),
        answer: Some("cancel".into()),
        by: Some("h7://you/laptop/client/tui".into()),
        timed_out: false,
    };
    support::call_from(
        &h.kernel,
        DESK,
        SVC,
        method("reply", answer.encode_to_vec()),
    )
    .await;
    let reply = pending.await.unwrap();
    let Reply {
        result: Some(reply::Result::Error(e)),
        ..
    } = reply
    else {
        panic!("{reply:?}")
    };
    assert_eq!(e.code, "h7/plugin_declined");
    let closed = h.store.last(&svc, "tree.prompt_closed").unwrap();
    let closed = PromptClosedEvent::decode(closed.as_slice()).unwrap();
    assert_eq!(
        (closed.id.as_str(), closed.outcome.as_str()),
        (open.id.as_str(), "answered")
    );
    assert_eq!(
        closed.by.as_deref(),
        Some("h7://you/laptop/client/tui"),
        "the desk names who answered"
    );
    assert!(h.host.list().is_empty(), "nothing was installed");
}

/// The book lines a fallback writes when a trigger cannot fire.
fn fell_back(h: &support::Host, name: &str) -> Vec<String> {
    (h.host.log(name).unwrap().into_iter())
        .map(|l| l.text)
        .filter(|t| t.contains("loads at start") || t.contains("loads now"))
        .collect()
}

/// The index of `who`'s first `kind` entry among all stored entries.
fn first_at(h: &support::Host, who: &Address, kind: &str) -> Option<usize> {
    (h.store.entries.lock().unwrap().iter()).position(|(a, k, ..)| a == who && k == kind)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_lazy_plugins_keys_are_listed_before_it_starts() {
    // lazy-keys loads on its own key: the catalog lists that key from the
    // manifest while the plugin waits, so a client can bind it.
    let h = start_host(&["lazy-keys"], RestartPolicy::plugin()).await;
    let actions = until("the listing", || {
        h.host
            .listings()
            .borrow()
            .get("lazy-keys")
            .map(|l| l.actions.clone())
    })
    .await;
    let got: Vec<(&str, &str, Vec<String>)> = actions
        .iter()
        .map(|a| (a.id.as_str(), a.label.as_str(), a.keys.clone()))
        .collect();
    assert_eq!(
        got,
        [(
            "lazy-keys.jump",
            "Jump to the mark",
            vec!["ctrl+g".to_owned()]
        )]
    );
    assert_eq!(
        statuses(&h, "lazy-keys").map(|s| s.0).as_deref(),
        Some("waiting"),
        "listing the key did not start it"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_lazy_plugin_with_an_event_trigger_waits_for_its_event() {
    // Review I2: with nothing to fire plugins.started, listen-lazy stays
    // lazy. Every fallback (an unknown event, a failed subscription)
    // would make it eager, and it would start.
    let h = start_host(&["listen-lazy"], RestartPolicy::plugin()).await;
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    assert_eq!(
        statuses(&h, "listen-lazy").map(|s| s.0).as_deref(),
        Some("waiting")
    );
    assert!(
        h.store
            .last(&addr("listen-lazy"), "plugins.started")
            .is_none(),
        "it did not start"
    );
    assert_eq!(fell_back(&h, "listen-lazy"), Vec::<String>::new());
}

#[tokio::test(flavor = "multi_thread")]
async fn an_event_trigger_wakes_a_lazy_plugin_through_a_subscription() {
    // listen-lazy: [load] on = ["event:plugins.started"]. svc/plugins
    // subscribes to its own started event, so starting hello wakes it.
    let h = start_host(&["listen-lazy", "hello"], RestartPolicy::plugin()).await;
    until("the lazy plugin woke", || {
        h.store.last(&addr("listen-lazy"), "plugins.started")
    })
    .await;
    // Woken by the event, not made eager by a fallback.
    assert_eq!(fell_back(&h, "listen-lazy"), Vec::<String>::new());
    let hello = first_at(&h, &addr("hello"), "plugins.started").unwrap();
    let lazy = first_at(&h, &addr("listen-lazy"), "plugins.started").unwrap();
    assert!(hello < lazy, "hello's start woke it ({hello} < {lazy})");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_install_answered_yes_runs_and_remove_takes_it_out() {
    let h = start_host(&[], RestartPolicy::plugin()).await;
    let pending = install_later(&h);
    let open = prompt(&h).await;
    support::call_from(&h.kernel, DESK, SVC, answer(&open.id, "install")).await;
    let done = InstallReply::decode(ok(pending.await.unwrap()).as_slice()).unwrap();
    assert_eq!(done.version, "1.0.0");
    let (_, origin, version) = statuses(&h, "later").unwrap();
    assert_eq!((origin.as_str(), version.as_str()), ("registry", "1.0.0"));

    let remove = RemoveRequest {
        name: "later".into(),
    };
    ok(support::call(&h.kernel, SVC, method("remove", remove.encode_to_vec())).await);
    assert_eq!(statuses(&h, "later"), None, "removed");
    // Removed twice: the installer no longer knows it, and nothing is put back.
    let again = support::call(&h.kernel, SVC, method("remove", remove.encode_to_vec())).await;
    assert_eq!(error_code(again), "h7/plugin_unknown");
    assert_eq!(statuses(&h, "later"), None);
}

#[tokio::test(flavor = "multi_thread")]
async fn update_through_svc_plugins_keeps_a_current_plugin_and_refuses_an_unknown_name() {
    // Review M11: `update` answers through svc/plugins. `later` is at the
    // newest build, so nothing changes and no second prompt opens.
    let h = start_host(&[], RestartPolicy::plugin()).await;
    let svc: Address = SVC.parse().unwrap();
    let pending = install_later(&h);
    let open = prompt(&h).await;
    support::call_from(&h.kernel, DESK, SVC, answer(&open.id, "install")).await;
    ok(pending.await.unwrap());
    let opened = opens(&h, &svc);

    let all = UpdateRequest { name: None }.encode_to_vec();
    let done = ok(support::call(&h.kernel, SVC, method("update", all)).await);
    assert_eq!(
        UpdateReply::decode(done.as_slice()).unwrap().updated,
        Vec::<String>::new()
    );
    let one = UpdateRequest {
        name: Some("later".into()),
    }
    .encode_to_vec();
    let done = ok(support::call(&h.kernel, SVC, method("update", one)).await);
    assert_eq!(
        UpdateReply::decode(done.as_slice()).unwrap().updated,
        Vec::<String>::new()
    );
    assert_eq!(opens(&h, &svc), opened, "asked nothing");
    let (_, origin, version) = statuses(&h, "later").unwrap();
    assert_eq!((origin.as_str(), version.as_str()), ("registry", "1.0.0"));

    let nope = UpdateRequest {
        name: Some("nope".into()),
    }
    .encode_to_vec();
    let refused = support::call(&h.kernel, SVC, method("update", nope)).await;
    assert_eq!(error_code(refused), "h7/plugin_unknown");
}

#[tokio::test(flavor = "multi_thread")]
async fn pin_and_unpin_through_svc_plugins_write_the_lock() {
    let h = start_host(&[], RestartPolicy::plugin()).await;
    let pending = install_later(&h);
    let open = prompt(&h).await;
    support::call_from(&h.kernel, DESK, SVC, answer(&open.id, "install")).await;
    ok(pending.await.unwrap());
    let pinned = || {
        lockfile::read(&h.home).unwrap().plugins["later"]
            .pinned()
            .map(str::to_string)
    };

    let pin = |version: Option<&str>| {
        PinRequest {
            name: "later".into(),
            version: version.map(str::to_string),
        }
        .encode_to_vec()
    };
    let other = support::call(&h.kernel, SVC, method("pin", pin(Some("2.0.0")))).await;
    assert_eq!(error_code(other), "h7/bad_argument");
    assert_eq!(pinned(), None);
    let done = ok(support::call(&h.kernel, SVC, method("pin", pin(None))).await);
    assert_eq!(PinReply::decode(done.as_slice()).unwrap().version, "1.0.0");
    assert_eq!(pinned().as_deref(), Some("1.0.0"));
    // Pinning does not stop it.
    let (_, origin, version) = statuses(&h, "later").unwrap();
    assert_eq!((origin.as_str(), version.as_str()), ("registry", "1.0.0"));

    let unpin = UnpinRequest {
        name: "later".into(),
    }
    .encode_to_vec();
    ok(support::call(&h.kernel, SVC, method("unpin", unpin)).await);
    assert_eq!(pinned(), None);

    let nope = UnpinRequest {
        name: "nope".into(),
    }
    .encode_to_vec();
    let refused = support::call(&h.kernel, SVC, method("unpin", nope)).await;
    assert_eq!(error_code(refused), "h7/plugin_unknown");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_reload_racing_a_remove_never_puts_the_plugin_back() {
    // Review I3: the manage lock orders them. Reload first: it reloads,
    // then the remove takes it out. Remove first: the reload finds no
    // plugin. Either way it is gone.
    let h = start_host(&[], RestartPolicy::plugin()).await;
    let pending = install_later(&h);
    let open = prompt(&h).await;
    support::call_from(&h.kernel, DESK, SVC, answer(&open.id, "install")).await;
    ok(pending.await.unwrap());
    let name = || "later".to_string();
    let remove = RemoveRequest { name: name() }.encode_to_vec();
    let reload = ReloadRequest { name: name() }.encode_to_vec();
    let a = support::call_later(&h.kernel, SVC, method("remove", remove));
    let b = support::call_later(&h.kernel, SVC, method("reload", reload));
    ok(a.await.unwrap());
    let _ = b.await.unwrap();
    assert_eq!(statuses(&h, "later"), None, "{:?}", h.host.list());
}

#[tokio::test(flavor = "multi_thread")]
async fn manage_calls_past_the_slots_are_answered_busy() {
    // Review I3: at most MANAGE_SLOTS manage calls run at once. The first
    // install asks; the others wait for the plugins lock, each on a slot.
    let h = start_host(&[], RestartPolicy::plugin()).await;
    let waiting: Vec<_> = (0..h7_plugins_host::host::MANAGE_SLOTS)
        .map(|_| install_later(&h))
        .collect();
    let extra = install_later(&h).await.unwrap();
    assert_eq!(error_code(extra), "h7/busy");
    drop(waiting);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_plugin_cannot_answer_an_install_prompt_and_by_names_the_sender() {
    // Review I4: a plugin never answers consent, and `by` is the desk's
    // word only when the desk sends the reply.
    let h = start_host(&[], RestartPolicy::plugin()).await;
    let svc: Address = SVC.parse().unwrap();
    let pending = install_later(&h);
    let open = prompt(&h).await;
    // Below plugin/evil, so the plugin route does not take the reply.
    let evil = "h7://you/laptop/plugin/evil/task/1";
    let refused = support::call_from(&h.kernel, evil, SVC, answer(&open.id, "install")).await;
    assert_eq!(error_code(refused), "h7/denied");
    assert!(
        h.store.last(&svc, "tree.prompt_closed").is_none(),
        "the prompt is still open"
    );
    let other = "h7://you/laptop/client/other";
    support::call_from(&h.kernel, other, SVC, answer(&open.id, "cancel")).await;
    assert_eq!(error_code(pending.await.unwrap()), "h7/plugin_declined");
    let closed = h.store.last(&svc, "tree.prompt_closed").unwrap();
    let closed = PromptClosedEvent::decode(closed.as_slice()).unwrap();
    assert_eq!(
        closed.by.as_deref(),
        Some(other),
        "not the forged client/tui"
    );
    // A second answer, from the desk, changes nothing (first wins).
    support::call_from(&h.kernel, DESK_2, SVC, answer(&open.id, "install")).await;
    assert!(h.host.list().is_empty(), "nothing was installed");
}
