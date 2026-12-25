#![allow(clippy::expect_used, clippy::unwrap_used)]

use h7_errors::{BUILTIN, Code, ErrorSpec, Registry, RegistryError};

const A: ErrorSpec = ErrorSpec {
    code: Code::new("h7/test_a"),
    title: "A",
    next: "do a to {name}",
    doc: "",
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
        "h7/plugin_error",
        "h7/trace_setup",
        "h7/registry_invalid",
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
        doc: "",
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
