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

#[test]
fn bad_names_are_refused() {
    let home = tempfile::tempdir().unwrap();
    let store = KeyStore::open(home.path());
    let long = "x".repeat(65);
    for name in [
        "",
        "../x",
        "A",
        "a/b",
        "a.b",
        long.as_str(),
        "con",
        "nul",
        "aux",
        "prn",
        "com1",
        "lpt9",
    ] {
        assert!(
            matches!(
                store.path(KeyKind::Node, name),
                Err(IdentityError::BadName(_))
            ),
            "{name:?} was accepted"
        );
    }
}

#[test]
fn a_corrupt_key_file_is_a_coded_error() {
    let home = tempfile::tempdir().unwrap();
    let store = KeyStore::open(home.path());
    let path = store.path(KeyKind::Node, "laptop").unwrap();
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, b"short").unwrap();
    let err = store.load(KeyKind::Node, "laptop").unwrap_err();
    assert!(matches!(err, IdentityError::BadKeyFile { .. }));
    assert!(err.to_string().starts_with("h7/identity_bad_key"));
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

#[test]
fn names_near_device_names_are_fine() {
    let home = tempfile::tempdir().unwrap();
    let store = KeyStore::open(home.path());
    for name in ["con1", "console", "nul-0", "com10", "lpt", "aux_"] {
        assert!(store.path(KeyKind::Node, name).is_ok(), "{name:?} refused");
    }
}

/// A crash can leave `<name>.key.tmp-<pid>-<n>` behind, and a restarted
/// daemon often gets the same pid. Those leftovers must not block
/// creating or saving the key.
#[test]
fn leftover_temp_files_do_not_block_writes() {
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

#[test]
fn an_oversized_key_file_is_refused() {
    let home = tempfile::tempdir().unwrap();
    let store = KeyStore::open(home.path());
    let path = store.path(KeyKind::Node, "laptop").unwrap();
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, [0u8; 33]).unwrap();
    assert!(matches!(
        store.load(KeyKind::Node, "laptop"),
        Err(IdentityError::BadKeyFile { .. })
    ));
    std::fs::write(&path, vec![0u8; 1 << 20]).unwrap();
    assert!(matches!(
        store.load(KeyKind::Node, "laptop"),
        Err(IdentityError::BadKeyFile { .. })
    ));
}
