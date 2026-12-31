#![allow(clippy::unwrap_used, clippy::expect_used)]

//! Thread settings (plugin API v3 spec 11.2): `Settings:For(thread)` and
//! `Settings:Get(key, thread)` read the values the person set for that
//! thread over its folder's over the global ones. Only a setting declared
//! `thread = true` takes a thread value, and a change fires
//! `Settings.Changed` with the layer `thread` and the thread.

use crate::support;

use std::collections::BTreeMap;
use std::time::Duration;

use h7_kernel::budget::RestartPolicy;
use h7_plugins_host::manifest::{Kind, Setting};
use h7_plugins_host::settings::{ThreadInfo, thread_layer};
use h7_plugins_host::testing::fake_ui_sink;
use h7_services_api::pb::common::{Call, Reply, call::Target, reply};
use h7_services_api::pb::plugin::{InvokeReply, InvokeRequest};
use prost::Message;
use serde_json::{Value, json};

const PLUGIN: &str = "repoprefs";
const T1: &str = "h7://you/laptop/thread/t1";
const T2: &str = "h7://you/laptop/thread/t2";

fn setting(key: &str, kind: Kind, default: toml::Value) -> Setting {
    Setting {
        key: key.into(),
        kind,
        default: Some(default),
        optional: false,
        title: key.into(),
        help: None,
        group: None,
        advanced: false,
        secret: false,
        reload: false,
        deprecated: None,
        renamed_from: None,
        hosts: Vec::new(),
        folder: false,
        thread: true,
        loosens: None,
    }
}

fn string(key: &str) -> Setting {
    let kind = Kind::String {
        pattern: None,
        min_len: None,
        max_len: None,
    };
    setting(key, kind, toml::Value::String("sonnet".into()))
}

fn int(key: &str) -> Setting {
    let kind = Kind::Int {
        min: None,
        max: None,
    };
    setting(key, kind, toml::Value::Integer(3))
}

fn info(values: &[(&str, &str)]) -> ThreadInfo {
    ThreadInfo {
        root: None,
        values: values
            .iter()
            .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
            .collect(),
    }
}

#[test]
fn the_thread_layer_takes_only_what_a_thread_may_set() {
    let settings = vec![
        string("model"),
        int("count"),
        Setting {
            thread: false,
            ..string("own")
        },
        Setting {
            secret: true,
            ..string("token")
        },
    ];
    let thread = info(&[
        ("p/model", "opus"),
        ("p/count", "lots"),
        ("p/own", "mine"),
        ("p/token", "abc"),
        ("q/model", "haiku"),
        ("effort", "high"),
    ]);
    let (layer, refused) = thread_layer("p", &settings, &thread);
    assert_eq!(
        layer,
        BTreeMap::from([("model".to_string(), json!("opus"))])
    );
    assert_eq!(refused.len(), 1, "{refused:?}");
    assert!(refused[0].contains("p/count"), "{refused:?}");
    assert!(!refused[0].contains("lots"), "the value is never repeated");
    // A number is read as one.
    let (layer, _) = thread_layer("p", &settings, &info(&[("p/count", "9")]));
    assert_eq!(layer.get("count"), Some(&json!(9)));
}

/// What the fixture reads in `thread`.
async fn in_thread(h: &support::Host, thread: &str) -> Value {
    let req = InvokeRequest {
        function: "Thread".into(),
        args: json!([thread]).to_string(),
        depth: 0,
    };
    let call = Call {
        target: Some(Target::Method("invoke".into())),
        args: req.encode_to_vec(),
    };
    let to = format!("h7://you/laptop/plugin/{PLUGIN}");
    let Reply {
        result: Some(reply::Result::Ok(ok)),
        ..
    } = support::call(&h.kernel, &to, call).await
    else {
        panic!("Thread failed");
    };
    serde_json::from_str(&InvokeReply::decode(ok.as_slice()).unwrap().result).unwrap()
}

async fn in_thread_until(
    h: &support::Host,
    thread: &str,
    what: &str,
    want: impl Fn(&Value) -> bool,
) -> Value {
    let mut last = Value::Null;
    for _ in 0..100 {
        last = in_thread(h, thread).await;
        if want(&last) {
            return last;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("timed out waiting for {what}; the last read was {last}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_thread_value_wins_only_in_that_thread() {
    let home = tempfile::tempdir().unwrap();
    let h = support::start_host_ui(home, &[PLUGIN], RestartPolicy::plugin(), fake_ui_sink()).await;
    // Before the server tells of the thread, it reads the global values.
    let before = in_thread(&h, T1).await;
    assert_eq!(before["model"], json!("sonnet"));
    assert_eq!(before["get"], json!("sonnet"));
    in_thread(&h, T2).await;

    let now = BTreeMap::from([
        (
            T1.to_string(),
            info(&[("repoprefs/model", "opus"), ("repoprefs/count", "9")]),
        ),
        (T2.to_string(), info(&[])),
    ]);
    h.host.threads_are(now).await;
    // The value changes at once; `Settings.Changed` comes on the
    // plugin's next wake, so wait for both.
    let note = format!("model@thread@{T1};");
    let s = in_thread_until(&h, T1, "the thread's model and its change", |s| {
        s["model"] == "opus" && s["changed"].as_str().unwrap_or("").contains(&note)
    })
    .await;
    assert_eq!(s["get"], json!("opus"));
    assert_eq!(s["count"], json!(3), "count is not a thread setting");
    let other = in_thread(&h, T2).await;
    assert_eq!(other["model"], json!("sonnet"));
    assert_eq!(other["get"], json!("sonnet"));

    // Reset: the thread's value goes, the global one holds again.
    h.host
        .threads_are(BTreeMap::from([(T1.to_string(), info(&[]))]))
        .await;
    in_thread_until(&h, T1, "the global model again", |s| s["model"] == "sonnet").await;
}
