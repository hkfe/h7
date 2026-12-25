//! Content-addressed blobs (blake3) in `H7_HOME/blobs/<space key>/`, for
//! rewind/undo file snapshots and large payloads (spec 6). Never touches the
//! user's repo. A blob is written to `tmp/`, synced, renamed to
//! `<2 hex>/<62 hex>` and its folder synced; a blob that exists already is
//! not written again. One space per workspace (every revision shares it).
//!
//! Every method is blocking (`atomic::replace` may sleep about 1.1 s on
//! Windows): call it from `spawn_blocking` or the store's own thread.

use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use crate::atomic;
use crate::error::StoreError;
use crate::kernel::{Hash, WorkspaceRef};

/// Temp file counter, shared by every `BlobStore` in the process so two
/// stores on one space never pick the same temp name.
static NEXT: AtomicU64 = AtomicU64::new(0);

/// How many times a temp name that exists already is skipped.
const TEMP_RETRIES: u32 = 3;

/// The name of the file holding a space's key text.
const KEY_FILE: &str = "WORKSPACE";

/// Whose blobs: a workspace (all its revisions), or imported 0.5 data by path.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BlobSpace {
    Workspace(WorkspaceRef),
    Imported(PathBuf),
}

impl BlobSpace {
    /// The text the folder is named by: the handle without its rev, or `import:<path>`.
    pub fn key_text(&self) -> String {
        match self {
            Self::Workspace(w) => w.latest().to_string(),
            Self::Imported(p) => format!("import:{}", p.to_string_lossy()),
        }
    }
}

/// The folder name for a blob space: 32 hex chars of blake3 of its key text.
pub fn workspace_key(space: &BlobSpace) -> String {
    let mut key = Hash::of(space.key_text().as_bytes()).to_string();
    key.truncate(32);
    key
}

/// The blobs of one space. Keep one per space per process (the `Store`
/// facade caches them): `open` clears `tmp/`, which would fail the write
/// of another live store on the same space.
#[derive(Debug)]
pub struct BlobStore {
    root: PathBuf,
}

impl BlobStore {
    /// Opens (creating) the folder of `space` under `blobs_dir`, checks its
    /// `WORKSPACE` key, and removes temp files left by a crashed writer.
    pub fn open(blobs_dir: &Path, space: &BlobSpace) -> Result<Self, StoreError> {
        let key = space.key_text();
        let root = blobs_dir.join(workspace_key(space));
        let tmp = root.join("tmp");
        fs::create_dir_all(&tmp)?;
        let name = root.join(KEY_FILE);
        match fs::read_to_string(&name) {
            Ok(found) if found == key => {}
            Ok(found) => return Err(StoreError::WorkspaceMismatch { path: root, found }),
            Err(e) if e.kind() == io::ErrorKind::NotFound => atomic::write(&name, key.as_bytes())?,
            Err(e) => return Err(e.into()),
        }
        for entry in fs::read_dir(&tmp)?.flatten() {
            let _ = fs::remove_file(entry.path());
        }
        atomic::remove_temps(&root, |n| n == KEY_FILE);
        Ok(Self { root })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Where a blob lives: `<root>/<first 2 hex>/<other 62 hex>`.
    pub fn path_of(&self, hash: &Hash) -> PathBuf {
        let h = hash.to_string();
        self.root.join(&h[..2]).join(&h[2..])
    }

    pub fn has(&self, hash: &Hash) -> bool {
        self.path_of(hash).is_file()
    }

    /// Stores `bytes` and returns their hash. A blob that exists with the
    /// right length is kept as is; one whose length changed (see
    /// [`StoreError::BlobCorrupt`]) is written again. Same-length tampering
    /// is caught by [`BlobStore::get`], not repaired here: that would mean
    /// reading the whole blob on every dedupe hit.
    pub fn put(&self, bytes: &[u8]) -> Result<Hash, StoreError> {
        let hash = Hash::of(bytes);
        if self.is_settled(&hash, bytes.len() as u64) {
            return Ok(hash);
        }
        let (tmp, mut f) = self.temp()?;
        let written = f.write_all(bytes).and_then(|()| f.sync_all());
        drop(f);
        self.settle(&tmp, written, &hash, bytes.len() as u64)?;
        Ok(hash)
    }

    /// Copies `src` in, hashing as it streams (no whole-file buffer). Same
    /// dedupe and repair rules as [`BlobStore::put`].
    pub fn put_file(&self, src: &Path) -> Result<Hash, StoreError> {
        let mut input = File::open(src)?;
        let (tmp, mut f) = self.temp()?;
        let mut hasher = blake3::Hasher::new();
        let written = copy_hashing(&mut input, &mut f, &mut hasher);
        drop(f);
        let hash = Hash(hasher.finalize().into());
        let len = written.as_ref().map_or(0, |n| *n);
        self.settle(&tmp, written.map(|_| ()), &hash, len)?;
        Ok(hash)
    }

    /// The blob's bytes, checked against its hash; `None` if absent.
    pub fn get(&self, hash: &Hash) -> Result<Option<Vec<u8>>, StoreError> {
        let bytes = match fs::read(self.path_of(hash)) {
            Ok(b) => b,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e.into()),
        };
        if Hash::of(&bytes) != *hash {
            return Err(StoreError::BlobCorrupt {
                hash: hash.to_string(),
            });
        }
        Ok(Some(bytes))
    }

    /// True when the blob's file exists with `len` bytes.
    fn is_settled(&self, hash: &Hash, len: u64) -> bool {
        fs::metadata(self.path_of(hash)).is_ok_and(|m| m.is_file() && m.len() == len)
    }

    /// A new temp file in `tmp/`, named `<pid>-<n>.tmp`.
    fn temp(&self) -> io::Result<(PathBuf, File)> {
        let mut retries = 0;
        loop {
            let n = NEXT.fetch_add(1, Ordering::Relaxed);
            let path = self
                .root
                .join("tmp")
                .join(format!("{}-{n}.tmp", std::process::id()));
            match File::options().write(true).create_new(true).open(&path) {
                Ok(f) => return Ok((path, f)),
                Err(e) if retries < TEMP_RETRIES && e.kind() == io::ErrorKind::AlreadyExists => {
                    retries += 1;
                }
                Err(e) => return Err(e),
            }
        }
    }

    /// Moves a synced temp file into place and syncs its folder (or drops
    /// the temp file if the blob exists), then removes whatever is left of
    /// the temp file.
    fn settle(
        &self,
        tmp: &Path,
        written: io::Result<()>,
        hash: &Hash,
        len: u64,
    ) -> Result<(), StoreError> {
        let done = written.and_then(|()| self.settle_inner(tmp, hash, len));
        // NotFound after a successful rename: nothing to do.
        let _ = fs::remove_file(tmp);
        done.map_err(StoreError::from)
    }

    fn settle_inner(&self, tmp: &Path, hash: &Hash, len: u64) -> io::Result<()> {
        if self.is_settled(hash, len) {
            return Ok(());
        }
        let dest = self.path_of(hash);
        let Some(dir) = dest.parent() else {
            return Err(io::Error::other("blob path has no folder"));
        };
        fs::create_dir_all(dir)?;
        match atomic::replace(tmp, &dest) {
            // Another writer of the same hash won the rename.
            Err(_) if self.is_settled(hash, len) => Ok(()),
            Err(e) => Err(e),
            Ok(()) => atomic::sync_dir(dir),
        }
    }
}

/// Copies `input` to `out` in 64 KiB chunks, feeding `hasher` too, then
/// syncs `out`. Returns the number of bytes copied.
fn copy_hashing(input: &mut File, out: &mut File, hasher: &mut blake3::Hasher) -> io::Result<u64> {
    let mut buf = vec![0u8; 64 * 1024];
    let mut total = 0u64;
    loop {
        let n = match input.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        };
        let chunk = buf.get(..n).unwrap_or_default();
        hasher.update(chunk);
        out.write_all(chunk)?;
        total += n as u64;
    }
    out.sync_all()?;
    Ok(total)
}
