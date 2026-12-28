#![allow(clippy::unwrap_used, clippy::expect_used)]

mod registry;
mod support;

use std::time::Duration;

use h7_kernel::notice::Notice;
use h7_kernel::{Body, Envelope, Kind, Letter, Presence};
use h7_services_api::pb::common::{Call, Reply, call::Target, reply};
use h7_services_api::pb::plugin::{CommandRequest, InvokeReply, InvokeRequest};
use h7_services_api::pb::plugins::{
    ListReply, PanelRemovedEvent, PanelSetEvent, StartedEvent, StoppedEvent,
};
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

/// What `plugin`'s `State()` export returns, read through `plugin.invoke`
/// from a client. Views have no node since the parity design, so the
/// fixtures export their state instead.
async fn state(fx: &support::Fx, plugin: &str) -> Option<String> {
    let req = InvokeRequest {
        function: "State".into(),
        args: "[]".into(),
        depth: 0,
    };
    let call = Call {
        target: Some(Target::Method("invoke".into())),
        args: req.encode_to_vec(),
    };
    let letter = Envelope::new(
        Kind::Call,
        support::PROBE.parse().unwrap(),
        addr(plugin),
        Body::wire(call.encode_to_vec()),
    );
    let id = letter.id;
    fx.kernel.router().send(letter).ok()?;
    for _ in 0..100 {
        let got = fx
            .replies
            .lock()
            .unwrap()
            .iter()
            .find(|(c, _)| *c == Some(id))
            .map(|(_, b)| b.clone());
        if let Some(b) = got {
            let Some(reply::Result::Ok(ok)) = Reply::decode(b.as_slice()).ok()?.result else {
                return None;
            };
            let json = InvokeReply::decode(ok.as_slice()).ok()?.result;
            return serde_json::from_str::<String>(&json).ok();
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    None
}

/// Polls `plugin`'s state until `want` holds, for up to 10 s.
async fn state_is(
    fx: &support::Fx,
    plugin: &str,
    what: &str,
    want: impl Fn(&str) -> bool,
) -> String {
    let mut last = None;
    for _ in 0..100 {
        last = state(fx, plugin).await;
        if let Some(s) = &last
            && want(s)
        {
            return s.clone();
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("timed out waiting for {what}; the last state was {last:?}");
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
async fn an_eager_plugin_starts_and_logs_started_with_the_plugin_taint() {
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
    // hello draws a surface; the host drops views (no View node).
    state_is(&fx, "hello", "hello's state", |t| t == "hello").await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    let kinds = fx.store.kinds(&addr("hello"));
    assert!(kinds.iter().all(|k| !k.starts_with("tree.")), "{kinds:?}");
    assert!(
        fx.store
            .taints(&addr("hello"))
            .iter()
            .all(|t| *t == h7_kernel::taint::PLUGIN),
        "spec 8: plugin entries carry the taint"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_command_call_runs_the_handler() {
    let fx = start(&["hello"]);
    fx.kernel.ensure(&addr("hello")).await.unwrap();
    state_is(&fx, "hello", "the first state", |t| t == "hello").await;
    fx.kernel
        .router()
        .send(command("hello", "greet", "bob"))
        .unwrap();
    state_is(&fx, "hello", "the new state", |t| t == "bob").await;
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
async fn no_entry_lands_after_plugins_stopped() {
    // flicker redraws on a timer; the actor appends nothing after it
    // stops (review I2).
    let fx = start(&["flicker"]);
    fx.kernel.ensure(&addr("flicker")).await.unwrap();
    until("plugins.started", || {
        fx.store.last(&addr("flicker"), "plugins.started")
    })
    .await;
    tokio::time::sleep(Duration::from_millis(300)).await;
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
    assert!(kinds[stopped + 1..].is_empty(), "{kinds:?}");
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
async fn a_thread_action_goes_to_the_threads_own_address_and_passes_a_tool_check() {
    // G4: `Thread:At(thread)` sends the call to the thread, where the
    // gate checks `thread:edit` against the plugin's grant.
    let fx = start_with(
        &["act"],
        Check::Tools,
        h7_plugins_host::grant::GRANT_LIFETIME,
    );
    let seen = support::record(&fx.kernel, "h7://you/laptop/thread/t1", Vec::new());
    fx.kernel.ensure(&addr("act")).await.unwrap();
    fx.kernel
        .router()
        .send(command("act", "rename", "h7://you/laptop/thread/t1"))
        .unwrap();
    let call = until("the call", || seen.lock().unwrap().first().cloned()).await;
    let call = Call::decode(call.as_slice()).unwrap();
    assert_eq!(call.target, Some(Target::Method("rename".into())));
    let req = h7_services_api::pb::thread::RenameRequest::decode(call.args.as_slice()).unwrap();
    assert_eq!(req.title, "notes");
    state_is(&fx, "act", "the answer", |s| s == "answered").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_thread_action_at_an_address_that_is_not_a_thread_fails_with_bad_argument() {
    let fx = start(&["act"]);
    let seen = support::record(&fx.kernel, "h7://you/laptop/svc/plugins", Vec::new());
    fx.kernel.ensure(&addr("act")).await.unwrap();
    fx.kernel
        .router()
        .send(command("act", "rename", "h7://you/laptop/svc/plugins"))
        .unwrap();
    state_is(&fx, "act", "the failure", |s| s == "failed h7/bad_argument").await;
    assert!(seen.lock().unwrap().is_empty(), "nothing left the plugin");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_thread_action_at_an_actor_inside_a_thread_fails_with_bad_argument() {
    let fx = start(&["act"]);
    let inside = "h7://you/laptop/thread/t1/prompt/p1";
    let seen = support::record(&fx.kernel, inside, Vec::new());
    fx.kernel.ensure(&addr("act")).await.unwrap();
    fx.kernel
        .router()
        .send(command("act", "rename", inside))
        .unwrap();
    state_is(&fx, "act", "the failure", |s| s == "failed h7/bad_argument").await;
    assert!(seen.lock().unwrap().is_empty(), "nothing left the plugin");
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
    state_is(&fx, "user", "user's state", |_| true).await;
    fx.kernel.router().send(command("user", "ask", "")).unwrap();
    state_is(&fx, "user", "the export's answer in user's state", |t| {
        t == "hi bob"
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
    state_is(&fx, "listen", "the event in listen's state", |t| t == "git").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_subscription_a_service_gave_up_on_as_busy_is_opened_again() {
    // A plugin whose subscriber fell behind would go deaf until reloaded.
    let fx = start(&["listen"]);
    let started = StartedEvent {
        name: "git".into(),
        version: "1.0.0".into(),
        runs: "home".into(),
    }
    .encode_to_vec();
    support::busy_then_publish(
        &fx.kernel,
        "h7://you/laptop/svc/plugins",
        "started",
        started,
    );
    fx.kernel.ensure(&addr("listen")).await.unwrap();
    state_is(
        &fx,
        "listen",
        "the event after the second subscription",
        |t| t == "git",
    )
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
    state_is(&fx, "hello", "hello's state", |_| true).await;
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
    state_is(&fx, "waiter", "waiter's state", |t| t == "waiting").await;
    fx.kernel
        .router()
        .send(command("waiter", "hold", ""))
        .unwrap();
    state_is(&fx, "hang", "hang serving the call", |t| t == "serving").await;
    fx.kernel.park(&addr("hang")).await.unwrap();
    state_is(&fx, "waiter", "the error in waiter's state", |t| {
        t.contains("h7/plugin_error")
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
    state_is(&fx, "ask", "ask's state", |t| t == "waiting").await;
    fx.kernel.router().send(command("ask", "list", "")).unwrap();
    until("the held call", || held.lock().unwrap().first().cloned()).await;
    fx.kernel
        .router()
        .send(poke("h7://you/laptop/svc/impostor"))
        .unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(state(&fx, "ask").await.as_deref(), Some("waiting"));
    fx.kernel
        .router()
        .send(poke("h7://you/laptop/svc/plugins"))
        .unwrap();
    state_is(&fx, "ask", "the real answer", |t| t == "answered").await;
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

#[tokio::test(flavor = "multi_thread")]
async fn a_panel_the_plugin_sets_lands_in_its_own_log_after_started() {
    let fx = start(&["panel"]);
    fx.kernel.ensure(&addr("panel")).await.unwrap();
    let set = until("plugins.panel_set", || {
        fx.store.last(&addr("panel"), "plugins.panel_set")
    })
    .await;
    let set = PanelSetEvent::decode(set.as_slice()).unwrap();
    assert_eq!(
        (set.name.as_str(), set.id.as_str(), set.title.as_str()),
        ("panel", "status", "Sync")
    );
    let ids: Vec<&str> = set.elements.iter().map(|e| e.id.as_str()).collect();
    assert_eq!(ids, ["state", "now"]);
    let kinds = fx.store.kinds(&addr("panel"));
    let at = |k: &str| kinds.iter().position(|x| x == k).unwrap();
    assert!(at("plugins.started") < at("plugins.panel_set"), "{kinds:?}");
    assert!(
        fx.store
            .taints(&addr("panel"))
            .iter()
            .all(|t| *t == h7_kernel::taint::PLUGIN),
        "spec 8: plugin entries carry the taint"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_panel_the_plugin_removes_lands_as_panel_removed() {
    let fx = start(&["panel"]);
    fx.kernel.ensure(&addr("panel")).await.unwrap();
    until("plugins.panel_set", || {
        fx.store.last(&addr("panel"), "plugins.panel_set")
    })
    .await;
    fx.kernel
        .router()
        .send(command("panel", "hide", ""))
        .unwrap();
    let gone = until("plugins.panel_removed", || {
        fx.store.last(&addr("panel"), "plugins.panel_removed")
    })
    .await;
    let gone = PanelRemovedEvent::decode(gone.as_slice()).unwrap();
    assert_eq!((gone.name.as_str(), gone.id.as_str()), ("panel", "status"));
}
