//! Sender side of delivery: per-lane queues, credit (the unacked window),
//! resend until ack, and busy(retry_after). Every transport is ordered and
//! reliable, so there is no retransmit timer (Decision 9): unacked envelopes
//! are resent after a busy pause and on a new connection (`reset`). The link
//! driver fails a connection whose oldest unacked envelope waits longer than
//! `ack_timeout` (`oldest_unacked`).
//!
//! `poll_send` and `next_deadline` scan every lane; lanes are dropped as soon
//! as they empty, so the scan covers only live lanes. A deadline heap is a
//! later optimisation if the devbox load tests show the scan. `pending` is a
//! counter, so the link driver's per-iteration backpressure check is O(1).
//!
//! Contract: ack and busy are link control and are never queued; `push` drops
//! them. Envelope ids are unique per peer; `push` drops an id that is already
//! queued or in flight, since one ack could not clear both copies.
//!
//! A stale busy (one for a copy that has since been resent) is ignored:
//! every transport is ordered, so the busy of the newer copy is still to
//! come. Acting on it would resend the lane's followers once more for each
//! stale busy, and while the head waits out a block every extra copy is one
//! more refusal against the peer's `peer_window_limit` (an Overrun for a
//! compliant sender).
//!
//! Dedupe span (hkfe/h7#1252): the receiver remembers the last
//! `dedupe_window` ids delivered per sender, so an id whose ack keeps getting
//! lost must not fall out of that memory while other lanes of the same
//! sender move on. Each new envelope gets the next ordinal of its sender,
//! and a lane starts a new envelope only while the newest ordinal is less
//! than `dedupe_window / 2` (rounded up) past the sender's oldest unacked
//! one. Every id the receiver can record between two deliveries of an
//! unacked id then lies within that span on either side of it: fewer than
//! `dedupe_window`, so a resend is always deduped. Both sides use the same
//! `WireConfig`, as for `peer_window_limit`.

use std::collections::{BTreeSet, HashMap, VecDeque};
use std::time::Duration;

use h7_kernel::{Address, Envelope, MsgId};
use tokio::time::Instant;

use crate::WireConfig;
use crate::codec::is_control;

type Lane = (Address, Address);

struct Inflight {
    env: Envelope,
    /// When it was last written; `None`: write at the next poll (after a busy or a reset).
    sent_at: Option<Instant>,
    /// Copies written on this connection that have no ack or busy yet.
    copies: u32,
    /// Its sender's ordinal (see the dedupe span in the module docs).
    ord: u64,
}

/// One sender's ordinals: the next one, and those not acked yet.
#[derive(Default)]
struct Span {
    next: u64,
    unacked: BTreeSet<u64>,
}

impl Span {
    /// Whether a new envelope may start without leaving the span.
    fn has_room(&self, span: u64) -> bool {
        self.unacked
            .first()
            .is_none_or(|&oldest| self.next - oldest < span)
    }
}

#[derive(Default)]
struct LaneQ {
    waiting: VecDeque<Envelope>,
    inflight: VecDeque<Inflight>,
    paused_until: Option<Instant>,
}

impl LaneQ {
    fn is_empty(&self) -> bool {
        self.waiting.is_empty() && self.inflight.is_empty()
    }
}

pub struct Outbox {
    window: usize,
    max_retry_after: Duration,
    lanes: HashMap<Lane, LaneQ>,
    /// Every queued or in-flight id, with its lane.
    index: HashMap<MsgId, Lane>,
    /// Queued plus in-flight envelopes.
    pending: usize,
    /// Most ordinals between a sender's oldest unacked envelope and its next.
    span: u64,
    /// Per sender, only while it has envelopes in flight.
    spans: HashMap<Address, Span>,
}

impl Outbox {
    pub fn new(cfg: &WireConfig) -> Outbox {
        Outbox {
            window: cfg.lane_window.max(1),
            max_retry_after: cfg.max_retry_after,
            lanes: HashMap::new(),
            index: HashMap::new(),
            pending: 0,
            span: u64::try_from(cfg.dedupe_window.max(1).div_ceil(2)).unwrap_or(u64::MAX),
            spans: HashMap::new(),
        }
    }

    /// Queues `env` on its lane. Drops (and logs) a control kind or an id that
    /// is already queued or in flight; see the module contract.
    pub fn push(&mut self, env: Envelope) {
        if is_control(env.kind) {
            tracing::error!(id = %env.id, kind = env.kind.as_str(), "ack and busy are link control; dropped");
            return;
        }
        if self.index.contains_key(&env.id) {
            tracing::error!(id = %env.id, "envelope id already queued or in flight; dropped");
            return;
        }
        let lane = (env.from.clone(), env.to.clone());
        self.index.insert(env.id, lane.clone());
        self.pending += 1;
        self.lanes.entry(lane).or_default().waiting.push_back(env);
    }

    pub fn poll_send(&mut self, now: Instant) -> Vec<Envelope> {
        let mut out = Vec::new();
        let window = self.window;
        let span = self.span;
        for ((from, _), q) in &mut self.lanes {
            match q.paused_until {
                Some(t) if t > now => continue,
                Some(_) => q.paused_until = None,
                None => {}
            }
            for f in &mut q.inflight {
                if f.sent_at.is_none() {
                    f.sent_at = Some(now);
                    f.copies += 1;
                    out.push(f.env.clone());
                }
            }
            if q.waiting.is_empty() || q.inflight.len() >= window {
                continue;
            }
            if !self.spans.contains_key(from) {
                self.spans.insert(from.clone(), Span::default());
            }
            let Some(sender) = self.spans.get_mut(from) else {
                continue;
            };
            while q.inflight.len() < window && sender.has_room(span) {
                let Some(env) = q.waiting.pop_front() else {
                    break;
                };
                let ord = sender.next;
                sender.next += 1;
                sender.unacked.insert(ord);
                out.push(env.clone());
                q.inflight.push_back(Inflight {
                    env,
                    sent_at: Some(now),
                    copies: 1,
                    ord,
                });
            }
        }
        self.lanes
            .retain(|_, q| !q.is_empty() || q.paused_until.is_some());
        out
    }

    pub fn on_ack(&mut self, acked: MsgId) {
        let Some(lane) = self.index.get(&acked) else {
            return;
        };
        let Some(q) = self.lanes.get_mut(lane) else {
            return;
        };
        // An ack for an id still waiting (never sent) is bogus; ignore it.
        let Some(pos) = q.inflight.iter().position(|f| f.env.id == acked) else {
            return;
        };
        let Some(f) = q.inflight.remove(pos) else {
            return;
        };
        if let Some(sender) = self.spans.get_mut(&lane.0) {
            sender.unacked.remove(&f.ord);
            if sender.unacked.is_empty() {
                self.spans.remove(&lane.0);
            }
        }
        self.pending -= 1;
        if q.is_empty() && q.paused_until.is_none() {
            let lane = lane.clone();
            self.lanes.remove(&lane);
        }
        self.index.remove(&acked);
    }

    pub fn on_busy(&mut self, refused: MsgId, retry_after: Duration, now: Instant) {
        let Some(lane) = self.index.get(&refused) else {
            return;
        };
        let Some(q) = self.lanes.get_mut(lane) else {
            return;
        };
        let Some(pos) = q.inflight.iter().position(|f| f.env.id == refused) else {
            return;
        };
        // A newer copy is still in flight: this busy is stale.
        let f = &mut q.inflight[pos];
        f.copies = f.copies.saturating_sub(1);
        if f.copies > 0 {
            return;
        }
        q.paused_until = Some(now + retry_after.min(self.max_retry_after));
        for f in q.inflight.iter_mut().skip(pos) {
            f.sent_at = None;
        }
    }

    pub fn next_deadline(&self) -> Option<Instant> {
        self.lanes.values().filter_map(|q| q.paused_until).min()
    }

    pub fn oldest_unacked(&self) -> Option<Instant> {
        self.lanes
            .values()
            .flat_map(|q| q.inflight.iter().filter_map(|f| f.sent_at))
            .min()
    }

    pub fn reset(&mut self) {
        for q in self.lanes.values_mut() {
            q.paused_until = None;
            for f in &mut q.inflight {
                f.sent_at = None;
                f.copies = 0;
            }
        }
    }

    pub fn pending(&self) -> usize {
        self.pending
    }

    pub fn inflight(&self, from: &Address, to: &Address) -> usize {
        self.lanes
            .get(&(from.clone(), to.clone()))
            .map_or(0, |q| q.inflight.len())
    }

    pub fn lanes(&self) -> usize {
        self.lanes.len()
    }
}
