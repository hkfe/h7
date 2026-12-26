#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support;

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use h7_kernel::{Address, LogEntry};
use h7_statetree::TreeError;
use h7_statetree::Value;
use h7_statetree::checkpoint::{KEY, StateStore, open, save, spawn_checkpointer};
use h7_statetree::codec::{decode_image, encode_image};
use h7_statetree::derive::{DeriveError, Deriver, Derivers, Tx};
use h7_statetree::image::{Mark, Src};
use h7_statetree::replicator::ReplicatorConfig;
use h7_statetree::source::{EntrySource, MemSource};
use h7_statetree::traits::TreeRead;
use h7_statetree::tree::StateTree;
use support::*;

struct Status(u32);
impl Deriver for Status {
    fn kinds(&self) -> &'static [&'static str] {
        &["status"]
    }
    fn rules(&self) -> u32 {
        self.0
    }
    fn derive(&self, thread: &Address, e: &LogEntry, tx: &mut Tx<'_>) -> Result<(), DeriveError> {
        tx.set(
            thread,
            "status",
            String::from_utf8_lossy(&e.payload).into_owned(),
        );
        Ok(())
    }
}

fn derivers(rules: u32) -> Derivers {
    let mut d = Derivers::new();
    d.add(Arc::new(Status(rules)));
    d
}

/// A state store whose heads come from a MemSource, like the real index.
struct Mem {
    kv: Mutex<HashMap<String, Vec<u8>>>,
    src: Arc<MemSource>,
    threads: Mutex<Vec<Address>>,
}

impl StateStore for Mem {
    fn put(&self, key: &str, bytes: &[u8]) -> Result<(), TreeError> {
        self.kv.lock().unwrap().insert(key.into(), bytes.to_vec());
        Ok(())
    }
    fn get(&self, key: &str) -> Result<Option<Vec<u8>>, TreeError> {
        Ok(self.kv.lock().unwrap().get(key).cloned())
    }
    fn heads(&self) -> Result<Vec<(Address, Mark)>, TreeError> {
        let threads = self.threads.lock().unwrap().clone();
        Ok(heads_now(&self.src, &threads))
    }
}

fn heads_now(src: &MemSource, threads: &[Address]) -> Vec<(Address, Mark)> {
    use std::future::Future;
    threads
        .iter()
        .map(|t| {
            let mut fut = src.head(t);
            let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
            match fut.as_mut().poll(&mut cx) {
                std::task::Poll::Ready(m) => (t.clone(), m.unwrap()),
                std::task::Poll::Pending => panic!("MemSource is ready at once"),
            }
        })
        .collect()
}

fn store(src: &Arc<MemSource>, threads: &[&str]) -> Mem {
    Mem {
        kv: Mutex::default(),
        src: src.clone(),
        threads: Mutex::new(threads.iter().map(|t| a(t)).collect()),
    }
}

/// Polls the store until the checkpoint is there (real time: CI runners
/// can be slow, so wait up to 5 s instead of a fixed sleep).
async fn wait_for_checkpoint(st: &dyn StateStore) -> bool {
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        if st.get(KEY).unwrap().is_some() {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    false
}

const T1: &str = "h7://you/laptop/thread/1";
const T2: &str = "h7://you/laptop/thread/2";

#[tokio::test]
async fn a_checkpoint_restores_the_tree_and_catches_up_only_stale_threads() {
    let src = MemSource::new();
    src.append(&a(T1), "status", "running", 1);
    src.append(&a(T2), "status", "idle", 1);
    let st = store(&src, &[T1, T2]);
    let (rep, restored) = open(
        &st,
        types(),
        derivers(1),
        src.clone(),
        ReplicatorConfig::default(),
    )
    .unwrap();
    assert!(restored.started_empty.is_some(), "no checkpoint yet");
    assert_eq!(restored.stale, 2);
    rep.drain().await.unwrap();
    assert!(save(&st, &rep).unwrap() > 8);
    rep.set_ephemeral(&a("h7://you/laptop/client/tui-1"), "typing", true.into())
        .unwrap();
    src.append(&a(T2), "status", "done", 2);
    let (back, restored) = open(
        &st,
        types(),
        derivers(1),
        src.clone(),
        ReplicatorConfig::default(),
    )
    .unwrap();
    assert_eq!(restored.started_empty, None);
    assert_eq!(restored.nodes, 2, "presence is not checkpointed");
    assert_eq!(restored.stale, 1, "only thread 2 moved");
    assert_eq!(
        back.read().get(&a(T1), "status"),
        Some(&Value::from("running"))
    );
    back.drain().await.unwrap();
    assert_eq!(
        back.read().get(&a(T2), "status"),
        Some(&Value::from("done"))
    );
    assert!(!back.read().exists(&a("h7://you/laptop/client/tui-1")));
}

#[tokio::test]
async fn a_rules_change_or_damage_starts_empty() {
    let src = MemSource::new();
    src.append(&a(T1), "status", "running", 1);
    let st = store(&src, &[T1]);
    let (rep, _) = open(
        &st,
        types(),
        derivers(1),
        src.clone(),
        ReplicatorConfig::default(),
    )
    .unwrap();
    rep.drain().await.unwrap();
    save(&st, &rep).unwrap();
    let (rep2, r) = open(
        &st,
        types(),
        derivers(2),
        src.clone(),
        ReplicatorConfig::default(),
    )
    .unwrap();
    assert!(r.started_empty.unwrap().contains("rules"));
    assert!(rep2.read().is_empty());
    st.put(KEY, b"garbage").unwrap();
    let (_rep3, r) = open(
        &st,
        types(),
        derivers(1),
        src.clone(),
        ReplicatorConfig::default(),
    )
    .unwrap();
    assert!(r.started_empty.is_some());
    assert_eq!(r.stale, 1);
}

#[tokio::test]
async fn the_checkpointer_saves_changes_and_once_more_on_shutdown() {
    let src = MemSource::new();
    let st = Arc::new(store(&src, &[T1]));
    let (rep, _) = open(
        &*st,
        types(),
        derivers(1),
        src.clone(),
        ReplicatorConfig::default(),
    )
    .unwrap();
    let cp = spawn_checkpointer(st.clone(), rep.clone(), Duration::from_millis(20));
    src.append(&a(T1), "status", "running", 1);
    rep.appended(&a(T1));
    rep.drain().await.unwrap();
    assert!(wait_for_checkpoint(&*st).await);
    src.append(&a(T1), "status", "done", 2);
    rep.appended(&a(T1));
    rep.drain().await.unwrap();
    cp.shutdown().await.unwrap();
    let (back, r) = open(
        &*st,
        types(),
        derivers(1),
        src.clone(),
        ReplicatorConfig::default(),
    )
    .unwrap();
    assert_eq!(r.stale, 0);
    assert_eq!(
        back.read().get(&a(T1), "status"),
        Some(&Value::from("done"))
    );
}

#[tokio::test]
async fn positions_without_tree_changes_are_checkpointed_too() {
    // An entry no deriver reads moves the position but not the tree
    // version; the checkpointer still saves it, so a restart does not
    // catch the thread up again.
    let src = MemSource::new();
    src.append(&a(T1), "status", "running", 1);
    let st = Arc::new(store(&src, &[T1]));
    let (rep, _) = open(
        &*st,
        types(),
        derivers(1),
        src.clone(),
        ReplicatorConfig::default(),
    )
    .unwrap();
    rep.drain().await.unwrap();
    let cp = spawn_checkpointer(st.clone(), rep.clone(), Duration::from_millis(20));
    assert!(wait_for_checkpoint(&*st).await);
    let first = st.get(KEY).unwrap();
    src.append(&a(T1), "other", "ignored", 2);
    rep.appended(&a(T1));
    rep.drain().await.unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while st.get(KEY).unwrap() == first && Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_ne!(st.get(KEY).unwrap(), first, "the new position was saved");
    drop(cp);
    let (_back, r) = open(
        &*st,
        types(),
        derivers(1),
        src.clone(),
        ReplicatorConfig::default(),
    )
    .unwrap();
    assert_eq!(r.stale, 0);
}

#[tokio::test]
async fn after_a_restart_a_client_mark_still_resumes() {
    // Review C3 and I17c: a client holds mark (T1, #2) from before the restart.
    let src = MemSource::new();
    src.append(&a(T1), "status", "running", 1);
    src.append(&a(T1), "status", "idle", 2);
    let st = store(&src, &[T1]);
    let (rep, _) = open(
        &st,
        types(),
        derivers(1),
        src.clone(),
        ReplicatorConfig::default(),
    )
    .unwrap();
    rep.drain().await.unwrap();
    let mark = rep.read().position(&a(T1)).unwrap();
    save(&st, &rep).unwrap();
    drop(rep);
    let (back, r) = open(
        &st,
        types(),
        derivers(1),
        src.clone(),
        ReplicatorConfig::default(),
    )
    .unwrap();
    assert_eq!(r.stale, 0);
    assert_eq!(
        back.read().position(&a(T1)),
        Some(mark),
        "the restored position is the client's mark"
    );
    assert!(
        back.read().floor(&a(T1)) >= mark.seq,
        "removals before the restart were forgotten, so the floor covers them"
    );
    // Task 11's resume accepts a mark at or above the floor and below or at the position.
}

#[tokio::test]
async fn a_thread_the_index_no_longer_lists_is_caught_up_and_dropped() {
    let src = MemSource::new();
    src.append(&a(T1), "status", "running", 1);
    src.append(&a(T2), "status", "idle", 1);
    let st = store(&src, &[T1, T2]);
    let (rep, _) = open(
        &st,
        types(),
        derivers(1),
        src.clone(),
        ReplicatorConfig::default(),
    )
    .unwrap();
    rep.drain().await.unwrap();
    save(&st, &rep).unwrap();
    // Thread 2's log is deleted: the index stops listing it.
    src.truncate(&a(T2), 0);
    *st.threads.lock().unwrap() = vec![a(T1)];
    let (back, r) = open(
        &st,
        types(),
        derivers(1),
        src.clone(),
        ReplicatorConfig::default(),
    )
    .unwrap();
    assert_eq!(r.stale, 1, "the unlisted thread is queued");
    back.drain().await.unwrap();
    assert_eq!(back.read().get(&a(T2), "status"), None);
    assert_eq!(
        back.read().get(&a(T1), "status"),
        Some(&Value::from("running"))
    );
}

#[tokio::test]
async fn a_failed_save_is_noticed_and_retried() {
    struct Failing(Mem, std::sync::atomic::AtomicU32);
    impl StateStore for Failing {
        fn put(&self, key: &str, bytes: &[u8]) -> Result<(), TreeError> {
            if self.1.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 0 {
                return Err(TreeError::Source("disk full".into()));
            }
            self.0.put(key, bytes)
        }
        fn get(&self, key: &str) -> Result<Option<Vec<u8>>, TreeError> {
            self.0.get(key)
        }
        fn heads(&self) -> Result<Vec<(Address, Mark)>, TreeError> {
            self.0.heads()
        }
    }
    let src = MemSource::new();
    let st = Arc::new(Failing(store(&src, &[T1]), Default::default()));
    let (rep, _) = open(
        &*st,
        types(),
        derivers(1),
        src.clone(),
        ReplicatorConfig::default(),
    )
    .unwrap();
    let cp = spawn_checkpointer(st.clone(), rep.clone(), Duration::from_millis(20));
    src.append(&a(T1), "status", "running", 1);
    rep.appended(&a(T1));
    rep.drain().await.unwrap();
    assert!(wait_for_checkpoint(&*st).await, "a later tick saved");
    assert!(
        st.1.load(std::sync::atomic::Ordering::SeqCst) >= 2,
        "the first put failed"
    );
    cp.shutdown().await.unwrap();
}

#[test]
fn the_redb_index_is_a_state_store() {
    use h7_kernel::Hash;
    use h7_store::index::{Index, ThreadRow};
    let dir = tempfile::tempdir().unwrap();
    let idx = Index::open(&dir.path().join("index.redb")).unwrap();
    idx.set_heads(&[ThreadRow {
        address: T1.into(),
        head_seq: 3,
        head_hash: Hash([3; 32]),
        updated_ms: 1,
    }])
    .unwrap();
    StateStore::put(&idx, KEY, b"abc").unwrap();
    assert_eq!(StateStore::get(&idx, KEY).unwrap(), Some(b"abc".to_vec()));
    assert_eq!(StateStore::get(&idx, "statetree/other").unwrap(), None);
    assert_eq!(
        StateStore::heads(&idx).unwrap(),
        vec![(
            a(T1),
            Mark {
                seq: 3,
                hash: Hash([3; 32])
            }
        )]
    );
}

#[test]
fn a_large_tree_checkpoint_has_a_known_size() {
    // Review I14 and owner question 11: the size and save time of a
    // 10,000-thread checkpoint. Bounds are loose; CI runners vary.
    use h7_kernel::Hash;
    use h7_store::index::Index;
    const N: u64 = 10_000;
    let mut tree = StateTree::new(types());
    for i in 1..=N {
        let t = a(&format!("h7://you/laptop/thread/{i}"));
        let src = Some(Src {
            thread: t.clone(),
            seq: i,
        });
        tree.set(&t, "status", Value::from("running"), src.clone())
            .unwrap();
        tree.set(
            &t,
            "title",
            Value::from(format!("Thread number {i}, a typical title")),
            src,
        )
        .unwrap();
        tree.set_position(
            &t,
            Mark {
                seq: i,
                hash: Hash([7; 32]),
            },
        );
    }
    let image = tree.image(1);
    let started = Instant::now();
    let bytes = encode_image(&image);
    let encoded = started.elapsed();
    let dir = tempfile::tempdir().unwrap();
    let idx = Index::open(&dir.path().join("index.redb")).unwrap();
    let started = Instant::now();
    StateStore::put(&idx, KEY, &bytes).unwrap();
    let put = started.elapsed();
    let back = decode_image(&StateStore::get(&idx, KEY).unwrap().unwrap()).unwrap();
    assert_eq!(back.nodes.len(), N as usize);
    assert_eq!(back.positions.len(), N as usize);
    assert!(
        bytes.len() < 4 * 1024 * 1024,
        "a 10,000-thread checkpoint is {} bytes",
        bytes.len()
    );
    panic!(
        "TEMP-SIZE checkpoint of {N} threads: {} bytes, encode {encoded:?}, put {put:?}",
        bytes.len()
    );
}

#[test]
fn the_whole_store_is_a_state_store_too() {
    // Task 17 hands the server's `Arc<Store>` to `spawn_checkpointer`.
    fn as_state_store(s: Arc<h7_store::store::Store>) -> Arc<dyn StateStore> {
        s
    }
    let _ = as_state_store;
}
