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
use crate::error::{FsError, StoreError};
use crate::kernel::{Hash, WorkspaceRef};

/// Temp file counter, shared by every `BlobStore` in the process so two
/// stores on one space never pick the same temp name (a name that exists
/// anyway, say left by another process with a reused pid, is skipped up to
/// [`TEMP_RETRIES`] times).
static NEXT: AtomicU64 = AtomicU64::new(0);

/// How many times a temp name that exists already is skipped.
const TEMP_RETRIES: u32 = 3;

/// The name of the file holding a space's key text.
const KEY_FILE: &str = "WORKSPACE";

/// Whose blobs: a workspace (all its revisions), or imported 0.5 data by path.
///
/// `Imported` is keyed by the path's text as given: `/a/b` and `/a/b/` (or
/// `C:\A` and `c:\a` on Windows) are separate spaces, and two non-UTF-8
/// paths that differ only in invalid bytes share one. The importer (Plan 13)
/// must pass a canonical path.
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
/// facade caches them): `open` clears `tmp/`, which would fail a write that
/// another live store on the same space has in flight at that moment. Two
/// stores opened before either writes do not collide (the temp counter is
/// process-wide).
///
/// On Unix blobs are created `0600` and the folders `0700`: blobs hold
/// snapshots of user files, some of which (keys, `.env`) are private.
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
        let new_blobs_dir = make_dirs(blobs_dir)?;
        make_dirs(&tmp)?;
        let name = root.join(KEY_FILE);
        match fs::read_to_string(&name) {
            Ok(found) if found == key => {}
            Ok(found) => return Err(StoreError::WorkspaceMismatch { path: root, found }),
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                // A new space: make `WORKSPACE`, `tmp/` and the space's own
                // folder entry durable, up to a `blobs_dir` made just now.
                atomic::write(&name, key.as_bytes())?;
                sync_dir(&root)?;
                sync_dir(blobs_dir)?;
                if new_blobs_dir
                    && let Some(parent) = blobs_dir.parent().filter(|p| !p.as_os_str().is_empty())
                {
                    sync_dir(parent)?;
                }
            }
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

    /// Whether a file exists for `hash`. It says nothing of the file's
    /// health: a truncated blob counts, though [`BlobStore::put`] would
    /// write it again and [`BlobStore::get`] would fail. To make sure a blob
    /// is whole, `put` it (cheap when it is) instead of checking `has` first.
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

    /// The blob's bytes, checked against its hash; `None` if absent. Reads
    /// the whole blob into memory (a streaming reader may come later).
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
            let mut options = File::options();
            options.write(true).create_new(true);
            #[cfg(unix)]
            std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
            match options.open(&path) {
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
            return Err(io::Error::other(FsError::NoFolder { path: dest }));
        };
        let fresh = make_dirs(dir)?;
        match atomic::replace(tmp, &dest) {
            // Another writer of the same hash won the rename.
            Err(_) if self.is_settled(hash, len) => Ok(()),
            Err(e) => Err(e),
            Ok(()) => {
                sync_dir(dir)?;
                // The first blob of a prefix also needs the prefix folder's
                // entry in the root to survive a crash.
                if fresh {
                    sync_dir(&self.root)?;
                }
                Ok(())
            }
        }
    }
}

/// Creates `dir` and its missing parents (`0700` on Unix); true when `dir`
/// did not exist before.
fn make_dirs(dir: &Path) -> io::Result<bool> {
    if dir.is_dir() {
        return Ok(false);
    }
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(dir)?;
    Ok(true)
}

/// [`atomic::sync_dir`], recorded for the tests of this module.
fn sync_dir(dir: &Path) -> io::Result<()> {
    #[cfg(test)]
    tests::SYNCED.with(|s| s.borrow_mut().push(dir.to_path_buf()));
    atomic::sync_dir(dir)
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

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    thread_local! {
        /// The folders [`sync_dir`] synced on this thread.
        pub(super) static SYNCED: RefCell<Vec<PathBuf>> = const { RefCell::new(Vec::new()) };
    }

    fn take_synced() -> Vec<PathBuf> {
        SYNCED.with(|s| std::mem::take(&mut *s.borrow_mut()))
    }

    fn space() -> BlobSpace {
        BlobSpace::Workspace("ws://o/n/w".parse().unwrap())
    }

    #[test]
    fn opening_a_new_space_syncs_its_folder_entries() {
        let dir = tempfile::tempdir().unwrap();
        let blobs = dir.path().join("blobs");
        take_synced();
        let b = BlobStore::open(&blobs, &space()).unwrap();
        let synced = take_synced();
        assert!(synced.contains(&b.root().to_path_buf()), "{synced:?}");
        assert!(synced.contains(&blobs), "{synced:?}");
        assert!(synced.contains(&dir.path().to_path_buf()), "{synced:?}");
        // Reopening an existing space syncs nothing.
        drop(b);
        BlobStore::open(&blobs, &space()).unwrap();
        assert!(take_synced().is_empty());
    }

    #[test]
    fn the_first_blob_of_a_prefix_syncs_the_root() {
        let dir = tempfile::tempdir().unwrap();
        let b = BlobStore::open(dir.path(), &space()).unwrap();
        let first = b"first".as_slice();
        let prefix = &Hash::of(first).to_string()[..2];
        // Another blob with the same 2-hex prefix.
        let second = (0u32..)
            .map(|i| format!("other {i}").into_bytes())
            .find(|c| &Hash::of(c).to_string()[..2] == prefix)
            .unwrap();
        take_synced();
        b.put(first).unwrap();
        let synced = take_synced();
        assert!(synced.contains(&b.root().join(prefix)), "{synced:?}");
        assert!(synced.contains(&b.root().to_path_buf()), "{synced:?}");
        b.put(&second).unwrap();
        assert_eq!(take_synced(), vec![b.root().join(prefix)]);
        // A dedupe hit syncs nothing.
        b.put(first).unwrap();
        assert!(take_synced().is_empty());
    }

    #[test]
    fn a_temp_name_that_exists_is_skipped() {
        let dir = tempfile::tempdir().unwrap();
        let b = BlobStore::open(dir.path(), &space()).unwrap();
        let next = NEXT.load(Ordering::Relaxed);
        let pid = std::process::id();
        for n in next..next + u64::from(TEMP_RETRIES) {
            fs::write(b.root().join("tmp").join(format!("{pid}-{n}.tmp")), b"x").unwrap();
        }
        let h = b.put(b"skips taken names").unwrap();
        assert_eq!(b.get(&h).unwrap().unwrap(), b"skips taken names");
    }

    #[cfg(unix)]
    #[test]
    fn blobs_and_their_folders_are_private() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let blobs = dir.path().join("blobs");
        let b = BlobStore::open(&blobs, &space()).unwrap();
        let h = b.put(b"secret").unwrap();
        let src = dir.path().join("src");
        fs::write(&src, b"secret too").unwrap();
        let h2 = b.put_file(&src).unwrap();
        let mode = |p: &Path| fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&b.path_of(&h)), 0o600);
        assert_eq!(mode(&b.path_of(&h2)), 0o600);
        assert_eq!(mode(b.path_of(&h).parent().unwrap()), 0o700);
        assert_eq!(mode(b.root()), 0o700);
        assert_eq!(mode(&b.root().join("tmp")), 0o700);
        assert_eq!(mode(&blobs), 0o700);
    }
}
