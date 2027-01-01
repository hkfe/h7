//! A plugin actor's intents (contract spec 5.4): an ask's live Prompt
//! node under the plugin, the prompt desk's answer, the host's own
//! deadline, a window that goes, and pending replies that run out or
//! outlive the plugin. Intents go to a recording sink.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use crate::actor::state_is;
use crate::support;

use std::sync::Arc;
use std::time::Duration;

use h7_kernel::Address;
use h7_plugins_host::testing::{FakeIntentSink, UiWrite, fake_intent_sink};
use h7_plugins_host::ui::PICKER_FAULT;
use h7_plugins_runtime::faults::Level;
use h7_services_api::pb::common::{Call, Reply, call::Target, reply};
use h7_services_api::pb::intents as i;
use h7_services_api::pb::plugin::{CommandReply, CommandRequest};
use h7_services_api::pb::prompt::ReplyRequest;
use h7_statetree::Value;
use prost::Message;
use support::{addr, start};

/// The prompt desk's address: the node's gateway.
const DESK: &str = "h7://you/laptop/gateway/main";

fn client() -> Address {
    "h7://you/laptop/client/c1".parse().unwrap()
}

fn caller() -> i::Caller {
    i::Caller {
        kind: i::CallerKind::Window as i32,
        client: Some(client().to_string()),
        thread: None,
        token: "t1".into(),
    }
}

fn method(name: &str, args: Vec<u8>) -> Call {
    Call {
        target: Some(Target::Method(name.into())),
        args,
    }
}

fn command(name: &str, request: Option<&str>) -> Call {
    let req = CommandRequest {
        name: name.into(),
        args: String::new(),
        thread: None,
        caller: Some(caller()),
        request: request.map(String::from),
    };
    method("command", req.encode_to_vec())
}

fn ok(reply: &Reply) -> Vec<u8> {
    match &reply.result {
        Some(reply::Result::Ok(b)) => b.clone(),
        other => panic!("not ok: {other:?}"),
    }
}

/// The `intents` plugin, running, with every intent going to `sink`.
async fn started() -> (support::Fx, Arc<FakeIntentSink>) {
    let fx = start(&["intents"]);
    let sink = fake_intent_sink();
    fx.shared.intents.set_sink(sink.clone());
    fx.kernel.ensure(&addr("intents")).await.unwrap();
    (fx, sink)
}

/// Runs `/ask` from window c1 and returns its Prompt node's address, once
/// the node is open and the ask went to the window.
async fn ask(fx: &support::Fx, sink: &FakeIntentSink) -> Address {
    let r = support::call(
        &fx.kernel,
        &addr("intents").to_string(),
        command("ask", None),
    )
    .await;
    let ran = CommandReply::decode(ok(&r).as_slice()).unwrap();
    assert!(ran.ran);
    let (it, target) = sink
        .until(|sent| {
            sent.iter()
                .find(|(it, _)| it.kind() == i::IntentKind::Ask)
                .cloned()
        })
        .await;
    assert_eq!(it.from, "plugin:intents");
    assert_eq!(target.caller.as_deref(), Some("t1"));
    let prompt: Address = it.ask.unwrap().prompt.parse().unwrap();
    // A thread-less ask: a live child of the asking Plugin node.
    assert_eq!(prompt.parent(), Some(addr("intents")));
    assert_eq!(prompt.kind(), Some("prompt"));
    let props = fx
        .ui
        .until(|w| {
            w.iter().find_map(|w| match w {
                UiWrite::Set(a, props) if *a == prompt => Some(props.clone()),
                _ => None,
            })
        })
        .await;
    let prop = |name: &str| props.iter().find(|(p, _)| *p == name).map(|(_, v)| v);
    assert_eq!(prop("status"), Some(&Value::Str("open".into())));
    assert_eq!(prop("client"), Some(&Value::Addr(client())));
    prompt
}

async fn removed(fx: &support::Fx, prompt: &Address) {
    let gone = UiWrite::Remove(prompt.clone());
    fx.ui.until(|w| w.contains(&gone).then_some(())).await;
}

fn answer(prompt: &Address, value: Option<&str>, timed_out: bool) -> Call {
    let req = ReplyRequest {
        prompt: prompt.to_string(),
        answer: value.map(String::from),
        by: Some(client().to_string()),
        timed_out,
    };
    method("reply", req.encode_to_vec())
}

#[tokio::test(flavor = "multi_thread")]
async fn an_ask_with_no_thread_lives_under_the_plugin_and_goes_after_the_answer() {
    let (fx, sink) = started().await;
    let prompt = ask(&fx, &sink).await;
    // Only the prompt desk answers.
    let r = support::call(
        &fx.kernel,
        &addr("intents").to_string(),
        answer(&prompt, Some("yes"), false),
    )
    .await;
    let Some(reply::Result::Error(e)) = r.result else {
        panic!("{r:?}")
    };
    assert_eq!(e.code, "h7/denied");
    let r = support::call_from(
        &fx.kernel,
        DESK,
        &addr("intents").to_string(),
        answer(&prompt, Some("yes"), false),
    )
    .await;
    ok(&r);
    removed(&fx, &prompt).await;
    state_is(&fx, "intents", "the answer", |s| s == "answered yes").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_ask_the_desk_never_closes_ends_as_timed_out() {
    let (fx, sink) = started().await;
    let prompt = ask(&fx, &sink).await;
    // No desk here: the host's own deadline ends it.
    removed(&fx, &prompt).await;
    state_is(&fx, "intents", "the timeout", |s| s == "timeout nil").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_ask_shown_in_a_window_that_goes_ends_as_declined() {
    let (fx, sink) = started().await;
    let prompt = ask(&fx, &sink).await;
    fx.shared.intents.ended(&client());
    removed(&fx, &prompt).await;
    state_is(&fx, "intents", "the decline", |s| s == "declined nil").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_window_report_reaches_the_plugin_log() {
    let (fx, _sink) = started().await;
    let mount = "h7://you/laptop/plugin/intents/ui/panel";
    let window = client().to_string();
    let logged = || {
        (fx.shared.books.log("intents").iter())
            .any(|l| l.text.contains("unknown_ui_component: sparkline"))
    };
    // The incarnation may not hear windows yet: report until it does.
    for _ in 0..500 {
        (fx.shared.intents).reported(
            "intents",
            &window,
            "unknown_ui_component",
            "sparkline",
            Some(mount),
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
        if logged() {
            break;
        }
    }
    assert!(logged(), "{:?}", fx.shared.books.log("intents"));
    // A plugin that is not running hears nothing.
    fx.shared
        .intents
        .reported("nobody", &window, "bad_value", "UiNode", None);
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(fx.shared.books.log("nobody").is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_slow_picker_counts_once_per_open_ask_shown_in_the_window() {
    let (fx, sink) = started().await;
    let prompt = ask(&fx, &sink).await.to_string();
    let window = client().to_string();
    let report = |from: &str, detail: &str, at: &str| {
        (fx.shared.intents).reported("intents", from, PICKER_FAULT, detail, Some(at));
    };
    let lines = |level: Level| {
        (fx.shared.books.log("intents").iter())
            .filter(|l| l.text.contains("drew its own picker") && l.level == level)
            .count()
    };
    // An error the provider raised was counted when it ran: a log line.
    report(&window, "fault", &prompt);
    // No open ask there, or one shown in another window: a log line.
    report(&window, "slow", "h7://you/laptop/plugin/other/prompt/1");
    report("h7://you/laptop/client/c2", "slow", &prompt);
    // One window, or many, reporting the same ask again and again: it
    // counts once, so reports alone cannot stop the plugin.
    for _ in 0..10 {
        report(&window, "slow", &prompt);
    }
    for _ in 0..500 {
        if lines(Level::Error) + lines(Level::Warn) >= 13 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(
        lines(Level::Error),
        1,
        "{:?}",
        fx.shared.books.log("intents")
    );
    assert_eq!(
        lines(Level::Warn),
        12,
        "{:?}",
        fx.shared.books.log("intents")
    );
    let counted = (fx.shared.books.log("intents").into_iter())
        .find(|l| l.level == Level::Error && l.text.contains("drew its own picker"))
        .unwrap();
    assert!(
        counted.text.contains("did not draw within 500 ms"),
        "{}",
        counted.text
    );
    // Still running: its export answers.
    state_is(&fx, "intents", "running", |s| !s.is_empty()).await;
}

/// The reply intent for `request`, once one went out.
async fn reply_for(sink: &FakeIntentSink, request: &str) -> (i::Reply, i::Target) {
    sink.until(|sent| {
        sent.iter().find_map(|(it, target)| {
            (it.kind() == i::IntentKind::Reply && it.request.as_deref() == Some(request))
                .then(|| (it.reply.clone().unwrap(), target.clone()))
        })
    })
    .await
}

async fn pending(fx: &support::Fx, name: &str, request: &str) {
    let r = support::call(
        &fx.kernel,
        &addr("intents").to_string(),
        command(name, Some(request)),
    )
    .await;
    let ran = CommandReply::decode(ok(&r).as_slice()).unwrap();
    let reply = ran.reply.unwrap();
    assert_eq!(reply.outcome(), i::Outcome::Pending, "{name}");
    assert_eq!(reply.request, request);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_pending_reply_closes_when_its_wait_runs_out() {
    let (fx, sink) = started().await;
    fx.shared.intents.set_reply_wait(Duration::from_millis(100));
    pending(&fx, "stuck", "r1").await;
    let (reply, target) = reply_for(&sink, "r1").await;
    assert_eq!(reply.code.as_deref(), Some("h7/plugin_command_unhandled"));
    assert_eq!(target.caller.as_deref(), Some("t1"));
    // Returning nothing while a task works on is handled, with no text.
    pending(&fx, "work", "r2").await;
    let (reply, _) = reply_for(&sink, "r2").await;
    assert_eq!(reply.code, None);
    assert_eq!(reply.tone(), i::Tone::Normal);
    assert_eq!(reply.text, "");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_reply_still_owed_is_closed_when_the_plugin_stops() {
    let (fx, sink) = started().await;
    pending(&fx, "stuck", "r3").await;
    fx.kernel.park(&addr("intents")).await.unwrap();
    let (reply, target) = reply_for(&sink, "r3").await;
    assert_eq!(reply.code.as_deref(), Some("h7/plugin_command_unhandled"));
    assert_eq!(reply.tone(), i::Tone::Error);
    assert_eq!(target.caller.as_deref(), Some("t1"));
}
