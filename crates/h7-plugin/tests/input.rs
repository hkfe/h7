//! M10 input hooks end to end: mention providers, the pre-send chain and rich completion, with the
//! test-only fixtures `mentions`, `gatekeeper` and `suffix` against the fake backend.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support;

use std::time::{Duration, Instant};

use h7_protocol::event::AgentEvent;
use h7_protocol::input::{MentionCompleteResult, MessageRefused};
use h7_protocol::methods::{SessionSendResult, method};
use h7_protocol::plugin::{
    CommandCompleteResult, CommandListResult, PluginListResult, PluginState,
};
use h7_protocol::rpc::code;
use serde_json::json;
use support::Harness;

#[tokio::test]
async fn a_refused_message_is_not_recorded_and_says_why() {
    let h = Harness::start(&["gatekeeper", "suffix"]).await;
    let s = h.session().await;
    let error = h
        .request::<SessionSendResult>(
            method::SESSION_SEND,
            json!({"session_id": s, "text": "my password is x"}),
        )
        .await
        .unwrap_err();
    assert_eq!(error.code, code::MESSAGE_REFUSED);
    assert_eq!(
        error.message,
        "refused by gatekeeper: that looks like a password"
    );
    let data: MessageRefused = serde_json::from_value(error.data.unwrap()).unwrap();
    assert_eq!(data.plugin, "gatekeeper");
    h.turn(&s, "after").await;
    assert!(!format!("{:?}", h.all_events(&s).await).contains("password"));
    h.finish().await;
}

#[tokio::test]
async fn rewrites_chain_in_plugin_order_and_are_announced() {
    let h = Harness::start(&["gatekeeper", "suffix"]).await;
    let s = h.session().await;
    let sent: SessionSendResult = h
        .request(
            method::SESSION_SEND,
            json!({"session_id": s, "text": "!hello"}),
        )
        .await
        .unwrap();
    assert_eq!(sent.rewritten_by.as_deref(), Some("gatekeeper, suffix"));
    let events = h
        .wait_event(
            &s,
            |e| matches!(e, AgentEvent::UserMessage { text, .. } if text == "HELLO!"),
        )
        .await;
    let lines: Vec<String> = events
        .iter()
        .filter_map(|e| match e {
            AgentEvent::UserMessage { text, .. } => Some(format!("user: {text}")),
            AgentEvent::Notice { text, .. } => Some(format!("notice: {text}")),
            _ => None,
        })
        .collect();
    // The session's own first message comes before.
    assert!(
        lines.ends_with(&[
            "notice: message rewritten by gatekeeper, suffix".to_string(),
            "user: HELLO!".to_string()
        ]),
        "{lines:?}"
    );
    h.finish().await;
}

#[tokio::test]
async fn an_overrunning_hook_keeps_the_text_and_counts_a_fault() {
    let h = Harness::start(&["gatekeeper"]).await;
    let s = h.session().await;
    let started = Instant::now();
    let sent: SessionSendResult = h
        .request(
            method::SESSION_SEND,
            json!({"session_id": s, "text": "spin"}),
        )
        .await
        .unwrap();
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "the chain has a hard budget"
    );
    assert_eq!(sent.rewritten_by, None);
    let events = h
        .wait_event(
            &s,
            |e| matches!(e, AgentEvent::UserMessage { text, .. } if text == "spin"),
        )
        .await;
    assert!(!events.is_empty());
    // One fault is not five: the plugin keeps running.
    let list: PluginListResult = h.request(method::PLUGIN_LIST, json!({})).await.unwrap();
    assert_eq!(
        list.plugins[0].state,
        PluginState::Loaded,
        "{:?}",
        list.plugins[0].detail
    );
    h.finish().await;
}

#[tokio::test]
async fn mention_providers_complete_and_expand() {
    let h = Harness::start(&["mentions"]).await;
    let s = h.session().await;
    let list: CommandListResult = h.request(method::COMMAND_LIST, json!({})).await.unwrap();
    let names: Vec<(&str, &str)> = list
        .mentions
        .iter()
        .map(|m| (m.name.as_str(), m.plugin.as_str()))
        .collect();
    assert_eq!(names, [("notes", "mentions"), ("broken", "mentions")]);
    let found: MentionCompleteResult = h
        .request(
            method::MENTION_COMPLETE,
            json!({"session_id": s, "query": "a"}),
        )
        .await
        .unwrap();
    // The broken provider adds nothing and fails nothing.
    assert_eq!(found.items.len(), 1);
    let item = &found.items[0];
    assert_eq!(
        (
            item.provider.as_str(),
            item.value.as_str(),
            item.label.as_str()
        ),
        ("notes", "alpha", "alpha note")
    );
    assert_eq!(item.detail, format!("for {s}"));
    let _: SessionSendResult = h
        .request(
            method::SESSION_SEND,
            json!({"session_id": s, "text": "see @alpha and @nothing",
                   "mentions": [{"provider": "notes", "value": "alpha"},
                                {"provider": "nobody", "value": "nothing"}]}),
        )
        .await
        .unwrap();
    let events = h
        .wait_event(&s, |e| matches!(e, AgentEvent::Context { .. }))
        .await;
    let contexts: Vec<(&str, &str)> = events
        .iter()
        .filter_map(|e| match e {
            AgentEvent::Context { text, from } => Some((text.as_str(), from.as_str())),
            _ => None,
        })
        .collect();
    assert_eq!(contexts, [("note alpha says hi", "mentions")]);
    h.finish().await;
}

#[tokio::test]
async fn completion_functions_may_return_rich_items() {
    let h = Harness::start(&["mentions"]).await;
    let s = h.session().await;
    let done: CommandCompleteResult = h
        .request(
            method::COMMAND_COMPLETE,
            json!({"session_id": s, "name": "note", "args": ""}),
        )
        .await
        .unwrap();
    assert_eq!(done.candidates, ["alpha", "beta"]);
    assert_eq!(done.items[0].label, "Alpha");
    assert_eq!(done.items[0].detail, "the first");
    assert_eq!(done.items[1].label, "");
    // An M5 client's view is unchanged.
    assert_eq!(h.complete(&s, "note", "al").await, ["alpha"]);
    h.finish().await;
}
