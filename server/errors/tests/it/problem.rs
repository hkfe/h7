#![allow(clippy::expect_used, clippy::unwrap_used)]

//! `H7Error::to_problem` and the plain `Problem` (error codes spec 7.3 and
//! 9.4): class keys from the registry, `fix` from the error's fields, the
//! old name of a renamed code for the legacy fields.

use h7_errors::{
    Caller, Class, FROM_SERVER, Fixer, H7Error, Problem, RENAMED, Retry, Severity, Show, codes,
    current_code, fixer_for, legacy_code,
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

/// A `caller_fault` code is fixed by whoever sent the request (error codes
/// spec 6.4): a plugin's author, H7 for a client, the person for a typed
/// command.
#[test]
fn a_caller_fault_code_takes_the_callers_fixer() {
    let bad = |caller| {
        H7Error::new(codes::BAD_ARGUMENT, "folder is a number")
            .to_problem(FROM_SERVER)
            .with_caller(caller)
            .fixer
    };
    assert_eq!(bad(Caller::Plugin("git")), Fixer::Author);
    assert_eq!(bad(Caller::Client), Fixer::H7);
    assert_eq!(bad(Caller::Person), Fixer::Person);
    // Nobody to name: `author` with no plugin is H7's.
    assert_eq!(bad(Caller::Nobody), Fixer::H7);
}

/// A code without `caller_fault` keeps its fixer, whoever called.
#[test]
fn other_codes_keep_their_fixer_whoever_calls() {
    for code in [codes::CONSENT_NEEDED, codes::GIT_NOT_REPO] {
        for caller in [Caller::Plugin("git"), Caller::Client, Caller::Person] {
            let p = H7Error::new(code, "no").to_problem(FROM_SERVER);
            assert_eq!(p.with_caller(caller).fixer, Fixer::Person, "{code}");
        }
    }
}

/// `author` needs a plugin: as the caller, or as `from`.
#[test]
fn author_without_a_plugin_is_h7() {
    let flood = |from: &str, caller| {
        H7Error::new(codes::PLUGIN_FLOOD, "too much")
            .to_problem(from)
            .with_caller(caller)
            .fixer
    };
    assert_eq!(flood("plugin:git", Caller::Client), Fixer::Author);
    assert_eq!(flood(FROM_SERVER, Caller::Plugin("git")), Fixer::Author);
    assert_eq!(flood(FROM_SERVER, Caller::Client), Fixer::H7);
    assert_eq!(
        fixer_for("git/no_repo", Fixer::Author, Caller::Nobody, "plugin:git"),
        Fixer::Author
    );
}

/// `show = "title"` sends the title as the message and keeps the raise
/// site's text and cause back for server.log (error codes spec 6.6).
#[test]
fn a_title_code_shows_its_title_only() {
    let p = H7Error::new(codes::INTERNAL, "the map at 0x7f00 is empty")
        .with_cause("secret detail")
        .to_problem(FROM_SERVER);
    let spec = p.spec().unwrap();
    assert_eq!(spec.show, Show::Title);
    let kept = p.withheld().unwrap();
    assert!(kept.contains("the map at 0x7f00 is empty"), "{kept}");
    assert!(kept.contains("secret detail"), "{kept}");
    let shown = p.shown();
    assert_eq!(shown.message, spec.title);
    assert_eq!(shown.cause, None);
    assert!(!shown.log_only());
}

/// `show = "log"` never goes as a notice; a reply carries its title.
#[test]
fn a_log_code_is_for_the_log() {
    let p = H7Error::new(codes::GATEWAY_CLIENT_GONE, "client/x left").to_problem(FROM_SERVER);
    assert!(p.log_only());
    assert!(p.withheld().is_some());
    let title = p.spec().unwrap().title;
    assert_eq!(p.shown().message, title);
}

/// `show = "message"` leaves the text alone, and so does a plugin's own
/// code, whose title H7 does not know.
#[test]
fn a_message_code_and_a_plugin_code_show_as_raised() {
    let p = H7Error::new(codes::WIRE_BUSY, "the link is busy").to_problem(FROM_SERVER);
    assert_eq!(p.withheld(), None);
    assert_eq!(p.shown().message, "the link is busy");
    let p = Problem::new(
        "git/no_repo",
        "/tmp is not a repository",
        "",
        &[],
        "plugin:git",
    );
    assert_eq!(p.withheld(), None);
    assert_eq!(p.shown().message, "/tmp is not a repository");
    // An h7/ code nobody declares is a bug: h7/internal's title.
    let p = Problem::new("h7/no_such_code_anywhere", "raw text", "", &[], FROM_SERVER);
    let internal = h7_errors::global().get(codes::INTERNAL).unwrap().title;
    assert_eq!(p.shown().message, internal);
}
