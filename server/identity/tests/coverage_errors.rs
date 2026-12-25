//! Coverage of h7-identity's error paths: each `IdentityError` and each
//! `LimitsError`, triggered through the public API where it can be, and
//! the `Display` text checked to start with its code.
//!
//! Not reachable on core-0.6 (recorded in the coverage notes):
//! `identity_rng` (needs the OS to refuse randomness), `identity_encode`
//! (DER encoding of a 32-byte ed25519 key cannot fail), and
//! `identity_bad_keyring`, `identity_petname_taken`,
//! `identity_key_kind_changed` (their producer, the keyring, is PR #1069).
//! Their `Display` text is still checked, from hand-built values.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::PathBuf;

use h7_identity::{
    IdentityError, KeyKind, KeyStore, Keypair, Level, Limits, LimitsError, PublicKey,
    SIGNATURE_LEN, Tools, WorkspaceScope,
};

fn assert_code(msg: impl std::fmt::Display, code: &str) {
    let msg = msg.to_string();
    assert!(msg.starts_with(&format!("{code}: ")), "{msg}");
}

// ---- IdentityError ----

#[test]
fn identity_io_when_the_home_is_a_file() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home-is-a-file");
    std::fs::write(&home, b"x").unwrap();
    let store = KeyStore::open(&home);

    // Creating the key folder fails under a regular file on every OS.
    let kp = Keypair::from_seed(KeyKind::Node, &[1; 32]);
    let e = store.save(&kp, "laptop").unwrap_err();
    assert!(matches!(e, IdentityError::Io { .. }), "{e:?}");
    assert_code(&e, "h7/identity_io");
    assert!(
        std::error::Error::source(&e).is_some(),
        "keeps the io error"
    );

    let e = store.load_or_create(KeyKind::Client, "tui").unwrap_err();
    assert_code(&e, "h7/identity_io");
}

#[cfg(unix)]
#[test]
fn identity_io_when_the_parent_is_a_file_on_load() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home-is-a-file");
    std::fs::write(&home, b"x").unwrap();
    // `<file>/identity/node/x.key`: "not a directory", not "not found".
    let e = KeyStore::open(&home)
        .load(KeyKind::Node, "laptop")
        .unwrap_err();
    assert_code(&e, "h7/identity_io");
}

#[test]
fn identity_io_when_the_key_file_is_a_folder() {
    let dir = tempfile::tempdir().unwrap();
    let store = KeyStore::open(dir.path());
    let path = store.path(KeyKind::Agent, "a1").unwrap();
    std::fs::create_dir_all(&path).unwrap();
    // Unix opens the folder and fails the read; Windows fails the open.
    let e = store.load(KeyKind::Agent, "a1").unwrap_err();
    assert!(
        matches!(&e, IdentityError::Io { path: p, .. } if *p == path),
        "{e:?}"
    );
    assert_code(&e, "h7/identity_io");
    // `save` cannot replace a folder with a file either.
    let kp = Keypair::from_seed(KeyKind::Agent, &[2; 32]);
    assert_code(store.save(&kp, "a1").unwrap_err(), "h7/identity_io");
}

#[test]
fn identity_bad_key_for_each_wrong_length() {
    let dir = tempfile::tempdir().unwrap();
    let store = KeyStore::open(dir.path());
    let path = store.path(KeyKind::Node, "box").unwrap();
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    for len in [0usize, 1, 31, 33, 64, 4096] {
        std::fs::write(&path, vec![7u8; len]).unwrap();
        let e = store.load(KeyKind::Node, "box").unwrap_err();
        assert!(
            matches!(&e, IdentityError::BadKeyFile { path: p } if *p == path),
            "{len}"
        );
        assert_code(&e, "h7/identity_bad_key");
        // load_or_create refuses too, and never overwrites the bad file.
        assert_code(
            store.load_or_create(KeyKind::Node, "box").unwrap_err(),
            "h7/identity_bad_key",
        );
        assert_eq!(std::fs::read(&path).unwrap().len(), len);
    }
    std::fs::write(&path, [7u8; 32]).unwrap();
    assert!(store.load(KeyKind::Node, "box").unwrap().is_some());
}

#[test]
fn identity_bad_name_for_every_rule_and_every_device_name() {
    let dir = tempfile::tempdir().unwrap();
    let store = KeyStore::open(dir.path());
    let long = "a".repeat(65);
    let mut bad: Vec<String> = [
        "", "A", "Laptop", "a b", "a.b", "a/b", "a\\b", "..", ".", "a:b", "ü", "a\0",
    ]
    .into_iter()
    .map(String::from)
    .collect();
    bad.push(long);
    for dev in ["con", "prn", "aux", "nul"] {
        bad.push(dev.to_owned());
    }
    for n in 0..=9 {
        bad.push(format!("com{n}"));
        bad.push(format!("lpt{n}"));
    }
    for name in &bad {
        for kind in KeyKind::ALL {
            let e = store.path(kind, name).unwrap_err();
            assert_eq!(
                e.to_string(),
                IdentityError::BadName(name.clone()).to_string()
            );
            assert_code(&e, "h7/identity_bad_name");
            assert_code(store.load(kind, name).unwrap_err(), "h7/identity_bad_name");
            assert_code(
                store.load_or_create(kind, name).unwrap_err(),
                "h7/identity_bad_name",
            );
            let kp = Keypair::from_seed(kind, &[3; 32]);
            assert_code(store.save(&kp, name).unwrap_err(), "h7/identity_bad_name");
        }
    }
    // Nothing was written for any refused name.
    assert!(!store.root().exists());
    // The edges that are fine.
    for ok in ["a", "com10", "lpt", "conx", "nul_", "a-b_c9"] {
        assert!(store.path(KeyKind::Node, ok).is_ok(), "{ok}");
    }
    assert!(store.path(KeyKind::Node, &"a".repeat(64)).is_ok());
}

#[test]
fn identity_bad_name_escapes_control_characters() {
    let e = IdentityError::BadName("a\u{1b}[31m\n".into());
    let msg = e.to_string();
    assert!(!msg.contains('\u{1b}') && !msg.contains('\n'), "{msg:?}");
}

/// The small-order point (identity element, y = 1).
const WEAK: [u8; 32] = {
    let mut b = [0u8; 32];
    b[0] = 1;
    b
};

#[test]
fn identity_bad_public_key_from_bytes_hex_and_der() {
    assert_code(
        PublicKey::from_bytes(&WEAK).unwrap_err(),
        "h7/identity_bad_public_key",
    );
    // Some y values have no curve point: at least one in a small range.
    let mut not_on_curve = 0;
    for y in 2u8..64 {
        let mut b = [0u8; 32];
        b[0] = y;
        if let Err(e) = PublicKey::from_bytes(&b) {
            assert!(matches!(e, IdentityError::BadPublicKey), "{e:?}");
            not_on_curve += 1;
        }
    }
    assert!(not_on_curve > 0, "expected a y with no point");

    let good = Keypair::from_seed(KeyKind::Node, &[9; 32]).public();
    let hex = good.to_hex();
    assert_eq!(PublicKey::from_hex(&hex).unwrap(), good);
    let upper = hex.to_ascii_uppercase();
    let short = &hex[..62];
    let long = format!("{hex}00");
    let mut not_hex = hex.clone();
    not_hex.replace_range(0..1, "g");
    let weak_hex: String = WEAK.iter().map(|b| format!("{b:02x}")).collect();
    let wide = format!("é{}", &hex[2..]);
    for s in [
        "",
        short,
        long.as_str(),
        upper.as_str(),
        not_hex.as_str(),
        weak_hex.as_str(),
        wide.as_str(),
    ] {
        assert_code(
            PublicKey::from_hex(s).unwrap_err(),
            "h7/identity_bad_public_key",
        );
    }

    let der = good.spki_der().unwrap();
    assert_eq!(PublicKey::from_spki_der(&der).unwrap(), good);
    for bad in [&[][..], &der[..der.len() - 1], &[0x30, 0x00][..]] {
        assert_code(
            PublicKey::from_spki_der(bad).unwrap_err(),
            "h7/identity_bad_public_key",
        );
    }
    // A well-formed SPKI around the weak point is refused too.
    let mut weak_der = der.clone();
    let at = weak_der.len() - 32;
    weak_der[at..].copy_from_slice(&WEAK);
    assert_code(
        PublicKey::from_spki_der(&weak_der).unwrap_err(),
        "h7/identity_bad_public_key",
    );
}

#[test]
fn identity_bad_signature_for_length_bits_message_and_key() {
    let kp = Keypair::from_seed(KeyKind::Client, &[4; 32]);
    let other = Keypair::from_seed(KeyKind::Client, &[5; 32]);
    let sig = kp.sign(b"hello");
    kp.public().verify(b"hello", &sig).unwrap();
    let mut flipped = sig;
    flipped[10] ^= 1;
    let cases: [(&[u8], &[u8], PublicKey); 7] = [
        (b"hello", &sig[..SIGNATURE_LEN - 1], kp.public()),
        (b"hello", &[0u8; SIGNATURE_LEN + 1], kp.public()),
        (b"hello", &[], kp.public()),
        (b"hello", &flipped, kp.public()),
        (b"hellO", &sig, kp.public()),
        (b"hello", &sig, other.public()),
        (b"hello", &[0u8; SIGNATURE_LEN], kp.public()),
    ];
    for (i, (msg, sig, key)) in cases.into_iter().enumerate() {
        let e = key.verify(msg, sig).unwrap_err();
        assert!(matches!(e, IdentityError::BadSignature), "case {i}");
        assert_code(&e, "h7/identity_bad_signature");
    }
}

#[test]
fn encoding_never_fails_for_a_real_key() {
    // `identity_encode` guards DER encoding, which cannot fail for a
    // 32-byte key: checked here across kinds and seeds.
    for kind in KeyKind::ALL {
        for seed in [[0u8; 32], [0xff; 32], [0x42; 32]] {
            let kp = Keypair::from_seed(kind, &seed);
            assert!(kp.pkcs8_der().is_ok());
            assert!(kp.public().spki_der().is_ok());
        }
    }
    assert!(
        Keypair::generate(KeyKind::Node).is_ok(),
        "the OS has randomness"
    );
}

#[test]
fn every_identity_error_display_starts_with_its_code() {
    let path = PathBuf::from("/h7/identity/node/x.key");
    let cases: Vec<(IdentityError, &str)> = vec![
        (
            IdentityError::Io {
                path: path.clone(),
                source: std::io::Error::other("boom"),
            },
            "h7/identity_io",
        ),
        (
            IdentityError::BadKeyFile { path: path.clone() },
            "h7/identity_bad_key",
        ),
        (IdentityError::BadName("X".into()), "h7/identity_bad_name"),
        (IdentityError::BadPublicKey, "h7/identity_bad_public_key"),
        (IdentityError::BadSignature, "h7/identity_bad_signature"),
        (IdentityError::Encode, "h7/identity_encode"),
        (IdentityError::Rng("no entropy".into()), "h7/identity_rng"),
        (
            IdentityError::BadKeyring {
                path: path.clone(),
                reason: "not TOML".into(),
            },
            "h7/identity_bad_keyring",
        ),
        (
            IdentityError::PetnameTaken("laptop".into()),
            "h7/identity_petname_taken",
        ),
        (
            IdentityError::KeyKindChanged("laptop".into()),
            "h7/identity_key_kind_changed",
        ),
    ];
    for (e, code) in &cases {
        assert_code(e, code);
    }
    let codes: std::collections::BTreeSet<&str> = cases.iter().map(|(_, c)| *c).collect();
    assert_eq!(codes.len(), cases.len(), "codes are unique");
    assert!(cases[0].0.to_string().contains(&path.display().to_string()));
    assert!(cases[7].0.to_string().ends_with("not TOML"));
}

// ---- LimitsError ----

const HANDLE: &str = "ws://you/laptop/h7";

fn base() -> Limits {
    Limits {
        owner: "you".into(),
        tools: Tools::only(["Read", "Edit"]),
        workspace: Some(WorkspaceScope::new(HANDLE, "src", false).unwrap()),
        token_budget: Some(1),
        wall_budget_ms: Some(1),
        concurrency: Some(1),
        isolation: Level::I1,
        expires_at: 1,
    }
}

#[test]
fn bad_workspace_handle_carries_its_code() {
    for h in [
        "",
        "ws://",
        "ws://you/laptop",
        "file:///etc",
        "you/laptop/h7",
    ] {
        let e = WorkspaceScope::new(h, "", false).unwrap_err();
        assert_eq!(e, LimitsError::BadHandle(h.into()));
        assert_code(&e, "h7/bad_workspace_handle");
    }
}

#[test]
fn bad_workspace_subdir_carries_its_code_from_new_and_validate() {
    let long = "a".repeat(256);
    let nested = format!("src/{long}");
    for s in [
        "/", "a/", "/a", "a//b", ".", "..", "a/./b", "a\\b", "a:b", "a\u{7f}", "a\nb", "a.", "a ",
        " a", &long, &nested,
    ] {
        let e = WorkspaceScope::new(HANDLE, s, false).unwrap_err();
        assert_eq!(e, LimitsError::BadSubdir(s.into()), "{s:?}");
        assert_code(&e, "h7/bad_workspace_subdir");
    }
    // A segment set without `new` is caught by `validate`, which names
    // the whole folder.
    let mut l = base();
    l.workspace.as_mut().unwrap().subdir = vec!["src".into(), String::new()];
    let e = l.validate().unwrap_err();
    assert_eq!(e, LimitsError::BadSubdir("src/".into()));
    assert_code(&e, "h7/bad_workspace_subdir");
}

#[test]
fn bad_tool_name_carries_its_code() {
    let long = "T".repeat(129);
    for t in [
        "",
        "*",
        " Read",
        "Read ",
        "Re\u{0}ad",
        "Re\u{1b}ad",
        long.as_str(),
    ] {
        let mut l = base();
        l.tools = Tools::only(["Read", t]);
        let e = l.validate().unwrap_err();
        assert_eq!(e, LimitsError::BadTool(t.into()), "{t:?}");
        assert_code(&e, "h7/bad_tool_name");
    }
    let mut l = base();
    l.tools = Tools::All;
    l.validate().unwrap();
    l.tools = Tools::only(Vec::<String>::new());
    l.validate().unwrap();
}

#[test]
fn grant_no_owner_and_bad_owner_carry_their_codes() {
    let mut l = base();
    l.owner = String::new();
    l.workspace = None;
    assert_code(l.validate().unwrap_err(), "h7/grant_no_owner");
    assert_eq!(l.validate(), Err(LimitsError::NoOwner));

    let long = "o".repeat(129);
    for owner in [".", "..", "a b", "a/b", "you@x", "ü", long.as_str()] {
        let mut l = base();
        l.owner = owner.into();
        l.workspace = None;
        let e = l.validate().unwrap_err();
        assert_eq!(e, LimitsError::BadOwner(owner.into()), "{owner:?}");
        assert_code(&e, "h7/grant_bad_owner");
    }
    let mut l = base();
    l.owner = "o".repeat(128);
    l.workspace = None;
    l.validate().unwrap();
    l.owner = "A-z_0.9~".into();
    l.validate().unwrap();
}

#[test]
fn grant_owner_mismatch_carries_its_code() {
    let mut l = base();
    l.owner = "mallory".into();
    let e = l.validate().unwrap_err();
    assert_eq!(e, LimitsError::OwnerMismatch(HANDLE.into()));
    assert_code(&e, "h7/grant_owner_mismatch");
    assert!(e.to_string().contains(HANDLE));
}

#[test]
fn grant_value_too_large_at_the_i64_max_boundary() {
    let max = i64::MAX.unsigned_abs();
    let mut l = base();
    l.token_budget = Some(max);
    l.wall_budget_ms = Some(max);
    l.expires_at = max;
    l.validate().unwrap();

    type Set = fn(&mut Limits, u64);
    let fields: [(&str, Set); 3] = [
        ("token_budget", |l, n| l.token_budget = Some(n)),
        ("wall_budget_ms", |l, n| l.wall_budget_ms = Some(n)),
        ("expires_at", |l, n| l.expires_at = n),
    ];
    for (field, set) in fields {
        for n in [max + 1, u64::MAX] {
            let mut l = base();
            set(&mut l, n);
            let e = l.validate().unwrap_err();
            assert_eq!(e, LimitsError::TooLarge(field), "{field} {n}");
            assert_code(&e, "h7/grant_value_too_large");
            assert!(e.to_string().contains(field));
        }
    }
    // Concurrency is a u32: always fits.
    let mut l = base();
    l.concurrency = Some(u32::MAX);
    l.validate().unwrap();
    l.token_budget = None;
    l.wall_budget_ms = None;
    l.concurrency = None;
    l.validate().unwrap();
}

#[test]
fn validate_reports_the_first_problem_in_a_fixed_order() {
    // owner, tools, workspace, then the numbers.
    let mut l = base();
    l.owner = "a b".into();
    l.tools = Tools::only(["*"]);
    l.token_budget = Some(u64::MAX);
    assert_code(l.validate().unwrap_err(), "h7/grant_bad_owner");
    l.owner = "you".into();
    assert_code(l.validate().unwrap_err(), "h7/bad_tool_name");
    l.tools = Tools::All;
    l.workspace.as_mut().unwrap().subdir = vec!["..".into()];
    assert_code(l.validate().unwrap_err(), "h7/bad_workspace_subdir");
    l.workspace = None;
    assert_code(l.validate().unwrap_err(), "h7/grant_value_too_large");
}

#[test]
fn meet_and_within_edges_with_no_shared_workspace() {
    let a = base();
    let mut b = base();
    b.workspace = Some(WorkspaceScope::new("ws://you/laptop/other", "", false).unwrap());
    assert_eq!(
        a.meet(&b).workspace,
        None,
        "different workspaces meet to none"
    );
    let mut c = base();
    c.workspace = None;
    assert_eq!(a.meet(&c).workspace, None);
    assert!(!a.is_within(&c), "a workspace is wider than none");
    // Read-only parent: a writable child is wider.
    let mut ro = base();
    ro.workspace.as_mut().unwrap().read_only = true;
    assert!(!a.is_within(&ro));
    assert!(ro.is_within(&a));
    assert!(a.meet(&ro).workspace.unwrap().read_only);
    // Tools: a named set is not within a smaller named set.
    let mut t = base();
    t.tools = Tools::only(["Read"]);
    assert!(!a.is_within(&t));
    assert!(t.is_within(&a));
}
