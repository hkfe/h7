// server/store/tests/contract_blob.rs
//! The blob contract, run against the real `BlobStore` and the fake.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use h7_store::StoreError;
use h7_store::blob::BlobSpace;
use h7_store::kernel::Hash;
use h7_store::testing::{BlobHarness, Blobs, FakeBlobs, RealBlobs, TempDir};

fn ws(handle: &str) -> BlobSpace {
    BlobSpace::Workspace(handle.parse().unwrap())
}

fn put_returns_the_content_hash_and_is_idempotent<H: BlobHarness>() {
    let h = H::new().unwrap();
    let b = h.open(&ws("ws://you/laptop/h7@main")).unwrap();
    let hash = b.put(b"hello").unwrap();
    assert_eq!(hash, Hash::of(b"hello"));
    assert_eq!(b.put(b"hello").unwrap(), hash);
    assert!(b.has(&hash));
    assert_eq!(b.get(&hash).unwrap().unwrap(), b"hello");
}

fn a_missing_blob_is_none<H: BlobHarness>() {
    let h = H::new().unwrap();
    let b = h.open(&ws("ws://o/n/w")).unwrap();
    assert!(b.get(&Hash([1; 32])).unwrap().is_none());
    assert!(!b.has(&Hash([1; 32])));
}

fn put_file_stores_what_put_stores<H: BlobHarness>() {
    let src_dir = TempDir::new().unwrap();
    let src = src_dir.path().join("big.bin");
    let data: Vec<u8> = (0..(1 << 20) + 17).map(|i| (i % 251) as u8).collect();
    std::fs::write(&src, &data).unwrap();
    let h = H::new().unwrap();
    let b = h.open(&ws("ws://o/n/w")).unwrap();
    let hash = b.put_file(&src).unwrap();
    assert_eq!(hash, Hash::of(&data));
    assert_eq!(b.get(&hash).unwrap().unwrap(), data);
    assert_eq!(b.put(&data).unwrap(), hash);
}

fn put_file_of_a_missing_source_is_an_error<H: BlobHarness>() {
    let src_dir = TempDir::new().unwrap();
    let h = H::new().unwrap();
    let b = h.open(&ws("ws://o/n/w")).unwrap();
    let err = b.put_file(&src_dir.path().join("nope")).unwrap_err();
    assert!(matches!(err, StoreError::Io(_)), "{err:?}");
}

fn workspaces_are_separate_and_revisions_share_one_space<H: BlobHarness>() {
    let h = H::new().unwrap();
    let a = h.open(&ws("ws://you/laptop/a@main")).unwrap();
    let a42 = h.open(&ws("ws://you/laptop/a@42")).unwrap();
    let c = h.open(&ws("ws://you/laptop/c@main")).unwrap();
    let imported = h.open(&BlobSpace::Imported("/home/you/a".into())).unwrap();
    let only_a = a.put(b"only in a").unwrap();
    assert!(a42.has(&only_a));
    assert_eq!(a42.get(&only_a).unwrap().unwrap(), b"only in a");
    assert!(!c.has(&only_a));
    assert!(c.get(&only_a).unwrap().is_none());
    assert!(!imported.has(&only_a));
    let only_c = c.put(b"only in c").unwrap();
    assert!(!a.has(&only_c));
}

macro_rules! contract {
    ($($name:ident),* $(,)?) => {
        mod real {
            $(
                #[test]
                fn $name() {
                    super::$name::<super::RealBlobs>()
                }
            )*
        }
        mod fake {
            $(
                #[test]
                fn $name() {
                    super::$name::<super::FakeBlobs>()
                }
            )*
        }
    };
}

contract!(
    put_returns_the_content_hash_and_is_idempotent,
    a_missing_blob_is_none,
    put_file_stores_what_put_stores,
    put_file_of_a_missing_source_is_an_error,
    workspaces_are_separate_and_revisions_share_one_space,
);
