// server/store/tests/blob.rs
#![allow(clippy::unwrap_used, clippy::expect_used)]

use h7_store::StoreError;
use h7_store::blob::*;
use h7_store::kernel::Hash;

fn ws(handle: &str) -> BlobSpace {
    BlobSpace::Workspace(handle.parse().unwrap())
}

#[test]
fn put_then_get_round_trips_and_is_idempotent() {
    let dir = tempfile::tempdir().unwrap();
    let b = BlobStore::open(dir.path(), &ws("ws://you/laptop/h7@main")).unwrap();
    let h = b.put(b"hello").unwrap();
    assert_eq!(h, Hash::of(b"hello"));
    assert_eq!(b.put(b"hello").unwrap(), h);
    assert!(b.has(&h));
    assert_eq!(b.get(&h).unwrap().unwrap(), b"hello");
    let name = h.to_string();
    assert_eq!(b.path_of(&h), b.root().join(&name[..2]).join(&name[2..]));
    assert!(std::fs::read_dir(b.root().join("tmp")).unwrap().next().is_none());
}

#[test]
fn missing_blob_is_none_and_a_changed_one_is_corrupt() {
    let dir = tempfile::tempdir().unwrap();
    let b = BlobStore::open(dir.path(), &ws("ws://o/n/w")).unwrap();
    assert!(b.get(&Hash([1; 32])).unwrap().is_none());
    let h = b.put(b"data").unwrap();
    std::fs::write(b.path_of(&h), b"tampered").unwrap();
    assert!(matches!(b.get(&h), Err(StoreError::BlobCorrupt { .. })));
}

#[test]
fn put_rewrites_a_blob_whose_length_changed() {
    let dir = tempfile::tempdir().unwrap();
    let b = BlobStore::open(dir.path(), &ws("ws://o/n/w")).unwrap();
    let h = b.put(b"data").unwrap();
    std::fs::write(b.path_of(&h), b"truncated or grown").unwrap();
    assert_eq!(b.put(b"data").unwrap(), h);
    assert_eq!(b.get(&h).unwrap().unwrap(), b"data");
    std::fs::write(b.path_of(&h), b"da").unwrap();
    let src = dir.path().join("src.bin");
    std::fs::write(&src, b"data").unwrap();
    assert_eq!(b.put_file(&src).unwrap(), h);
    assert_eq!(b.get(&h).unwrap().unwrap(), b"data");
    assert!(std::fs::read_dir(b.root().join("tmp")).unwrap().next().is_none());
}

#[test]
fn put_file_streams_and_matches_put() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("big.bin");
    let data: Vec<u8> = (0..(1 << 20) + 17).map(|i| (i % 251) as u8).collect();
    std::fs::write(&src, &data).unwrap();
    let b = BlobStore::open(&dir.path().join("blobs"), &ws("ws://o/n/w")).unwrap();
    let h = b.put_file(&src).unwrap();
    assert_eq!(h, Hash::of(&data));
    assert_eq!(b.get(&h).unwrap().unwrap(), data);
}

#[test]
fn put_file_of_a_missing_source_is_an_error_and_leaves_no_temp() {
    let dir = tempfile::tempdir().unwrap();
    let b = BlobStore::open(dir.path(), &ws("ws://o/n/w")).unwrap();
    assert!(matches!(
        b.put_file(&dir.path().join("nope")),
        Err(StoreError::Io(_))
    ));
    assert!(std::fs::read_dir(b.root().join("tmp")).unwrap().next().is_none());
}

#[test]
fn workspaces_are_separate_and_revisions_share_one_space() {
    let dir = tempfile::tempdir().unwrap();
    let a = BlobStore::open(dir.path(), &ws("ws://you/laptop/a@main")).unwrap();
    let a42 = BlobStore::open(dir.path(), &ws("ws://you/laptop/a@42")).unwrap();
    let c = BlobStore::open(dir.path(), &ws("ws://you/laptop/c@main")).unwrap();
    let imported =
        BlobStore::open(dir.path(), &BlobSpace::Imported("/home/you/a".into())).unwrap();
    assert_eq!(a.root(), a42.root());
    assert_ne!(a.root(), c.root());
    assert_ne!(a.root(), imported.root());
    assert_eq!(
        a.root(),
        dir.path().join(workspace_key(&ws("ws://you/laptop/a")))
    );
    assert_eq!(workspace_key(&ws("ws://o/n/x")).len(), 32);
    assert_eq!(
        std::fs::read_to_string(a.root().join("WORKSPACE")).unwrap(),
        "ws://you/laptop/a"
    );
    assert_eq!(BlobSpace::Imported("/p".into()).key_text(), "import:/p");
    let h = a.put(b"only in a").unwrap();
    assert!(a42.has(&h));
    assert!(!c.has(&h));
}

#[test]
fn two_stores_on_one_space_in_one_process_do_not_collide() {
    let dir = tempfile::tempdir().unwrap();
    let a = BlobStore::open(dir.path(), &ws("ws://o/n/w@1")).unwrap();
    let b = BlobStore::open(dir.path(), &ws("ws://o/n/w@2")).unwrap();
    let ha = a.put(b"first").unwrap();
    let hb = b.put(b"second").unwrap();
    assert_eq!(a.get(&hb).unwrap().unwrap(), b"second");
    assert_eq!(b.get(&ha).unwrap().unwrap(), b"first");
}

#[test]
fn reopen_keeps_blobs_clears_leftover_temps_and_checks_the_key() {
    let dir = tempfile::tempdir().unwrap();
    let space = ws("ws://o/n/w");
    let h = BlobStore::open(dir.path(), &space)
        .unwrap()
        .put(b"kept")
        .unwrap();
    let root = dir.path().join(workspace_key(&space));
    std::fs::write(root.join("tmp").join("1-1.tmp"), b"crashed").unwrap();
    std::fs::write(root.join("WORKSPACE.1-1.tmp"), b"crashed").unwrap();
    let b = BlobStore::open(dir.path(), &space).unwrap();
    assert_eq!(b.get(&h).unwrap().unwrap(), b"kept");
    assert!(std::fs::read_dir(root.join("tmp")).unwrap().next().is_none());
    assert!(!root.join("WORKSPACE.1-1.tmp").exists());
    std::fs::write(root.join("WORKSPACE"), "ws://o/n/other").unwrap();
    assert!(matches!(
        BlobStore::open(dir.path(), &space),
        Err(StoreError::WorkspaceMismatch { .. })
    ));
}
