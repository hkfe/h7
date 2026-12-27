//! How a record becomes a log entry's payload. Plan 7's schema codec
//! (Protobuf, spec 6) implements [`EntryCodec`]; tests use
//! `testing::JsonCodec` (feature `test-util`).

use bytes::Bytes;

use crate::mirror::RecordBody;

#[derive(Debug, thiserror::Error)]
pub enum CodecError {
    #[error("could not encode a record")]
    Encode(#[source] Box<dyn std::error::Error + Send + Sync>),
}

pub trait EntryCodec: Send + Sync {
    fn encode(&self, body: &RecordBody) -> Result<Bytes, CodecError>;
}
