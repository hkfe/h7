//! The identity errors as `h7_errors::Coded`: every code is valid and
//! listed in `CODES`, messages carry no code, and every error has a next
//! step.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::BTreeSet;

use h7_errors::{Code, Coded, H7Error, Registry};
use h7_identity::{CODES, GrantError, IdentityError, LimitsError};

fn samples() -> Vec<Box<dyn Coded>> {
    vec![
        Box::new(IdentityError::BadPublicKey),
        Box::new(IdentityError::PetnameTaken("x".into())),
        Box::new(LimitsError::NoOwner),
        Box::new(LimitsError::OwnerMismatch("ws://you/laptop/h7".into())),
        Box::new(GrantError::Widens),
        Box::new(GrantError::UnknownVersion("2".into())),
        Box::new(GrantError::BadLimits(LimitsError::NoOwner)),
    ]
}

/// One value of every variant of the three enums.
fn every_variant() -> Vec<Box<dyn Coded>> {
    vec![
        Box::new(IdentityError::Io {
            path: "x".into(),
            source: std::io::Error::other("boom"),
        }),
        Box::new(IdentityError::BadKeyFile { path: "x".into() }),
        Box::new(IdentityError::BadName("x".into())),
        Box::new(IdentityError::BadPublicKey),
        Box::new(IdentityError::BadSignature),
        Box::new(IdentityError::Encode),
        Box::new(IdentityError::Rng("x".into())),
        Box::new(IdentityError::BadKeyring {
            path: "x".into(),
            reason: "y".into(),
        }),
        Box::new(IdentityError::PetnameTaken("x".into())),
        Box::new(IdentityError::KeyKindChanged("x".into())),
        Box::new(LimitsError::BadHandle("x".into())),
        Box::new(LimitsError::BadSubdir("x".into())),
        Box::new(LimitsError::BadTool("x".into())),
        Box::new(LimitsError::NoOwner),
        Box::new(LimitsError::BadOwner("x".into())),
        Box::new(LimitsError::OwnerMismatch("ws://you/laptop/h7".into())),
        Box::new(LimitsError::TooLarge("token_budget")),
        Box::new(GrantError::Invalid("x".into())),
        Box::new(GrantError::UnknownVersion("2".into())),
        Box::new(GrantError::Untrusted),
        Box::new(GrantError::Expired),
        Box::new(GrantError::Widens),
        Box::new(GrantError::OwnerChanged),
        Box::new(GrantError::BadLimits(LimitsError::NoOwner)),
        Box::new(GrantError::TooLarge),
    ]
}

fn check(e: &dyn Coded) {
    let code = e.code();
    assert!(Code::parse(code.as_str()).is_ok());
    assert!(
        CODES.contains(&code.as_str()),
        "{} not in CODES",
        code.as_str()
    );
    assert!(
        !e.to_string().contains("h7/"),
        "message carries no code: {e}"
    );
    assert!(e.next_step().is_some_and(|n| !n.is_empty()));
}

#[test]
fn every_code_is_valid_listed_and_kept_out_of_the_message() {
    for e in samples() {
        check(e.as_ref());
    }
}

#[test]
fn every_variant_is_coded_and_codes_lists_exactly_their_codes() {
    let mut used = BTreeSet::new();
    for e in every_variant() {
        check(e.as_ref());
        used.insert(e.code().as_str());
    }
    let listed: BTreeSet<&str> = CODES.iter().copied().collect();
    assert_eq!(listed.len(), CODES.len(), "CODES has a duplicate");
    assert_eq!(used, listed, "CODES and the enums' codes differ");
}

#[test]
fn the_trait_hands_on_the_inherent_code_and_next_step() {
    let e = IdentityError::BadSignature;
    assert_eq!(Coded::code(&e).as_str(), e.code());
    assert_eq!(Coded::next_step(&e).as_deref(), Some(e.next_step()));
    let e = LimitsError::NoOwner;
    assert_eq!(Coded::code(&e).as_str(), e.code());
    assert_eq!(Coded::next_step(&e).as_deref(), Some(e.next_step()));
    let e = GrantError::Expired;
    assert_eq!(Coded::code(&e).as_str(), e.code());
    assert_eq!(Coded::next_step(&e).as_deref(), Some(e.next_step()));
}

#[test]
fn a_nested_limits_error_keeps_its_own_code() {
    let e = GrantError::BadLimits(LimitsError::NoOwner);
    assert_eq!(Coded::code(&e).as_str(), "h7/grant_no_owner");
    assert_eq!(e.next_step(), LimitsError::NoOwner.next_step());
    let h7: H7Error = e.into();
    assert!(h7.render().contains("h7/grant_no_owner"));
}

#[test]
fn a_nested_limits_error_is_shown_once() {
    let h7: H7Error = GrantError::BadLimits(LimitsError::NoOwner).into();
    let shown = h7.render();
    assert_eq!(
        shown.matches("a grant needs an owner").count(),
        1,
        "{shown}"
    );
}

#[test]
fn an_io_error_is_shown_once() {
    let e = IdentityError::Io {
        path: "keys".into(),
        source: std::io::Error::other("disk on fire"),
    };
    let h7: H7Error = e.into();
    let shown = h7.render();
    assert_eq!(shown.matches("disk on fire").count(), 1, "{shown}");
    assert!(shown.contains("keys"), "{shown}");
}

/// Spec 10.2, one registry: the next step an `H7Error` shows is the one
/// `h7 explain` and the docs show for the same code.
#[test]
fn every_next_step_is_the_registry_s_word_for_word() {
    let registry = Registry::builtin();
    for e in every_variant() {
        let code = e.code();
        let spec = registry
            .get(code)
            .unwrap_or_else(|| panic!("{} is not in the registry", code.as_str()));
        assert_eq!(
            e.next_step().as_deref(),
            Some(spec.next),
            "{}: the enum and the registry disagree",
            code.as_str()
        );
    }
}

#[test]
fn every_listed_code_is_in_the_registry() {
    let registry = Registry::builtin();
    for &text in CODES {
        let code = Code::parse(text).unwrap();
        assert!(registry.get(code).is_some(), "{text} is not registered");
    }
}
