#![allow(clippy::unwrap_used, clippy::expect_used)]

use h7_services_api::{pb, registry, rt};

fn method(key: &str, name: &str) -> &'static rt::MethodInfo {
    registry::method(key, name).unwrap_or_else(|| panic!("{key}.{name} missing"))
}

#[test]
fn search_and_usage() {
    assert_eq!(method("search", "query").requires.tool, "search:query");
    assert!(matches!(method("search", "reindex").requires.isolation, rt::Isolation::I0));
    assert_eq!(method("usage", "days").requires.tool, "usage:read");
    assert_eq!(method("usage", "budget").requires.tool, "usage:read");
}

#[test]
fn history_and_backends() {
    for call in ["list", "read", "scan", "usage"] {
        assert_eq!(method("history", call).requires.tool, "history:read", "{call}");
    }
    let complete = method("backends", "complete");
    assert_eq!(complete.requires.tool, "backends:complete");
    assert!(complete.requires.tokens);
    assert_eq!(method("backends", "list").requires.tool, "backends:read");
}

#[test]
fn approval_rules_are_logged_and_only_trusted_callers_change_them() {
    assert!(matches!(method("approvals", "add_rule").requires.isolation, rt::Isolation::I0));
    assert!(matches!(method("approvals", "remove_rule").requires.isolation, rt::Isolation::I0));
    assert_eq!(method("approvals", "rules_for").requires.tool, "approvals:read");
    assert!(registry::event_by_log_kind("approvals.rule_added").is_some());
    assert!(registry::event_by_log_kind("approvals.rule_removed").is_some());
}

#[test]
fn notices_calls() {
    assert_eq!(method("notices", "raise").requires.tool, "notices:raise");
    assert_eq!(method("notices", "clear").requires.tool, "notices:clear");
    assert_eq!(method("notices", "list").requires.tool, "notices:read");
}

#[test]
fn types_and_errors() {
    let m = pb::backends::ModelInfo { id: "m".into(), name: "M".into(), description: String::new(), context: 1, max_output: 2, efforts: vec![], default_effort: None, images: true, default: true, hidden: false, price_input_per_mtok: None, price_output_per_mtok: None };
    assert!(m.default);
    let r = pb::approvals::Rule { id: "r1".into(), tool: "Bash".into(), pattern: "git *".into(), decision: "allow".into(), folder: None, created_ms: 1, by: "h7://you/laptop/client/tui".into() };
    assert_eq!(r.decision, "allow");
    for code in ["h7/search_failed", "h7/history_not_found", "h7/usage_failed", "h7/backends_unknown", "h7/approvals_bad_rule", "h7/notices_bad_notice"] {
        assert!(registry::error(code).is_some(), "{code}");
    }
}
