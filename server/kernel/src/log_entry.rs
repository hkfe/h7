//! One entry of a thread's hash-chained event log (spec section 6; the
//! format is frozen in 0.6.0), and the chain rule.
//!
//! An entry's hash is blake3 of its exact stored bytes, never of a
//! re-encoding: decoding drops fields this version does not know, and
//! another protobuf encoder may lay bytes out differently. The first entry
//! links to the thread's genesis hash, so a log only verifies as its own
//! thread.

use bytes::Bytes;
use prost::Message;

use crate::envelope::{cause_from, id_bytes};
use crate::{Address, DecodeError, Hash, MsgId, pb};

/// Taint bits (spec section 8): written in 0.6.0, enforced later. Bits 4
/// to 31 are reserved for later sources.
pub mod taint {
    pub const CLEAN: u32 = 0;
    /// Web content.
    pub const WEB: u32 = 1 << 0;
    /// Files outside the workspace.
    pub const OUTSIDE_WORKSPACE: u32 = 1 << 1;
    /// Output of another agent.
    pub const OTHER_AGENT: u32 = 1 << 2;
    /// Output of a plugin.
    pub const PLUGIN: u32 = 1 << 3;
}

/// blake3 `derive_key` context for genesis hashes. Frozen.
const GENESIS_CONTEXT: &str = "h7 2026-12-25 log genesis v1";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LogEntry {
    /// 1 for the first entry, then +1.
    pub seq: u64,
    /// `entry_hash` of the previous entry's stored bytes; `genesis_hash`
    /// of the thread for seq 1.
    pub prev_hash: Hash,
    /// Unix time in milliseconds.
    pub time_ms: u64,
    pub cause: Option<MsgId>,
    /// The actor that wrote it (the thread or an actor below it).
    pub actor: Address,
    pub kind: String,
    /// Taint bit set (`taint::*`), 0 = clean. Set but not enforced in 0.6.0.
    pub taint: u32,
    pub payload: Bytes,
}

/// blake3 of an entry's exact stored bytes: the next entry's `prev_hash`.
pub fn entry_hash(stored: &[u8]) -> Hash {
    Hash::of(stored)
}

/// The `prev_hash` of a thread's first entry.
pub fn genesis_hash(thread: &Address) -> Hash {
    Hash(blake3::derive_key(
        GENESIS_CONTEXT,
        thread.to_string().as_bytes(),
    ))
}

/// Where a verified chain ends: "I have up to #`seq` with hash `hash`".
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ChainHead {
    pub seq: u64,
    pub hash: Hash,
}

impl ChainHead {
    /// Before a thread's first entry.
    pub fn genesis(thread: &Address) -> ChainHead {
        ChainHead {
            seq: 0,
            hash: genesis_hash(thread),
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum ChainError {
    /// `index` is the position in the `stored` slice passed to
    /// `verify_chain`, not a seq: when catching up from head N, index 0 is
    /// the entry that should be seq N + 1.
    #[error("stored entry {index} does not decode: {source}")]
    Decode { index: usize, source: DecodeError },
    /// Also returned, with `expected` equal to the head's seq, when the head
    /// is already at `u64::MAX` and no entry can follow it.
    #[error("expected seq {expected}, got {got}")]
    Seq { expected: u64, got: u64 },
    #[error("entry {seq} does not link to the entry before it")]
    PrevHash { seq: u64 },
}

/// Checks that `stored` (entries as stored, in order) continues the chain
/// at `head`: each seq is one more than the last and each `prev_hash` is
/// the hash of the stored bytes before it. Returns the new head.
pub fn verify_chain<B: AsRef<[u8]>>(
    head: ChainHead,
    stored: &[B],
) -> Result<ChainHead, ChainError> {
    let mut head = head;
    for (index, bytes) in stored.iter().enumerate() {
        let bytes = bytes.as_ref();
        let entry =
            LogEntry::decode(bytes).map_err(|source| ChainError::Decode { index, source })?;
        let Some(expected) = head.seq.checked_add(1) else {
            return Err(ChainError::Seq {
                expected: head.seq,
                got: entry.seq,
            });
        };
        if entry.seq != expected {
            return Err(ChainError::Seq {
                expected,
                got: entry.seq,
            });
        }
        if entry.prev_hash != head.hash {
            return Err(ChainError::PrevHash { seq: entry.seq });
        }
        head = ChainHead {
            seq: entry.seq,
            hash: entry_hash(bytes),
        };
    }
    Ok(head)
}

impl LogEntry {
    /// The bytes to store. Hash what is stored (`entry_hash`), not a later
    /// re-encoding.
    pub fn encode_to_vec(&self) -> Vec<u8> {
        pb::LogEntry::from(self).encode_to_vec()
    }

    pub fn decode(bytes: &[u8]) -> Result<LogEntry, DecodeError> {
        LogEntry::try_from(pb::LogEntry::decode(bytes)?)
    }
}

impl From<&LogEntry> for pb::LogEntry {
    fn from(e: &LogEntry) -> pb::LogEntry {
        pb::LogEntry {
            seq: e.seq,
            prev_hash: Bytes::copy_from_slice(e.prev_hash.as_bytes()),
            time_ms: e.time_ms,
            cause: e.cause.map(id_bytes).unwrap_or_default(),
            actor: e.actor.to_string(),
            kind: e.kind.clone(),
            taint: e.taint,
            payload: e.payload.clone(),
        }
    }
}

impl TryFrom<pb::LogEntry> for LogEntry {
    type Error = DecodeError;

    fn try_from(p: pb::LogEntry) -> Result<LogEntry, DecodeError> {
        Ok(LogEntry {
            seq: p.seq,
            prev_hash: Hash::from_slice(&p.prev_hash)?,
            time_ms: p.time_ms,
            cause: cause_from(&p.cause)?,
            actor: p.actor.parse()?,
            kind: p.kind,
            taint: p.taint,
            payload: p.payload,
        })
    }
}
