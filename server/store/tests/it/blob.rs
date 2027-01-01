// server/store/tests/blob.rs
#![allow(clippy::unwrap_used, clippy::expect_used)]

use h7_store::StoreError;
use h7_store::blob::*;

fn ws(handle: &str) -> BlobSpace {
    BlobSpace::Workspace(handle.parse().unwrap())
}

fn is_empty(dir: &std::path::Path) -> bool {
    std::fs::read_dir(dir).unwrap().next().is_none()
}

// Put/get, missing blobs, put_file and space separation are the blob
// contract (tests/contract_blob.rs, real and fake). This file keeps what only
// the files show.

#[test]
fn a_blob_lives_at_its_hash_path_and_leaves_no_temp() {
    let dir = tempfile::tempdir().unwrap();
    let b = BlobStore::open(dir.path(), &ws("ws://you/laptop/h7@main")).unwrap();
    let h = b.put(b"hello").unwrap();
    let name = h.to_string();
    assert_eq!(b.path_of(&h), b.root().join(&name[..2]).join(&name[2..]));
    assert!(is_empty(&b.root().join("tmp")));
}

#[test]
fn a_changed_blob_is_corrupt() {
    let dir = tempfile::tempdir().unwrap();
    let b = BlobStore::open(dir.path(), &ws("ws://o/n/w")).unwrap();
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
    assert!(is_empty(&b.root().join("tmp")));
}

#[test]
fn put_file_of_a_missing_source_leaves_no_temp() {
    let dir = tempfile::tempdir().unwrap();
    let b = BlobStore::open(dir.path(), &ws("ws://o/n/w")).unwrap();
    let _ = b.put_file(&dir.path().join("nope"));
    assert!(is_empty(&b.root().join("tmp")));
}

#[test]
fn a_space_lives_in_a_folder_named_by_its_key() {
    let dir = tempfile::tempdir().unwrap();
    let a = BlobStore::open(dir.path(), &ws("ws://you/laptop/a@main")).unwrap();
    let a42 = BlobStore::open(dir.path(), &ws("ws://you/laptop/a@42")).unwrap();
    let c = BlobStore::open(dir.path(), &ws("ws://you/laptop/c@main")).unwrap();
    let imported = BlobStore::open(dir.path(), &BlobSpace::Imported("/home/you/a".into())).unwrap();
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
    assert!(is_empty(&root.join("tmp")));
    assert!(!root.join("WORKSPACE.1-1.tmp").exists());
    std::fs::write(root.join("WORKSPACE"), "ws://o/n/other").unwrap();
    assert!(matches!(
        BlobStore::open(dir.path(), &space),
        Err(StoreError::WorkspaceMismatch { .. })
    ));
}
