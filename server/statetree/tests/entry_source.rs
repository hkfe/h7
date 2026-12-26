//! The entry source contract, run against the fake and the `LogStore`
//! implementation: other crates' tests rely on the fake behaving like the
//! store.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::time::Duration;

use h7_kernel::Address;
use h7_statetree::image::Mark;
use h7_statetree::testing::{EntrySourceHarness, entry_source_contract, fake_entry_source};
use h7_statetree::traits::BoxFuture;
use h7_store::log::{LogOptions, LogStore, NewEntry};

fn a(s: &str) -> Address {
    s.parse().unwrap()
}

const THREAD: &str = "h7://you/laptop/thread/1";
const UNKNOWN: &str = "h7://you/laptop/thread/9";

#[tokio::test(start_paused = true)]
async fn the_fake_entry_source_keeps_the_contract() {
    entry_source_contract(&*fake_entry_source(), &a(THREAD), &a(UNKNOWN)).await;
}

// TODO(store fake): run this over h7-store's `fake_log_store()` once it can
// serve catch-ups; until then the real `LogStore` in a temp folder is the
// only implementation of the trait to check.
struct Store {
    _dir: tempfile::TempDir,
    log: LogStore,
}

impl EntrySourceHarness for Store {
    type Source = LogStore;

    fn source(&self) -> &LogStore {
        &self.log
    }

    fn append<'a>(
        &'a self,
        thread: &'a Address,
        kind: &'a str,
        payload: &'a [u8],
    ) -> BoxFuture<'a, Mark> {
        Box::pin(async move {
            let e = NewEntry::new(thread.clone(), kind, payload.to_vec());
            let done = self.log.append(thread, e).await.unwrap();
            // Catch-up serves durable entries.
            self.log.flush(thread).await.unwrap();
            Mark {
                seq: done.seq,
                hash: done.hash,
            }
        })
    }

    fn truncate<'a>(&'a self, _thread: &'a Address, _keep: u64) -> BoxFuture<'a, bool> {
        Box::pin(async { false })
    }
}

#[tokio::test]
async fn the_log_store_keeps_the_entry_source_contract() {
    let dir = tempfile::tempdir().unwrap();
    let opts = LogOptions {
        sync_window: Duration::from_secs(3600),
        max_tail_bytes: 4 << 20,
        // Small, so pages start from sidecar checkpoints too.
        checkpoint_every: 2,
    };
    let log = LogStore::open(dir.path(), opts).unwrap();
    let store = Store { _dir: dir, log };
    entry_source_contract(&store, &a(THREAD), &a(UNKNOWN)).await;
}
