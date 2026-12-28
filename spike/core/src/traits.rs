//! The seams the spike's competing implementations plug into: a thread
//! log store and an actor runtime.

use std::sync::Arc;
use std::time::Duration;

use tokio::sync::oneshot;

use crate::{Address, BoxFut, Hash, pb};

/// A message to a thread actor. Not `Clone`: the oneshot reply senders
/// inside it are single-use.
#[derive(Debug)]
pub enum Msg {
    /// A user message; `reply` gets the log seq it was appended at.
    Send {
        text: String,
        reply: Option<oneshot::Sender<u64>>,
    },
    Event {
        kind: String,
        payload: Vec<u8>,
    },
    /// Answered as soon as the actor handles it (round-trip timing).
    Ping(oneshot::Sender<()>),
}

#[derive(Debug, thiserror::Error)]
pub enum SendError {
    #[error("busy, retry after {0:?}")]
    Busy(Duration),
    #[error("gone")]
    Gone,
}

pub trait LogStore: Send + Sync + 'static {
    /// Appends to the in-memory tail and returns the seq at once; durability is the sync window's job.
    fn append(
        &self,
        thread: &Address,
        kind: &str,
        cause: &[u8],
        payload: Vec<u8>,
    ) -> BoxFut<'_, anyhow::Result<u64>>;
    /// Entries after `seq`, if `hash` matches entry `seq` (0 / zero hash = from start); Err on mismatch.
    fn since(
        &self,
        thread: &Address,
        seq: u64,
        hash: Hash,
    ) -> BoxFut<'_, anyhow::Result<Vec<pb::LogEntry>>>;
    fn head(&self, thread: &Address) -> BoxFut<'_, anyhow::Result<(u64, Hash)>>;
    /// Forces durability now (used before a tool runs or a turn ends).
    fn flush(&self, thread: &Address) -> BoxFut<'_, anyhow::Result<()>>;
}

pub trait Runtime: Send + Sync + 'static {
    /// Spawns (or wakes) the thread actor at `addr`; its state is rebuilt from `store`.
    fn ensure(&self, addr: &Address) -> BoxFut<'_, anyhow::Result<()>>;
    /// Bounded: returns Busy instead of queueing past `mailbox` capacity.
    fn send(&self, addr: &Address, msg: Msg) -> Result<(), SendError>;
    /// Drops the actor from memory; the next send or ensure wakes it.
    fn park(&self, addr: &Address) -> BoxFut<'_, anyhow::Result<()>>;
    fn live(&self) -> usize;
}

pub struct RuntimeConfig {
    pub mailbox: usize,
    pub store: Arc<dyn LogStore>,
}

/// The blake3 hash of an encoded log entry: the next entry's `prev_hash`.
pub fn entry_hash(entry: &pb::LogEntry) -> Hash {
    use prost::Message;
    blake3::hash(&entry.encode_to_vec()).into()
}
