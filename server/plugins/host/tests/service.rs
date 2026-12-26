#![allow(clippy::unwrap_used, clippy::expect_used)]

//! The `plugins` service at `svc/plugins` (Plan 10 Task 16): calls, the
//! install prompt, and event triggers through a subscription.

mod registry;
mod support;

use h7_kernel::Address;
use h7_kernel::budget::RestartPolicy;
use h7_services_api::pb::common::{Call, Reply, call::Target, reply};
use h7_services_api::pb::plugins::{InstallRequest, ListReply, ReloadRequest};
use h7_services_api::pb::prompt::ReplyRequest;
use h7_services_api::pb::tree::{PromptClosedEvent, PromptOpenEvent};
use prost::Message;
use support::{addr, start_host, until};

const SVC: &str = "h7://you/laptop/svc/plugins";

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
    support::call(&h.kernel, SVC, method("reply", answer.encode_to_vec())).await;
    let reply = pending.await.unwrap();
    let Reply {
        result: Some(reply::Result::Error(e)),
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
    assert!(h.host.list().is_empty(), "nothing was installed");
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
}
