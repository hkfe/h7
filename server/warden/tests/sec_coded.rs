#![allow(clippy::unwrap_used, clippy::expect_used)]
//! Security track, item warden-replay-coded, part A: every refusal and
//! error path h7-warden has today is driven with real calls, and each one
//! must map to a stable code (`^h7/[a-z_]+$`, unique, listed) with a next
//! step, and must escape control characters and ANSI codes in text that
//! came from a peer or an agent.
//!
//! `VaultError` still carries its code as the message prefix and
//! `JailError` carries none; Plan 4 Task 13 moves both to `code()`. The
//! `vault_code` and `jail_code` helpers below are the only places to
//! change when that lands.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::process::Command;
use std::sync::Arc;

use h7_warden::{
    BudgetCaps, BudgetKey, BudgetLevel, Budgets, Charge, Jail, JailError, MAX_VAULT_BYTES,
    MemoryBudgets, Refusal, SecretName, SecretValue, SenderCache, Vault, VaultError,
};

/// Text a hostile peer or agent would put in a name, path or reason:
/// ANSI colour and cursor codes, an 8-bit CSI, a bell, a backspace, a
/// carriage return that rewrites the line, newlines (log forging), DEL,
/// NEL, the Unicode line separator and a right-to-left override.
const HOSTILE: &str = "ok\u{1b}[31mred\u{1b}[2K\u{9b}0m\u{7}\u{8}\rfake\nh7/forged: line\u{7f}\u{85}\u{2028}\u{202e}cba";

/// Raw characters that must never reach a log line or the TUI.
const RAW: [char; 12] = [
    '\u{1b}', '\u{9b}', '\u{7}', '\u{8}', '\r', '\n', '\u{7f}', '\u{85}', '\u{2028}', '\u{202e}',
    '\u{0}', '\t',
];

fn assert_escaped(what: &str, msg: &str) {
    for c in RAW {
        assert!(
            !msg.contains(c),
            "{what}: raw {c:?} reaches the message {msg:?}"
        );
    }
}

/// `^h7/[a-z_]+$`, without a regex dependency.
fn is_code(s: &str) -> bool {
    s.strip_prefix("h7/").is_some_and(|rest| {
        !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_lowercase() || b == b'_')
    })
}

/// The code a `VaultError` carries: today its message prefix.
fn vault_code(e: &VaultError) -> String {
    let msg = e.to_string();
    let code = msg.split(':').next().unwrap_or_default().to_owned();
    assert!(is_code(&code), "vault error without a code: {msg:?}");
    code
}

/// The code a `JailError` carries, if any (none today: SEC-wrc-01).
fn jail_code(e: &JailError) -> Option<String> {
    let msg = e.to_string();
    let code = msg.split(':').next().unwrap_or_default();
    is_code(code).then(|| code.to_owned())
}

// ---------------------------------------------------------------------
// Refusal: the catalogue itself
// ---------------------------------------------------------------------

#[test]
fn refusal_codes_match_the_pattern_and_are_unique() {
    let mut seen = BTreeSet::new();
    for code in Refusal::CODES {
        assert!(is_code(code), "{code:?} does not match ^h7/[a-z_]+$");
        assert!(seen.insert(code), "{code} is listed twice");
    }
}

/// One of every variant, with hostile text wherever a variant carries
/// text. `vocabulary.rs` proves the list is exhaustive.
fn every_refusal(text: &str) -> Vec<Refusal> {
    vec![
        Refusal::GrantMissing,
        Refusal::GrantInvalid(text.into()),
        Refusal::GrantUntrusted,
        Refusal::GrantExpired,
        Refusal::GrantUnknownRef,
        Refusal::GrantSenderMismatch(text.into()),
        Refusal::GrantOwnerMismatch(text.into()),
        Refusal::IsolationUnavailable(text.into()),
        Refusal::ToolNotGranted(text.into()),
        Refusal::ToolPathsUnknown(text.into()),
        Refusal::NoWorkspace,
        Refusal::WorkspaceUnknown(text.into()),
        Refusal::PathOutsideWorkspace(text.into()),
        Refusal::ReadOnly(text.into()),
        Refusal::TokenBudget,
        Refusal::WallBudget,
        Refusal::Concurrency(u32::MAX),
        Refusal::UnknownCause,
        Refusal::LinkControl,
    ]
}

#[test]
fn every_refusal_is_listed_and_has_a_next_step() {
    let all = every_refusal("x");
    assert_eq!(all.len(), Refusal::CODES.len());
    let codes: BTreeSet<&str> = all.iter().map(Refusal::code).collect();
    assert_eq!(codes, Refusal::CODES.into_iter().collect::<BTreeSet<_>>());
    for r in &all {
        assert!(is_code(r.code()), "{}", r.code());
        assert!(
            !r.next_step().trim().is_empty(),
            "{} has no next step",
            r.code()
        );
        assert!(
            !r.to_string().trim().is_empty(),
            "{} has no message",
            r.code()
        );
    }
}

#[test]
fn the_code_does_not_depend_on_the_text_a_refusal_carries() {
    let plain = every_refusal("x");
    let hostile = every_refusal(HOSTILE);
    for (a, b) in plain.iter().zip(&hostile) {
        assert_eq!(a.code(), b.code());
        assert_eq!(a.next_step(), b.next_step());
    }
}

#[test]
fn every_refusal_message_escapes_peer_text() {
    for r in every_refusal(HOSTILE) {
        let msg = r.to_string();
        assert_escaped(r.code(), &msg);
        assert_eq!(msg.lines().count(), 1, "{}: one line only", r.code());
    }
}

#[test]
fn a_grant_invalid_reason_reads_as_plain_text_when_it_is_plain() {
    // Task 13 pins this exact message: escaping must not quote plain text.
    let r = Refusal::GrantInvalid("bad signature".into());
    assert_eq!(r.to_string(), "the grant is not valid: bad signature");
}

// ---------------------------------------------------------------------
// Budgets: every refusal MemoryBudgets gives
// ---------------------------------------------------------------------

fn level(id: u8, caps: BudgetCaps) -> BudgetLevel {
    BudgetLevel {
        key: BudgetKey([id; 32]),
        caps,
        expires_ms: 10_000_000,
    }
}

#[test]
fn a_used_up_token_budget_is_refused_as_budget_tokens() {
    let b = MemoryBudgets::new();
    let chain = [level(
        1,
        BudgetCaps {
            tokens: Some(10),
            ..BudgetCaps::default()
        },
    )];
    b.admit(&chain, Charge::Use, 0).unwrap();
    b.record_tokens(&chain, 10);
    let err = b.admit(&chain, Charge::Use, 1).unwrap_err();
    assert_eq!(err, Refusal::TokenBudget);
    assert_eq!(err.code(), "h7/budget_tokens");
    let err = b.admit(&chain, Charge::SpawnChild, 1).unwrap_err();
    assert_eq!(err.code(), "h7/budget_tokens", "a spawn is refused too");
}

#[test]
fn a_zero_token_budget_refuses_the_first_envelope() {
    let b = MemoryBudgets::new();
    let chain = [level(
        1,
        BudgetCaps {
            tokens: Some(0),
            ..BudgetCaps::default()
        },
    )];
    assert_eq!(
        b.admit(&chain, Charge::Use, 0).unwrap_err().code(),
        "h7/budget_tokens"
    );
}

#[test]
fn a_used_up_wall_clock_is_refused_as_budget_wall() {
    let b = MemoryBudgets::new();
    let chain = [level(
        1,
        BudgetCaps {
            wall_ms: Some(1_000),
            ..BudgetCaps::default()
        },
    )];
    b.admit(&chain, Charge::Use, 5_000).unwrap();
    b.admit(&chain, Charge::Use, 5_999).unwrap();
    let err = b.admit(&chain, Charge::Use, 6_000).unwrap_err();
    assert_eq!(err, Refusal::WallBudget);
    assert_eq!(err.code(), "h7/budget_wall");
    assert!(!err.next_step().is_empty());
}

#[test]
fn a_full_child_slot_count_is_refused_as_budget_concurrency() {
    let b = MemoryBudgets::new();
    let chain = [level(
        1,
        BudgetCaps {
            children: Some(2),
            ..BudgetCaps::default()
        },
    )];
    b.admit(&chain, Charge::SpawnChild, 0).unwrap();
    b.admit(&chain, Charge::SpawnChild, 0).unwrap();
    let err = b.admit(&chain, Charge::SpawnChild, 0).unwrap_err();
    assert_eq!(err, Refusal::Concurrency(2));
    assert_eq!(err.code(), "h7/budget_concurrency");
    assert!(err.to_string().contains("limit 2"));
    b.admit(&chain, Charge::Use, 0)
        .expect("a plain envelope takes no slot");
    b.child_done(&chain);
    b.admit(&chain, Charge::SpawnChild, 0)
        .expect("a freed slot is usable again");
}

#[test]
fn a_parent_level_refuses_with_its_own_code() {
    let b = MemoryBudgets::new();
    let root = level(
        1,
        BudgetCaps {
            children: Some(1),
            wall_ms: Some(100),
            tokens: Some(50),
        },
    );
    let child = level(2, BudgetCaps::default());
    let chain = [root, child];
    b.admit(&chain, Charge::SpawnChild, 0).unwrap();
    assert_eq!(
        b.admit(
            &[root, level(3, BudgetCaps::default())],
            Charge::SpawnChild,
            1
        )
        .unwrap_err()
        .code(),
        "h7/budget_concurrency",
        "a sibling chain shares the root's slots"
    );
    b.record_tokens(&chain[1..], 50);
    b.admit(&chain, Charge::Use, 1)
        .expect("tokens recorded on the child only do not use the root up");
    b.record_tokens(&chain, 50);
    assert_eq!(
        b.admit(&chain, Charge::Use, 2).unwrap_err().code(),
        "h7/budget_tokens"
    );
}

// ---------------------------------------------------------------------
// Sender cache: every miss is a GrantUnknownRef
// ---------------------------------------------------------------------

type Sender = (u64, &'static str);

/// What Task 11 rule 3 does with a `Grant::Ref`: a cache miss refuses.
fn by_ref(c: &SenderCache<Sender, u32>, sender: &Sender, r: u64) -> Result<u32, Refusal> {
    c.get(sender, r)
        .as_deref()
        .copied()
        .ok_or(Refusal::GrantUnknownRef)
}

#[test]
fn every_sender_cache_miss_is_an_unknown_ref() {
    let c: SenderCache<Sender, u32> = SenderCache::new(2, 2);
    let a: Sender = (1, "h7://you/laptop/thread/1");
    c.insert(&a, 7, Arc::new(70));
    assert_eq!(by_ref(&c, &a, 7), Ok(70));

    let mut misses: Vec<(&str, Result<u32, Refusal>)> = vec![
        ("never presented", by_ref(&c, &a, 8)),
        (
            "another sender on the link",
            by_ref(&c, &(1, "h7://you/laptop/thread/2"), 7),
        ),
        (
            "the same sender on another link",
            by_ref(&c, &(2, "h7://you/laptop/thread/1"), 7),
        ),
        ("an unknown sender", by_ref(&c, &(9, "h7://x/y/z"), 0)),
    ];

    c.forget_sender(&a);
    misses.push(("after forget_sender", by_ref(&c, &a, 7)));

    c.insert(&a, 7, Arc::new(70));
    c.retain_senders(|s| s.0 != 1);
    misses.push(("after its link closed", by_ref(&c, &a, 7)));

    c.insert(&a, 7, Arc::new(70));
    c.insert(&a, 8, Arc::new(80));
    c.insert(&a, 9, Arc::new(90));
    misses.push(("evicted from the sender's slots", by_ref(&c, &a, 7)));

    c.insert(&(3, "b"), 1, Arc::new(1));
    c.insert(&(4, "c"), 1, Arc::new(1));
    misses.push(("its sender evicted", by_ref(&c, &a, 8)));

    for (case, got) in misses {
        let err = got.expect_err(case);
        assert_eq!(err, Refusal::GrantUnknownRef, "{case}");
        assert_eq!(err.code(), "h7/grant_unknown_ref", "{case}");
        assert!(!err.next_step().is_empty());
    }
}

#[test]
fn a_reference_collision_keeps_the_first_grant() {
    let c: SenderCache<Sender, u32> = SenderCache::new(2, 2);
    let a: Sender = (1, "t");
    assert!(c.insert(&a, 5, Arc::new(1)));
    assert!(
        !c.insert(&a, 5, Arc::new(2)),
        "a second token with the same ref is not cached"
    );
    assert_eq!(by_ref(&c, &a, 5), Ok(1), "the first token still answers");
}

// ---------------------------------------------------------------------
// Vault: every VaultError from a real call
// ---------------------------------------------------------------------

fn write_mode(path: &Path, bytes: &[u8], mode: u32) {
    std::fs::write(path, bytes).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
    }
    #[cfg(not(unix))]
    let _ = mode;
}

fn load(dir: &Path, file: &str, bytes: &[u8]) -> VaultError {
    let path = dir.join(file);
    write_mode(&path, bytes, 0o600);
    Vault::load(&path).expect_err(file)
}

fn name(n: &str) -> SecretName {
    SecretName::new(n).unwrap()
}

/// Every vault error path, with the variant it must be.
fn vault_errors(dir: &Path) -> Vec<(&'static str, VaultError, &'static str)> {
    let mut vault = Vault::new();
    vault.insert(name("API_KEY"), SecretValue::new("sk-canary-1".into()));
    let mut cmd = Command::new("true");
    let mut out = vec![
        (
            "empty name",
            SecretName::new("").unwrap_err(),
            "h7/vault_bad_name",
        ),
        (
            "long name",
            SecretName::new(&"a".repeat(65)).unwrap_err(),
            "h7/vault_bad_name",
        ),
        (
            "slash in name",
            SecretName::new("a/b").unwrap_err(),
            "h7/vault_bad_name",
        ),
        (
            "env key with =",
            vault
                .inject(&[("A=B", &name("API_KEY"))], &mut cmd)
                .unwrap_err(),
            "h7/vault_bad_env_key",
        ),
        (
            "empty env key",
            vault
                .inject(&[("", &name("API_KEY"))], &mut cmd)
                .unwrap_err(),
            "h7/vault_bad_env_key",
        ),
        (
            "env key with NUL",
            vault
                .inject(&[("A\0B", &name("API_KEY"))], &mut cmd)
                .unwrap_err(),
            "h7/vault_bad_env_key",
        ),
        (
            "missing secret",
            vault.inject(&[("A", &name("NOPE"))], &mut cmd).unwrap_err(),
            "h7/vault_missing",
        ),
        (
            "bad TOML",
            load(dir, "bad.toml", b"[secrets]\nA = \"sk-canary-2\nB = 1"),
            "h7/vault_parse",
        ),
        (
            "not UTF-8",
            load(dir, "latin1.toml", b"[secrets]\nA = \"\xff\xfe\""),
            "h7/vault_parse",
        ),
        (
            "[secrets] not a table",
            load(dir, "flat.toml", b"secrets = \"sk-canary-3\""),
            "h7/vault_parse",
        ),
        (
            "bad secret name in file",
            load(dir, "name.toml", b"[secrets]\n\"a b\" = \"sk-canary-4\""),
            "h7/vault_parse",
        ),
        (
            "secret not a string",
            load(dir, "int.toml", b"[secrets]\nA = 12345"),
            "h7/vault_parse",
        ),
        (
            "too large",
            load(dir, "big.toml", &vec![b'#'; MAX_VAULT_BYTES + 1]),
            "h7/vault_io",
        ),
    ];
    assert_eq!(cmd.get_envs().count(), 0, "a refused inject puts nothing");
    out.extend(unix_vault_errors(dir));
    out
}

/// The vault paths that only Unix has: the mode check, and a folder that
/// opens like a file.
#[cfg(unix)]
fn unix_vault_errors(dir: &Path) -> Vec<(&'static str, VaultError, &'static str)> {
    let open = dir.join("open.toml");
    write_mode(&open, b"[secrets]\nA = \"sk-canary-5\"", 0o644);
    let folder = dir.join("folder.toml");
    std::fs::create_dir(&folder).unwrap();
    vec![
        (
            "group or world readable",
            Vault::load(&open).unwrap_err(),
            "h7/vault_too_open",
        ),
        (
            "not a regular file",
            Vault::load(&folder).unwrap_err(),
            "h7/vault_io",
        ),
    ]
}

#[cfg(not(unix))]
fn unix_vault_errors(_dir: &Path) -> Vec<(&'static str, VaultError, &'static str)> {
    Vec::new()
}

#[test]
fn every_vault_error_has_its_stable_code() {
    let dir = tempfile::tempdir().unwrap();
    let mut by_code: BTreeMap<String, usize> = BTreeMap::new();
    for (case, err, want) in vault_errors(dir.path()) {
        let code = vault_code(&err);
        assert_eq!(code, want, "{case}: {err}");
        *by_code.entry(code).or_default() += 1;
    }
    let expected: BTreeSet<&str> = [
        "h7/vault_bad_name",
        "h7/vault_bad_env_key",
        "h7/vault_missing",
        "h7/vault_io",
        "h7/vault_parse",
    ]
    .into_iter()
    .chain(cfg!(unix).then_some("h7/vault_too_open"))
    .collect();
    assert_eq!(
        by_code.keys().map(String::as_str).collect::<BTreeSet<_>>(),
        expected,
        "every VaultError variant was reached"
    );
}

#[test]
fn vault_codes_are_distinct_per_variant_and_never_a_refusal_code() {
    let samples = [
        VaultError::BadName("x".into()),
        VaultError::BadEnvKey("x".into()),
        VaultError::Missing("x".into()),
        VaultError::Io("x".into()),
        VaultError::Parse("x".into()),
        VaultError::TooOpen("x".into()),
    ];
    let codes: BTreeSet<String> = samples.iter().map(vault_code).collect();
    assert_eq!(codes.len(), samples.len(), "two variants share a code");
    for code in &codes {
        assert!(
            !Refusal::CODES.contains(&code.as_str()),
            "{code} collides with a refusal code"
        );
    }
}

#[test]
fn vault_errors_never_quote_a_secret_value() {
    let dir = tempfile::tempdir().unwrap();
    for (case, err, _) in vault_errors(dir.path()) {
        let shown = format!("{err} {err:?}");
        assert!(!shown.contains("sk-canary"), "{case}: {shown}");
    }
}

#[test]
fn vault_errors_escape_agent_supplied_names_and_keys() {
    let mut vault = Vault::new();
    vault.insert(name("API_KEY"), SecretValue::new("v".into()));
    let mut cmd = Command::new("true");
    let bad_key = format!("A={HOSTILE}");
    let errs = [
        SecretName::new(HOSTILE).unwrap_err(),
        vault
            .inject(&[(bad_key.as_str(), &name("API_KEY"))], &mut cmd)
            .unwrap_err(),
    ];
    for e in errs {
        assert_escaped(&vault_code(&e), &e.to_string());
    }
    let dir = tempfile::tempdir().unwrap();
    let key: String = HOSTILE
        .chars()
        .map(|c| {
            if c.is_control() || matches!(c, '"' | '\\') {
                format!("\\u{:04X}", u32::from(c))
            } else {
                c.to_string()
            }
        })
        .collect();
    let file = format!("[secrets]\n\"{key}\" = \"v\"");
    let e = load(dir.path(), "hostile-name.toml", file.as_bytes());
    assert_eq!(vault_code(&e), "h7/vault_parse");
    assert_escaped("vault_parse", &e.to_string());
}

/// SEC-wrc-03: the vault path renders raw (`{shown}` with Display) in
/// `Io`, `Parse` and `TooOpen`. The path comes from local config, not a
/// peer, so this is low; the fix is in `vault.rs` (not this item's file).
#[test]
#[ignore = "SEC-wrc-03: vault errors print the vault path raw; fix belongs in src/vault.rs"]
fn vault_errors_escape_the_vault_path() {
    let dir = tempfile::tempdir().unwrap();
    let e = load(dir.path(), "a\u{1b}[31m\nb.toml", b"not = [toml");
    assert_escaped("vault_parse", &e.to_string());
}

// ---------------------------------------------------------------------
// Jail: every JailError from a real call
// ---------------------------------------------------------------------

/// Every jail error path, with the variant it must be.
fn jail_errors(dir: &Path) -> Vec<(&'static str, JailError)> {
    std::fs::create_dir_all(dir.join("ws/src")).unwrap();
    std::fs::write(dir.join("ws/file"), "x").unwrap();
    std::fs::write(dir.join("outside"), "x").unwrap();
    let jail = Jail::new(&dir.join("ws")).unwrap();
    let mut out = vec![
        ("missing root", Jail::new(&dir.join("nope")).unwrap_err()),
        ("file as root", Jail::new(&dir.join("ws/file")).unwrap_err()),
        (
            "dot-dot",
            jail.resolve(Path::new("../outside")).unwrap_err(),
        ),
        (
            "dot-dot above the top",
            jail.resolve(Path::new("../../../../../../../../../../etc"))
                .unwrap_err(),
        ),
        ("absolute", jail.resolve(&dir.join("outside")).unwrap_err()),
        ("NUL", jail.resolve(Path::new("src/a\0b")).unwrap_err()),
    ];
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(dir.join("outside"), dir.join("ws/link")).unwrap();
        out.push(("symlink out", jail.resolve(Path::new("link")).unwrap_err()));
    }
    #[cfg(windows)]
    {
        out.push((
            "drive-relative",
            jail.resolve(Path::new("C:x")).unwrap_err(),
        ));
        out.push((
            "root-relative",
            jail.resolve(Path::new(r"\Windows")).unwrap_err(),
        ));
        out.push((
            "UNC",
            jail.resolve(Path::new(r"\\host\share\x")).unwrap_err(),
        ));
    }
    out
}

#[test]
fn every_jail_error_path_is_reached_and_maps_to_a_refusal_code() {
    let dir = tempfile::tempdir().unwrap();
    let mut variants = BTreeSet::new();
    for (case, err) in jail_errors(dir.path()) {
        // Task 11 rule 7 turns a refused path into PathOutsideWorkspace.
        let (variant, refusal) = match &err {
            JailError::Root(_) => ("root", None),
            JailError::Outside(p) => ("outside", Some(Refusal::PathOutsideWorkspace(p.clone()))),
            JailError::BadPath(p) => ("bad_path", Some(Refusal::PathOutsideWorkspace(p.clone()))),
        };
        variants.insert(variant);
        assert!(!err.to_string().is_empty(), "{case}");
        if let Some(r) = refusal {
            assert_eq!(r.code(), "h7/path_outside_workspace", "{case}");
        }
    }
    assert_eq!(
        variants,
        ["root", "outside", "bad_path"].into_iter().collect(),
        "every JailError variant was reached"
    );
}

#[test]
fn jail_errors_escape_agent_supplied_paths() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("ws")).unwrap();
    let jail = Jail::new(&dir.path().join("ws")).unwrap();
    let up = format!("../{HOSTILE}");
    let nul = format!("{HOSTILE}\0");
    let errs = [
        jail.resolve(Path::new(&up)).unwrap_err(),
        jail.resolve(Path::new(&nul)).unwrap_err(),
        Jail::new(&dir.path().join(HOSTILE)).unwrap_err(),
    ];
    for e in errs {
        assert_escaped("jail", &e.to_string());
    }
}

/// SEC-wrc-01: `JailError` has no code today (Plan 4 Task 13 plans
/// `h7/jail_root`, `h7/path_outside_workspace`, `h7/jail_bad_path`; the
/// jail-escape item may add them sooner). Un-ignore when either lands and
/// switch `jail_code` to `JailError::code`.
#[test]
#[ignore = "SEC-wrc-01: JailError carries no h7/ code yet (Task 13)"]
fn every_jail_error_has_a_listed_code() {
    let dir = tempfile::tempdir().unwrap();
    let mut codes = BTreeSet::new();
    for (case, err) in jail_errors(dir.path()) {
        let code = jail_code(&err).unwrap_or_else(|| panic!("{case}: no code in {err}"));
        assert!(is_code(&code), "{case}: {code}");
        codes.insert(code);
    }
    assert!(codes.len() >= 2, "Root and Outside need distinct codes");
}
