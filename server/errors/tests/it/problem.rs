#![allow(clippy::expect_used, clippy::unwrap_used)]

//! `H7Error::to_problem` and the plain `Problem` (error codes spec 7.3 and
//! 9.4): class keys from the registry, `fix` from the error's fields, the
//! old name of a renamed code for the legacy fields.

use h7_errors::{
    Class, FROM_SERVER, Fixer, H7Error, Problem, RENAMED, Retry, Severity, Show, codes,
    current_code, legacy_code,
};

#[test]
fn a_problem_takes_its_class_keys_from_the_registry() {
    let e = H7Error::new(codes::WIRE_BUSY, "the link is busy").with_next("wait");
    let p = e.to_problem(FROM_SERVER);
    let spec = e.spec().unwrap();
    assert_eq!(p.code, "h7/wire_busy");
    assert_eq!(p.message, "the link is busy");
    assert_eq!(p.next, "wait");
    assert_eq!(
        (p.class, p.severity, p.fixer, p.retry, p.show),
        (spec.class, spec.severity, spec.fixer, spec.retry, spec.show)
    );
    assert_eq!(p.from, "server");
    assert_eq!(p.cause, None);
}

#[test]
fn fix_is_filled_from_the_fields() {
    let e = H7Error::new(codes::PLUGIN_FLOOD, "git asks for too much")
        .with_field("plugin", "git")
        .with_field("plugin", "git-sync");
    assert_eq!(
        e.fields().to_vec(),
        vec![("plugin".to_string(), "git-sync".to_string())]
    );
    let p = e.to_problem("plugin:git-sync");
    assert_eq!(
        p.fix.as_deref(),
        Some("look for a loop that calls without waiting; /plugin log git-sync shows it")
    );
    assert_eq!(p.from, "plugin:git-sync");
    // A code without a fix has none.
    let p = H7Error::new(codes::WIRE_BUSY, "busy").to_problem(FROM_SERVER);
    assert_eq!(p.fix, None);
}

#[test]
fn an_empty_next_takes_the_spec_one_and_the_cause_comes_along() {
    let e = H7Error::new(codes::PROBLEMS_UNKNOWN_CODE, "h7/nope is not a code")
        .with_cause("asked by a test");
    let p = e.to_problem(FROM_SERVER);
    assert_eq!(p.next, e.spec().unwrap().next);
    assert_eq!(p.cause.as_deref(), Some("asked by a test"));
    assert_eq!(p.class, Class::Input);
}

#[test]
fn an_unknown_code_is_a_bug_shown_by_its_title() {
    let p = Problem::new("h7/no_such_code_anywhere", "text", "", &[], FROM_SERVER);
    assert_eq!(p.code, "h7/no_such_code_anywhere");
    assert_eq!(
        (p.class, p.severity, p.fixer, p.retry, p.show),
        (
            Class::H7,
            Severity::Error,
            Fixer::H7,
            Retry::No,
            Show::Title
        )
    );
}

#[test]
fn a_renamed_code_keeps_its_old_name_for_the_legacy_fields() {
    let r = RENAMED
        .iter()
        .find(|r| r.old == "h7/conflict")
        .expect("h7/conflict is renamed");
    // Raised under its new name: the envelope has the new name, the old
    // fields the old one.
    let p = H7Error::new(r.new, "it changed").to_problem(FROM_SERVER);
    assert_eq!(p.code, r.new.as_str());
    assert_eq!(p.legacy_code(), "h7/conflict");
    // Raised under its old name (an older peer): the envelope still has
    // the new name.
    let p = Problem::new("h7/conflict", "it changed", "", &[], FROM_SERVER);
    assert_eq!(p.code, r.new.as_str());
    assert_eq!(current_code("h7/conflict"), r.new.as_str());
    // A code that was never renamed is sent as is.
    assert_eq!(legacy_code("h7/wire_busy"), "h7/wire_busy");
    assert_eq!(current_code("h7/wire_busy"), "h7/wire_busy");
    assert_eq!(current_code("git/no_repo"), "git/no_repo");
}

#[test]
fn every_renamed_code_sends_an_old_name_that_maps_back() {
    // The second namespace never left the server: its codes go as is.
    assert_eq!(legacy_code("h7/codec_bad_payload"), "h7/codec_bad_payload");
    for r in RENAMED.iter().filter(|r| r.old.starts_with("h7/")) {
        let old = legacy_code(r.new.as_str());
        assert!(
            RENAMED.iter().any(|o| o.old == old && o.new == r.new),
            "{} sends {old}",
            r.new
        );
        assert_eq!(current_code(old), r.new.as_str(), "{old}");
    }
}
