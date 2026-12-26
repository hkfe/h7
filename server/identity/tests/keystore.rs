#![allow(clippy::unwrap_used, clippy::expect_used)]

use h7_identity::{IdentityError, KeyKind, KeyStore, Keypair};

#[test]
fn load_or_create_makes_one_key_and_keeps_it() {
    let home = tempfile::tempdir().unwrap();
    let store = KeyStore::open(home.path());
    let a = store.load_or_create(KeyKind::Node, "laptop").unwrap();
    let b = store.load_or_create(KeyKind::Node, "laptop").unwrap();
    assert_eq!(a.public(), b.public());
    let path = home.path().join("identity").join("node").join("laptop.key");
    assert_eq!(store.path(KeyKind::Node, "laptop").unwrap(), path);
    assert_eq!(std::fs::read(&path).unwrap().len(), 32);
}

#[test]
fn a_missing_key_loads_as_none() {
    let home = tempfile::tempdir().unwrap();
    let store = KeyStore::open(home.path());
    assert!(store.load(KeyKind::Client, "tui-1").unwrap().is_none());
}

#[test]
fn save_replaces_and_load_reads_it_back() {
    let home = tempfile::tempdir().unwrap();
    let store = KeyStore::open(home.path());
    store.load_or_create(KeyKind::Agent, "a7").unwrap();
    let chosen = Keypair::from_seed(KeyKind::Agent, &[3u8; 32]);
    store.save(&chosen, "a7").unwrap();
    let back = store.load(KeyKind::Agent, "a7").unwrap().unwrap();
    assert_eq!(back.public(), chosen.public());
    let leftovers: Vec<_> = std::fs::read_dir(home.path().join("identity").join("agent"))
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|n| n.contains(".tmp-"))
        .collect();
    assert!(leftovers.is_empty(), "temporary files left: {leftovers:?}");
}

/// Key and petname rule: 1 to 64 of `a-z 0-9 - _`, not a Windows device
/// name (refused on every OS, as names move between nodes).
#[test]
fn key_names() {
    let home = tempfile::tempdir().unwrap();
    let store = KeyStore::open(home.path());
    let max = "x".repeat(64);
    let long = "x".repeat(65);
    let rows: &[(&str, bool)] = &[
        ("laptop", true),
        ("a-b_c9", true),
        (max.as_str(), true),
        ("", false),
        (long.as_str(), false),
        ("A", false),
        ("../x", false),
        ("..", false),
        ("a/b", false),
        ("a\\b", false),
        ("a.b", false),
        ("a:b", false),
        ("a b", false),
        ("\u{fc}", false),
        ("con", false),
        ("nul", false),
        ("aux", false),
        ("prn", false),
        ("com0", false),
        ("com1", false),
        ("lpt0", false),
        ("lpt9", false),
        ("con1", true),
        ("console", true),
        ("nul-0", true),
        ("com10", true),
        ("lpt", true),
        ("aux_", true),
    ];
    for (name, accepted) in rows {
        match store.path(KeyKind::Node, name) {
            Ok(_) => assert!(*accepted, "{name:?} was accepted"),
            Err(IdentityError::BadName(_)) => assert!(!*accepted, "{name:?} was refused"),
            Err(e) => panic!("{name:?}: {e}"),
        }
    }
}

/// Every entry point refuses a bad name, and a refusal writes nothing.
#[test]
fn every_entry_point_refuses_bad_names_and_writes_nothing() {
    let home = tempfile::tempdir().unwrap();
    let store = KeyStore::open(home.path());
    let key = Keypair::from_seed(KeyKind::Node, &[7; 32]);
    for name in ["../x", "a/b", "con"] {
        let results = [
            ("path", store.path(KeyKind::Node, name).map(|_| ())),
            ("load", store.load(KeyKind::Node, name).map(|_| ())),
            (
                "load_or_create",
                store.load_or_create(KeyKind::Node, name).map(|_| ()),
            ),
            ("save", store.save(&key, name)),
        ];
        for (entry, result) in results {
            assert!(
                matches!(result, Err(IdentityError::BadName(_))),
                "{entry}({name:?}) was not refused"
            );
        }
    }
    assert!(
        !store.root().exists(),
        "a refused name wrote under the key store"
    );
    assert_eq!(
        std::fs::read_dir(home.path()).unwrap().count(),
        0,
        "a refused name wrote outside the key store"
    );
}

/// A key file of the wrong length is a coded error, and creating the key
/// never overwrites it.
#[test]
fn wrong_length_key_files_are_bad_key_file() {
    let home = tempfile::tempdir().unwrap();
    let store = KeyStore::open(home.path());
    let path = store.path(KeyKind::Node, "laptop").unwrap();
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    for len in [5usize, 33, 1 << 20] {
        std::fs::write(&path, vec![7u8; len]).unwrap();
        let err = store.load(KeyKind::Node, "laptop").unwrap_err();
        assert!(
            matches!(err, IdentityError::BadKeyFile { .. }),
            "{len}: {err}"
        );
        assert!(
            err.to_string().starts_with("h7/identity_bad_key"),
            "{len}: {err}"
        );
        assert!(
            matches!(
                store.load_or_create(KeyKind::Node, "laptop"),
                Err(IdentityError::BadKeyFile { .. })
            ),
            "{len}: load_or_create"
        );
        assert_eq!(std::fs::read(&path).unwrap().len(), len, "{len}: kept");
    }
}

#[cfg(unix)]
#[test]
fn key_files_are_owner_only() {
    use std::os::unix::fs::PermissionsExt;
    let home = tempfile::tempdir().unwrap();
    let store = KeyStore::open(home.path());
    store.load_or_create(KeyKind::Node, "laptop").unwrap();
    let mode = std::fs::metadata(store.path(KeyKind::Node, "laptop").unwrap())
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o600);
}

/// A crash can leave `<name>.key.tmp-<pid>-<n>` behind, and a restarted
/// daemon often gets the same pid. Those leftovers must not block
/// creating or saving the key.
#[test]
fn crash_leftovers_do_not_block_writes() {
    let home = tempfile::tempdir().unwrap();
    let store = KeyStore::open(home.path());
    let path = store.path(KeyKind::Node, "laptop").unwrap();
    let dir = path.parent().unwrap();
    std::fs::create_dir_all(dir).unwrap();
    let pid = std::process::id();
    for n in 0..48 {
        std::fs::write(dir.join(format!("laptop.key.tmp-{pid}-{n}")), b"junk").unwrap();
    }
    let made = store.load_or_create(KeyKind::Node, "laptop").unwrap();
    assert_eq!(
        store
            .load(KeyKind::Node, "laptop")
            .unwrap()
            .unwrap()
            .public(),
        made.public()
    );
    let chosen = Keypair::from_seed(KeyKind::Node, &[9u8; 32]);
    store.save(&chosen, "laptop").unwrap();
    assert_eq!(
        store
            .load(KeyKind::Node, "laptop")
            .unwrap()
            .unwrap()
            .public(),
        chosen.public()
    );
}

#[test]
fn racing_load_or_create_calls_agree_on_one_key() {
    let home = tempfile::tempdir().unwrap();
    let store = KeyStore::open(home.path());
    let barrier = std::sync::Barrier::new(8);
    let keys: Vec<_> = std::thread::scope(|s| {
        let handles: Vec<_> = (0..8)
            .map(|_| {
                s.spawn(|| {
                    barrier.wait();
                    store
                        .load_or_create(KeyKind::Node, "laptop")
                        .unwrap()
                        .public()
                })
            })
            .collect();
        handles.into_iter().map(|h| h.join().unwrap()).collect()
    });
    assert!(keys.iter().all(|k| *k == keys[0]), "keys differ: {keys:?}");
    let on_disk = store.load(KeyKind::Node, "laptop").unwrap().unwrap();
    assert_eq!(on_disk.public(), keys[0]);
}
