//! The Warden errors as `h7_errors::Coded`: every code is valid and listed
//! in `CODES`, messages carry no code, and every error has a next step.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::BTreeSet;

use h7_errors::{Code, Coded};
use h7_warden::{CODES, JailError, Refusal, VaultError};

#[test]
fn every_refusal_code_is_valid_and_listed() {
    for text in Refusal::CODES {
        assert!(Code::parse(text).is_ok(), "{text}");
        assert!(CODES.contains(&text));
    }
    let r = Refusal::GrantInvalid("bad signature".into());
    assert_eq!(Coded::code(&r).as_str(), "h7/grant_invalid");
    assert_eq!(Coded::next_step(&r).as_deref(), Some(r.next_step()));
    assert_eq!(
        r.to_string(),
        "the grant is not valid: bad signature",
        "no nested code"
    );
}

/// One value of every jail and vault variant.
fn jail_and_vault() -> Vec<Box<dyn Coded>> {
    vec![
        Box::new(JailError::Root("x".into())),
        Box::new(JailError::Outside("x".into())),
        Box::new(JailError::BadPath("x".into())),
        Box::new(VaultError::BadName("x".into())),
        Box::new(VaultError::BadEnvKey("x".into())),
        Box::new(VaultError::Missing("x".into())),
        Box::new(VaultError::Io("x".into())),
        Box::new(VaultError::Parse("x".into())),
        Box::new(VaultError::TooOpen("x".into())),
    ]
}

#[test]
fn every_jail_and_vault_error_is_coded_and_listed() {
    let mut used: BTreeSet<&str> = Refusal::CODES.into_iter().collect();
    for e in jail_and_vault() {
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
        used.insert(code.as_str());
    }
    let listed: BTreeSet<&str> = CODES.iter().copied().collect();
    assert_eq!(listed.len(), CODES.len(), "CODES has a duplicate");
    assert_eq!(used, listed, "CODES and the enums' codes differ");
}

#[test]
fn the_trait_hands_on_the_inherent_code_and_next_step() {
    let e = JailError::Outside("x".into());
    assert_eq!(Coded::code(&e).as_str(), e.code());
    assert_eq!(e.code(), "h7/path_outside_workspace");
    assert_eq!(Coded::next_step(&e).as_deref(), Some(e.next_step()));
    let e = VaultError::TooOpen("x".into());
    assert_eq!(Coded::code(&e).as_str(), e.code());
    assert_eq!(e.code(), "h7/vault_too_open");
    assert_eq!(Coded::next_step(&e).as_deref(), Some(e.next_step()));
}
