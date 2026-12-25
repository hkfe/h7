//! `Hash`: a blake3 hash, 32 bytes.

use std::fmt;
use std::str::FromStr;

use crate::hexstr;

/// A blake3 hash. Log entries chain on it (`prev_hash`) and the blob store
/// names files by it.
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Default)]
pub struct Hash(pub [u8; 32]);

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum HashError {
    #[error("a hash is 32 bytes, got {0}")]
    Length(usize),
    #[error("a hash is 64 lowercase hex digits")]
    Hex,
}

impl Hash {
    /// All zero bytes. Not the log chain's start: a thread's first entry
    /// links to its genesis hash (`genesis_hash`, Task 4).
    pub const ZERO: Hash = Hash([0; 32]);

    /// The blake3 hash of `bytes`.
    pub fn of(bytes: &[u8]) -> Hash {
        Hash(*blake3::hash(bytes).as_bytes())
    }

    pub fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }

    pub fn from_slice(bytes: &[u8]) -> Result<Hash, HashError> {
        <[u8; 32]>::try_from(bytes)
            .map(Hash)
            .map_err(|_| HashError::Length(bytes.len()))
    }

    pub fn is_zero(&self) -> bool {
        self.0 == [0; 32]
    }
}

impl fmt::Display for Hash {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&hexstr::encode(&self.0))
    }
}

impl fmt::Debug for Hash {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Hash({self})")
    }
}

impl FromStr for Hash {
    type Err = HashError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        if s.len() != 64 {
            return Err(HashError::Hex);
        }
        let bytes = hexstr::decode(s).ok_or(HashError::Hex)?;
        Hash::from_slice(&bytes)
    }
}

crate::text::serde_via_str!(Hash);
