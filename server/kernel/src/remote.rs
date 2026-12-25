//! The outbound remote seam (spec 2.8, 4; Plan 1B decision 18). Letters for
//! another node go to the `RemoteLink` the server binary installs (Plan 3's
//! `WireNode` behind a newtype). The kernel names no wire type and never
//! encodes: a `Body::Wire` payload goes as is, and the link encodes a
//! `Body::Local` once with the service codecs, or refuses it. Letters from
//! a link come in through `Router::send_remote`.

use std::sync::Arc;
use std::time::Duration;

use crate::Address;
use crate::letter::Letter;

/// Why a link did not take a checked letter. The letter is dropped.
#[derive(Debug, thiserror::Error)]
pub enum LinkError {
    #[error("no link to {to}")]
    NoRoute { to: Address },
    /// For example a local body the link has no codec for.
    #[error("refused: {code}: {message}")]
    Refused { code: &'static str, message: String },
    #[error("the link has stopped")]
    Stopped,
}

/// Both methods run synchronously inside `Router::send`, which actors call
/// from `handle` on tokio workers: they must not block or await. Queue and
/// return.
pub trait RemoteLink: Send + Sync + 'static {
    /// Called before the gate. `Some(retry_after)` when the link toward
    /// `to`'s node is full: the router answers `SendError::Busy` with the
    /// letter unchecked, and `retry_after` clamped to 1 ms to 5 s like a
    /// local busy answer.
    fn busy(&self, to: &Address) -> Option<Duration>;
    /// Called after the gate with the checked letter, which it takes for
    /// good: it never hands it back (a link that filled since `busy`
    /// queues it anyway, at most one extra per racing sender), so no letter
    /// passes the gate twice. `Err` drops it, and the kernel counts it
    /// undelivered.
    fn send(&self, letter: Letter) -> Result<(), LinkError>;
    /// Called once when the `Kernel` drops. The link must let go of any
    /// `Router` it holds (one it keeps for `send_remote` owns the kernel's
    /// shared state, so holding it past this point is a reference cycle)
    /// and close its sockets. A `send` racing with or after `stop` should
    /// answer `LinkError::Stopped`.
    fn stop(&self) {}
}

/// The installed link and the node this kernel runs on.
pub(crate) struct Remote {
    /// `h7://<owner>/<node>`.
    pub(crate) local: Address,
    pub(crate) link: Arc<dyn RemoteLink>,
}

impl Remote {
    /// True when `to` lives on another node (another owner or node name).
    pub(crate) fn is_remote(&self, to: &Address) -> bool {
        to.owner() != self.local.owner() || to.node() != self.local.node()
    }
}
