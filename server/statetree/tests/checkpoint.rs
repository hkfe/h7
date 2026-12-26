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
use h7_statetree::image::{Image, Mark, NodeImage, PropImage, Src};
use h7_statetree::replicator::{NoticeSink, ReplicatorConfig};
use h7_statetree::schema::{Lifetime, NodeType, NodeTypes, Visibility};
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

/// Sets the status of agent 7 under the thread: a node another type owns.
struct AgentStatus;
impl Deriver for AgentStatus {
    fn kinds(&self) -> &'static [&'static str] {
        &["agent"]
    }
    fn rules(&self) -> u32 {
        1
    }
    fn derive(&self, thread: &Address, e: &LogEntry, tx: &mut Tx<'_>) -> Result<(), DeriveError> {
        let agent: Address = format!("{thread}/agent/7").parse().unwrap();
        tx.set(
            &agent,
            "status",
            String::from_utf8_lossy(&e.payload).into_owned(),
        );
        Ok(())
    }
}

/// The agent type under a new name, as after a schema rename.
static AGENT_RENAMED: NodeType = NodeType {
    name: "AgentRenamed",
    kind: "agent",
    visibility: Visibility::Replicated,
    lifetime: Lifetime::Derived,
    props: &AGENT_PROPS,
};

fn renamed_types() -> NodeTypes {
    NodeTypes::new(&[&THREAD, &AGENT_RENAMED, &PRESENCE, &VAULT]).unwrap()
}

#[derive(Default)]
struct Seen(Mutex<Vec<&'static str>>);
impl NoticeSink for Seen {
    fn notice(&self, code: &'static str, _message: String) {
        self.0.lock().unwrap().push(code);
    }
}
impl Seen {
    fn codes(&self) -> Vec<&'static str> {
        self.0.lock().unwrap().clone()
    }
}

/// The status of `thread` in the stored checkpoint, if any.
fn stored_status(st: &Mem, thread: &str) -> Option<Value> {
    let img = decode_image(&st.get(KEY).unwrap()?).unwrap();
    let node = img.nodes.iter().find(|n| n.addr == a(thread))?;
    node.props
        .iter()
        .find(|p| p.name == "status")
        .map(|p| p.value.clone())
}

/// Fails the test instead of hanging when a wait never ends.
async fn within<T>(f: impl std::future::Future<Output = T>) -> T {
    tokio::time::timeout(Duration::from_secs(20), f)
        .await
        .expect("timed out")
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
    /// Counts successful puts, so tests wait on a signal, not a sleep.
    puts: tokio::sync::watch::Sender<u64>,
}

impl StateStore for Mem {
    fn put(&self, key: &str, bytes: &[u8]) -> Result<(), TreeError> {
        self.kv.lock().unwrap().insert(key.into(), bytes.to_vec());
        self.puts.send_modify(|n| *n += 1);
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
        puts: tokio::sync::watch::Sender::new(0),
    }
}

/// Waits until the store holds a checkpoint (on the put signal: no
/// sleeps, no deadline).
async fn wait_for_checkpoint(st: &Mem) -> bool {
    let mut puts = st.puts.subscribe();
    puts.wait_for(|_| st.get(KEY).unwrap().is_some())
        .await
        .is_ok()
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
    let mut puts = st.puts.subscribe();
    let cp = spawn_checkpointer(st.clone(), rep.clone(), Duration::from_millis(20));
    src.append(&a(T1), "status", "running", 1);
    rep.appended(&a(T1));
    rep.drain().await.unwrap();
    // Review M4: a tick during the run saves the change, not only the
    // first (empty) save and the last one at shutdown.
    within(puts.wait_for(|_| stored_status(&st, T1) == Some(Value::from("running"))))
        .await
        .unwrap();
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
    assert!(wait_for_checkpoint(&st).await);
    let first = st.get(KEY).unwrap();
    let mut puts = st.puts.subscribe();
    src.append(&a(T1), "other", "ignored", 2);
    rep.appended(&a(T1));
    rep.drain().await.unwrap();
    puts.wait_for(|_| st.get(KEY).unwrap() != first)
        .await
        .unwrap();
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
    let seen = Arc::new(Seen::default());
    rep.set_notices(seen.clone());
    let cp = spawn_checkpointer(st.clone(), rep.clone(), Duration::from_millis(20));
    src.append(&a(T1), "status", "running", 1);
    rep.appended(&a(T1));
    rep.drain().await.unwrap();
    assert!(wait_for_checkpoint(&st.0).await, "a later tick saved");
    assert!(
        st.1.load(std::sync::atomic::Ordering::SeqCst) >= 2,
        "the first put failed"
    );
    cp.shutdown().await.unwrap();
    // Review M3: the failure was noticed, and the loop did not die for it.
    let codes = seen.codes();
    assert!(codes.contains(&"h7/tree_bad_checkpoint"), "{codes:?}");
    assert!(!codes.contains(&"h7/tree_stopped"), "{codes:?}");
}

#[tokio::test]
async fn a_zero_period_does_not_stop_the_checkpointer() {
    // Review M1: `tokio::time::interval` panics on a zero period.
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
    let seen = Arc::new(Seen::default());
    rep.set_notices(seen.clone());
    let cp = spawn_checkpointer(st.clone(), rep.clone(), Duration::ZERO);
    assert!(within(wait_for_checkpoint(&st)).await);
    cp.shutdown().await.unwrap();
    assert!(
        !seen.codes().contains(&"h7/tree_stopped"),
        "{:?}",
        seen.codes()
    );
}

#[tokio::test]
async fn a_fork_that_only_clears_a_position_is_checkpointed() {
    // Review M2: thread 2 holds no derived properties, so its fork moves
    // neither the tree version nor `applied`; the stale position must
    // still leave the checkpoint, or every restart catches it up again.
    let src = MemSource::new();
    src.append(&a(T2), "other", "ignored", 1);
    let st = Arc::new(store(&src, &[T2]));
    let (rep, _) = open(
        &*st,
        types(),
        derivers(1),
        src.clone(),
        ReplicatorConfig::default(),
    )
    .unwrap();
    rep.drain().await.unwrap();
    assert!(rep.read().position(&a(T2)).is_some());
    let cp = spawn_checkpointer(st.clone(), rep.clone(), Duration::from_millis(20));
    assert!(within(wait_for_checkpoint(&st)).await);
    let first = st.get(KEY).unwrap();
    let mut puts = st.puts.subscribe();
    src.truncate(&a(T2), 0);
    rep.appended(&a(T2));
    rep.drain().await.unwrap();
    assert_eq!(rep.read().position(&a(T2)), None, "the fork cleared it");
    within(puts.wait_for(|_| st.get(KEY).unwrap() != first))
        .await
        .unwrap();
    drop(cp);
    let (_back, r) = open(
        &*st,
        types(),
        derivers(1),
        src.clone(),
        ReplicatorConfig::default(),
    )
    .unwrap();
    assert_eq!(r.stale, 0, "the cleared position was saved");
}

fn with_agents() -> Derivers {
    let mut d = derivers(1);
    d.add(Arc::new(AgentStatus));
    d
}

#[tokio::test]
async fn properties_the_node_types_refuse_are_rebuilt_from_their_thread() {
    // Review I1: a renamed node type with unchanged derivers passes the
    // rules check. The refused properties must not vanish for good: the
    // thread that set them is replayed, and only that thread.
    let src = MemSource::new();
    src.append(&a(T1), "status", "running", 1);
    src.append(&a(T1), "agent", "busy", 2);
    src.append(&a(T2), "status", "idle", 1);
    let st = store(&src, &[T1, T2]);
    let (rep, _) = open(
        &st,
        types(),
        with_agents(),
        src.clone(),
        ReplicatorConfig::default(),
    )
    .unwrap();
    rep.drain().await.unwrap();
    save(&st, &rep).unwrap();
    let agent = a(&format!("{T1}/agent/7"));
    let (back, r) = open(
        &st,
        renamed_types(),
        with_agents(),
        src.clone(),
        ReplicatorConfig::default(),
    )
    .unwrap();
    assert_eq!(r.started_empty, None);
    assert_eq!(r.skipped, 1);
    assert_eq!(r.stale, 1, "only thread 1 set a refused property");
    assert_eq!(back.read().position(&a(T1)), None);
    assert_eq!(
        back.read().get(&a(T2), "status"),
        Some(&Value::from("idle")),
        "thread 2 is kept as it was"
    );
    back.drain().await.unwrap();
    assert_eq!(
        back.read().get(&agent, "status"),
        Some(&Value::from("busy"))
    );
    assert_eq!(
        back.read().get(&a(T1), "status"),
        Some(&Value::from("running"))
    );
}

#[tokio::test]
async fn a_refused_property_with_no_source_starts_empty() {
    // Review I1: a refused property that names no thread cannot be traced,
    // so the whole tree is rebuilt.
    let src = MemSource::new();
    src.append(&a(T1), "status", "running", 1);
    let st = store(&src, &[T1]);
    let head = heads_now(&src, &[a(T1)])[0].1;
    let img = Image {
        rules: derivers(1).rules(),
        positions: vec![(a(T1), head)],
        floors: vec![],
        nodes: vec![NodeImage {
            addr: a(T1),
            ty: "OldThread".into(),
            props: vec![PropImage {
                name: "status".into(),
                value: Value::from("stale"),
                src: None,
            }],
        }],
    };
    st.put(KEY, &encode_image(&img)).unwrap();
    let (back, r) = open(
        &st,
        types(),
        derivers(1),
        src.clone(),
        ReplicatorConfig::default(),
    )
    .unwrap();
    assert!(r.started_empty.unwrap().contains("no longer fit"));
    assert_eq!(r.stale, 1);
    back.drain().await.unwrap();
    assert_eq!(
        back.read().get(&a(T1), "status"),
        Some(&Value::from("running"))
    );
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
    eprintln!(
        "checkpoint of {N} threads: {} bytes, encode {encoded:?}, put {put:?}",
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
