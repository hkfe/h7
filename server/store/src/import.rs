//! The log write API the 0.5 importer (Plan 13) uses: a whole thread at
//! once, original times kept, written atomically (durable on return, nothing
//! on failure), never over a thread that already has entries.

use crate::error::StoreError;
use crate::frame::ChainStart;
use crate::kernel::{Address, Bytes, LogEntry, MsgId, hash_entry};
use crate::log::{Appended, LogStore};

/// One entry of an old (0.5) thread, as the importer read it. The store
/// assigns `seq` and `prev_hash`; everything else is written as given.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImportEntry {
    /// The entry's original time, kept as is.
    pub time_ms: u64,
    /// Who wrote it.
    pub actor: Address,
    /// The entry kind, as in a live log.
    pub kind: String,
    /// The message that caused it, if known.
    pub cause: Option<MsgId>,
    /// Taint bits (set but not enforced in 0.6.0).
    pub taint: u32,
    /// The Protobuf payload. Large content goes to the blob store
    /// (`BlobSpace::Imported`) and only its hash is logged here.
    pub payload: Bytes,
}

impl LogStore {
    /// Writes a whole thread from old data, in one atomic write.
    ///
    /// The thread must have no entries: otherwise this returns `NotEmpty`,
    /// so a re-run of the importer never duplicates a thread (`NotEmpty` on a
    /// re-run always means "already imported"). Entries keep their original
    /// `time_ms`; `seq` starts at 1 and #1 links to `genesis_hash(thread)`.
    ///
    /// When it returns `Ok` the log is durable and its head has gone to the
    /// sync hook. After any failure (a too-large entry, a full disk, a crash)
    /// there is no log at all, so the import can simply run again. Nothing is
    /// written for an empty list. Run it before the server serves the thread.
    ///
    /// If the process stops (or this future is dropped) after the write but
    /// before the sync hook runs, the log is durable but the index may lack
    /// its head, and a re-run returns `NotEmpty`. So the importer rebuilds
    /// the thread index from the logs once after an import run.
    pub async fn import_thread(
        &self,
        thread: &Address,
        entries: Vec<ImportEntry>,
    ) -> Result<Appended, StoreError> {
        // Fail early; `write_new_log` checks again under the thread's lock.
        let (seq, _) = self.head(thread).await?;
        if seq != 0 {
            return Err(StoreError::NotEmpty {
                thread: thread.to_string(),
            });
        }
        let mut at = ChainStart::genesis(thread);
        let mut built = Vec::with_capacity(entries.len());
        for e in entries {
            let entry = LogEntry {
                seq: at.seq + 1,
                prev_hash: at.hash,
                time_ms: e.time_ms,
                cause: e.cause,
                actor: e.actor,
                kind: e.kind,
                taint: e.taint,
                payload: e.payload,
            };
            at = ChainStart {
                seq: entry.seq,
                hash: hash_entry(&entry),
            };
            built.push(entry);
        }
        // Encodes every entry (refusing a too-large one) before writing anything.
        self.write_new_log(thread, built).await
    }
}
