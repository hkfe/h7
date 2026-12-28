//! The router's security gate (spec 2.5: "the router refuses unchecked
//! envelopes"). The kernel names no Warden type: Plan 4's `WardenGate`
//! implements this (Plan 1B Task 10). The shape is the one Plan 4 Task 12
//! wrote down; do not change it without changing Plan 4.

use crate::Envelope;

pub trait Gate<P>: Send + Sync {
    /// `remote`: Plan 3's link id and the handshake-proven node key, `None`
    /// for local senders. `Err((code, message))`: the router answers the
    /// sender with `SendError::Refused` and drops the envelope.
    fn admit(
        &self,
        env: Envelope<P>,
        remote: Option<(u64, [u8; 32])>,
    ) -> Result<Envelope<P>, (&'static str, String)>;
}
