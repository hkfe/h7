#![allow(clippy::unwrap_used, clippy::expect_used)]

use h7_identity::{IdentityError, KeyKind, Keypair, Keyring};

fn key(seed: u8) -> h7_identity::PublicKey {
    Keypair::from_seed(KeyKind::Node, &[seed; 32]).public()
}

#[test]
fn a_missing_file_is_an_empty_keyring() {
    let home = tempfile::tempdir().unwrap();
    let ring = Keyring::open(home.path()).unwrap();
    assert!(!ring.contains(&key(1)));
    assert_eq!(ring.of_kind(KeyKind::Node).count(), 0);
}

#[test]
fn keys_survive_save_and_open() {
    let home = tempfile::tempdir().unwrap();
    let mut ring = Keyring::open(home.path()).unwrap();
    ring.add(key(1), KeyKind::Node, "laptop").unwrap();
    ring.add(key(2), KeyKind::Client, "tui-1").unwrap();
    ring.save().unwrap();
    let back = Keyring::open(home.path()).unwrap();
    assert!(back.contains(&key(1)) && back.contains(&key(2)));
    let laptop = back.by_petname(KeyKind::Node, "laptop").unwrap();
    assert_eq!(laptop.key, key(1));
    assert_eq!(back.get(&key(2).fingerprint()).unwrap().petname, "tui-1");
    assert_eq!(back.of_kind(KeyKind::Client).count(), 1);
    assert!(home.path().join("identity").join("known.toml").exists());
}

#[test]
fn a_petname_names_one_key_per_kind() {
    let home = tempfile::tempdir().unwrap();
    let mut ring = Keyring::open(home.path()).unwrap();
    ring.add(key(1), KeyKind::Node, "laptop").unwrap();
    assert!(matches!(
        ring.add(key(2), KeyKind::Node, "laptop"),
        Err(IdentityError::PetnameTaken(_))
    ));
    ring.add(key(2), KeyKind::Client, "laptop").unwrap();
    ring.add(key(1), KeyKind::Node, "laptop").unwrap();
    assert!(matches!(
        ring.add(key(3), KeyKind::Node, "Bad Name"),
        Err(IdentityError::BadName(_))
    ));
    assert!(
        matches!(
            ring.add(key(1), KeyKind::Client, "other"),
            Err(IdentityError::KeyKindChanged(_))
        ),
        "a known key never silently changes kind"
    );
}

#[test]
fn a_file_with_a_duplicate_petname_is_a_bad_keyring() {
    let home = tempfile::tempdir().unwrap();
    let dir = home.path().join("identity");
    std::fs::create_dir_all(&dir).unwrap();
    let text = format!(
        "[[key]]\npetname = \"laptop\"\nkind = \"node\"\npublic = \"{}\"\n\n[[key]]\npetname = \"laptop\"\nkind = \"node\"\npublic = \"{}\"\n",
        key(1).to_hex(),
        key(2).to_hex()
    );
    std::fs::write(dir.join("known.toml"), text).unwrap();
    assert!(matches!(
        Keyring::open(home.path()),
        Err(IdentityError::BadKeyring { .. })
    ));
}

#[test]
fn remove_forgets_a_key() {
    let home = tempfile::tempdir().unwrap();
    let mut ring = Keyring::open(home.path()).unwrap();
    ring.add(key(1), KeyKind::Node, "laptop").unwrap();
    assert!(ring.remove(&key(1).fingerprint()));
    assert!(!ring.contains(&key(1)));
    assert!(!ring.remove(&key(1).fingerprint()));
}

#[test]
fn a_broken_file_is_a_coded_error() {
    let home = tempfile::tempdir().unwrap();
    let dir = home.path().join("identity");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("known.toml"),
        "[[key]]\npetname = \"x\"\nkind = \"robot\"\npublic = \"00\"\n",
    )
    .unwrap();
    let err = Keyring::open(home.path()).unwrap_err();
    assert!(matches!(err, IdentityError::BadKeyring { .. }));
    assert_eq!(err.code(), "h7/identity_bad_keyring");
}

fn write_known(home: &std::path::Path, text: &str) {
    let dir = home.join("identity");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("known.toml"), text).unwrap();
}

fn entry(petname: &str, kind: &str, public: &str) -> String {
    format!("[[key]]\npetname = {petname:?}\nkind = \"{kind}\"\npublic = \"{public}\"\n\n")
}

#[test]
fn a_key_listed_twice_is_a_bad_keyring() {
    let home = tempfile::tempdir().unwrap();
    let hex = key(1).to_hex();
    write_known(
        home.path(),
        &(entry("a", "node", &hex) + &entry("b", "node", &hex)),
    );
    let err = Keyring::open(home.path()).unwrap_err();
    assert!(matches!(err, IdentityError::BadKeyring { .. }));
    assert!(err.to_string().contains("key listed twice"), "{err}");
}

#[test]
fn a_bad_petname_in_the_file_is_escaped_in_the_error() {
    let home = tempfile::tempdir().unwrap();
    write_known(
        home.path(),
        &format!(
            "[[key]]\npetname = \"\\u001b[31mEVIL\\nline2\"\nkind = \"node\"\npublic = \"{}\"\n",
            key(1).to_hex()
        ),
    );
    let err = Keyring::open(home.path()).unwrap_err();
    let text = err.to_string();
    assert!(matches!(err, IdentityError::BadKeyring { .. }));
    assert!(text.contains("bad petname"), "{text}");
    assert!(!text.contains('\u{1b}') && !text.contains('\n'), "{text:?}");
}

#[test]
fn a_bad_public_key_with_a_valid_kind_is_a_bad_keyring() {
    let home = tempfile::tempdir().unwrap();
    write_known(home.path(), &entry("x", "node", "00"));
    let err = Keyring::open(home.path()).unwrap_err();
    assert!(matches!(err, IdentityError::BadKeyring { .. }));
    assert!(err.to_string().contains("bad public key"), "{err}");
}

#[test]
fn a_file_error_carries_its_code_outside_the_message() {
    let home = tempfile::tempdir().unwrap();
    write_known(
        home.path(),
        &(entry("a", "node", &key(1).to_hex()) + &entry("a", "node", &key(2).to_hex())),
    );
    let err = Keyring::open(home.path()).unwrap_err();
    assert_eq!(err.code(), "h7/identity_bad_keyring");
    let text = err.to_string();
    assert_eq!(text.matches("h7/").count(), 0, "{text}");
}

#[test]
fn renaming_a_key_frees_its_old_petname() {
    let home = tempfile::tempdir().unwrap();
    let mut ring = Keyring::open(home.path()).unwrap();
    ring.add(key(1), KeyKind::Node, "old").unwrap();
    ring.add(key(1), KeyKind::Node, "new").unwrap();
    assert!(ring.by_petname(KeyKind::Node, "old").is_none());
    assert_eq!(ring.get(&key(1).fingerprint()).unwrap().petname, "new");
    ring.add(key(2), KeyKind::Node, "old").unwrap();
    assert_eq!(ring.of_kind(KeyKind::Node).count(), 2);
}

#[test]
fn save_is_byte_stable() {
    let home = tempfile::tempdir().unwrap();
    let path = home.path().join("identity").join("known.toml");
    let mut ring = Keyring::open(home.path()).unwrap();
    for seed in [5, 1, 3] {
        ring.add(key(seed), KeyKind::Node, &format!("n{seed}"))
            .unwrap();
    }
    ring.save().unwrap();
    let first = std::fs::read(&path).unwrap();
    Keyring::open(home.path()).unwrap().save().unwrap();
    assert_eq!(first, std::fs::read(&path).unwrap());
}

/// The Warden admits peer links by `known.toml`, so only its owner may
/// write it.
#[cfg(unix)]
#[test]
fn the_keyring_file_is_owner_only() {
    use std::os::unix::fs::PermissionsExt;
    let home = tempfile::tempdir().unwrap();
    let mut ring = Keyring::open(home.path()).unwrap();
    ring.add(key(1), KeyKind::Node, "laptop").unwrap();
    ring.save().unwrap();
    let path = home.path().join("identity").join("known.toml");
    let mode = std::fs::metadata(path).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o600);
}
