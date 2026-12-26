#![allow(clippy::unwrap_used, clippy::expect_used)]

//! The kernel's `ActorStore` contract (`h7_kernel::actor_store_contract!`)
//! run against the real `LogStore`, the same suite the kernel runs against
//! its `fake_store()`, so the fake cannot drift from the real store.

use std::ops::Deref;

use h7_store::StoreConfig;
use h7_store::log::{LogOptions, LogStore};

/// A store opened the way the server opens it, in its own temp dir. The
/// store drops before the dir.
struct Opened {
    logs: LogStore,
    _home: tempfile::TempDir,
}

impl Deref for Opened {
    type Target = LogStore;

    fn deref(&self) -> &LogStore {
        &self.logs
    }
}

fn open_store() -> Opened {
    let home = tempfile::tempdir().unwrap();
    let cfg = StoreConfig::new(home.path());
    std::fs::create_dir_all(cfg.logs_dir()).unwrap();
    let logs = LogStore::open(&cfg.logs_dir(), LogOptions::from(&cfg)).unwrap();
    Opened { logs, _home: home }
}

h7_kernel::actor_store_contract!(open_store());
