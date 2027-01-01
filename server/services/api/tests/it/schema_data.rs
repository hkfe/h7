#![allow(clippy::unwrap_used, clippy::expect_used)]

use h7_services_api::registry;
use h7_services_api::rt::{self, Isolation, Visibility};

fn method(key: &str, name: &str) -> &'static rt::MethodInfo {
    registry::method(key, name).unwrap_or_else(|| panic!("{key}.{name} missing"))
}

#[test]
fn data_calls_need_their_tool_grant() {
    for (key, call, tool) in [
        ("search", "query", "search:query"),
        ("usage", "days", "usage:read"),
        ("usage", "budget", "usage:read"),
        ("history", "list", "history:read"),
        ("history", "read", "history:read"),
        ("history", "open", "history:open"),
        ("history", "scan", "history:read"),
        ("history", "usage", "history:usage"),
        ("backends", "complete", "backends:complete"),
        ("backends", "list", "backends:read"),
        ("approvals", "rules_for", "approvals:read"),
        ("notices", "raise", "notices:raise"),
        ("notices", "clear", "notices:clear"),
        ("notices", "list", "notices:read"),
    ] {
        assert_eq!(method(key, call).requires.tool, tool, "{key}.{call}");
    }
}

#[test]
fn backends_complete_charges_tokens() {
    assert!(method("backends", "complete").requires.tokens);
}

#[test]
fn only_trusted_callers_make_the_trusted_only_calls() {
    // (key, call, trusted only)
    for (key, call, trusted_only) in [
        ("search", "reindex", true),
        // A folder-jailed (I1) caller must not read every folder's chats.
        ("history", "read", true),
        ("history", "open", true),
        ("history", "scan", true),
        // A plugin (I1) adds only deny and ask rules and removes only its
        // own: the approvals service checks that (owner decision G8).
        ("approvals", "add_rule", false),
        ("approvals", "remove_rule", false),
        // Everyday calls are open to isolated callers.
        ("search", "query", false),
        ("history", "list", false),
        ("history", "usage", false),
        ("usage", "days", false),
        ("usage", "budget", false),
        ("backends", "list", false),
        ("backends", "complete", false),
        ("approvals", "list_rules", false),
        ("approvals", "rules_for", false),
        ("notices", "raise", false),
        ("notices", "clear", false),
        ("notices", "list", false),
    ] {
        assert_eq!(
            method(key, call).requires.isolation == Isolation::I0,
            trusted_only,
            "{key}.{call}"
        );
    }
}

#[test]
fn approval_rule_changes_are_logged_events() {
    for (kind, event, message) in [
        (
            "approvals.rule_added",
            "rule_added",
            "h7.svc.approvals.RuleAddedEvent",
        ),
        (
            "approvals.rule_removed",
            "rule_removed",
            "h7.svc.approvals.RuleRemovedEvent",
        ),
    ] {
        let ev = registry::event_by_log_kind(kind).unwrap_or_else(|| panic!("{kind} missing"));
        assert_eq!(ev.service, "approvals", "{kind}");
        assert_eq!(ev.event, event, "{kind}");
        assert!(ev.log, "{kind}");
        assert_eq!(ev.message, message, "{kind}");
    }
}

#[test]
fn approval_rule_changes_replicate() {
    for (event, visibility) in [
        ("rule_added", Visibility::Replicated),
        ("rule_removed", Visibility::Replicated),
    ] {
        assert_eq!(
            registry::event("approvals", event).unwrap().visibility,
            visibility,
            "approvals.{event}"
        );
    }
}

#[test]
fn declared_errors_are_registered() {
    for code in [
        "h7/search_failed",
        "h7/history_unknown_backend",
        "h7/history_not_found",
        "h7/history_no_folder",
        "h7/history_failed",
        "h7/usage_failed",
        "h7/backends_unknown",
        "h7/backends_no_helper",
        "h7/approvals_bad_rule",
        "h7/notices_bad_notice",
    ] {
        assert!(registry::error(code).is_some(), "{code}");
    }
}
