//! The gateway's two edges. `ClientLink` sends to a client's connection
//! (the server binary implements it over Plan 3's `WireNode::send`), and
//! everything on it passes `Outbound` (the Warden) first. `ServerLink`
//! sends into the server over Plan 1B's router, whose gate is the Warden.

use std::sync::Arc;

use bytes::Bytes;
use h7_kernel::Envelope;
use h7_warden::{Action, Checked, Classify, Origin, Warden};

use crate::GatewayError;
pub use crate::queue::LinkError;

/// Sends to one client's connection. The envelope has already passed
/// `Outbound::check`.
pub trait ClientLink: Send + Sync + 'static {
    /// Hands the checked envelope to the connection.
    fn send(&self, env: Envelope) -> Result<(), LinkError>;
}

/// Sends into the server through the router, whose gate is the Warden.
pub trait ServerLink: Send + Sync + 'static {
    /// Hands the envelope to the router.
    fn send(&self, env: Envelope) -> Result<(), LinkError>;
}

/// The gateway's own envelopes to clients are events, replies and stream
/// closes: never tool use.
pub struct NoClassify;

impl Classify<Bytes> for NoClassify {
    fn action(&self, _env: &Envelope<Bytes>) -> Action {
        Action::Call
    }
}

/// The Warden check on everything the gateway sends to a client.
#[derive(Clone)]
pub struct Outbound {
    warden: Arc<Warden>,
}

impl Outbound {
    /// Wraps the server's one Warden (its open-call table must be shared
    /// with the router gate and the wire adapter).
    pub fn new(warden: Arc<Warden>) -> Outbound {
        Outbound { warden }
    }

    /// Checks `env` as a local envelope. A refusal keeps the Warden's code.
    pub fn check(&self, env: Envelope, now_ms: u64) -> Result<Checked<Bytes>, GatewayError> {
        self.warden
            .check_envelope(env, Origin::Local, &NoClassify, now_ms)
            .map_err(|r| GatewayError::Refused {
                code: r.code(),
                message: r.to_string(),
            })
    }

    /// The shared Warden.
    pub fn warden(&self) -> &Arc<Warden> {
        &self.warden
    }
}
