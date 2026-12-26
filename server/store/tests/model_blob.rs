//! Model-based test of `BlobStore`: random op sequences over three spaces
//! (two workspaces and one imported path, all in one `blobs_dir`) are run
//! against the real store and an in-memory map, and the two must agree.
//!
//! Cases: `PROPTEST_CASES` when set (nightly), else 32.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use h7_store::StoreError;
use h7_store::blob::*;
use h7_store::kernel::Hash;
use proptest::prelude::*;
use proptest::test_runner::Config;

/// Number of spaces in the model.
const SPACES: usize = 3;

/// The space with index `i`, as a handle with an optional rev (every rev of
/// a workspace shares one space; an imported path has no rev).
fn space_at(i: usize, rev: Option<u8>) -> BlobSpace {
    let rev = rev.map(|r| format!("@{r}")).unwrap_or_default();
    match i {
        0 => BlobSpace::Workspace(format!("ws://you/laptop/alpha{rev}").parse().unwrap()),
        1 => BlobSpace::Workspace(format!("ws://you/laptop/beta{rev}").parse().unwrap()),
        _ => BlobSpace::Imported(PathBuf::from("/home/you/old-h7")),
    }
}

/// Where the bytes of a put come from: a per-case pool (so duplicates are
/// common, within one space and across spaces) or fresh random bytes.
#[derive(Clone, Debug)]
enum Src {
    Pool(usize),
    Fresh(Vec<u8>),
}

/// The hash a get or has asks for: one the model knows in some space (any
/// space, so isolation is checked), a pool entry's hash (maybe never put), or
/// random.
#[derive(Clone, Debug)]
enum Target {
    Known(usize),
    PoolHash(usize),
    Random([u8; 32]),
}

#[derive(Clone, Debug)]
enum Op {
    Put {
        space: usize,
        src: Src,
    },
    PutFile {
        space: usize,
        src: Src,
    },
    Get {
        space: usize,
        target: Target,
    },
    Has {
        space: usize,
        target: Target,
    },
    /// Drop and reopen the space, by a handle with `rev`; with `stale`, a
    /// leftover temp file is planted first (a crashed writer's).
    Reopen {
        space: usize,
        rev: Option<u8>,
        stale: bool,
    },
    /// Write a foreign key text into the space's `WORKSPACE` file: opening
    /// must fail with the coded error. The file is then put back.
    ForeignKey {
        space: usize,
        which: usize,
    },
}

fn bytes() -> impl Strategy<Value = Vec<u8>> {
    prop_oneof![
        1 => Just(Vec::new()),
        2 => proptest::collection::vec(any::<u8>(), 0..64),
        3 => proptest::collection::vec(any::<u8>(), 0..4096),
    ]
}

fn src() -> impl Strategy<Value = Src> {
    prop_oneof![
        3 => any::<usize>().prop_map(Src::Pool),
        1 => bytes().prop_map(Src::Fresh),
    ]
}

fn target() -> impl Strategy<Value = Target> {
    prop_oneof![
        3 => any::<usize>().prop_map(Target::Known),
        1 => any::<usize>().prop_map(Target::PoolHash),
        1 => any::<[u8; 32]>().prop_map(Target::Random),
    ]
}

fn op() -> impl Strategy<Value = Op> {
    let sp = 0..SPACES;
    prop_oneof![
        4 => (sp.clone(), src()).prop_map(|(space, src)| Op::Put { space, src }),
        2 => (sp.clone(), src()).prop_map(|(space, src)| Op::PutFile { space, src }),
        3 => (sp.clone(), target()).prop_map(|(space, target)| Op::Get { space, target }),
        2 => (sp.clone(), target()).prop_map(|(space, target)| Op::Has { space, target }),
        1 => (sp.clone(), proptest::option::of(any::<u8>()), any::<bool>())
            .prop_map(|(space, rev, stale)| Op::Reopen { space, rev, stale }),
        1 => (sp, any::<usize>()).prop_map(|(space, which)| Op::ForeignKey { space, which }),
    ]
}

/// The real stores, the model, and the folders they live in.
struct Harness {
    _dir: tempfile::TempDir,
    blobs_dir: PathBuf,
    /// Source files for `put_file`, outside `blobs_dir`.
    srcs: tempfile::TempDir,
    next_src: u64,
    stores: Vec<BlobStore>,
    model: HashMap<usize, HashMap<[u8; 32], Vec<u8>>>,
    pool: Vec<Vec<u8>>,
}

impl Harness {
    fn new(pool: Vec<Vec<u8>>) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let blobs_dir = dir.path().join("blobs");
        let stores = (0..SPACES)
            .map(|i| BlobStore::open(&blobs_dir, &space_at(i, None)).unwrap())
            .collect();
        Self {
            _dir: dir,
            blobs_dir,
            srcs: tempfile::tempdir().unwrap(),
            next_src: 0,
            stores,
            model: HashMap::new(),
            pool,
        }
    }

    fn bytes_of(&self, src: &Src) -> Vec<u8> {
        match src {
            Src::Pool(i) => self.pool[i % self.pool.len()].clone(),
            Src::Fresh(b) => b.clone(),
        }
    }

    fn hash_of(&self, target: &Target) -> Hash {
        match target {
            Target::Known(i) => {
                let mut known: Vec<[u8; 32]> = self
                    .model
                    .values()
                    .flat_map(|m| m.keys().copied())
                    .collect();
                known.sort_unstable();
                known.dedup();
                if known.is_empty() {
                    Hash::of(&self.pool[i % self.pool.len()])
                } else {
                    Hash(known[i % known.len()])
                }
            }
            Target::PoolHash(i) => Hash::of(&self.pool[i % self.pool.len()]),
            Target::Random(h) => Hash(*h),
        }
    }

    /// The model's view of `hash` in `space`.
    fn expected(&self, space: usize, hash: &Hash) -> Option<&Vec<u8>> {
        self.model.get(&space).and_then(|m| m.get(&hash.0))
    }

    fn root_of(&self, i: usize) -> PathBuf {
        self.blobs_dir.join(workspace_key(&space_at(i, None)))
    }

    fn apply(&mut self, op: &Op) {
        match op {
            Op::Put { space, src } => {
                let bytes = self.bytes_of(src);
                let h = self.stores[*space].put(&bytes).unwrap();
                self.after_put(*space, h, bytes);
            }
            Op::PutFile { space, src } => {
                let bytes = self.bytes_of(src);
                let path = self.srcs.path().join(format!("src-{}.bin", self.next_src));
                self.next_src += 1;
                std::fs::write(&path, &bytes).unwrap();
                let h = self.stores[*space].put_file(&path).unwrap();
                // The source is left alone.
                assert_eq!(std::fs::read(&path).unwrap(), bytes);
                self.after_put(*space, h, bytes);
            }
            Op::Get { space, target } => {
                let h = self.hash_of(target);
                let got = self.stores[*space].get(&h).unwrap();
                assert_eq!(
                    got.as_ref(),
                    self.expected(*space, &h),
                    "get {h} in space {space}"
                );
            }
            Op::Has { space, target } => {
                let h = self.hash_of(target);
                assert_eq!(
                    self.stores[*space].has(&h),
                    self.expected(*space, &h).is_some(),
                    "has {h} in space {space}"
                );
            }
            Op::Reopen { space, rev, stale } => {
                let i = *space;
                let rev = if i < 2 { *rev } else { None };
                let root = self.root_of(i);
                if *stale {
                    std::fs::write(root.join("tmp").join("1-1.tmp"), b"crashed writer").unwrap();
                }
                // Drop the old store first (one store per space): a
                // placeholder on another space takes its slot meanwhile.
                self.stores[i] = BlobStore::open(&self.blobs_dir, &space_scratch()).unwrap();
                let reopened = BlobStore::open(&self.blobs_dir, &space_at(i, rev)).unwrap();
                assert_eq!(reopened.root(), root);
                self.stores[i] = reopened;
                assert!(is_empty(&root.join("tmp")), "tmp/ after reopen of {i}");
                self.check_space(i);
            }
            Op::ForeignKey { space, which } => {
                let i = *space;
                let root = self.root_of(i);
                let key_file = root.join("WORKSPACE");
                let own = std::fs::read(&key_file).unwrap();
                assert_eq!(own, space_at(i, None).key_text().as_bytes());
                let own_text = space_at(i, None).key_text();
                let mut foreign: Vec<String> = (0..SPACES)
                    .filter(|j| *j != i)
                    .map(|j| space_at(j, None).key_text())
                    .collect();
                foreign.extend([
                    String::new(),
                    format!("{own_text}\n"),
                    format!("{own_text}@7"),
                    own_text.to_uppercase(),
                    "import:/somewhere/else".to_string(),
                ]);
                let text = &foreign[which % foreign.len()];
                std::fs::write(&key_file, text).unwrap();
                for rev in [None, Some(3)] {
                    match BlobStore::open(&self.blobs_dir, &space_at(i, rev)) {
                        Err(e @ StoreError::WorkspaceMismatch { .. }) => {
                            assert_eq!(e.code(), "h7/store_workspace_mismatch");
                            let StoreError::WorkspaceMismatch { path, found } = e else {
                                unreachable!()
                            };
                            assert_eq!(path, root);
                            assert_eq!(&found, text);
                        }
                        Err(e) => panic!("foreign key {text:?} in space {i}: wrong error {e}"),
                        Ok(_) => panic!("foreign key {text:?} in space {i} opened anyway"),
                    }
                }
                // The failed open changed nothing.
                assert_eq!(std::fs::read_to_string(&key_file).unwrap(), *text);
                std::fs::write(&key_file, own).unwrap();
                self.check_space(i);
            }
        }
        self.check_temps();
    }

    fn after_put(&mut self, space: usize, h: Hash, bytes: Vec<u8>) {
        assert_eq!(h, Hash::of(&bytes), "put returns the blake3 hash");
        let store = &self.stores[space];
        let path = store.path_of(&h);
        assert!(path.starts_with(store.root()), "{path:?} not under root");
        assert_eq!(std::fs::read(&path).unwrap(), bytes);
        // Idempotent: a second put gives the same hash and the same file.
        assert_eq!(store.put(&bytes).unwrap(), h);
        assert_eq!(store.get(&h).unwrap().unwrap(), bytes);
        self.model.entry(space).or_default().insert(h.0, bytes);
    }

    /// Every model blob of `i` is readable from it and only from it.
    fn check_space(&self, i: usize) {
        let store = &self.stores[i];
        for (h, bytes) in self.model.get(&i).into_iter().flatten() {
            let h = Hash(*h);
            assert!(store.has(&h));
            assert!(store.path_of(&h).starts_with(store.root()));
            assert_eq!(store.get(&h).unwrap().as_ref(), Some(bytes));
        }
        for (j, other) in &self.model {
            if *j == i {
                continue;
            }
            for h in other.keys() {
                let h = Hash(*h);
                let want = self.expected(i, &h);
                assert_eq!(store.has(&h), want.is_some(), "{h} leaked {j} -> {i}");
                assert_eq!(store.get(&h).unwrap().as_ref(), want);
            }
        }
    }

    fn check_temps(&self) {
        for (i, store) in self.stores.iter().enumerate() {
            assert!(is_empty(&store.root().join("tmp")), "tmp/ of {i} not empty");
        }
    }

    fn check_all(&self) {
        for i in 0..SPACES {
            self.check_space(i);
        }
        // Exactly the model's blobs are on disk, per space.
        for i in 0..SPACES {
            let want = self.model.get(&i).map_or(0, HashMap::len);
            assert_eq!(count_blobs(&self.root_of(i)), want, "blob files in {i}");
        }
    }
}

/// A space outside the model, used to hold a slot while one is reopened.
fn space_scratch() -> BlobSpace {
    BlobSpace::Imported(PathBuf::from("/scratch/placeholder"))
}

fn is_empty(dir: &Path) -> bool {
    std::fs::read_dir(dir).unwrap().next().is_none()
}

/// Blob files under `root`: files in its 2-hex prefix folders.
fn count_blobs(root: &Path) -> usize {
    std::fs::read_dir(root)
        .unwrap()
        .flatten()
        .filter(|e| {
            let n = e.file_name().to_string_lossy().into_owned();
            n.len() == 2 && e.path().is_dir()
        })
        .map(|e| std::fs::read_dir(e.path()).unwrap().count())
        .sum()
}

/// Layer-1 case count: `PROPTEST_CASES` when set (nightly sets 20000), else `n`.
fn cases(n: u32) -> u32 {
    std::env::var("PROPTEST_CASES")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(n)
}

proptest! {
    #![proptest_config(Config::with_cases(cases(32)))]

    #[test]
    fn blob_store_matches_the_model(
        pool in proptest::collection::vec(bytes(), 1..6),
        ops in proptest::collection::vec(op(), 1..48),
    ) {
        let mut h = Harness::new(pool);
        for op in &ops {
            h.apply(op);
        }
        h.check_all();
        // A final reopen of every space keeps every blob.
        for space in 0..SPACES {
            h.apply(&Op::Reopen { space, rev: None, stale: true });
        }
        h.check_all();
    }
}
