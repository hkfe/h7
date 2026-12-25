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
    assert!(err.to_string().starts_with("h7/identity_bad_keyring"));
}
