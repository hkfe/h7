//! [`Blobs`] for the real [`BlobStore`], the in-memory fake, and their
//! harnesses.

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard};

use super::{BlobHarness, Blobs, TempDir};
use crate::blob::{BlobSpace, BlobStore, workspace_key};
use crate::error::StoreError;
use crate::kernel::Hash;

impl Blobs for BlobStore {
    fn put(&self, bytes: &[u8]) -> Result<Hash, StoreError> {
        BlobStore::put(self, bytes)
    }

    fn put_file(&self, src: &Path) -> Result<Hash, StoreError> {
        BlobStore::put_file(self, src)
    }

    fn get(&self, hash: &Hash) -> Result<Option<Vec<u8>>, StoreError> {
        BlobStore::get(self, hash)
    }

    fn has(&self, hash: &Hash) -> bool {
        BlobStore::has(self, hash)
    }
}

type Spaces = HashMap<String, HashMap<Hash, Vec<u8>>>;

/// An in-memory [`Blobs`]: one map per blob space, keyed like the real
/// folders (all revisions of a workspace share one space). Clones, and the
/// stores [`FakeBlobStore::open`] returns, share the same storage.
#[derive(Clone, Debug)]
pub struct FakeBlobStore {
    key: String,
    spaces: Arc<Mutex<Spaces>>,
}

/// A fake blob store for `space`, on new, empty storage.
pub fn fake_blob_store(space: &BlobSpace) -> FakeBlobStore {
    FakeBlobStore {
        key: workspace_key(space),
        spaces: Arc::default(),
    }
}

impl FakeBlobStore {
    /// Another space on the same storage (like `BlobStore::open` on the
    /// same blobs folder).
    pub fn open(&self, space: &BlobSpace) -> FakeBlobStore {
        FakeBlobStore {
            key: workspace_key(space),
            spaces: self.spaces.clone(),
        }
    }

    fn spaces(&self) -> MutexGuard<'_, Spaces> {
        self.spaces.lock().unwrap_or_else(|e| e.into_inner())
    }
}

impl Blobs for FakeBlobStore {
    fn put(&self, bytes: &[u8]) -> Result<Hash, StoreError> {
        let hash = Hash::of(bytes);
        self.spaces()
            .entry(self.key.clone())
            .or_default()
            .entry(hash)
            .or_insert_with(|| bytes.to_vec());
        Ok(hash)
    }

    fn put_file(&self, src: &Path) -> Result<Hash, StoreError> {
        let bytes = std::fs::read(src)?;
        self.put(&bytes)
    }

    fn get(&self, hash: &Hash) -> Result<Option<Vec<u8>>, StoreError> {
        Ok(self
            .spaces()
            .get(&self.key)
            .and_then(|s| s.get(hash))
            .cloned())
    }

    fn has(&self, hash: &Hash) -> bool {
        self.spaces()
            .get(&self.key)
            .is_some_and(|s| s.contains_key(hash))
    }
}

/// The real [`BlobStore`] on a temp blobs folder, for the contract suite.
pub struct RealBlobs {
    dir: TempDir,
}

impl BlobHarness for RealBlobs {
    type Blobs = BlobStore;

    fn new() -> Result<Self, StoreError> {
        Ok(Self {
            dir: TempDir::new()?,
        })
    }

    fn open(&self, space: &BlobSpace) -> Result<BlobStore, StoreError> {
        BlobStore::open(self.dir.path(), space)
    }
}

/// [`FakeBlobStore`] storage as a harness for the contract suite.
pub struct FakeBlobs {
    spaces: Arc<Mutex<Spaces>>,
}

impl BlobHarness for FakeBlobs {
    type Blobs = FakeBlobStore;

    fn new() -> Result<Self, StoreError> {
        Ok(Self {
            spaces: Arc::default(),
        })
    }

    fn open(&self, space: &BlobSpace) -> Result<FakeBlobStore, StoreError> {
        Ok(FakeBlobStore {
            key: workspace_key(space),
            spaces: self.spaces.clone(),
        })
    }
}
