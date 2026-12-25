//! Envelope <-> Protobuf bytes, and the two link-control envelopes.

use std::time::Duration;

use bytes::Bytes;
use h7_kernel::{Envelope, Grant, Kind, MsgId};
use prost::Message;

use crate::{WireError, pb};

/// Encodes once, for a remote link (Plan 1A's encoding).
pub fn encode(env: &Envelope) -> Bytes {
    Bytes::from(env.encode_to_vec())
}

/// Decodes one frame with Plan 1A's decoder. Unknown fields are skipped
/// (prost), so newer peers may add optional fields. Bad protobuf is a bad
/// frame; a bad field value is a bad envelope.
pub fn decode(bytes: &[u8]) -> Result<Envelope, WireError> {
    Envelope::decode(bytes).map_err(WireError::from)
}

/// `ack` and `busy` are link control: never queued, acked, deduped or delivered.
pub fn is_control(kind: Kind) -> bool {
    matches!(kind, Kind::Ack | Kind::Busy)
}

fn reply(env: &Envelope, kind: Kind, payload: Bytes) -> Envelope {
    Envelope {
        ver: env.ver,
        kind,
        id: MsgId::generate(),
        from: env.to.clone(),
        to: env.from.clone(),
        grant: Grant::None,
        cause: Some(env.id),
        payload,
    }
}

pub fn ack_for(env: &Envelope) -> Envelope {
    reply(env, Kind::Ack, Bytes::new())
}

pub fn busy_for(env: &Envelope, retry_after: Duration) -> Envelope {
    let ms = u64::try_from(retry_after.as_millis()).unwrap_or(u64::MAX);
    let body = pb::Busy { retry_after_ms: ms }.encode_to_vec();
    reply(env, Kind::Busy, Bytes::from(body))
}

/// The peer's retry hint from a `busy` envelope. Anything that is not a
/// `busy` is a protocol error, so an ack or a stray envelope never reads
/// as "retry now". The caller still clamps the value (floor and ceiling).
pub fn busy_retry_after(busy: &Envelope) -> Result<Duration, WireError> {
    if busy.kind != Kind::Busy {
        return Err(WireError::Protocol {
            what: format!("wanted a busy envelope, got {:?}", busy.kind),
        });
    }
    let body = pb::Busy::decode(busy.payload.as_ref())?;
    Ok(Duration::from_millis(body.retry_after_ms))
}
