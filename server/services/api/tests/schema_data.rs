#![allow(clippy::unwrap_used, clippy::expect_used)]

use h7_services_api::{pb, registry, rt};

fn method(key: &str, name: &str) -> &'static rt::MethodInfo {
    registry::method(key, name).unwrap_or_else(|| panic!("{key}.{name} missing"))
}

#[test]
fn search_and_usage() {
    assert_eq!(method("search", "query").requires.tool, "search:query");
    assert!(matches!(
        method("search", "reindex").requires.isolation,
        rt::Isolation::I0
    ));
    assert_eq!(method("usage", "days").requires.tool, "usage:read");
    assert_eq!(method("usage", "budget").requires.tool, "usage:read");
    // 0 or unset means the default limit, so the field is optional.
    let q = pb::search::QueryRequest {
        text: "x".into(),
        thread: None,
        limit: None,
    };
    assert!(q.limit.is_none());
}

#[test]
fn history_and_backends() {
    for call in ["list", "read", "scan", "usage"] {
        assert_eq!(
            method("history", call).requires.tool,
            "history:read",
            "{call}"
        );
    }
    let complete = method("backends", "complete");
    assert_eq!(complete.requires.tool, "backends:complete");
    assert!(complete.requires.tokens);
    assert_eq!(method("backends", "list").requires.tool, "backends:read");
}

#[test]
fn history_full_text_is_for_trusted_callers_only() {
    // A folder-jailed (I1) caller must not read every folder's chats.
    for call in ["read", "scan"] {
        assert!(
            matches!(
                method("history", call).requires.isolation,
                rt::Isolation::I0
            ),
            "{call}"
        );
    }
}

#[test]
fn approval_rules_are_logged_and_only_trusted_callers_change_them() {
    assert!(matches!(
        method("approvals", "add_rule").requires.isolation,
        rt::Isolation::I0
    ));
    assert!(matches!(
        method("approvals", "remove_rule").requires.isolation,
        rt::Isolation::I0
    ));
    assert_eq!(
        method("approvals", "rules_for").requires.tool,
        "approvals:read"
    );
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
        assert_eq!(ev.service, "approvals");
        assert_eq!(ev.event, event);
        assert!(ev.log, "{kind}");
        assert!(
            matches!(ev.visibility, rt::Visibility::Replicated),
            "{kind}"
        );
        assert_eq!(ev.message, message);
    }
    let added = pb::approvals::RuleAddedEvent { rule: None };
    assert!(added.rule.is_none());
    let removed = pb::approvals::RuleRemovedEvent { id: "r1".into() };
    assert_eq!(removed.id, "r1");
}

#[test]
fn everyday_calls_are_open_to_isolated_callers() {
    for (key, call) in [
        ("search", "query"),
        ("history", "list"),
        ("history", "usage"),
        ("usage", "days"),
        ("usage", "budget"),
        ("backends", "list"),
        ("backends", "complete"),
        ("approvals", "list_rules"),
        ("approvals", "rules_for"),
        ("notices", "raise"),
        ("notices", "clear"),
        ("notices", "list"),
    ] {
        assert!(
            !matches!(method(key, call).requires.isolation, rt::Isolation::I0),
            "{key}.{call}"
        );
    }
}

#[test]
fn notices_calls() {
    assert_eq!(method("notices", "raise").requires.tool, "notices:raise");
    assert_eq!(method("notices", "clear").requires.tool, "notices:clear");
    assert_eq!(method("notices", "list").requires.tool, "notices:read");
    let l = pb::notices::ListRequest { limit: None };
    assert!(l.limit.is_none());
}

#[test]
fn types_and_errors() {
    let m = pb::backends::ModelInfo {
        id: "m".into(),
        name: "M".into(),
        description: String::new(),
        context: 1,
        max_output: 2,
        efforts: vec![],
        default_effort: None,
        images: true,
        default: true,
        hidden: false,
        price_input_per_mtok: None,
        price_output_per_mtok: None,
    };
    assert!(m.default);
    let r = pb::approvals::Rule {
        id: "r1".into(),
        tool: "Bash".into(),
        pattern: "git *".into(),
        decision: "allow".into(),
        folder: None,
        created_ms: 1,
        by: "h7://you/laptop/client/tui".into(),
    };
    assert_eq!(r.decision, "allow");
    for code in [
        "h7/search_failed",
        "h7/history_unknown_backend",
        "h7/history_not_found",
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
