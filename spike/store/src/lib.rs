//! Stub: tests first.
use std::path::{Path, PathBuf};
use std::time::Duration;

use spike_core::{Address, BoxFut, Hash, LogStore, pb};

#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error("hash mismatch at #{seq}")]
    HashMismatch { seq: u64 },
    #[error("#{seq} is past head #{head}")]
    SeqAhead { seq: u64, head: u64 },
    #[error("corrupt log {path} at byte {offset}")]
    Corrupt { path: PathBuf, offset: u64 },
}

#[derive(Clone)]
pub struct FileStore;

impl FileStore {
    pub fn open(_dir: &Path, _sync_window: Duration) -> anyhow::Result<Self> {
        todo!()
    }
    pub fn syncs(&self) -> u64 {
        todo!()
    }
    pub fn torn_tails(&self) -> u64 {
        todo!()
    }
    pub fn path_for(&self, _thread: &Address) -> PathBuf {
        todo!()
    }
    pub fn scan_heads(&self) -> anyhow::Result<usize> {
        todo!()
    }
    pub async fn flush_all(&self) -> anyhow::Result<()> {
        todo!()
    }
}

impl LogStore for FileStore {
    fn append(&self, _: &Address, _: &str, _: &[u8], _: Vec<u8>) -> BoxFut<'_, anyhow::Result<u64>> {
        todo!()
    }
    fn since(&self, _: &Address, _: u64, _: Hash) -> BoxFut<'_, anyhow::Result<Vec<pb::LogEntry>>> {
        todo!()
    }
    fn head(&self, _: &Address) -> BoxFut<'_, anyhow::Result<(u64, Hash)>> {
        todo!()
    }
    fn flush(&self, _: &Address) -> BoxFut<'_, anyhow::Result<()>> {
        todo!()
    }
}
