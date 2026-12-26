#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::{Arc, Mutex};

use h7_services_api::pb::activity as a;
use h7_services_host::Hosted;
use h7_services_host::testing::{TestEnv, unary};
use h7_svc_activity::{ActivityService, ActivitySink, DiscordSink, to_discord};
use prost::Message;

#[derive(Default)]
struct Fake {
    log: Mutex<Vec<String>>,
}

impl ActivitySink for Fake {
    fn set(&self, app_id: Option<&str>, activity: h7_discord::Activity) {
        self.log
            .lock()
            .unwrap()
            .push(format!("set {:?} {:?}", app_id, activity.details));
    }
    fn clear(&self) {
        self.log.lock().unwrap().push("clear".into());
    }
    fn status(&self) -> (String, String) {
        ("connected".into(), "Discord is connected".into())
    }
}

fn activity() -> a::ActivityInfo {
    a::ActivityInfo {
        details: Some("Coding".into()),
        state: None,
        start: Some(1),
        large_image: None,
        large_text: None,
        small_image: None,
        small_text: None,
        buttons: vec![a::Button {
            label: "H7".into(),
            url: "https://example.com".into(),
        }],
    }
}

#[tokio::test]
async fn set_clear_status() {
    let env = TestEnv::new();
    let fake = Arc::new(Fake::default());
    let svc = ActivityService::new(fake.clone());
    let ctx = env.i1(&["activity:set", "activity:read"]);
    let set = a::SetRequest {
        activity: Some(activity()),
        app_id: Some("1234567890".into()),
    };
    unary(svc.dispatch(&ctx, "set", &set.encode_to_vec()))
        .await
        .unwrap();
    unary(svc.dispatch(&ctx, "clear", &a::ClearRequest {}.encode_to_vec()))
        .await
        .unwrap();
    let st = a::StatusReply::decode(
        unary(svc.dispatch(&ctx, "status", &a::StatusRequest {}.encode_to_vec()))
            .await
            .unwrap()
            .as_slice(),
    )
    .unwrap();
    assert_eq!(st.status, "connected");
    assert_eq!(st.describe, "Discord is connected");
    assert_eq!(
        *fake.log.lock().unwrap(),
        ["set Some(\"1234567890\") Some(\"Coding\")", "clear"]
    );
    let bad = a::SetRequest {
        activity: Some(activity()),
        app_id: Some("not-digits".into()),
    };
    assert_eq!(
        unary(svc.dispatch(&ctx, "set", &bad.encode_to_vec()))
            .await
            .unwrap_err()
            .code,
        "h7/activity_bad_app_id"
    );
    assert_eq!(
        fake.log.lock().unwrap().len(),
        2,
        "a refused set reaches no sink"
    );
}

#[tokio::test]
async fn a_blank_app_id_means_the_default() {
    let env = TestEnv::new();
    let fake = Arc::new(Fake::default());
    let svc = ActivityService::new(fake.clone());
    let ctx = env.i1(&["activity:set"]);
    let set = a::SetRequest {
        activity: Some(activity()),
        app_id: Some("  ".into()),
    };
    unary(svc.dispatch(&ctx, "set", &set.encode_to_vec()))
        .await
        .unwrap();
    let set = a::SetRequest {
        activity: None,
        app_id: Some(" 42 ".into()),
    };
    unary(svc.dispatch(&ctx, "set", &set.encode_to_vec()))
        .await
        .unwrap();
    assert_eq!(
        *fake.log.lock().unwrap(),
        ["set None Some(\"Coding\")", "set Some(\"42\") None"]
    );
}

#[test]
fn converts_and_runs_without_discord() {
    let d = to_discord(activity());
    assert_eq!(
        (d.details.as_deref(), d.start, d.buttons.len()),
        (Some("Coding"), Some(1), 1)
    );
    assert_eq!(
        (d.buttons[0].label.as_str(), d.buttons[0].url.as_str()),
        ("H7", "https://example.com")
    );
    let mut options = h7_discord::Options::new(Arc::new(String::new));
    options.endpoints = vec![];
    let sink = DiscordSink::start(options);
    let (word, sentence) = sink.status();
    assert_eq!(word, "unused", "the sink stays idle until the first set");
    assert!(!sentence.is_empty());
}
