//! The ProtoWire envelope (spec section 5) and its protobuf form.

use std::fmt;

use bytes::Bytes;
use prost::Message;

use crate::{Address, DecodeError, MsgId, pb};

/// The ProtoWire version this crate speaks.
pub const PROTOWIRE_VERSION: u32 = 1;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Kind {
    Call,
    Reply,
    Event,
    StreamOpen,
    StreamChunk,
    StreamClose,
    Ack,
    Busy,
    Cancel,
}

impl Kind {
    pub const ALL: [Kind; 9] = [
        Kind::Call,
        Kind::Reply,
        Kind::Event,
        Kind::StreamOpen,
        Kind::StreamChunk,
        Kind::StreamClose,
        Kind::Ack,
        Kind::Busy,
        Kind::Cancel,
    ];

    /// The spec's name: `call`, `stream_open`, ...
    pub const fn as_str(self) -> &'static str {
        match self {
            Kind::Call => "call",
            Kind::Reply => "reply",
            Kind::Event => "event",
            Kind::StreamOpen => "stream_open",
            Kind::StreamChunk => "stream_chunk",
            Kind::StreamClose => "stream_close",
            Kind::Ack => "ack",
            Kind::Busy => "busy",
            Kind::Cancel => "cancel",
        }
    }

    pub fn from_name(name: &str) -> Option<Kind> {
        Kind::ALL.into_iter().find(|kind| kind.as_str() == name)
    }
}

impl From<Kind> for pb::Kind {
    fn from(kind: Kind) -> pb::Kind {
        match kind {
            Kind::Call => pb::Kind::Call,
            Kind::Reply => pb::Kind::Reply,
            Kind::Event => pb::Kind::Event,
            Kind::StreamOpen => pb::Kind::StreamOpen,
            Kind::StreamChunk => pb::Kind::StreamChunk,
            Kind::StreamClose => pb::Kind::StreamClose,
            Kind::Ack => pb::Kind::Ack,
            Kind::Busy => pb::Kind::Busy,
            Kind::Cancel => pb::Kind::Cancel,
        }
    }
}

impl TryFrom<pb::Kind> for Kind {
    type Error = DecodeError;

    fn try_from(kind: pb::Kind) -> Result<Kind, DecodeError> {
        Ok(match kind {
            pb::Kind::Unspecified => return Err(DecodeError::Kind(0)),
            pb::Kind::Call => Kind::Call,
            pb::Kind::Reply => Kind::Reply,
            pb::Kind::Event => Kind::Event,
            pb::Kind::StreamOpen => Kind::StreamOpen,
            pb::Kind::StreamChunk => Kind::StreamChunk,
            pb::Kind::StreamClose => Kind::StreamClose,
            pb::Kind::Ack => Kind::Ack,
            pb::Kind::Busy => Kind::Busy,
            pb::Kind::Cancel => Kind::Cancel,
        })
    }
}

/// The envelope's grant: none, a Biscuit token, or a reference to a token
/// already presented on this link.
#[derive(Clone, PartialEq, Eq)]
pub enum Grant {
    None,
    Token(Bytes),
    Ref(u64),
}

/// A token is a bearer credential, so `Debug` (and with it any
/// `{envelope:?}` in a log or error) prints only its length and a short
/// blake3 fingerprint, never the bytes (spec sections 6 and 8).
impl fmt::Debug for Grant {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Grant::None => f.write_str("None"),
            Grant::Token(token) => {
                let hash = crate::Hash::of(token).to_string();
                let short = hash.get(..8).unwrap_or_default();
                write!(f, "Token({} bytes, blake3 {short})", token.len())
            }
            Grant::Ref(reference) => f.debug_tuple("Ref").field(reference).finish(),
        }
    }
}

/// One message. `P` is the payload: encoded protobuf bytes on the wire,
/// or a plain Rust value for local delivery (the router never encodes
/// those). Decoding drops protobuf fields this version does not know, so a
/// relay forwards the bytes it received rather than re-encoding them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Envelope<P = Bytes> {
    pub ver: u32,
    pub kind: Kind,
    pub id: MsgId,
    pub from: Address,
    pub to: Address,
    pub grant: Grant,
    pub cause: Option<MsgId>,
    pub payload: P,
}

impl<P> Envelope<P> {
    /// A new envelope at this ProtoWire version with a fresh id, no grant
    /// and no cause.
    pub fn new(kind: Kind, from: Address, to: Address, payload: P) -> Envelope<P> {
        Envelope {
            ver: PROTOWIRE_VERSION,
            kind,
            id: MsgId::generate(),
            from,
            to,
            grant: Grant::None,
            cause: None,
            payload,
        }
    }

    pub fn caused_by(mut self, cause: MsgId) -> Envelope<P> {
        self.cause = Some(cause);
        self
    }

    /// The request this message is part of (contract spec 8.5). A call or
    /// stream open that another request led to carries that request's id
    /// as its cause; one that starts a request, and every answer, is its
    /// own. A hop that calls on for a letter makes each call
    /// `caused_by(letter.trace())`, so one id follows a client's request
    /// to the log entries it leads to.
    pub fn trace(&self) -> MsgId {
        match self.kind {
            Kind::Call | Kind::StreamOpen => self.cause.unwrap_or(self.id),
            _ => self.id,
        }
    }

    pub fn with_grant(mut self, grant: Grant) -> Envelope<P> {
        self.grant = grant;
        self
    }

    /// The same header with the payload changed (encode or decode it).
    pub fn map_payload<Q>(self, f: impl FnOnce(P) -> Q) -> Envelope<Q> {
        Envelope {
            ver: self.ver,
            kind: self.kind,
            id: self.id,
            from: self.from,
            to: self.to,
            grant: self.grant,
            cause: self.cause,
            payload: f(self.payload),
        }
    }
}

impl Envelope {
    pub fn encode_to_vec(&self) -> Vec<u8> {
        pb::Envelope::from(self).encode_to_vec()
    }

    pub fn decode(bytes: &[u8]) -> Result<Envelope, DecodeError> {
        Envelope::try_from(pb::Envelope::decode(bytes)?)
    }
}

pub(crate) fn id_bytes(id: MsgId) -> Bytes {
    Bytes::copy_from_slice(&id.to_bytes())
}

/// Empty bytes are no cause; anything else must be a 16-byte id.
pub(crate) fn cause_from(bytes: &[u8]) -> Result<Option<MsgId>, DecodeError> {
    if bytes.is_empty() {
        Ok(None)
    } else {
        Ok(Some(MsgId::from_slice(bytes)?))
    }
}

impl From<&Envelope> for pb::Envelope {
    fn from(e: &Envelope) -> pb::Envelope {
        pb::Envelope {
            ver: e.ver,
            kind: pb::Kind::from(e.kind) as i32,
            id: id_bytes(e.id),
            from: e.from.to_string(),
            to: e.to.to_string(),
            grant: match &e.grant {
                Grant::None => None,
                Grant::Token(token) => Some(pb::envelope::Grant::GrantToken(token.clone())),
                Grant::Ref(reference) => Some(pb::envelope::Grant::GrantRef(*reference)),
            },
            cause: e.cause.map(id_bytes).unwrap_or_default(),
            payload: e.payload.clone(),
        }
    }
}

impl TryFrom<pb::Envelope> for Envelope {
    type Error = DecodeError;

    /// Accepts any `ver`: the handshake (Plan 3) negotiates versions.
    fn try_from(p: pb::Envelope) -> Result<Envelope, DecodeError> {
        let kind = pb::Kind::try_from(p.kind).map_err(|_| DecodeError::Kind(p.kind))?;
        Ok(Envelope {
            ver: p.ver,
            kind: Kind::try_from(kind)?,
            id: MsgId::from_slice(&p.id)?,
            from: p.from.parse()?,
            to: p.to.parse()?,
            grant: match p.grant {
                None => Grant::None,
                Some(pb::envelope::Grant::GrantToken(token)) => Grant::Token(token),
                Some(pb::envelope::Grant::GrantRef(reference)) => Grant::Ref(reference),
            },
            cause: cause_from(&p.cause)?,
            payload: p.payload,
        })
    }
}
