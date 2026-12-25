//! `MsgId`: 128-bit time-ordered message ids, used for dedupe (spec
//! section 5).
//!
//! A `MsgId` is a UUIDv7 (RFC 9562) made by the `uuid` crate: 48 bits of
//! unix milliseconds, the version and variant bits, then a counter that
//! `uuid::ContextV7` reseeds at random each millisecond and increments
//! within it, padded with random bits. If the clock stalls or goes back the
//! context keeps the last timestamp and counts up, so one generator's ids
//! are strictly increasing. Big-endian bytes and the 32-digit lowercase hex
//! form sort exactly like the ids. Ordering holds per generator only, which
//! is all per-sender dedupe needs.

use std::fmt;
use std::str::FromStr;

use uuid::{ContextV7, Timestamp, Uuid};

const TAIL_BITS: u32 = 80;

/// A UUIDv7: 48-bit unix ms | ver 7 | 74 bits counter + random. Ord, bytes
/// and hex sort alike.
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Default)]
pub struct MsgId(u128);

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum MsgIdError {
    #[error("a message id is 16 bytes, got {0}")]
    Length(usize),
    #[error("a message id is 32 lowercase hex digits")]
    Hex,
}

thread_local! {
    static THREAD_GEN: MsgIdGen = const { MsgIdGen::new() };
}

impl MsgId {
    pub const NIL: MsgId = MsgId(0);

    /// A new id from this thread's generator (no lock). Actors that need
    /// their own sequence hold a `MsgIdGen`.
    pub fn generate() -> MsgId {
        THREAD_GEN.with(MsgIdGen::next)
    }

    pub const fn from_u128(v: u128) -> MsgId {
        MsgId(v)
    }

    pub const fn as_u128(self) -> u128 {
        self.0
    }

    pub const fn unix_ms(self) -> u64 {
        (self.0 >> TAIL_BITS) as u64
    }

    pub const fn to_bytes(self) -> [u8; 16] {
        self.0.to_be_bytes()
    }

    pub const fn from_bytes(bytes: [u8; 16]) -> MsgId {
        MsgId(u128::from_be_bytes(bytes))
    }

    pub fn from_slice(bytes: &[u8]) -> Result<MsgId, MsgIdError> {
        <[u8; 16]>::try_from(bytes)
            .map(MsgId::from_bytes)
            .map_err(|_| MsgIdError::Length(bytes.len()))
    }

    pub const fn is_nil(self) -> bool {
        self.0 == 0
    }
}

impl fmt::Display for MsgId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:032x}", self.0)
    }
}

impl fmt::Debug for MsgId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "MsgId({self})")
    }
}

impl FromStr for MsgId {
    type Err = MsgIdError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let lower_hex = s.len() == 32 && s.bytes().all(|c| matches!(c, b'0'..=b'9' | b'a'..=b'f'));
        if !lower_hex {
            return Err(MsgIdError::Hex);
        }
        u128::from_str_radix(s, 16)
            .map(MsgId)
            .map_err(|_| MsgIdError::Hex)
    }
}

crate::text::serde_via_str!(MsgId);

/// Strictly increasing ids, even if the clock stalls or goes back. One per
/// actor: `Send`, not `Sync`, no lock (wraps `uuid::ContextV7`).
#[derive(Debug, Default)]
pub struct MsgIdGen {
    context: ContextV7,
}

impl MsgIdGen {
    pub const fn new() -> MsgIdGen {
        MsgIdGen {
            context: ContextV7::new(),
        }
    }

    /// The next id at the current time.
    pub fn next(&self) -> MsgId {
        MsgId(Uuid::new_v7(Timestamp::now(&self.context)).as_u128())
    }

    /// The next id as if the clock read `unix_ms`. `unix_ms` must be below
    /// 2^48: a UUIDv7 keeps only 48 bits of milliseconds, so larger values
    /// wrap and break the ordering.
    pub fn next_at(&self, unix_ms: u64) -> MsgId {
        let nanos = (unix_ms % 1_000) as u32 * 1_000_000;
        let ts = Timestamp::from_unix(&self.context, unix_ms / 1_000, nanos);
        MsgId(Uuid::new_v7(ts).as_u128())
    }
}
