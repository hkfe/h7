//! The kernel's view of the store (Plan 1B Task 1, spike report 6.3):
//! `h7_kernel::store::ActorStore` over the thread logs. A thin mapping: the
//! store decides nothing here (spec 3).
//!
//! `head` on a thread with no log answers genesis without loading anything,
//! so a thread that never wrote is never resident and its park evicts
//! nothing (`evict` false). Kernel `parks` can therefore exceed `evictions`
//! without a leak.

use h7_kernel::store::{ActorStore, BoxFuture, NewEntry as KernelEntry, Since, StoreFault};
use h7_kernel::{Address, ChainHead};

use crate::catchup::CatchUp;
use crate::error::StoreError;
use crate::log::{LogStore, NewEntry};

/// `Busy` stays typed (the kernel waits it out); everything else keeps
/// its store code.
fn fault(e: StoreError) -> StoreFault {
    match e {
        StoreError::Busy { retry_after } => StoreFault::Busy { retry_after },
        e => {
            let code = e.code();
            StoreFault::failed(code, e)
        }
    }
}

impl ActorStore for LogStore {
    fn append<'a>(
        &'a self,
        addr: &'a Address,
        entry: &'a KernelEntry,
    ) -> BoxFuture<'a, Result<ChainHead, StoreFault>> {
        Box::pin(async move {
            let e = NewEntry {
                actor: entry.actor.clone(),
                kind: entry.kind.clone(),
                cause: entry.cause,
                taint: entry.taint,
                payload: entry.payload.clone(),
            };
            let at = LogStore::append(self, addr, e).await.map_err(fault)?;
            Ok(ChainHead {
                seq: at.seq,
                hash: at.hash,
            })
        })
    }

    fn head<'a>(&'a self, addr: &'a Address) -> BoxFuture<'a, Result<ChainHead, StoreFault>> {
        Box::pin(async move {
            let (seq, hash) = LogStore::head(self, addr).await.map_err(fault)?;
            Ok(ChainHead { seq, hash })
        })
    }

    fn since<'a>(
        &'a self,
        addr: &'a Address,
        have: ChainHead,
        max: usize,
    ) -> BoxFuture<'a, Result<Since, StoreFault>> {
        Box::pin(async move {
            let page = LogStore::catch_up(self, addr, have.seq, have.hash, max)
                .await
                .map_err(fault)?;
            Ok(match page {
                CatchUp::Entries { entries, more } => Since::Entries {
                    entries: entries.into_iter().map(|e| e.raw).collect(),
                    more,
                },
                CatchUp::Fork { seq, ours } => Since::Fork { seq, ours },
                CatchUp::Ahead { head } => Since::Ahead { head },
            })
        })
    }

    fn flush<'a>(&'a self, addr: &'a Address) -> BoxFuture<'a, Result<(), StoreFault>> {
        Box::pin(async move { LogStore::flush(self, addr).await.map_err(fault) })
    }

    fn evict(&self, addr: &Address) -> bool {
        LogStore::evict(self, addr)
    }
}
