//! Wire tunables. Plan 11 maps them from `[limits]`; until then the
//! defaults below are used.

use std::time::Duration;

#[derive(Clone, Debug)]
pub struct WireConfig {
    /// Largest encoded envelope accepted or sent.
    pub max_frame: usize,
    /// Credit: most unacked envelopes per lane `(from, to)`.
    pub lane_window: usize,
    /// Liveness: the link fails (and reconnects) when the oldest unacked
    /// envelope gets no ack or busy for this long. There is no retransmit
    /// timer; unacked envelopes are resent on a new connection.
    pub ack_timeout: Duration,
    /// The `retry_after` that `WireNode::send` suggests when a peer's queue is full.
    pub busy_hint: Duration,
    /// Largest `busy(retry_after)` honoured; longer values are clamped.
    pub max_retry_after: Duration,
    /// A lane blocked by a busy unblocks after this if the refused id never comes back.
    pub lane_block_ttl: Duration,
    /// Receiver: busies on one blocked lane (since its refused id last came
    /// back) before the peer counts as ignoring busy and the link closes.
    pub peer_window_limit: usize,
    /// Receiver: blocked lanes per link before the link closes.
    pub max_blocked_lanes: usize,
    /// Ids remembered per sender for dedupe.
    pub dedupe_window: usize,
    /// Senders remembered for dedupe (least recently seen evicted).
    pub dedupe_senders: usize,
    /// Distinct grant tokens per connection that may be sent as references.
    pub grant_refs: usize,
    /// Also bounds closing a connection the node drops: a stalled peer
    /// must not hold the close, or `WireNode::shutdown`, forever.
    pub handshake_timeout: Duration,
    /// Accepted connections still in the handshake; more are dropped at
    /// once, so an unauthenticated flood cannot hold unbounded tasks.
    pub max_handshakes: usize,
    /// In-process connection channel size and per-connection write queue.
    pub conn_buffer: usize,
    /// Acks and busies waiting to be written; when full, the link stops reading.
    pub control_buffer: usize,
    /// Envelopes queued per peer before `WireNode::send` answers busy.
    pub submit_buffer: usize,
    pub redial_initial: Duration,
    pub redial_max: Duration,
}

impl Default for WireConfig {
    fn default() -> Self {
        WireConfig {
            max_frame: 16 * 1024 * 1024,
            lane_window: 64,
            ack_timeout: Duration::from_secs(30),
            busy_hint: Duration::from_millis(50),
            max_retry_after: Duration::from_secs(60),
            lane_block_ttl: Duration::from_secs(30),
            peer_window_limit: 1024,
            max_blocked_lanes: 4096,
            dedupe_window: 4096,
            dedupe_senders: 4096,
            grant_refs: 1024,
            handshake_timeout: Duration::from_secs(5),
            max_handshakes: 256,
            conn_buffer: 1024,
            control_buffer: 4096,
            submit_buffer: 1024,
            redial_initial: Duration::from_millis(100),
            redial_max: Duration::from_secs(10),
        }
    }
}
