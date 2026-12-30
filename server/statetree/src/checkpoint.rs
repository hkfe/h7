//! Checkpoints (spec 6, decision 13): one redb state value with the whole
//! derived tree and every thread position, written off the hot path.
//!
//! `open` loads the value and queues only the threads whose index head
//! differs from the checkpoint position (plus checkpoint threads the index
//! no longer lists), so a start with many idle threads reads one value and
//! catches up nothing. A missing, damaged or other-rules checkpoint starts
//! empty and queues every thread the index lists; `open` fails only when
//! the index itself cannot be read. Properties the current node types
//! refuse (a type renamed or retyped with unchanged derivers) are not
//! silently lost: every thread that set one is reset and replayed from
//! genesis.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use h7_errors::codes;
use h7_kernel::Address;
use h7_store::index::Index;
use h7_store::store::Store;
use tokio::sync::watch;
use tokio::task::JoinHandle;

use crate::TreeError;
use crate::codec::{decode_image, encode_image};
use crate::derive::Derivers;
use crate::image::Mark;
use crate::replicator::{Replicator, ReplicatorConfig, supervise};
use crate::schema::NodeTypes;
use crate::source::EntrySource;
use crate::traits::TreeRead;
use crate::tree::StateTree;

/// The state key of the checkpoint value.
pub const KEY: &str = "statetree/checkpoint";

/// Where checkpoints live: the redb index in the server, a map in tests.
pub trait StateStore: Send + Sync + 'static {
    fn put(&self, key: &str, bytes: &[u8]) -> Result<(), TreeError>;
    fn get(&self, key: &str) -> Result<Option<Vec<u8>>, TreeError>;
    /// Every thread's head in the index.
    ///
    /// The redb index writes heads after each log sync, not in the
    /// append's own transaction, so during a run a head can lag its log by
    /// one sync window. Right after `Store::open` (before this run's first
    /// append) the heads equal the durable log heads: a clean shutdown
    /// flushed them, and an unclean one makes `Store::open` refill them
    /// from the log files. So call `open` at startup, before appends start.
    fn heads(&self) -> Result<Vec<(Address, Mark)>, TreeError>;
}

fn store_err(e: impl std::fmt::Display) -> TreeError {
    TreeError::Source(e.to_string())
}

impl StateStore for Index {
    fn put(&self, key: &str, bytes: &[u8]) -> Result<(), TreeError> {
        self.put_state(key, bytes).map_err(store_err)
    }

    fn get(&self, key: &str) -> Result<Option<Vec<u8>>, TreeError> {
        self.state(key).map_err(store_err)
    }

    fn heads(&self) -> Result<Vec<(Address, Mark)>, TreeError> {
        let rows = self.threads_under("h7://", usize::MAX).map_err(store_err)?;
        let mut bad = 0usize;
        let heads = rows
            .into_iter()
            .filter_map(|r| match r.address.parse::<Address>() {
                Ok(a) => Some((
                    a,
                    Mark {
                        seq: r.head_seq,
                        hash: r.head_hash,
                    },
                )),
                Err(_) => {
                    bad += 1;
                    None
                }
            })
            .collect();
        if bad > 0 {
            tracing::warn!(
                code = codes::TREE_SOURCE.as_str(),
                "{bad} index rows have an address that does not parse; they were skipped"
            );
        }
        Ok(heads)
    }
}

/// The store's own index, so the server can hand an `Arc<Store>` to
/// `spawn_checkpointer`.
impl StateStore for Store {
    fn put(&self, key: &str, bytes: &[u8]) -> Result<(), TreeError> {
        StateStore::put(self.index(), key, bytes)
    }

    fn get(&self, key: &str) -> Result<Option<Vec<u8>>, TreeError> {
        StateStore::get(self.index(), key)
    }

    fn heads(&self) -> Result<Vec<(Address, Mark)>, TreeError> {
        StateStore::heads(self.index())
    }
}

/// What `open` found.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Restored {
    /// Nodes loaded from the checkpoint.
    pub nodes: usize,
    /// Properties the checkpoint held that this schema refused. The
    /// threads that set them are replayed from genesis.
    pub skipped: usize,
    /// Threads queued for catch-up.
    pub stale: usize,
    /// Why the tree started empty, if it did.
    pub started_empty: Option<String>,
}

/// Writes the tree's checkpoint now and returns the bytes written.
/// Blocking: call it from `spawn_blocking`, or at startup or shutdown.
pub fn save(store: &dyn StateStore, rep: &Replicator) -> Result<usize, TreeError> {
    let bytes = encode_image(&rep.image());
    store.put(KEY, &bytes)?;
    Ok(bytes.len())
}

/// Loads the checkpoint and builds a replicator with every stale thread
/// queued. It does not start the pump: call `Replicator::spawn` (or
/// `drain`). Call it at startup, before appends start (see
/// `StateStore::heads`).
pub fn open(
    store: &dyn StateStore,
    types: NodeTypes,
    derivers: Derivers,
    source: Arc<dyn EntrySource>,
    config: ReplicatorConfig,
) -> Result<(Replicator, Restored), TreeError> {
    let heads = store.heads()?;
    let mut restored = Restored::default();
    let loaded = match store.get(KEY) {
        Ok(Some(bytes)) => match decode_image(&bytes) {
            Ok(img) if img.rules == derivers.rules() => Some(img),
            Ok(img) => {
                restored.started_empty = Some(format!(
                    "deriver rules changed ({} to {})",
                    img.rules,
                    derivers.rules()
                ));
                None
            }
            Err(e) => {
                restored.started_empty = Some(e.to_string());
                None
            }
        },
        Ok(None) => {
            restored.started_empty = Some("no checkpoint yet".into());
            None
        }
        // A checkpoint that cannot be read never stops the start.
        Err(e) => {
            restored.started_empty = Some(e.to_string());
            None
        }
    };
    let tree = match &loaded {
        Some(img) => {
            let (mut tree, skipped) = StateTree::from_image(types, img, config.tombstones);
            restored.skipped = skipped;
            if skipped > 0 {
                reset_refused(&mut tree, img, config.tombstones, &mut restored);
            }
            restored.nodes = tree.len();
            tree
        }
        None => StateTree::with_tombstones(types, config.tombstones),
    };
    let positions: HashMap<Address, Mark> =
        tree.positions().map(|(a, m)| (a.clone(), *m)).collect();
    let mut seen: HashSet<Address> = HashSet::new();
    let mut stale: Vec<Address> = Vec::new();
    for (t, head) in &heads {
        let position = positions.get(t);
        // An empty log with no position has nothing to catch up.
        let idle = position == Some(head) || (head.seq == 0 && position.is_none());
        if seen.insert(t.clone()) && !idle {
            stale.push(t.clone());
        }
    }
    // Threads the index no longer lists: the catch-up finds no log and
    // drops what the checkpoint held for them.
    stale.extend(positions.keys().filter(|t| !seen.contains(*t)).cloned());
    restored.stale = stale.len();
    let rep = Replicator::from_tree(tree, derivers, source, config);
    rep.queue_all(stale);
    Ok((rep, restored))
}

/// Some checkpoint properties no longer fit the node types (review I1):
/// the threads that set them would keep their positions and never derive
/// those properties again. Each such thread is reset like a fork (its
/// properties dropped, its position cleared), so the catch-up replays it
/// from genesis. A refused property with no source thread cannot be
/// traced, so then the whole tree starts empty.
fn reset_refused(
    tree: &mut StateTree,
    img: &crate::image::Image,
    cap: usize,
    restored: &mut Restored,
) {
    let mut threads: BTreeSet<Address> = BTreeSet::new();
    for node in &img.nodes {
        for p in &node.props {
            if tree.get(&node.addr, &p.name).is_some() {
                continue;
            }
            match &p.src {
                Some(s) => {
                    threads.insert(s.thread.clone());
                }
                None => {
                    *tree = StateTree::with_tombstones(tree.types().clone(), cap);
                    restored.started_empty = Some(format!(
                        "{} checkpoint properties no longer fit the node types",
                        restored.skipped
                    ));
                    return;
                }
            }
        }
    }
    for t in &threads {
        tree.drop_thread(t);
        tree.clear_position(t);
    }
    tracing::warn!(
        code = codes::TREE_BAD_CHECKPOINT.as_str(),
        "{} checkpoint properties no longer fit the node types; {} threads are replayed",
        restored.skipped,
        threads.len()
    );
}

/// The checkpoint task. Dropping it without `shutdown` stops the loop
/// with no last save.
pub struct Checkpointer {
    stop: watch::Sender<bool>,
    task: JoinHandle<()>,
    store: Arc<dyn StateStore>,
    rep: Replicator,
}

impl Checkpointer {
    /// Stops the loop and saves once more; this last save's error is
    /// returned. If the loop panicked and `supervise` is in its restart
    /// backoff, this waits for that backoff (up to 30 s) first. The task is
    /// not aborted: an in-flight save could then commit after the last one.
    pub async fn shutdown(self) -> Result<(), TreeError> {
        let _ = self.stop.send(true);
        // A failed supervisor task is ignored: the last save still runs.
        let _ = self.task.await;
        save_off_thread(&self.store, &self.rep).await.map(|_| ())
    }
}

/// Builds and encodes the image off the runtime (review I14), then writes it.
async fn save_off_thread(
    store: &Arc<dyn StateStore>,
    rep: &Replicator,
) -> Result<usize, TreeError> {
    let (store, rep) = (store.clone(), rep.clone());
    tokio::task::spawn_blocking(move || save(&*store, &rep))
        .await
        .map_err(|e| TreeError::Source(format!("the checkpoint save failed: {e}")))?
}

/// Saves the checkpoint every `every` when the tree or a position moved,
/// under `supervise` (a panic restarts it with `h7/tree_stopped`). A failed
/// save raises `h7/tree_bad_checkpoint` and is tried again at the next
/// tick (review I7).
pub fn spawn_checkpointer(
    store: Arc<dyn StateStore>,
    rep: Replicator,
    every: Duration,
) -> Checkpointer {
    let (stop, stopped) = watch::channel(false);
    let (s2, r2) = (store.clone(), rep.clone());
    let task = supervise(
        "state tree checkpointer",
        codes::TREE_STOPPED.as_str(),
        rep.notices(),
        move || run_checkpointer(s2.clone(), r2.clone(), every, stopped.clone()),
    );
    Checkpointer {
        stop,
        task,
        store,
        rep,
    }
}

async fn run_checkpointer(
    store: Arc<dyn StateStore>,
    rep: Replicator,
    every: Duration,
    mut stopped: watch::Receiver<bool>,
) {
    let changed = rep.subscribe();
    // The tree version alone misses entries no deriver reads: they move a
    // position but not the version. `applied` counts every position move;
    // `forks` counts cleared positions that change nothing else.
    let mut saved: Option<(u64, u64, u64)> = None;
    // `interval` panics on a zero period.
    let mut tick = tokio::time::interval(every.max(Duration::from_millis(1)));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        // The stop wait drops its `Ref` (not `Send`) inside the block. An
        // `Err` there means the sender is gone (the Checkpointer was dropped).
        let stop = async {
            let _ = stopped.wait_for(|s| *s).await;
        };
        tokio::select! {
            () = stop => return,
            _ = tick.tick() => {}
        }
        let stats = rep.stats();
        let now = (*changed.borrow(), stats.applied, stats.forks);
        if saved != Some(now) {
            match save_off_thread(&store, &rep).await {
                Ok(_) => saved = Some(now),
                // Keep going: the next tick tries again (review I7).
                Err(e) => rep.notices().notice(
                    codes::TREE_BAD_CHECKPOINT.as_str(),
                    format!("the state tree checkpoint save failed: {e}"),
                ),
            }
        }
    }
}
