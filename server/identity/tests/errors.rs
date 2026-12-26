//! Error codes: each `IdentityError` and `LimitsError` reachable on
//! core-0.6, triggered through the public API, returns its `h7/...` code
//! from `code()`, keeps it out of the message, and shows no raw control
//! characters. Which inputs are refused is
//! tested where the rule lives (`keystore.rs`, `keys.rs`, `limits.rs`).
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::Path;

use h7_identity::{
    IdentityError, KeyKind, KeyStore, Keypair, Level, Limits, LimitsError, PublicKey, Tools,
    WorkspaceScope,
};

#[derive(Debug)]
enum Got {
    Identity(IdentityError),
    Limits(LimitsError),
}

impl std::fmt::Display for Got {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Got::Identity(e) => e.fmt(f),
            Got::Limits(e) => e.fmt(f),
        }
    }
}

impl Got {
    fn code(&self) -> &'static str {
        match self {
            Got::Identity(e) => e.code(),
            Got::Limits(e) => e.code(),
        }
    }
}

const HANDLE: &str = "ws://you/laptop/h7";

fn limits() -> Limits {
    Limits {
        owner: "you".into(),
        tools: Tools::All,
        workspace: Some(WorkspaceScope::new(HANDLE, "", false).unwrap()),
        token_budget: None,
        wall_budget_ms: None,
        concurrency: None,
        isolation: Level::I1,
        expires_at: 1,
    }
}

fn refused(change: impl FnOnce(&mut Limits)) -> Got {
    let mut l = limits();
    change(&mut l);
    Got::Limits(l.validate().unwrap_err())
}

fn key() -> Keypair {
    Keypair::from_seed(KeyKind::Node, &[1; 32])
}

#[test]
fn errors_carry_their_codes() {
    type Trigger = fn(&Path) -> Got;
    type Is = fn(&Got) -> bool;
    #[rustfmt::skip]
    let rows: &[(&str, Trigger, Is, &str)] = &[
        ("saving under a home that is a file", |dir| {
            let home = dir.join("home-is-a-file");
            std::fs::write(&home, b"x").unwrap();
            Got::Identity(KeyStore::open(&home).save(&key(), "laptop").unwrap_err())
        }, |g| matches!(g, Got::Identity(IdentityError::Io { .. })), "h7/identity_io"),
        ("loading a key file that is a folder", |dir| {
            let store = KeyStore::open(dir);
            std::fs::create_dir_all(store.path(KeyKind::Node, "laptop").unwrap()).unwrap();
            Got::Identity(store.load(KeyKind::Node, "laptop").unwrap_err())
        }, |g| matches!(g, Got::Identity(IdentityError::Io { .. })), "h7/identity_io"),
        ("saving under a name with escape codes", |dir| {
            Got::Identity(KeyStore::open(dir).save(&key(), "a\u{1b}[31m\n").unwrap_err())
        }, |g| matches!(g, Got::Identity(IdentityError::BadName(_))), "h7/identity_bad_name"),
        ("hex one byte short", |_| {
            Got::Identity(PublicKey::from_hex(&key().public().to_hex()[..62]).unwrap_err())
        }, |g| matches!(g, Got::Identity(IdentityError::BadPublicKey)), "h7/identity_bad_public_key"),
        ("truncated SPKI DER", |_| {
            let der = key().public().spki_der().unwrap();
            Got::Identity(PublicKey::from_spki_der(&der[..der.len() - 1]).unwrap_err())
        }, |g| matches!(g, Got::Identity(IdentityError::BadPublicKey)), "h7/identity_bad_public_key"),
        ("an empty signature", |_| {
            Got::Identity(key().public().verify(b"hello", &[]).unwrap_err())
        }, |g| matches!(g, Got::Identity(IdentityError::BadSignature)), "h7/identity_bad_signature"),
        ("a handle with another scheme", |_| {
            Got::Limits(WorkspaceScope::new("file:///etc", "", false).unwrap_err())
        }, |g| matches!(g, Got::Limits(LimitsError::BadHandle(_))), "h7/bad_workspace_handle"),
        ("a folder name with a newline", |_| {
            Got::Limits(WorkspaceScope::new(HANDLE, "a\nb", false).unwrap_err())
        }, |g| matches!(g, Got::Limits(LimitsError::BadSubdir(_))), "h7/bad_workspace_subdir"),
        ("a tool with a NUL", |_| refused(|l| l.tools = Tools::only(["Re\0ad"])),
            |g| matches!(g, Got::Limits(LimitsError::BadTool(_))), "h7/bad_tool_name"),
        ("no owner", |_| refused(|l| l.owner.clear()),
            |g| matches!(g, Got::Limits(LimitsError::NoOwner)), "h7/grant_no_owner"),
        ("a non-ASCII owner", |_| refused(|l| l.owner = "\u{fc}".into()),
            |g| matches!(g, Got::Limits(LimitsError::BadOwner(_))), "h7/grant_bad_owner"),
        ("a workspace of another owner", |_| refused(|l| l.owner = "mallory".into()),
            |g| matches!(g, Got::Limits(LimitsError::OwnerMismatch(_))), "h7/grant_owner_mismatch"),
        ("a wall budget over i64::MAX", |_| refused(|l| l.wall_budget_ms = Some(u64::MAX)),
            |g| matches!(g, Got::Limits(LimitsError::TooLarge(_))), "h7/grant_value_too_large"),
    ];
    for (how, trigger, is, code) in rows {
        let dir = tempfile::tempdir().unwrap();
        let got = trigger(dir.path());
        assert!(is(&got), "{how}: {got:?}");
        let msg = got.to_string();
        assert_eq!(got.code(), *code, "{how}: {msg}");
        assert!(!msg.contains("h7/"), "{how}: {msg}");
        assert!(!msg.chars().any(char::is_control), "{how}: {msg:?}");
    }
}
