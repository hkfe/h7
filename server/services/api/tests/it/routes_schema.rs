//! Thread routes in the schema (routes spec 6.1): the route type and its
//! enums, `thread.set_route` and its codes, the new log kinds, the
//! route props on the Thread node and the catalog's accounts.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use h7_services_api::pb::{catalog, thread, tree};
use h7_services_api::registry;
use h7_services_api::rt::{Isolation, Visibility};
use prost::Message;

#[test]
fn set_route_needs_thread_control_and_names_its_codes() {
    let m = registry::method("thread", "set_route").unwrap();
    assert_eq!(m.requires.tool, "thread:control");
    assert_eq!(m.requires.isolation, Isolation::I4);
    for code in [
        "h7/thread_route_unknown",
        "h7/thread_route_mirrored",
        "h7/thread_route_child",
        "h7/thread_route_denied",
        "h7/thread_closed",
    ] {
        assert!(m.errors.contains(&code), "{code}");
    }
}

#[test]
fn the_route_codes_are_the_threads() {
    for code in [
        "h7/thread_route_unknown",
        "h7/thread_route_mirrored",
        "h7/thread_route_child",
        "h7/thread_route_denied",
        "h7/thread_route_declined",
    ] {
        let e = registry::error(code).unwrap_or_else(|| panic!("{code} missing"));
        assert_eq!(e.service, Some("thread"), "{code}");
    }
}

#[test]
fn follow_route_is_server_only() {
    let m = registry::method("catalog", "follow_route").unwrap();
    assert_eq!(m.requires.tool, "catalog:follow");
    assert_eq!(m.requires.isolation, Isolation::I0);
}

#[test]
fn the_route_log_kinds_are_listed_and_replicated() {
    for (kind, message) in [
        (
            "thread.route_requested",
            "h7.svc.thread.RouteRequestedEvent",
        ),
        ("thread.route_changed", "h7.svc.thread.RouteChangedEvent"),
        (
            "thread.context_summary",
            "h7.svc.thread.ContextSummaryEvent",
        ),
        ("thread.seed_sent", "h7.svc.thread.SeedSentEvent"),
    ] {
        let k = registry::kind(kind).unwrap_or_else(|| panic!("{kind} missing"));
        assert_eq!(k.message, message);
        assert_eq!(k.visibility, Visibility::Replicated, "{kind}");
        assert!(!k.summary.is_empty(), "{kind}");
    }
}

#[test]
fn the_route_enums_have_their_values() {
    let names = |f: fn(i32) -> Option<&'static str>| (1..=4).filter_map(f).collect::<Vec<_>>();
    assert_eq!(
        names(|n| thread::RouteChange::try_from(n)
            .ok()
            .map(|v| v.as_str_name())),
        ["ROUTE_CHANGE_MODEL", "ROUTE_CHANGE_SESSION"]
    );
    assert_eq!(
        names(|n| thread::TurnPurpose::try_from(n)
            .ok()
            .map(|v| v.as_str_name())),
        ["TURN_PURPOSE_PERSON", "TURN_PURPOSE_SUMMARY"]
    );
    assert_eq!(
        names(|n| thread::SeedKind::try_from(n).ok().map(|v| v.as_str_name())),
        [
            "SEED_KIND_DELTA",
            "SEED_KIND_FULL",
            "SEED_KIND_SESSION_FILE"
        ]
    );
    assert_eq!(
        names(|n| thread::SummaryMaker::try_from(n)
            .ok()
            .map(|v| v.as_str_name())),
        [
            "SUMMARY_MAKER_OUTGOING_SESSION",
            "SUMMARY_MAKER_OUTGOING_HELPER",
            "SUMMARY_MAKER_CUT"
        ]
    );
}

/// An entry written before routes has no origin and no route; one written
/// after reads back with them.
#[test]
fn old_entries_read_with_no_route() {
    let old = thread::TextEvent {
        text: "hi".into(),
        origin: None,
    };
    let back = thread::TextEvent::decode(old.encode_to_vec().as_slice()).unwrap();
    assert_eq!(back.origin, None);
    let route = thread::Route {
        backend: "codex".into(),
        model: Some("gpt-5".into()),
        account: None,
    };
    let started = thread::TurnStartedEvent {
        route: Some(route.clone()),
        purpose: Some(thread::TurnPurpose::Summary as i32),
    };
    let back = thread::TurnStartedEvent::decode(started.encode_to_vec().as_slice()).unwrap();
    assert_eq!(back.route, Some(route));
    assert_eq!(
        thread::TurnStartedEvent::decode(&b""[..]).unwrap(),
        thread::TurnStartedEvent::default()
    );
}

#[test]
fn the_thread_node_holds_its_routes_for_clients() {
    let view = tree::ThreadView {
        route: Some(thread::Route {
            backend: "claude".into(),
            ..Default::default()
        }),
        pending_route: None,
        history_tokens: Some(180_000),
        ..Default::default()
    };
    assert_eq!(view.history_tokens, Some(180_000));
}

#[test]
fn the_catalog_lists_accounts_and_a_selection_names_one() {
    let provider = catalog::ProviderView {
        accounts: vec![catalog::Account {
            id: "work".into(),
            label: "Work".into(),
        }],
        ..Default::default()
    };
    assert_eq!(provider.accounts[0].id, "work");
    let selection = catalog::SelectionView {
        account: Some("work".into()),
        ..Default::default()
    };
    assert_eq!(selection.account.as_deref(), Some("work"));
    let reply = catalog::SelectReply::default();
    assert_eq!((reply.pending, reply.asked), (None, None));
}
