#![allow(clippy::unwrap_used, clippy::expect_used)]

//! A plugin's `Settings` table (G2): the manifest's defaults under the
//! values saved in `<home>/plugins/<name>/settings.toml`, and a save
//! reaching the running plugin.

mod registry;
mod support;

use std::time::Duration;

use h7_kernel::budget::RestartPolicy;
use h7_services_api::pb::common::{Call, Reply, call::Target, reply};
use h7_services_api::pb::config::PluginSettingsSavedEvent;
use h7_services_api::pb::plugin::{InvokeReply, InvokeRequest};
use prost::Message;
use serde_json::{Value, json};
use support::{CONFIG, Host, start_host_in, until};

const PLUGIN: &str = "prefs";

/// A home whose settings file for the fixture holds `toml` (none when
/// `None`).
fn home_with(toml: Option<&str>) -> tempfile::TempDir {
    let home = tempfile::tempdir().unwrap();
    if let Some(text) = toml {
        write_settings(home.path(), text);
    }
    home
}

fn write_settings(home: &std::path::Path, text: &str) {
    let dir = home.join("plugins").join(PLUGIN);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("settings.toml"), text).unwrap();
}

/// The fixture's `State()`: what it reads from `Settings`.
async fn state(h: &Host) -> Option<Value> {
    let req = InvokeRequest {
        function: "State".into(),
        args: "[]".into(),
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
        return None;
    };
    serde_json::from_str(&InvokeReply::decode(ok.as_slice()).ok()?.result).ok()
}

/// Polls the fixture's state until `want` holds.
async fn state_until(h: &Host, what: &str, want: impl Fn(&Value) -> bool) -> Value {
    let mut last = None;
    for _ in 0..100 {
        last = state(h).await;
        if let Some(s) = &last
            && want(s)
        {
            return s.clone();
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("timed out waiting for {what}; the last state was {last:?}");
}

fn log_text(h: &Host) -> Vec<String> {
    h.host
        .log(PLUGIN)
        .unwrap()
        .into_iter()
        .map(|l| l.text)
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_plugin_reads_the_declared_defaults() {
    let h = start_host_in(home_with(None), &[PLUGIN], RestartPolicy::plugin()).await;
    let s = state_until(&h, "the defaults", |s| s["greeting"] == "hello").await;
    assert_eq!(s["count"], json!(3));
    assert_eq!(s["loud"], json!(false));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_plugin_reads_its_saved_values() {
    let home = home_with(Some("greeting = \"hi\"\ncount = 7\nloud = true\n"));
    let h = start_host_in(home, &[PLUGIN], RestartPolicy::plugin()).await;
    let s = state_until(&h, "the saved values", |s| s["greeting"] == "hi").await;
    assert_eq!(s["count"], json!(7));
    assert_eq!(s["loud"], json!(true));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_saved_value_of_the_wrong_type_keeps_the_default_and_warns() {
    let home = home_with(Some("count = \"lots\"\ngreeting = \"hi\"\n"));
    let h = start_host_in(home, &[PLUGIN], RestartPolicy::plugin()).await;
    let s = state_until(&h, "the saved values", |s| s["greeting"] == "hi").await;
    assert_eq!(s["count"], json!(3), "the bad value keeps the default");
    let warned = log_text(&h);
    assert!(
        warned
            .iter()
            .any(|l| l.contains("count") && l.contains("default")),
        "{warned:?}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_saved_change_gives_the_running_plugin_the_new_value() {
    let h = start_host_in(home_with(None), &[PLUGIN], RestartPolicy::plugin()).await;
    state_until(&h, "the defaults", |s| s["greeting"] == "hello").await;
    write_settings(&h.home, "greeting = \"hey\"\n");
    let saved = PluginSettingsSavedEvent {
        plugin: PLUGIN.into(),
        rev: "1".into(),
    };
    // The config service publishes once a save is written; svc/plugins
    // subscribed as it started.
    let config: h7_kernel::Address = CONFIG.parse().unwrap();
    until("the subscription", || {
        (h.subs
            .publish(&config, "plugin_settings_saved", &saved.encode_to_vec())
            > 0)
        .then_some(())
    })
    .await;
    let s = state_until(&h, "Settings.Changed", |s| s["changed"] != "").await;
    assert_eq!(
        s["changed"],
        json!("greeting;"),
        "Changed fired once, for greeting"
    );
    assert_eq!(s["greeting"], json!("hey"));
    assert_eq!(s["count"], json!(3));
}
