//! The kernel types the store uses, imported in this one place.

pub use bytes::Bytes;
pub use h7_kernel::store::{ActorStore, BoxFuture, NewEntry as KernelEntry, Since, StoreFault};
pub use h7_kernel::{
    Address, ChainHead, Hash, LogEntry, MsgId, WorkspaceRef, entry_hash, genesis_hash,
};

/// The hash of an entry this version builds: `entry_hash` of its fresh
/// encoding. Entries read back from a log are hashed by their stored bytes
/// (`frame::StoredEntry::hash`), never by re-encoding (Task 3 hash rule).
pub fn hash_entry(e: &LogEntry) -> Hash {
    entry_hash(&e.encode_to_vec())
}
