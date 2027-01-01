//! Why a protobuf or canonical JSON message did not decode into a kernel
//! type.

use crate::{AddressError, HashError, MsgIdError};

#[derive(Debug, thiserror::Error)]
pub enum DecodeError {
    #[error("bad protobuf: {0}")]
    Protobuf(#[from] prost::DecodeError),
    #[error("bad canonical JSON: {0}")]
    Json(#[from] serde_json::Error),
    #[error("unknown envelope kind {0}")]
    Kind(i32),
    #[error("unknown envelope kind {0:?}")]
    KindName(String),
    #[error("bad message id: {0}")]
    Id(#[from] MsgIdError),
    #[error("bad address: {0}")]
    Address(#[from] AddressError),
    #[error("bad hash: {0}")]
    Hash(#[from] HashError),
    #[error("{0} is not lowercase hex")]
    Hex(&'static str),
    #[error("{0} is not a canonical decimal u64 string")]
    Int(&'static str),
}
