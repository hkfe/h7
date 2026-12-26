#![allow(clippy::unwrap_used, clippy::expect_used)]

mod registry;
mod support;

use std::time::Duration;

use h7_kernel::notice::Notice;
use h7_kernel::{Body, Envelope, Kind, Letter, Presence};
use h7_services_api::pb::common::{Call, call::Target};
use h7_services_api::pb::plugin::{ActionRequest, CommandRequest};
use h7_services_api::pb::plugins::{ListReply, StartedEvent, StoppedEvent};
use prost::Message;
use support::{Check, addr, start, start_with, until};

fn client_call(to: &str, method: &str, args: Vec<u8>) -> Letter {
    let call = Call {
        target: Some(Target::Method(method.into())),
        args,
    };
    Envelope::new(
        Kind::Call,
        "h7://you/laptop/client/tui".parse().unwrap(),
        addr(to),
        Body::wire(call.encode_to_vec()),
    )
}

fn command(to: &str, name: &str, args: &str) -> Letter {
    let req = CommandRequest {
        name: name.into(),
        args: args.into(),
        thread: None,
    };
    client_call(to, "command", req.encode_to_vec())
}

/// The text of the newest view of `plugin`: its root node's `text` prop.
fn view_text(fx: &support::Fx, plugin: &str) -> Option<String> {
    let v = fx.store.last(&addr(plugin), "tree.view_set")?;
    let v = h7_services_api::pb::tree::ViewSetEvent::decode(v.as_slice()).ok()?;
    let body = v.body?.dict?.entries;
    let tree = body.get("tree")?.dict.clone()?.entries;
    let props = tree.get("p")?.dict.clone()?.entries;
    props.get("text")?.text.clone()
}

fn plugin_notices(fx: &support::Fx, name: &str) -> Vec<Notice> {
    fx.notices
        .0
        .lock()
        .unwrap()
        .iter()
        .filter(|n| n.addr == addr(name))
        .cloned()
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn an_eager_plugin_starts_logs_started_and_its_view_with_the_plugin_taint() {
    let fx = start(&["hello"]);
    fx.kernel.ensure(&addr("hello")).await.unwrap();
    let s = until("plugins.started", || {
        fx.store.last(&addr("hello"), "plugins.started")
    })
    .await;
    let s = StartedEvent::decode(s.as_slice()).unwrap();
    assert_eq!(
        (s.name.as_str(), s.version.as_str(), s.runs.as_str()),
        ("hello", "1.0.0", "home")
    );
    let v = until("tree.view_set", || {
        fx.store.last(&addr("hello"), "tree.view_set")
    })
    .await;
    let v = h7_services_api::pb::tree::ViewSetEvent::decode(v.as_slice()).unwrap();
    assert_eq!((v.surface.as_str(), v.title.as_str()), ("hi", "Hi"));
    assert!(
        fx.store
            .taints(&addr("hello"))
            .iter()
            .all(|t| *t == h7_kernel::taint::PLUGIN),
        "spec 8: plugin entries carry the taint"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_command_call_runs_the_handler_and_the_view_follows() {
    let fx = start(&["hello"]);
    fx.kernel.ensure(&addr("hello")).await.unwrap();
    until("the first view", || {
        view_text(&fx, "hello").filter(|t| t == "hello")
    })
    .await;
    fx.kernel
        .router()
        .send(command("hello", "greet", "bob"))
        .unwrap();
    until("the redrawn view", || {
        view_text(&fx, "hello").filter(|t| t == "bob")
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failing_load_stops_with_one_notice_naming_the_kernels_hold() {
    let fx = start(&["crash"]);
    let _ = fx.kernel.ensure(&addr("crash")).await;
    let n = until("the notice", || {
        plugin_notices(&fx, "crash")
            .into_iter()
            .find(|n| n.code == "h7/plugin_error")
    })
    .await;
    assert!(
        n.detail
            .starts_with("crash stopped: h7/plugin_error\n  cause:  src/init.luau:4"),
        "{}",
        n.detail
    );
    assert!(
        n.detail
            .ends_with("next:   it restarts in 30 s, or /plugin reload crash · /plugin log crash"),
        "{}",
        n.detail
    );
    // PluginNotices rendered it once the kernel held the address, so the hold is there now.
    assert!(matches!(
        fx.kernel.presence(&addr("crash")),
        Presence::Cold {
            retry_after: Some(_)
        }
    ));
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(
        plugin_notices(&fx, "crash").len(),
        1,
        "one notice per stop: the kernel's own are not forwarded"
    );
    let s = StoppedEvent::decode(
        fx.store
            .last(&addr("crash"), "plugins.stopped")
            .unwrap()
            .as_slice(),
    )
    .unwrap();
    assert_eq!((s.code.as_str(), s.restarts), ("h7/plugin_error", 1));
}

#[tokio::test(flavor = "multi_thread")]
async fn three_overruns_stop_it() {
    let fx = start(&["slow"]);
    fx.kernel.ensure(&addr("slow")).await.unwrap();
    for _ in 0..3 {
        fx.kernel
            .router()
            .send(command("slow", "spin", ""))
            .unwrap();
    }
    let s = until("plugins.stopped", || {
        fx.store.last(&addr("slow"), "plugins.stopped")
    })
    .await;
    assert_eq!(
        StoppedEvent::decode(s.as_slice()).unwrap().message,
        "slow stopped after 3 overruns"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn no_view_entry_lands_after_plugins_stopped() {
    // flicker redraws on a timer; the pump hands views to the actor, which
    // stops appending when it stops (review I2).
    let fx = start(&["flicker"]);
    fx.kernel.ensure(&addr("flicker")).await.unwrap();
    until("a view", || {
        fx.store.last(&addr("flicker"), "tree.view_set")
    })
    .await;
    for _ in 0..3 {
        fx.kernel
            .router()
            .send(command("flicker", "spin", ""))
            .unwrap();
    }
    until("plugins.stopped", || {
        fx.store.last(&addr("flicker"), "plugins.stopped")
    })
    .await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    let kinds = fx.store.kinds(&addr("flicker"));
    let stopped = kinds.iter().rposition(|k| k == "plugins.stopped").unwrap();
    assert!(
        kinds[stopped + 1..]
            .iter()
            .all(|k| !k.starts_with("tree.view")),
        "{kinds:?}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_service_call_leaves_as_a_common_call_and_passes_a_real_tool_check() {
    let fx = start_with(
        &["talk"],
        Check::Tools,
        h7_plugins_host::grant::GRANT_LIFETIME,
    );
    let seen = support::record(
        &fx.kernel,
        "h7://you/laptop/svc/plugins",
        ListReply::default().encode_to_vec(),
    );
    fx.kernel.ensure(&addr("talk")).await.unwrap();
    fx.kernel
        .router()
        .send(command("talk", "list", ""))
        .unwrap();
    let call = until("the call", || seen.lock().unwrap().first().cloned()).await;
    assert_eq!(
        Call::decode(call.as_slice()).unwrap().target,
        Some(Target::Method("list".into()))
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn exports_between_plugins_pass_a_real_tool_check_and_wake_a_lazy_library() {
    // plugin:invoke is in every plugin grant (review C1); lib is lazy and
    // wakes on the invoke letter (decision 12).
    let fx = start_with(
        &["lib", "user"],
        Check::Tools,
        h7_plugins_host::grant::GRANT_LIFETIME,
    );
    fx.kernel.ensure(&addr("user")).await.unwrap();
    until("user's view", || view_text(&fx, "user")).await;
    fx.kernel.router().send(command("user", "ask", "")).unwrap();
    until("the export's answer in user's view", || {
        view_text(&fx, "user").filter(|t| t == "hi bob")
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_running_plugin_renews_its_grant_before_it_expires() {
    // A 2 s grant, renewed every 1 s (review C3): after 3.5 s a call still
    // passes the tool check, which verifies expiry.
    let fx = start_with(&["talk"], Check::Tools, Duration::from_secs(2));
    let seen = support::record(
        &fx.kernel,
        "h7://you/laptop/svc/plugins",
        ListReply::default().encode_to_vec(),
    );
    fx.kernel.ensure(&addr("talk")).await.unwrap();
    tokio::time::sleep(Duration::from_millis(3_500)).await;
    fx.kernel
        .router()
        .send(command("talk", "list", ""))
        .unwrap();
    until("a call with a fresh grant", || {
        seen.lock().unwrap().first().cloned()
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_subscribed_event_arrives_as_an_envelope_and_fires_the_signal() {
    let fx = start(&["listen"]);
    let started = StartedEvent {
        name: "git".into(),
        version: "1.0.0".into(),
        runs: "home".into(),
    }
    .encode_to_vec();
    support::publish(
        &fx.kernel,
        "h7://you/laptop/svc/plugins",
        "started",
        started,
    );
    fx.kernel.ensure(&addr("listen")).await.unwrap();
    until("the event in the view", || {
        view_text(&fx, "listen").filter(|t| t == "git")
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_unknown_service_stops_with_its_own_code() {
    let fx = start(&["hello"]);
    {
        let mut specs = fx.shared.specs.write().unwrap();
        let spec = specs.get_mut("hello").unwrap();
        spec.manifest.services.insert(
            "nope".into(),
            h7_plugins_host::manifest::Service {
                req: semver::VersionReq::STAR,
                scopes: vec![],
                params: Default::default(),
                why: None,
            },
        );
    }
    let _ = fx.kernel.ensure(&addr("hello")).await;
    let n = until("the notice", || {
        plugin_notices(&fx, "hello")
            .into_iter()
            .find(|n| n.code == "h7/plugin_error")
    })
    .await;
    assert!(
        n.detail.starts_with(
            "hello stopped: h7/service_unknown\n  cause:  [services] nope: there is no such service"
        ),
        "{}",
        n.detail
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_clients_bad_action_is_refused_and_never_stops_the_plugin() {
    // Design D7: an unknown surface is the client's mistake. Six of them
    // (past the 5 errors in 60 s that stop a plugin) leave it running.
    let fx = start(&["hello"]);
    fx.kernel.ensure(&addr("hello")).await.unwrap();
    until("the first view", || view_text(&fx, "hello")).await;
    for _ in 0..6 {
        let req = ActionRequest {
            surface: "nope".into(),
            path: String::new(),
            kind: "activate".into(),
            value: "null".into(),
        };
        fx.kernel
            .router()
            .send(client_call("hello", "action", req.encode_to_vec()))
            .unwrap();
    }
    fx.kernel
        .router()
        .send(command("hello", "greet", "still here"))
        .unwrap();
    until("the redrawn view", || {
        view_text(&fx, "hello").filter(|t| t == "still here")
    })
    .await;
    assert!(
        fx.store.last(&addr("hello"), "plugins.stopped").is_none(),
        "{:?}",
        fx.store.kinds(&addr("hello"))
    );
}

fn poke(to: &str) -> Letter {
    Envelope::new(
        Kind::Event,
        "h7://you/laptop/client/tui".parse().unwrap(),
        to.parse().unwrap(),
        Body::wire(Vec::new()),
    )
}

#[tokio::test(flavor = "multi_thread")]
async fn a_parked_plugin_frees_its_vm() {
    // Review I1: a park drops the behaviour without a stop; the VM must
    // leave the pool all the same.
    let fx = start(&["hello"]);
    fx.kernel.ensure(&addr("hello")).await.unwrap();
    until("the first view", || view_text(&fx, "hello")).await;
    assert!(
        !support::vm_freed(&fx.shared.pool).await,
        "hello's VM is on the pool while it runs"
    );
    fx.kernel.park(&addr("hello")).await.unwrap();
    for _ in 0..100 {
        if support::vm_freed(&fx.shared.pool).await {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("the parked plugin's VM stayed on the pool");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_parked_library_answers_the_invoke_it_was_serving() {
    // Review I1 and design D9: hang is parked while it serves waiter's
    // call; waiter's Future fails with h7/plugin_error instead of hanging.
    let fx = start(&["hang", "waiter"]);
    fx.kernel.ensure(&addr("waiter")).await.unwrap();
    until("waiter's view", || {
        view_text(&fx, "waiter").filter(|t| t == "waiting")
    })
    .await;
    fx.kernel
        .router()
        .send(command("waiter", "hold", ""))
        .unwrap();
    until("hang serving the call", || {
        view_text(&fx, "hang").filter(|t| t == "serving")
    })
    .await;
    fx.kernel.park(&addr("hang")).await.unwrap();
    until("the error in waiter's view", || {
        view_text(&fx, "waiter").filter(|t| t.contains("h7/plugin_error"))
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_parked_plugin_cancels_its_subscriptions() {
    // Review M4: the service is told, so a later event never wakes it.
    let fx = start(&["listen"]);
    let seen = support::kinds_seen(&fx.kernel, "h7://you/laptop/svc/plugins");
    fx.kernel.ensure(&addr("listen")).await.unwrap();
    until("the subscription", || {
        seen.lock()
            .unwrap()
            .contains(&Kind::StreamOpen)
            .then_some(())
    })
    .await;
    fx.kernel.park(&addr("listen")).await.unwrap();
    until("the cancel", || {
        seen.lock().unwrap().contains(&Kind::Cancel).then_some(())
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_reply_from_another_address_settles_nothing() {
    // Review M3: only the address a call went to may answer it.
    let fx = start(&["ask"]);
    let held = support::Held::default();
    let ok = ListReply::default().encode_to_vec();
    support::hold_calls(
        &fx.kernel,
        "h7://you/laptop/svc/plugins",
        held.clone(),
        ok.clone(),
    );
    support::hold_calls(&fx.kernel, "h7://you/laptop/svc/impostor", held.clone(), ok);
    fx.kernel.ensure(&addr("ask")).await.unwrap();
    until("ask's view", || {
        view_text(&fx, "ask").filter(|t| t == "waiting")
    })
    .await;
    fx.kernel.router().send(command("ask", "list", "")).unwrap();
    until("the held call", || held.lock().unwrap().first().cloned()).await;
    fx.kernel
        .router()
        .send(poke("h7://you/laptop/svc/impostor"))
        .unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(view_text(&fx, "ask").as_deref(), Some("waiting"));
    fx.kernel
        .router()
        .send(poke("h7://you/laptop/svc/plugins"))
        .unwrap();
    until("the real answer", || {
        view_text(&fx, "ask").filter(|t| t == "answered")
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stream_open_to_a_plugin_is_refused() {
    // Review M7: the sender hears no instead of waiting forever.
    let fx = start(&["hello"]);
    let seen = support::kinds_seen(&fx.kernel, "h7://you/laptop/svc/probe");
    fx.kernel.ensure(&addr("hello")).await.unwrap();
    let call = Call {
        target: Some(Target::Method("command".into())),
        args: Vec::new(),
    };
    let open = Envelope::new(
        Kind::StreamOpen,
        "h7://you/laptop/svc/probe".parse().unwrap(),
        addr("hello"),
        Body::wire(call.encode_to_vec()),
    );
    fx.kernel.router().send(open).unwrap();
    until("the refusal", || {
        seen.lock().unwrap().contains(&Kind::Reply).then_some(())
    })
    .await;
}
