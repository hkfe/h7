//! Test helpers (feature `test-util`): a JSON entry codec and an in-memory
//! kernel store. Never compiled into a production build.

use std::sync::Mutex;
use std::time::Duration;

use bytes::Bytes;
use h7_kernel::store::{ActorStore, BoxFuture, NewEntry, Since, StoreFault};
use h7_kernel::{Address, ChainHead};

use crate::codec::{CodecError, EntryCodec};
use crate::mirror::RecordBody;

/// The code of an injected store failure.
const STORE_IO: &str = h7_errors::codes::STORE_IO.as_str();

pub struct JsonCodec;

impl EntryCodec for JsonCodec {
    fn encode(&self, body: &RecordBody) -> Result<Bytes, CodecError> {
        serde_json::to_vec(body)
            .map(Bytes::from)
            .map_err(|e| CodecError::Encode(Box::new(e)))
    }
}

#[derive(Debug, thiserror::Error)]
#[error("injected store failure")]
struct Injected;

#[derive(Default)]
pub struct MemStore {
    all: Mutex<Vec<(Address, NewEntry)>>,
    flushed: Mutex<Vec<Address>>,
    busy: Mutex<u32>,
    fail: Mutex<bool>,
    flush_busy: Mutex<u32>,
    flush_fail: Mutex<Option<Address>>,
}

impl MemStore {
    pub fn all(&self) -> Vec<(Address, NewEntry)> {
        self.all.lock().map(|a| a.clone()).unwrap_or_default()
    }

    pub fn entries(&self, thread: &Address) -> Vec<NewEntry> {
        self.all()
            .into_iter()
            .filter(|(t, _)| t == thread)
            .map(|(_, e)| e)
            .collect()
    }

    pub fn kinds(&self, thread: &Address) -> Vec<String> {
        self.entries(thread).into_iter().map(|e| e.kind).collect()
    }

    pub fn flushes(&self) -> Vec<Address> {
        self.flushed.lock().map(|f| f.clone()).unwrap_or_default()
    }

    pub fn set_busy(&self, times: u32) {
        if let Ok(mut busy) = self.busy.lock() {
            *busy = times;
        }
    }

    pub fn set_fail(&self, fail: bool) {
        if let Ok(mut f) = self.fail.lock() {
            *f = fail;
        }
    }

    /// The next `times` flushes answer Busy.
    pub fn set_flush_busy(&self, times: u32) {
        if let Ok(mut busy) = self.flush_busy.lock() {
            *busy = times;
        }
    }

    /// Flushes of `thread` fail until cleared with `None`.
    pub fn set_flush_fail(&self, thread: Option<Address>) {
        if let Ok(mut f) = self.flush_fail.lock() {
            *f = thread;
        }
    }

    fn head_of(&self, addr: &Address) -> ChainHead {
        let n = self.entries(addr).len() as u64;
        ChainHead {
            seq: n,
            hash: h7_kernel::genesis_hash(addr),
        }
    }
}

impl ActorStore for MemStore {
    fn append<'a>(
        &'a self,
        addr: &'a Address,
        entry: &'a NewEntry,
    ) -> BoxFuture<'a, Result<ChainHead, StoreFault>> {
        Box::pin(async move {
            if self.fail.lock().is_ok_and(|f| *f) {
                return Err(StoreFault::failed(STORE_IO, Injected));
            }
            if let Ok(mut busy) = self.busy.lock()
                && *busy > 0
            {
                *busy -= 1;
                return Err(StoreFault::Busy {
                    retry_after: Duration::from_millis(5),
                });
            }
            let seq = match self.all.lock() {
                Ok(mut all) => {
                    all.push((addr.clone(), entry.clone()));
                    all.iter().filter(|(t, _)| t == addr).count() as u64
                }
                Err(_) => return Err(StoreFault::failed(STORE_IO, Injected)),
            };
            Ok(ChainHead {
                seq,
                hash: h7_kernel::genesis_hash(addr),
            })
        })
    }

    fn head<'a>(&'a self, addr: &'a Address) -> BoxFuture<'a, Result<ChainHead, StoreFault>> {
        Box::pin(async move { Ok(self.head_of(addr)) })
    }

    fn since<'a>(
        &'a self,
        _addr: &'a Address,
        _have: ChainHead,
        _max: usize,
    ) -> BoxFuture<'a, Result<Since, StoreFault>> {
        Box::pin(async {
            Ok(Since::Entries {
                entries: Vec::new(),
                more: false,
            })
        })
    }

    fn flush<'a>(&'a self, addr: &'a Address) -> BoxFuture<'a, Result<(), StoreFault>> {
        Box::pin(async move {
            if self
                .flush_fail
                .lock()
                .is_ok_and(|f| f.as_ref() == Some(addr))
            {
                return Err(StoreFault::failed(STORE_IO, Injected));
            }
            if let Ok(mut busy) = self.flush_busy.lock()
                && *busy > 0
            {
                *busy -= 1;
                return Err(StoreFault::Busy {
                    retry_after: Duration::from_millis(5),
                });
            }
            match self.flushed.lock() {
                Ok(mut flushed) => {
                    flushed.push(addr.clone());
                    Ok(())
                }
                Err(_) => Err(StoreFault::failed(STORE_IO, Injected)),
            }
        })
    }

    fn evict(&self, _addr: &Address) -> bool {
        false
    }
}
