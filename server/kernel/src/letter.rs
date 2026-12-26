//! What actors exchange (spec 4, 5): an `Envelope` whose payload is a
//! `Body`. A local body is a Rust value handed over as is (no encoding, no
//! copy); a wire body is an encoded payload that came over a link.

use std::any::Any;
use std::fmt;

use bytes::Bytes;

use crate::Envelope;

/// The payload of a letter. Not `Clone`: a local value may carry a reply
/// channel, and retries are an envelope concern (Plan 3), not a mailbox one.
pub enum Body {
    /// Encoded payload bytes from a remote link.
    Wire(Bytes),
    /// A Rust value from a local sender.
    Local(Box<dyn Any + Send + Sync>),
}

impl Body {
    pub fn local<T: Any + Send + Sync>(value: T) -> Body {
        Body::Local(Box::new(value))
    }

    pub fn wire(bytes: impl Into<Bytes>) -> Body {
        Body::Wire(bytes.into())
    }

    /// The local value as a `T`, or the body back unchanged.
    pub fn take<T: Any>(self) -> Result<T, Body> {
        match self {
            Body::Local(value) => value.downcast::<T>().map(|v| *v).map_err(Body::Local),
            wire => Err(wire),
        }
    }

    /// The local value as a `&T`, without taking it.
    pub fn get<T: Any>(&self) -> Option<&T> {
        match self {
            Body::Local(value) => value.downcast_ref::<T>(),
            Body::Wire(_) => None,
        }
    }

    /// True when this is a local `T`.
    pub fn is<T: Any>(&self) -> bool {
        matches!(self, Body::Local(value) if value.is::<T>())
    }

    pub fn as_wire(&self) -> Option<&Bytes> {
        match self {
            Body::Wire(bytes) => Some(bytes),
            Body::Local(_) => None,
        }
    }
}

impl fmt::Debug for Body {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Body::Wire(bytes) => write!(f, "Wire({} bytes)", bytes.len()),
            Body::Local(_) => f.write_str("Local(..)"),
        }
    }
}

/// Every message an actor receives.
pub type Letter = Envelope<Body>;
