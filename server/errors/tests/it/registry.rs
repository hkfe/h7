#![allow(clippy::expect_used, clippy::unwrap_used)]

use h7_errors::{
    BUILTIN, Class, Code, Coded, ErrorSpec, Fixer, REGISTRY_INVALID, Registry, RegistryError,
    Retry, Severity, Show,
};

/// A spec for tests: every key at its plainest.
const BASE: ErrorSpec = ErrorSpec {
    code: Code::new("h7/test_base"),
    area: "test",
    title: "",
    message: "",
    next: "",
    fix: "",
    doc: "",
    class: Class::State,
    severity: Severity::Error,
    fixer: Fixer::Person,
    retry: Retry::No,
    show: Show::Message,
    caller_fault: false,
    link: None,
    once: &[],
    fields: &[],
    since: "0.6.0",
    deprecated: None,
    replaces: &[],
};

const A: ErrorSpec = ErrorSpec {
    code: Code::new("h7/test_a"),
    title: "A",
    next: "do a to {name}",
    ..BASE
};

#[test]
fn the_builtin_list_has_no_duplicates() {
    let reg = Registry::from_parts(&[BUILTIN]).unwrap();
    assert_eq!(reg.len(), BUILTIN.len());
    assert_eq!(Registry::builtin().len(), BUILTIN.len());
}

#[test]
fn every_builtin_spec_is_complete() {
    for spec in BUILTIN {
        assert!(!spec.title.is_empty(), "{}", spec.code);
        assert!(!spec.next.is_empty(), "{}", spec.code);
        assert!(!spec.doc.is_empty(), "{}", spec.code);
        // Every code is a valid code and renders in the one form.
        assert!(Code::parse(spec.code.as_str()).is_ok(), "{}", spec.code);
        let shown = spec.error("it failed", &[]).render();
        let head = format!("it failed: {}\n  next:   ", spec.code);
        assert!(shown.starts_with(&head), "{shown}");
    }
}

#[test]
fn the_codes_this_plan_uses_are_builtin() {
    let reg = Registry::builtin();
    for code in [
        "h7/internal",
        "h7/config_invalid",
        "h7/isolation_looser",
        "h7/isolation_above_max",
        "h7/isolation_unavailable",
        "h7/isolation_fell_back",
        "h7/plugin_error",
        "h7/trace_setup",
        "h7/registry_invalid",
    ] {
        assert!(reg.by_text(code).is_some(), "{code}");
    }
}

/// The service runtime's own codes, the `core` area of the schema
/// (`errors/core.toml`).
#[test]
fn the_service_runtime_codes_are_builtin() {
    let reg = Registry::builtin();
    for code in [
        "h7/bad_argument",
        "h7/bad_request",
        "h7/busy",
        "h7/denied",
        "h7/internal",
        "h7/unknown_method",
    ] {
        assert_eq!(reg.by_text(code).map(|s| s.area), Some("core"), "{code}");
    }
}

#[test]
fn the_service_host_codes_are_builtin() {
    let reg = Registry::builtin();
    for code in [
        "h7/svc_call_failed",
        "h7/svc_call_timeout",
        "h7/svc_log_too_long",
        "h7/svc_no_outbound",
        "h7/svc_busy",
    ] {
        assert!(reg.by_text(code).is_some(), "{code}");
    }
}

/// Plugin API v2's Net codes, which 0.5's Net request table still gets.
#[test]
fn the_plugin_net_codes_are_builtin() {
    let reg = Registry::builtin();
    for code in [
        "h7/net_host_denied",
        "h7/net_timeout",
        "h7/net_too_large",
        "h7/perm_denied",
        "h7/json",
    ] {
        assert!(reg.by_text(code).is_some(), "{code}");
    }
}

#[test]
fn duplicates_across_parts_are_refused() {
    static ONE: &[ErrorSpec] = &[A];
    static TWO: &[ErrorSpec] = &[A];
    let err = Registry::from_parts(&[ONE, TWO]).unwrap_err();
    assert_eq!(err, RegistryError::Duplicate(A.code));
}

#[test]
fn generated_parts_join_the_builtin_ones() {
    static GENERATED: &[ErrorSpec] = &[A];
    let reg = Registry::from_parts(&[BUILTIN, GENERATED]).unwrap();
    assert_eq!(reg.len(), BUILTIN.len() + 1);
    assert_eq!(reg.get(A.code), Some(&A));
    assert!(reg.iter().any(|s| s.code == A.code));
}

#[test]
fn next_steps_fill_their_holes() {
    assert_eq!(A.next_with(&[("name", "manager")]), "do a to manager");
}

#[test]
fn filled_values_are_not_filled_again() {
    const B: ErrorSpec = ErrorSpec {
        code: Code::new("h7/test_b"),
        title: "B",
        next: "{a} then {b}, {unknown} stays",
        ..BASE
    };
    assert_eq!(
        B.next_with(&[("a", "{b}"), ("b", "x")]),
        "{b} then x, {unknown} stays"
    );
}

#[test]
fn the_plugin_spec_builds_the_spec_example() {
    let reg = Registry::builtin();
    let spec = reg.by_text("h7/plugin_error").unwrap();
    let e = spec
        .error("manager stopped", &[("name", "manager")])
        .with_cause("src/profile.luau:38 floor() got nil (Costs.Calls missing)");
    assert_eq!(
        e.render(),
        "manager stopped: h7/plugin_error\n  cause:  src/profile.luau:38 floor() got nil (Costs.Calls missing)\n  next:   it restarts in 30 s, or /plugin reload manager · /plugin log manager"
    );
}

#[test]
fn a_spec_with_no_next_step_renders_no_next_line() {
    const C: ErrorSpec = ErrorSpec {
        code: Code::new("h7/test_c"),
        title: "C",
        ..BASE
    };
    let e = C.error("c failed", &[("name", "x")]);
    assert_eq!(e.next_step(), None);
    assert!(!e.render().contains("next:"), "{}", e.render());
}

#[test]
fn next_with_edge_cases() {
    let spec = |next: &'static str| ErrorSpec {
        code: Code::new("h7/test_e"),
        title: "E",
        next,
        ..BASE
    };
    let args = [("name", "m")];
    assert_eq!(spec("open {name").next_with(&args), "open {name");
    assert_eq!(spec("{{name}").next_with(&args), "{m");
    assert_eq!(spec("{name} and {name}").next_with(&args), "m and m");
    assert_eq!(spec("a · {name} · b").next_with(&args), "a · m · b");
    assert_eq!(spec("{a{name}}").next_with(&args), "{am}");
    assert_eq!(spec("").next_with(&args), "");
}

#[test]
fn registry_errors_carry_their_codes() {
    assert_eq!(
        RegistryError::Duplicate(Code::new("h7/test_a")).code(),
        REGISTRY_INVALID
    );
    assert_eq!(RegistryError::AlreadyInstalled.code(), "h7/internal");
}

#[test]
fn an_empty_registry_is_empty() {
    let reg = Registry::default();
    assert!(reg.is_empty());
    assert_eq!(reg.len(), 0);
    assert!(!Registry::builtin().is_empty());
}

#[test]
fn iter_lists_specs_in_code_order() {
    let codes: Vec<&str> = Registry::builtin()
        .iter()
        .map(|s| s.code.as_str())
        .collect();
    let mut sorted = codes.clone();
    sorted.sort_unstable();
    assert_eq!(codes, sorted);
    assert_eq!(codes.len(), BUILTIN.len());
}
