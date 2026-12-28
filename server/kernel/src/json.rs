//! Canonical JSON for envelopes and log entries (spec section 5), for
//! `h7 wire dump`, tests and simple clients. serde writes the structs below
//! in field order with no spaces. Ids, hashes and bytes are lowercase hex;
//! 64-bit integers are decimal strings (as in the proto3 JSON mapping) so
//! JavaScript keeps every digit; `null` marks an absent cause or grant. The
//! opaque payload is `payload_hex`, leaving `payload` for the typed form
//! the schema generator renders later. Reading is strict: unknown or
//! missing keys, non-canonical integers and uppercase hex are errors.

use bytes::Bytes;
use serde::{Deserialize, Serialize};

use crate::{DecodeError, Envelope, Grant, Hash, Kind, LogEntry, MsgId, hexstr};

// `deserialize_with = "Option::deserialize"` makes a nullable key required:
// serde's default would read a missing key as `None`.

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct EnvelopeJson {
    ver: u32,
    kind: String,
    id: String,
    from: String,
    to: String,
    #[serde(deserialize_with = "Option::deserialize")]
    grant: Option<GrantJson>,
    #[serde(deserialize_with = "Option::deserialize")]
    cause: Option<String>,
    payload_hex: String,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum GrantJson {
    Token(String),
    Ref(String),
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct LogEntryJson {
    seq: String,
    prev_hash: String,
    time_ms: String,
    #[serde(deserialize_with = "Option::deserialize")]
    cause: Option<String>,
    actor: String,
    kind: String,
    taint: u32,
    payload_hex: String,
}

/// serde_json cannot fail on these structs (strings, integers, null and
/// string-keyed objects only), so the empty fallback is never used. The
/// debug assertion makes tests catch it if a later field type could fail.
fn write<T: Serialize>(value: &T) -> String {
    let result = serde_json::to_string(value);
    debug_assert!(result.is_ok(), "canonical JSON failed to serialize");
    result.unwrap_or_default()
}

/// Digits only, no sign, no leading zero (except "0").
fn u64_from_json(s: &str, field: &'static str) -> Result<u64, DecodeError> {
    let canonical =
        !s.is_empty() && s.bytes().all(|c| c.is_ascii_digit()) && (s == "0" || !s.starts_with('0'));
    if !canonical {
        return Err(DecodeError::Int(field));
    }
    s.parse().map_err(|_| DecodeError::Int(field))
}

fn bytes_from_hex(s: &str, field: &'static str) -> Result<Bytes, DecodeError> {
    hexstr::decode(s)
        .map(Bytes::from)
        .ok_or(DecodeError::Hex(field))
}

fn cause_from_json(cause: Option<String>) -> Result<Option<MsgId>, DecodeError> {
    Ok(match cause {
        Some(s) => Some(s.parse()?),
        None => None,
    })
}

impl Envelope {
    pub fn to_canonical_json(&self) -> String {
        write(&EnvelopeJson {
            ver: self.ver,
            kind: self.kind.as_str().to_owned(),
            id: self.id.to_string(),
            from: self.from.to_string(),
            to: self.to.to_string(),
            grant: match &self.grant {
                Grant::None => None,
                Grant::Token(token) => Some(GrantJson::Token(hexstr::encode(token))),
                Grant::Ref(reference) => Some(GrantJson::Ref(reference.to_string())),
            },
            cause: self.cause.map(|id| id.to_string()),
            payload_hex: hexstr::encode(&self.payload),
        })
    }

    pub fn from_canonical_json(s: &str) -> Result<Envelope, DecodeError> {
        let j: EnvelopeJson = serde_json::from_str(s)?;
        Ok(Envelope {
            ver: j.ver,
            kind: Kind::from_name(&j.kind).ok_or(DecodeError::KindName(j.kind))?,
            id: j.id.parse()?,
            from: j.from.parse()?,
            to: j.to.parse()?,
            grant: match j.grant {
                None => Grant::None,
                Some(GrantJson::Token(token)) => {
                    Grant::Token(bytes_from_hex(&token, "grant.token")?)
                }
                Some(GrantJson::Ref(reference)) => {
                    Grant::Ref(u64_from_json(&reference, "grant.ref")?)
                }
            },
            cause: cause_from_json(j.cause)?,
            payload: bytes_from_hex(&j.payload_hex, "payload_hex")?,
        })
    }
}

impl LogEntry {
    pub fn to_canonical_json(&self) -> String {
        write(&LogEntryJson {
            seq: self.seq.to_string(),
            prev_hash: self.prev_hash.to_string(),
            time_ms: self.time_ms.to_string(),
            cause: self.cause.map(|id| id.to_string()),
            actor: self.actor.to_string(),
            kind: self.kind.clone(),
            taint: self.taint,
            payload_hex: hexstr::encode(&self.payload),
        })
    }

    pub fn from_canonical_json(s: &str) -> Result<LogEntry, DecodeError> {
        let j: LogEntryJson = serde_json::from_str(s)?;
        Ok(LogEntry {
            seq: u64_from_json(&j.seq, "seq")?,
            prev_hash: j.prev_hash.parse::<Hash>()?,
            time_ms: u64_from_json(&j.time_ms, "time_ms")?,
            cause: cause_from_json(j.cause)?,
            actor: j.actor.parse()?,
            kind: j.kind,
            taint: j.taint,
            payload: bytes_from_hex(&j.payload_hex, "payload_hex")?,
        })
    }
}
