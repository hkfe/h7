#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::Arc;

use h7_identity::Level;
use h7_services_api::pb::notify as n;
use h7_services_host::Hosted;
use h7_services_host::testing::{TestEnv, unary};
use h7_svc_notify::Notify;
use prost::Message;

#[tokio::test(flavor = "multi_thread")]
async fn a_plugin_note_reaches_the_notifier() {
    let env = TestEnv::new();
    let file = env.home().join("notes.jsonl");
    let svc = Notify::new(Arc::new(h7_notify::Sink(file.clone())));
    let ctx = env.ctx("plugin/notes", env.limits(Level::I1, &["notify:send"], false));
    let req = n::SendRequest {
        title: "Done".into(),
        body: "the build passed".into(),
        tag: Some("build".into()),
        urgency: Some("critical".into()),
    };
    let r = n::SendReply::decode(
        unary(svc.dispatch(&ctx, "send", &req.encode_to_vec()))
            .await
            .unwrap()
            .as_slice(),
    )
    .unwrap();
    assert!(r.shown);
    let text = std::fs::read_to_string(&file).unwrap();
    let line: serde_json::Value = serde_json::from_str(text.lines().next().unwrap()).unwrap();
    assert_eq!(
        (line["title"].as_str(), line["plugin"].as_str(), line["tag"].as_str()),
        (Some("Done"), Some("notes"), Some("build"))
    );
    assert_eq!(line["urgency"].as_str(), Some("critical"));
    let bad = n::SendRequest {
        urgency: Some("loud".into()),
        ..req.clone()
    };
    assert_eq!(
        unary(svc.dispatch(&ctx, "send", &bad.encode_to_vec()))
            .await
            .unwrap_err()
            .code,
        "h7/notify_bad_urgency"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn no_urgency_is_normal_and_an_empty_tag_is_dropped() {
    let env = TestEnv::new();
    let file = env.home().join("notes.jsonl");
    let svc = Notify::new(Arc::new(h7_notify::Sink(file.clone())));
    let ctx = env.ctx("plugin/notes", env.limits(Level::I1, &["notify:send"], false));
    let req = n::SendRequest {
        title: "Hi".into(),
        body: String::new(),
        tag: Some(String::new()),
        urgency: None,
    };
    unary(svc.dispatch(&ctx, "send", &req.encode_to_vec()))
        .await
        .unwrap();
    let text = std::fs::read_to_string(&file).unwrap();
    let line: serde_json::Value = serde_json::from_str(text.lines().next().unwrap()).unwrap();
    assert_eq!(line["urgency"].as_str(), Some("normal"));
    assert!(line.get("tag").is_none(), "{line}");
}

struct Refuses;

impl h7_notify::Notifier for Refuses {
    fn show(&self, _: &h7_notify::Note) -> Result<(), String> {
        Err("no notification daemon".into())
    }
    fn describe(&self) -> String {
        "refuses".into()
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_notifier_failure_is_notify_failed() {
    let env = TestEnv::new();
    let svc = Notify::new(Arc::new(Refuses));
    let ctx = env.ctx("plugin/notes", env.limits(Level::I1, &["notify:send"], false));
    let req = n::SendRequest {
        title: "Hi".into(),
        body: String::new(),
        tag: None,
        urgency: None,
    };
    let e = unary(svc.dispatch(&ctx, "send", &req.encode_to_vec()))
        .await
        .unwrap_err();
    assert_eq!(e.code, "h7/notify_failed");
}
