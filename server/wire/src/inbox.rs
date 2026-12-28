//! Receiver side of delivery: dedupe, the lane gate that keeps order after
//! a busy, and the ack or busy to send back.

use std::collections::HashMap;
use std::time::Duration;

use h7_kernel::{Address, Envelope, MsgId};
use tokio::time::Instant;

use crate::WireConfig;
use crate::codec::{ack_for, busy_for, is_control};
use crate::dedupe::DedupeWindow;

/// A full mailbox gives the envelope back with how long to wait.
#[derive(Debug)]
pub struct Refused {
    pub env: Envelope,
    pub retry_after: Duration,
}

/// The local side: puts an envelope in its target's bounded mailbox.
///
/// The wire has already bound `env.from` to the authenticated peer and
/// expanded any grant reference to its token. Implementations MUST pass the
/// envelope through the Warden exactly once before the mailbox, because
/// nothing skips the Warden (spec 2.5, 15). The server binary implements
/// this as a call to Plan 1B's `Router::send_remote`, whose gate is that
/// Warden pass; it must not also call `Warden::check_envelope`, or a reply
/// or cancel would be checked twice and refused. Tests use small fakes.
pub trait Deliver: Send + Sync + 'static {
    /// Puts `env` in its mailbox, or gives it back when the mailbox is full.
    // The refused envelope comes back by value so the inbox can answer
    // busy without a copy; boxing it would add an allocation per refusal.
    #[allow(clippy::result_large_err)]
    fn try_deliver(&self, env: Envelope) -> Result<(), Refused>;
}

/// What [`Inbox::receive`] did with an envelope.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// In the mailbox; the reply is an ack.
    Delivered,
    /// Seen before; acked again, not delivered.
    Duplicate,
    /// Mailbox full or lane blocked; the reply is a busy.
    Refused,
    /// The peer ignores busy (Decision 4); the caller closes the link.
    Overrun,
}

/// Counters for one inbox.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct InboxStats {
    pub delivered: u64,
    pub duplicates: u64,
    pub refused: u64,
}

struct Block {
    id: MsgId,
    retry_after: Duration,
    since: Instant,
    /// Busies sent on this lane since the refused id last came back no
    /// sooner than its `retry_after`.
    refused: usize,
}

/// The receiver state of one peer link (it outlives a connection).
pub struct Inbox {
    dedupe: DedupeWindow,
    blocked: HashMap<(Address, Address), Block>,
    block_ttl: Duration,
    /// The sender clamps a busy's `retry_after` to this, so the early-resend
    /// check below must judge against the clamped value too.
    max_retry_after: Duration,
    peer_window_limit: usize,
    max_blocked_lanes: usize,
    stats: InboxStats,
}

impl Inbox {
    pub fn new(cfg: &WireConfig) -> Inbox {
        Inbox {
            dedupe: DedupeWindow::new(cfg.dedupe_window, cfg.dedupe_senders),
            blocked: HashMap::new(),
            block_ttl: cfg.lane_block_ttl,
            max_retry_after: cfg.max_retry_after,
            peer_window_limit: cfg.peer_window_limit.max(1),
            max_blocked_lanes: cfg.max_blocked_lanes.max(1),
            stats: InboxStats::default(),
        }
    }

    /// `env` is a data kind (never ack or busy). Returns the control reply
    /// to write back.
    pub fn receive(
        &mut self,
        env: Envelope,
        deliver: &dyn Deliver,
        now: Instant,
    ) -> (Envelope, Outcome) {
        debug_assert!(!is_control(env.kind), "ack and busy go to the outbox");
        if self.dedupe.seen(&env.from, env.id) {
            self.stats.duplicates += 1;
            return (ack_for(&env), Outcome::Duplicate);
        }
        // The lane key is built only when some lane is blocked, so the
        // common path clones no address.
        let mut carried = 0;
        if !self.blocked.is_empty() {
            let lane = (env.from.clone(), env.to.clone());
            if let Some(block) = self.blocked.get_mut(&lane)
                && now.saturating_duration_since(block.since) < self.block_ttl
            {
                if block.id != env.id {
                    block.refused += 1;
                    self.stats.refused += 1;
                    let outcome = if block.refused > self.peer_window_limit {
                        // The caller closes the link; the next connection
                        // starts the count again (the Inbox outlives it).
                        block.refused = 0;
                        Outcome::Overrun
                    } else {
                        Outcome::Refused
                    };
                    return (busy_for(&env, block.retry_after), outcome);
                }
                // The head came back. Only a resend that waited out the
                // busy's `retry_after` resets the count; an early one keeps
                // it, so resending the head cannot dodge Decision 4.
                if now.saturating_duration_since(block.since) < block.retry_after {
                    carried = block.refused;
                }
            }
        }
        let ack = ack_for(&env);
        let id = env.id;
        match deliver.try_deliver(env) {
            Ok(()) => {
                // The ack runs `to` -> `from`, so it names the lane.
                self.dedupe.record(&ack.to, id);
                if !self.blocked.is_empty() {
                    self.blocked.remove(&(ack.to.clone(), ack.from.clone()));
                }
                self.stats.delivered += 1;
                (ack, Outcome::Delivered)
            }
            Err(Refused { env, retry_after }) => {
                self.stats.refused += 1;
                let busy = busy_for(&env, retry_after);
                let lane = (env.from, env.to);
                if !self.blocked.contains_key(&lane) && self.blocked.len() >= self.max_blocked_lanes
                {
                    // Only at the cap: drop expired blocks before counting
                    // them against the peer, so the sweep is paid only when
                    // it can change the answer.
                    let ttl = self.block_ttl;
                    self.blocked
                        .retain(|_, b| now.saturating_duration_since(b.since) < ttl);
                    if self.blocked.len() >= self.max_blocked_lanes {
                        return (busy, Outcome::Overrun);
                    }
                }
                // A compliant sender waits min(retry_after, max_retry_after);
                // judging it by the unclamped hint would count every resend
                // of the head as early and close the link with Overrun.
                let block = Block {
                    id,
                    retry_after: retry_after.min(self.max_retry_after),
                    since: now,
                    refused: carried,
                };
                self.blocked.insert(lane, block);
                (busy, Outcome::Refused)
            }
        }
    }

    pub fn stats(&self) -> InboxStats {
        self.stats
    }
}
