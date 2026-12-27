//! The storage service: a plugin's key-value data. Plugin `<name>`'s store is
//! the log at `svc/storage/store/<name>` (`storage.stored`, `storage.removed`);
//! that log is the state. The map in redb (`storage/<name>`) is derived: it is
//! caught up from the log on every call and refolded from #1 when it is
//! missing, unreadable or the log forked under it.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex as StdMutex};

use h7_kernel::Address;
use h7_services_api::errors::StorageError;
use h7_services_api::pb::storage as s;
use h7_services_api::rt;
use h7_services_api::storage::{self, StorageService};
use h7_services_host::own_log::{append_event, folded};
use h7_services_host::{CallCtx, Hosted, internal};
use h7_store::frame::StoredEntry;
use h7_store::store::Store;
use prost::Message;
use tokio::sync::Mutex;

/// The schema key.
pub const KEY: &str = "storage";
/// One value.
pub const MAX_VALUE: u64 = 1024 * 1024;
/// All of a plugin's keys and values together.
pub const MAX_PLUGIN: u64 = 16 * 1024 * 1024;
/// A key is 1 to this many bytes.
pub const MAX_KEY: usize = 256;
/// How much of a rejected key an error shows.
pub const SHOWN: usize = 64;
const STORED: &str = "storage.stored";
const REMOVED: &str = "storage.removed";

pub struct Storage {
    store: Arc<Store>,
    max_value: u64,
    max_plugin: u64,
    /// One write lock per plugin, so the quota check of a write sees every
    /// earlier write of that plugin, and one plugin's slow write does not
    /// hold up another's. Reads take no lock: each folds to the log's head.
    writes: StdMutex<BTreeMap<String, Arc<Mutex<()>>>>,
}

impl Storage {
    pub fn new(store: Arc<Store>) -> Storage {
        Storage::with_limits(store, MAX_VALUE, MAX_PLUGIN)
    }

    /// `new` with other limits (tests use small ones).
    pub fn with_limits(store: Arc<Store>, max_value: u64, max_plugin: u64) -> Storage {
        Storage {
            store,
            max_value,
            max_plugin,
            writes: StdMutex::new(BTreeMap::new()),
        }
    }

    fn write_lock(&self, name: &str) -> Arc<Mutex<()>> {
        let mut locks = self.writes.lock().unwrap_or_else(|p| p.into_inner());
        Arc::clone(locks.entry(name.to_owned()).or_default())
    }

    /// The map at the log's head.
    async fn map(
        &self,
        name: &str,
        log: &Address,
    ) -> Result<BTreeMap<String, Vec<u8>>, StorageError> {
        let state: s::StoreMap = folded(&self.store, log, &format!("storage/{name}"), apply)
            .await
            .map_err(other)?;
        Ok(state.entries)
    }
}

/// Folds one entry of a store's log into its map.
pub fn apply(map: &mut s::StoreMap, e: &StoredEntry) {
    match e.entry.kind.as_str() {
        STORED => {
            if let Ok(ev) = s::StoredEvent::decode(e.entry.payload.as_ref()) {
                map.entries.insert(ev.key, ev.value);
            }
        }
        REMOVED => {
            if let Ok(ev) = s::RemovedEvent::decode(e.entry.payload.as_ref()) {
                map.entries.remove(&ev.key);
            }
        }
        _ => {}
    }
    map.seq = e.entry.seq;
    map.hash = e.hash.as_bytes().to_vec();
}

fn other(e: rt::ServiceError) -> StorageError {
    StorageError::Other(e)
}

/// The caller's plugin and its store's log.
fn owner(ctx: &CallCtx) -> Result<(String, Address), StorageError> {
    let name = ctx
        .plugin_name()
        .ok_or_else(|| StorageError::StorageNoOwner {
            caller: ctx.caller().to_string(),
        })?
        .to_owned();
    let log = ctx
        .node()
        .child("svc", KEY)
        .and_then(|a| a.child("store", &name))
        .map_err(|e| other(internal(e.to_string())))?;
    Ok((name, log))
}

fn key_ok(key: &str) -> Result<(), StorageError> {
    if key.is_empty() || key.len() > MAX_KEY {
        Err(StorageError::StorageBadKey { key: shown(key) })
    } else {
        Ok(())
    }
}

/// A rejected key as an error shows it: whole up to `SHOWN` bytes, else its
/// first `SHOWN` bytes (cut on a char boundary) and its length, so a huge
/// key is not echoed back or into traces.
pub fn shown(key: &str) -> String {
    if key.len() <= SHOWN {
        return key.to_owned();
    }
    let mut end = SHOWN;
    while !key.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}... ({} bytes)", &key[..end], key.len())
}

fn entry_bytes(key: &str, value: &[u8]) -> u64 {
    (key.len() + value.len()) as u64
}

fn map_bytes(map: &BTreeMap<String, Vec<u8>>) -> u64 {
    map.iter().map(|(k, v)| entry_bytes(k, v)).sum()
}

impl StorageService<CallCtx> for Storage {
    fn get<'a>(
        &'a self,
        ctx: &'a CallCtx,
        req: s::GetRequest,
    ) -> rt::BoxFuture<'a, Result<s::GetReply, StorageError>> {
        Box::pin(async move {
            let (name, log) = owner(ctx)?;
            key_ok(&req.key)?;
            Ok(s::GetReply {
                value: self.map(&name, &log).await?.remove(&req.key),
            })
        })
    }

    fn set<'a>(
        &'a self,
        ctx: &'a CallCtx,
        req: s::SetRequest,
    ) -> rt::BoxFuture<'a, Result<s::SetReply, StorageError>> {
        Box::pin(async move {
            let (name, log) = owner(ctx)?;
            key_ok(&req.key)?;
            let written = req.value.len() as u64;
            if written > self.max_value {
                return Err(StorageError::StorageQuota {
                    max: self.max_value,
                });
            }
            let lock = self.write_lock(&name);
            let _guard = lock.lock().await;
            let map = self.map(&name, &log).await?;
            let total = map_bytes(&map);
            let old = map.get(&req.key).map_or(0, |v| entry_bytes(&req.key, v));
            let new_total = total - old + entry_bytes(&req.key, &req.value);
            // As 0.5: a store over its quota (the limit was lowered) may still shrink.
            if new_total > self.max_plugin && new_total > total {
                return Err(StorageError::StorageQuota {
                    max: self.max_plugin,
                });
            }
            append_event(
                &self.store,
                &log,
                ctx.caller(),
                STORED,
                &s::StoredEvent {
                    key: req.key,
                    value: req.value,
                },
                Some(ctx.msg_id()),
                ctx.taint().bits(),
            )
            .await
            .map_err(other)?;
            Ok(s::SetReply { size: written })
        })
    }

    fn remove<'a>(
        &'a self,
        ctx: &'a CallCtx,
        req: s::RemoveRequest,
    ) -> rt::BoxFuture<'a, Result<s::RemoveReply, StorageError>> {
        Box::pin(async move {
            let (name, log) = owner(ctx)?;
            key_ok(&req.key)?;
            let lock = self.write_lock(&name);
            let _guard = lock.lock().await;
            if !self.map(&name, &log).await?.contains_key(&req.key) {
                return Ok(s::RemoveReply { removed: false });
            }
            append_event(
                &self.store,
                &log,
                ctx.caller(),
                REMOVED,
                &s::RemovedEvent { key: req.key },
                Some(ctx.msg_id()),
                ctx.taint().bits(),
            )
            .await
            .map_err(other)?;
            Ok(s::RemoveReply { removed: true })
        })
    }

    fn keys<'a>(
        &'a self,
        ctx: &'a CallCtx,
        req: s::KeysRequest,
    ) -> rt::BoxFuture<'a, Result<s::KeysReply, StorageError>> {
        Box::pin(async move {
            let (name, log) = owner(ctx)?;
            let prefix = req.prefix.unwrap_or_default();
            Ok(s::KeysReply {
                keys: self
                    .map(&name, &log)
                    .await?
                    .into_keys()
                    .filter(|k| k.starts_with(&prefix))
                    .collect(),
            })
        })
    }

    fn usage<'a>(
        &'a self,
        ctx: &'a CallCtx,
        _req: s::UsageRequest,
    ) -> rt::BoxFuture<'a, Result<s::UsageReply, StorageError>> {
        Box::pin(async move {
            let (name, log) = owner(ctx)?;
            let map = self.map(&name, &log).await?;
            Ok(s::UsageReply {
                bytes: map_bytes(&map),
                keys: u32::try_from(map.len()).unwrap_or(u32::MAX),
            })
        })
    }
}

impl Hosted for Storage {
    fn key(&self) -> &'static str {
        KEY
    }

    fn dispatch<'a>(
        &'a self,
        ctx: &'a CallCtx,
        method: &str,
        args: &[u8],
    ) -> Result<rt::Dispatched<'a>, rt::ServiceError> {
        storage::dispatch(self, ctx, method, args)
    }
}
