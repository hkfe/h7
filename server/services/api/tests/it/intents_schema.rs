//! The intent channel's schema (spec contract 5.2): the `intents` service,
//! the caller and reply fields it adds to commands and plugin, delivery on
//! the gateway, and the Prompt a plugin's ask with no thread opens.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use h7_services_api::pb::{commands, gateway, intents, plugin};
use h7_services_api::registry::{self, NODES};
use h7_services_api::rt::{Direction, Isolation, RemoteKind};
use prost::Message;

#[test]
fn intents_is_a_service_with_its_capability() {
    assert!(registry::CAPABILITIES.contains(&"intents.v1"));
    for (remote, tool) in [("decline", "intents:decline"), ("closed", "intents:closed")] {
        let r = registry::remote("intents", remote).unwrap();
        assert_eq!(r.kind, RemoteKind::Event, "{remote}");
        assert_eq!(r.direction, Direction::ClientToServer, "{remote}");
        assert_eq!(r.requires.tool, tool);
    }
}

#[test]
fn the_intent_errors_are_declared() {
    for code in [
        "h7/intent_caller_gone",
        "h7/intent_declined",
        "h7/intent_not_yours",
    ] {
        assert_eq!(
            registry::error(code).unwrap().service,
            Some("intents"),
            "{code}"
        );
    }
    assert_eq!(
        registry::error("h7/plugin_command_unhandled")
            .unwrap()
            .service,
        Some("plugin")
    );
}

#[test]
fn the_intent_kinds_are_the_fixed_six() {
    let kinds: Vec<&str> = (1..=7)
        .filter_map(|n| intents::IntentKind::try_from(n).ok())
        .map(|k| k.as_str_name())
        .collect();
    assert_eq!(
        kinds,
        [
            "INTENT_KIND_OPEN",
            "INTENT_KIND_FOCUS",
            "INTENT_KIND_CLOSE",
            "INTENT_KIND_ASK",
            "INTENT_KIND_REPLY",
            "INTENT_KIND_NOTIFY",
        ]
    );
}

#[test]
fn deliver_is_server_only() {
    let m = registry::method("gateway", "deliver").unwrap();
    assert_eq!(m.requires.tool, "gateway:deliver");
    assert_eq!(m.requires.isolation, Isolation::I0);
    assert!(m.errors.contains(&"h7/intent_caller_gone"));
}

#[test]
fn an_intent_rides_the_attach_stream() {
    let ev = gateway::ServerEvent {
        intent: Some(intents::Intent {
            id: "i1".into(),
            kind: intents::IntentKind::Open.into(),
            from: "plugin:manager".into(),
            view: Some(intents::View {
                kind: intents::ViewKind::Mount.into(),
                plugin: Some("manager".into()),
                mount: Some("panel.plugins".into()),
                ..Default::default()
            }),
            sent_ms: 1,
            ..Default::default()
        }),
        ..Default::default()
    };
    let back = gateway::ServerEvent::decode(ev.encode_to_vec().as_slice()).unwrap();
    assert_eq!(back, ev);
}

/// An older peer's bytes still decode: every field the contract adds to an
/// existing message is optional or a list.
#[test]
fn older_messages_decode_with_the_new_fields_unset() {
    let old = commands::RunReply {
        text: "hi".into(),
        action: commands::Action::Show.into(),
        reply: None,
    };
    let back = commands::RunReply::decode(old.encode_to_vec().as_slice()).unwrap();
    assert_eq!(back.reply, None);
    let req = plugin::KeyRequest {
        action: "toggle".into(),
        thread: None,
        caller: None,
        request: None,
    };
    let back = plugin::KeyRequest::decode(req.encode_to_vec().as_slice()).unwrap();
    assert_eq!(back.caller, None);
    assert_eq!(back.request, None);
}

#[test]
fn a_plugin_holds_its_threadless_prompts() {
    let plugin = NODES
        .iter()
        .find(|n| n.service == "plugins" && n.node == "Plugin")
        .unwrap();
    assert!(plugin.children.contains(&"tree.Prompt"));
    assert!(
        NODES
            .iter()
            .any(|n| n.service == "tree" && n.node == "Prompt")
    );
}
