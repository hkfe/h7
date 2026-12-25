//! The store as the kernel sees it (spike report 6.3). The real store is
//! Plan 2's `h7-store`; Plan 1B Task 11 implements this trait for it. The
//! kernel only reads heads, appends with the full entry header, flushes and
//! evicts; it never decides anything about the bytes (spec 3).

use std::time::Duration;

use bytes::Bytes;
pub use futures::future::BoxFuture;

use crate::{Address, ChainHead, Hash, MsgId};

/// One entry to append: everything but `seq`, `prev_hash` and `time_ms`,
/// which the store stamps. The same fields as Plan 2's `NewEntry`.
/// `Debug` prints the payload's length only, never its bytes (message
/// content), like `Body`'s.
#[derive(Clone, PartialEq, Eq)]
pub struct NewEntry {
    /// The actor writing it (report 6.3 item 1: never empty).
    pub actor: Address,
    pub kind: String,
    pub cause: Option<MsgId>,
    /// `taint::*` bits; set but not enforced in 0.6.0.
    pub taint: u32,
    pub payload: Bytes,
}

impl std::fmt::Debug for NewEntry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NewEntry")
            .field("actor", &self.actor)
            .field("kind", &self.kind)
            .field("cause", &self.cause)
            .field("taint", &self.taint)
            .field("payload", &format_args!("<{} bytes>", self.payload.len()))
            .finish()
    }
}

impl NewEntry {
    /// No cause, taint 0.
    pub fn new(actor: Address, kind: impl Into<String>, payload: impl Into<Bytes>) -> NewEntry {
        NewEntry {
            actor,
            kind: kind.into(),
            cause: None,
            taint: 0,
            payload: payload.into(),
        }
    }

    pub fn caused_by(mut self, cause: MsgId) -> NewEntry {
        self.cause = Some(cause);
        self
    }

    pub fn with_taint(mut self, taint: u32) -> NewEntry {
        self.taint = taint;
        self
    }
}

/// The answer to "I have up to #N with hash h" (spec 6 catch-up).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Since {
    /// The stored bytes of the entries after the caller's head, oldest
    /// first; `more` when the page was cut at `max`. Check them with
    /// `verify_chain` (hash the stored bytes, never a re-encoding).
    Entries { entries: Vec<Bytes>, more: bool },
    /// The caller's hash for #`seq` is not ours (`ours`).
    Fork { seq: u64, ours: Hash },
    /// The caller claims entries we do not have; our head is `head`.
    Ahead { head: u64 },
}

/// Why a store call failed.
#[derive(Debug, thiserror::Error)]
pub enum StoreFault {
    /// The unsynced tail is full (report 6.3 item 2): wait and retry.
    #[error("the store is busy, retry after {retry_after:?}")]
    Busy { retry_after: Duration },
    /// Anything else, with the store's own error code.
    #[error("{code}: {source}")]
    Failed {
        code: &'static str,
        #[source]
        source: Box<dyn std::error::Error + Send + Sync>,
    },
}

impl StoreFault {
    pub fn failed(
        code: &'static str,
        source: impl std::error::Error + Send + Sync + 'static,
    ) -> StoreFault {
        StoreFault::Failed {
            code,
            source: Box::new(source),
        }
    }
}

/// What the kernel needs from the store. `addr` names the log (one per
/// address that keeps one). Every future is `Send`.
pub trait ActorStore: Send + Sync + 'static {
    /// Appends to the in-memory tail and returns the new head. Never blocks
    /// on a sync; answers `Busy` instead.
    fn append<'a>(
        &'a self,
        addr: &'a Address,
        entry: &'a NewEntry,
    ) -> BoxFuture<'a, Result<ChainHead, StoreFault>>;
    /// The current head; `ChainHead::genesis(addr)` for an empty log.
    fn head<'a>(&'a self, addr: &'a Address) -> BoxFuture<'a, Result<ChainHead, StoreFault>>;
    /// At most `max` entries after `have`.
    fn since<'a>(
        &'a self,
        addr: &'a Address,
        have: ChainHead,
        max: usize,
    ) -> BoxFuture<'a, Result<Since, StoreFault>>;
    /// Makes everything appended so far durable.
    fn flush<'a>(&'a self, addr: &'a Address) -> BoxFuture<'a, Result<(), StoreFault>>;
    /// Drops the log's in-memory state; false when it still has unsynced
    /// entries (or was not loaded). Park calls it (report 6.3 item 4).
    fn evict(&self, addr: &Address) -> bool;
}
