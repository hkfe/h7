#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::Path;
use std::sync::Arc;

use bytes::Bytes;
use h7_identity::{
    KeyKind, Keypair, Keyring, Level, Limits, Tools, TrustedIssuers, WorkspaceScope, grant_ref,
    mint,
};
use h7_kernel::{Address, Grant};
use h7_warden::{
    MemoryBudgets, NullAudit, Origin, PathAccess, Refusal, SecretName, SecretSink, SecretValue,
    StaticWorkspaces, Taint, Vault, Warden, WardenConfig,
};

const NOW_MS: u64 = 1_800_000_000_000;

struct Env {
    dir: tempfile::TempDir,
    warden: Warden,
    issuer: Keypair,
}

fn env() -> Env {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("proj/src")).unwrap();
    std::fs::write(dir.path().join("proj/src/a.rs"), "x").unwrap();
    std::fs::write(dir.path().join("outside.txt"), "x").unwrap();
    std::fs::create_dir_all(dir.path().join("home")).unwrap();
    let issuer = Keypair::from_seed(KeyKind::Node, &[3; 32]);
    let mut issuers = TrustedIssuers::new();
    issuers.trust(issuer.public());
    let mut book = StaticWorkspaces::new();
    book.insert(
        "ws://you/laptop/proj".parse().unwrap(),
        dir.path().join("proj"),
    );
    let warden = Warden::new(
        issuers,
        Keyring::open(&dir.path().join("home")).unwrap(),
        Arc::new(book),
        Arc::new(MemoryBudgets::new()),
        Arc::new(NullAudit),
        WardenConfig::default(),
    );
    Env {
        dir,
        warden,
        issuer,
    }
}

fn limits(level: Level, read_only: bool, expires_at: u64) -> Limits {
    Limits {
        owner: "you".into(),
        tools: Tools::only(["files:read"]),
        workspace: Some(WorkspaceScope::new("ws://you/laptop/proj", "", read_only).unwrap()),
        token_budget: None,
        wall_budget_ms: None,
        concurrency: None,
        isolation: level,
        expires_at,
    }
}

fn token(e: &Env, l: &Limits) -> Bytes {
    Bytes::from(mint(&e.issuer, l).unwrap().into_bytes())
}

fn addr(s: &str) -> Address {
    s.parse().unwrap()
}

#[test]
fn caller_verifies_a_token_then_knows_its_reference() {
    let e = env();
    let t = token(&e, &limits(Level::I1, false, NOW_MS / 1000 + 600));
    let from = addr("h7://you/laptop/thread/1");
    let to = addr("h7://you/laptop/svc/files");
    let g = e
        .warden
        .caller(Origin::Local, &from, &to, &Grant::Token(t.clone()), NOW_MS)
        .unwrap();
    assert!(g.effective.tools.allows("files:read"));
    let again = e
        .warden
        .caller(
            Origin::Local,
            &from,
            &to,
            &Grant::Ref(grant_ref(&t)),
            NOW_MS,
        )
        .unwrap();
    assert_eq!(again.effective, g.effective);
}

#[test]
fn unknown_reference_missing_grant_expiry_and_owner_are_refused() {
    let e = env();
    let from = addr("h7://you/laptop/thread/1");
    let to = addr("h7://you/laptop/svc/files");
    assert_eq!(
        e.warden
            .caller(Origin::Local, &from, &to, &Grant::Ref(42), NOW_MS)
            .unwrap_err(),
        Refusal::GrantUnknownRef
    );
    assert_eq!(
        e.warden
            .caller(Origin::Local, &from, &to, &Grant::None, NOW_MS)
            .unwrap_err(),
        Refusal::GrantMissing
    );
    let t = token(&e, &limits(Level::I1, false, NOW_MS / 1000 + 10));
    assert!(
        e.warden
            .caller(Origin::Local, &from, &to, &Grant::Token(t.clone()), NOW_MS)
            .is_ok()
    );
    let late = e
        .warden
        .caller(
            Origin::Local,
            &from,
            &to,
            &Grant::Token(t.clone()),
            NOW_MS + 60_000,
        )
        .unwrap_err();
    assert_eq!(late, Refusal::GrantExpired);
    let other = addr("h7://someone/laptop/svc/files");
    assert!(matches!(
        e.warden
            .caller(Origin::Local, &from, &other, &Grant::Token(t), NOW_MS)
            .unwrap_err(),
        Refusal::GrantOwnerMismatch(_)
    ));
}

#[test]
fn runs_as_follows_the_0_6_rules() {
    let e = env();
    let check = |level: Level| {
        let t = token(&e, &limits(level, false, NOW_MS / 1000 + 600));
        let g = e
            .warden
            .caller(
                Origin::Local,
                &addr("h7://you/laptop/thread/1"),
                &addr("h7://you/laptop/svc/files"),
                &Grant::Token(t),
                NOW_MS,
            )
            .unwrap();
        Warden::runs_as(&g)
    };
    assert_eq!(check(Level::I0).unwrap(), Level::I0);
    assert_eq!(check(Level::I1).unwrap(), Level::I1);
    assert_eq!(check(Level::I2).unwrap(), Level::I1);
    assert!(matches!(
        check(Level::I3).unwrap_err(),
        Refusal::IsolationUnavailable(_)
    ));
}

#[test]
fn resolve_paths_jails_at_i1_and_marks_outside_at_i0() {
    let e = env();
    let grant = |level: Level, ro: bool| {
        let t = token(&e, &limits(level, ro, NOW_MS / 1000 + 600));
        e.warden
            .caller(
                Origin::Local,
                &addr("h7://you/laptop/thread/1"),
                &addr("h7://you/laptop/svc/files"),
                &Grant::Token(t),
                NOW_MS,
            )
            .unwrap()
    };
    let outside = e.dir.path().join("outside.txt");
    let i1 = grant(Level::I1, false);
    let (paths, taint) = e
        .warden
        .resolve_paths(&i1, &[PathAccess::read("src/a.rs")])
        .unwrap();
    assert!(paths[0].is_absolute() && paths[0].ends_with(Path::new("src").join("a.rs")));
    assert_eq!(taint, Taint::NONE);
    assert!(matches!(
        e.warden
            .resolve_paths(&i1, &[PathAccess::read(&outside)])
            .unwrap_err(),
        Refusal::PathOutsideWorkspace(_)
    ));
    assert!(matches!(
        e.warden
            .resolve_paths(&i1, &[PathAccess::read("../outside.txt")])
            .unwrap_err(),
        Refusal::PathOutsideWorkspace(_)
    ));
    let ro = grant(Level::I1, true);
    assert!(matches!(
        e.warden
            .resolve_paths(&ro, &[PathAccess::write("src/a.rs")])
            .unwrap_err(),
        Refusal::ReadOnly(_)
    ));
    let i0 = grant(Level::I0, false);
    let (paths, taint) = e
        .warden
        .resolve_paths(&i0, &[PathAccess::read(&outside)])
        .unwrap();
    assert_eq!(paths[0], outside);
    assert!(taint.contains(Taint::OUTSIDE_WORKSPACE));
    let (none, taint) = e.warden.resolve_paths(&i1, &[]).unwrap();
    assert!(none.is_empty());
    assert_eq!(taint, Taint::NONE);
}

struct Collect(Vec<(String, String)>);
impl SecretSink for Collect {
    fn put_secret(&mut self, key: &str, value: &str) {
        self.0.push((key.to_owned(), value.to_owned()));
    }
}

#[test]
fn a_vault_written_with_to_toml_loads_back() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("secrets.toml");
    let mut vault = Vault::new();
    let (odd, plain) = (
        SecretName::new("API.KEY").unwrap(),
        SecretName::new("OTHER").unwrap(),
    );
    vault.insert(
        odd.clone(),
        SecretValue::new("a\"b\\c\nd\u{1}e\u{7f}f\tg\rh".into()),
    );
    vault.insert(plain.clone(), SecretValue::new("fake-value".into()));
    std::fs::write(&path, vault.to_toml().as_bytes()).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
    }
    let back = Vault::load(&path).unwrap();
    assert_eq!(
        back.names().cloned().collect::<Vec<_>>(),
        [odd.clone(), plain.clone()]
    );
    let mut sink = Collect(Vec::new());
    back.inject(&[("A", &odd), ("B", &plain)], &mut sink)
        .unwrap();
    assert_eq!(
        sink.0,
        [
            ("A".to_owned(), "a\"b\\c\nd\u{1}e\u{7f}f\tg\rh".to_owned()),
            ("B".to_owned(), "fake-value".to_owned())
        ]
    );
}

#[test]
fn an_empty_vault_writes_an_empty_table() {
    assert_eq!(Vault::new().to_toml().as_str(), "[secrets]\n");
}
