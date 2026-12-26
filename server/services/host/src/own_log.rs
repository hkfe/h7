//! A service's own log: the state it keeps (Plan 7 decision 7) is entries
//! at an address it owns, folded when read. `folded` keeps the folded value
//! in redb with its position, so a log that only grows (rules added and
//! removed, tools registered) costs only its new entries per read.

use h7_kernel::{Address, Hash, MsgId, genesis_hash};
use h7_services_api::rt::ServiceError;
use h7_store::catchup::CatchUp;
use h7_store::frame::StoredEntry;
use h7_store::log::{Appended, NewEntry};
use h7_store::store::Store;

use crate::error::{codes, internal, store_error};
use crate::subscribe::Subscriptions;

/// `taint` is the entry's `h7_warden::Taint` bits: `ctx.taint().bits()` for an
/// entry a call writes (PLUGIN for a plugin caller), 0 for the server's own.
pub async fn append_event<M: prost::Message>(
    store: &Store,
    log: &Address,
    actor: &Address,
    kind: &str,
    msg: &M,
    cause: Option<MsgId>,
    taint: u32,
) -> Result<Appended, ServiceError> {
    let mut entry = NewEntry::new(actor.clone(), kind, msg.encode_to_vec()).with_taint(taint);
    entry.cause = cause;
    store
        .logs()
        .append(log, entry)
        .await
        .map_err(|e| store_error(&e))
}

/// [`append_event`], then sends the event to its subscribers. `kind` is
/// `"<service>.<event>"`; the event goes out from `svc/<service>` on `log`'s
/// node. A kind without a `.` is only appended.
#[allow(clippy::too_many_arguments)]
pub async fn append_and_publish<M: prost::Message>(
    store: &Store,
    subs: &Subscriptions,
    log: &Address,
    actor: &Address,
    kind: &str,
    msg: &M,
    cause: Option<MsgId>,
    taint: u32,
) -> Result<Appended, ServiceError> {
    let appended = append_event(store, log, actor, kind, msg, cause, taint).await?;
    if let Some((service, event)) = kind.split_once('.') {
        match log.node_address().child("svc", service) {
            Ok(from) => {
                subs.publish(&from, event, &msg.encode_to_vec());
            }
            Err(e) => tracing::warn!(kind, error = %e, "an event kind names no service address"),
        }
    }
    Ok(appended)
}

/// Every entry of a log, oldest first; more than `max` is an error.
pub async fn read_all(
    store: &Store,
    log: &Address,
    max: usize,
) -> Result<Vec<StoredEntry>, ServiceError> {
    let (mut seq, mut hash) = (0, genesis_hash(log));
    let mut out = Vec::new();
    loop {
        match store
            .logs()
            .catch_up(log, seq, hash, 512)
            .await
            .map_err(|e| store_error(&e))?
        {
            CatchUp::Entries { entries, more } => {
                if let Some(last) = entries.last() {
                    seq = last.entry.seq;
                    hash = last.hash;
                }
                let empty = entries.is_empty();
                out.extend(entries);
                if out.len() > max {
                    return Err(ServiceError::new(
                        codes::LOG_TOO_LONG,
                        format!("{log} has more than {max} entries"),
                        "report it; the service should keep a derived index instead",
                    ));
                }
                if !more || empty {
                    return Ok(out);
                }
            }
            CatchUp::Fork { .. } | CatchUp::Ahead { .. } => {
                return Err(internal(format!("{log} changed while it was read")));
            }
        }
    }
}

/// `[seq: u64 LE][hash: 32 bytes][value]`, the derived value's redb form.
fn split_state(bytes: &[u8]) -> Option<(u64, Hash, &[u8])> {
    let seq = u64::from_le_bytes(bytes.get(..8)?.try_into().ok()?);
    let hash = Hash::from_slice(bytes.get(8..40)?).ok()?;
    Some((seq, hash, bytes.get(40..)?))
}

/// The value folded from `log` by `apply`, entry by entry, oldest first.
/// It is derived state (spec 6): kept in redb under `key` with the position
/// it was folded to, so each read folds only the entries appended since. A
/// missing or unreadable value, or a log that forked under it, is refolded
/// from #1.
pub async fn folded<S: prost::Message + Default>(
    store: &Store,
    log: &Address,
    key: &str,
    apply: impl Fn(&mut S, &StoredEntry) + Send,
) -> Result<S, ServiceError> {
    let saved = store.index().state(key).map_err(|e| store_error(&e))?;
    let start = || (0, genesis_hash(log), S::default());
    let loaded = saved
        .as_deref()
        .and_then(split_state)
        .and_then(|(seq, hash, body)| S::decode(body).ok().map(|v| (seq, hash, v)));
    let was_saved = loaded.is_some();
    let (mut seq, mut hash, mut value) = loaded.unwrap_or_else(start);
    let from = (seq, hash);
    let mut rebuilt = false;
    loop {
        match store
            .logs()
            .catch_up(log, seq, hash, 512)
            .await
            .map_err(|e| store_error(&e))?
        {
            CatchUp::Entries { entries, more } => {
                for e in &entries {
                    apply(&mut value, e);
                    seq = e.entry.seq;
                    hash = e.hash;
                }
                if !more || entries.is_empty() {
                    break;
                }
            }
            CatchUp::Fork { .. } | CatchUp::Ahead { .. } if !rebuilt => {
                rebuilt = true;
                (seq, hash, value) = start();
            }
            CatchUp::Fork { .. } | CatchUp::Ahead { .. } => {
                return Err(internal(format!("{log} changed while it was read")));
            }
        }
    }
    // Rewrite the redb value only when it moved or was refolded. A short,
    // synchronous redb write: `store` is borrowed, so it cannot move into
    // spawn_blocking.
    if was_saved && !rebuilt && (seq, hash) == from {
        return Ok(value);
    }
    let mut bytes = Vec::with_capacity(40 + value.encoded_len());
    bytes.extend_from_slice(&seq.to_le_bytes());
    bytes.extend_from_slice(hash.as_bytes());
    bytes.extend_from_slice(&value.encode_to_vec());
    store
        .index()
        .put_state(key, &bytes)
        .map_err(|e| store_error(&e))?;
    Ok(value)
}
