//! The state store contract, run against the fake, the redb index and the
//! whole store: checkpoint tests rely on the fake behaving like the stores
//! the server hands to `spawn_checkpointer`.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use h7_kernel::{Address, Hash};
use h7_statetree::checkpoint::StateStore;
use h7_statetree::image::Mark;
use h7_statetree::testing::{
    StateStoreHarness, fake_entry_source, fake_state_store, state_store_contract,
};
use h7_statetree::traits::BoxFuture;
use h7_store::config::StoreConfig;
use h7_store::index::{Index, ThreadRow};
use h7_store::log::NewEntry;
use h7_store::search::NullSearch;
use h7_store::store::Store;

fn a(s: &str) -> Address {
    s.parse().unwrap()
}

const ONE: &str = "h7://you/laptop/thread/1";
const TWO: &str = "h7://you/laptop/thread/2";

#[tokio::test]
async fn the_fake_state_store_keeps_the_contract() {
    let st = fake_state_store(fake_entry_source());
    state_store_contract(&st, &a(ONE), &a(TWO)).await;
}

/// The redb index in a temp folder; heads are written as the log syncer
/// writes them.
struct RedbIndex {
    index: Arc<Index>,
    seqs: Mutex<HashMap<Address, u64>>,
    _dir: tempfile::TempDir,
}

impl StateStoreHarness for RedbIndex {
    fn store(&self) -> Arc<dyn StateStore> {
        self.index.clone()
    }

    fn advance<'a>(&'a self, thread: &'a Address) -> BoxFuture<'a, Mark> {
        let seq = {
            let mut seqs = self.seqs.lock().unwrap();
            let seq = seqs.entry(thread.clone()).or_default();
            *seq += 1;
            *seq
        };
        let hash = Hash([u8::try_from(seq).unwrap(); 32]);
        self.index
            .set_heads(&[ThreadRow {
                address: thread.to_string(),
                head_seq: seq,
                head_hash: hash,
                updated_ms: seq,
            }])
            .unwrap();
        Box::pin(async move { Mark { seq, hash } })
    }
}

#[tokio::test]
async fn the_redb_index_keeps_the_state_store_contract() {
    let dir = tempfile::tempdir().unwrap();
    let index = Arc::new(Index::open(&dir.path().join("index.redb")).unwrap());
    let h = RedbIndex {
        index,
        seqs: Mutex::default(),
        _dir: dir,
    };
    state_store_contract(&h, &a(ONE), &a(TWO)).await;
}

/// The whole store in a temp folder, as the server holds it; heads move
/// by a log append and the end of a turn.
struct WholeStore {
    store: Arc<Store>,
    _dir: tempfile::TempDir,
}

impl StateStoreHarness for WholeStore {
    fn store(&self) -> Arc<dyn StateStore> {
        self.store.clone()
    }

    fn advance<'a>(&'a self, thread: &'a Address) -> BoxFuture<'a, Mark> {
        Box::pin(async move {
            let e = NewEntry::new(thread.clone(), "c.entry", Vec::<u8>::new());
            let done = self.store.logs().append(thread, e).await.unwrap();
            // The end of a turn makes the thread durable and its index row
            // current.
            self.store.end_turn(thread).await.unwrap();
            Mark {
                seq: done.seq,
                hash: done.hash,
            }
        })
    }
}

#[tokio::test]
async fn the_whole_store_keeps_the_state_store_contract() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = StoreConfig::new(dir.path());
    let store = Arc::new(Store::open_with_search(cfg, Arc::new(NullSearch)).unwrap());
    let h = WholeStore { store, _dir: dir };
    state_store_contract(&h, &a(ONE), &a(TWO)).await;
    h.store.close().await.unwrap();
}
