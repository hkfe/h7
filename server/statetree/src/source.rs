//! Where the replicator and log subscriptions read entries: the store's
//! catch-up (spec 6), behind a trait so tests use memory: the in-memory
//! `MemSource` is the fake, built only for tests and with the `testing`
//! feature (`testing::fake_entry_source()`).

use h7_kernel::Address;
use h7_store::catchup::CatchUp;
use h7_store::frame::StoredEntry;
use h7_store::log::LogStore;

use crate::TreeError;
use crate::image::Mark;
use crate::traits::BoxFuture;

#[derive(Clone, Debug)]
pub enum Page {
    Entries {
        entries: Vec<StoredEntry>,
        more: bool,
    },
    /// `have` is not on the chain: the log no longer continues from it.
    Fork { seq: u64 },
    /// `have` is past the log's head.
    Ahead { head: u64 },
}

pub trait EntrySource: Send + Sync + 'static {
    fn catch_up<'a>(
        &'a self,
        thread: &'a Address,
        have: Mark,
        max: usize,
    ) -> BoxFuture<'a, Result<Page, TreeError>>;
    fn head<'a>(&'a self, thread: &'a Address) -> BoxFuture<'a, Result<Mark, TreeError>>;
}

fn store_err(e: impl std::fmt::Display) -> TreeError {
    TreeError::Source(e.to_string())
}

impl EntrySource for LogStore {
    fn catch_up<'a>(
        &'a self,
        thread: &'a Address,
        have: Mark,
        max: usize,
    ) -> BoxFuture<'a, Result<Page, TreeError>> {
        Box::pin(async move {
            Ok(
                match LogStore::catch_up(self, thread, have.seq, have.hash, max)
                    .await
                    .map_err(store_err)?
                {
                    CatchUp::Entries { entries, more } => Page::Entries { entries, more },
                    CatchUp::Fork { seq, .. } => Page::Fork { seq },
                    CatchUp::Ahead { head } => Page::Ahead { head },
                },
            )
        })
    }

    fn head<'a>(&'a self, thread: &'a Address) -> BoxFuture<'a, Result<Mark, TreeError>> {
        Box::pin(async move {
            let (seq, hash) = LogStore::head(self, thread).await.map_err(store_err)?;
            Ok(Mark { seq, hash })
        })
    }
}

#[cfg(any(test, feature = "testing"))]
pub use mem::MemSource;

#[cfg(any(test, feature = "testing"))]
mod mem {
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

    use bytes::Bytes;
    use h7_kernel::{Address, LogEntry, entry_hash, genesis_hash};
    use h7_store::frame::StoredEntry;

    use super::{EntrySource, Page};
    use crate::TreeError;
    use crate::image::Mark;
    use crate::traits::BoxFuture;

    /// An in-memory log per thread with real hashes, for tests.
    #[derive(Default)]
    pub struct MemSource {
        logs: Mutex<HashMap<Address, Vec<StoredEntry>>>,
    }

    impl MemSource {
        pub fn new() -> Arc<MemSource> {
            Arc::new(MemSource::default())
        }

        fn lock(&self) -> MutexGuard<'_, HashMap<Address, Vec<StoredEntry>>> {
            self.logs.lock().unwrap_or_else(PoisonError::into_inner)
        }

        pub fn append(
            &self,
            thread: &Address,
            kind: &str,
            payload: impl Into<Bytes>,
            time_ms: u64,
        ) -> Mark {
            let mut logs = self.lock();
            let log = logs.entry(thread.clone()).or_default();
            let prev_hash = log.last().map_or_else(|| genesis_hash(thread), |e| e.hash);
            let entry = LogEntry {
                seq: log.len() as u64 + 1,
                prev_hash,
                time_ms,
                cause: None,
                actor: thread.clone(),
                kind: kind.to_owned(),
                taint: 0,
                payload: payload.into(),
            };
            let raw = Bytes::from(entry.encode_to_vec());
            let hash = entry_hash(&raw);
            let mark = Mark {
                seq: entry.seq,
                hash,
            };
            log.push(StoredEntry { entry, hash, raw });
            mark
        }

        pub fn truncate(&self, thread: &Address, keep: u64) {
            if let Some(log) = self.lock().get_mut(thread) {
                log.truncate(usize::try_from(keep).unwrap_or(usize::MAX));
            }
        }

        pub fn len(&self, thread: &Address) -> u64 {
            self.lock().get(thread).map_or(0, |l| l.len() as u64)
        }
    }

    impl EntrySource for MemSource {
        fn catch_up<'a>(
            &'a self,
            thread: &'a Address,
            have: Mark,
            max: usize,
        ) -> BoxFuture<'a, Result<Page, TreeError>> {
            let page = {
                let logs = self.lock();
                let empty = Vec::new();
                let log = logs.get(thread).unwrap_or(&empty);
                let head = log.len() as u64;
                if have.seq > head {
                    Page::Ahead { head }
                } else {
                    let on_chain = if have.seq == 0 {
                        have.hash == genesis_hash(thread)
                    } else {
                        log[(have.seq - 1) as usize].hash == have.hash
                    };
                    if on_chain {
                        let start = have.seq as usize;
                        let end = start.saturating_add(max).min(log.len());
                        Page::Entries {
                            entries: log[start..end].to_vec(),
                            more: end < log.len(),
                        }
                    } else {
                        Page::Fork { seq: have.seq }
                    }
                }
            };
            Box::pin(async move { Ok(page) })
        }

        fn head<'a>(&'a self, thread: &'a Address) -> BoxFuture<'a, Result<Mark, TreeError>> {
            let mark = self.lock().get(thread).and_then(|l| l.last()).map_or_else(
                || Mark::genesis(thread),
                |e| Mark {
                    seq: e.entry.seq,
                    hash: e.hash,
                },
            );
            Box::pin(async move { Ok(mark) })
        }
    }
}
