//! Ordered sends to one client link. A busy link stalls the queue; the
//! same envelope goes first when the pause ends.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use h7_kernel::Envelope;

/// The longest pause a busy link can ask for. Longer requests are clamped
/// on purpose: the queue retries early, the link answers busy again and the
/// queue re-stalls, so nothing is lost or reordered, and a bogus huge
/// `retry_after` cannot freeze a session for hours or overflow an `Instant`.
const MAX_PAUSE: Duration = Duration::from_secs(60);

/// The shortest pause after a busy answer. A zero pause would let a session
/// that flushes again at its wake time resend at the same instant (a spin).
const MIN_PAUSE_FLOOR: Duration = Duration::from_millis(1);

/// Why a link did not take an envelope.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum LinkError {
    #[error("the link is busy, retry after {0:?}")]
    Busy(Duration),
    #[error("the client is gone")]
    Down,
}

/// What one `flush` ended with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Flush {
    /// Everything queued was sent.
    Drained,
    /// The link is busy; flush again at this instant.
    Stalled(Instant),
    /// The link is gone; the queue is left as it was.
    Down,
}

/// A bounded FIFO of envelopes that already passed the Warden, sent in
/// order. Nothing is lost, duplicated or reordered across a busy link.
pub struct SendQueue {
    q: VecDeque<Envelope>,
    cap: usize,
    stalled_until: Option<Instant>,
    min_pause: Duration,
    sent: u64,
}

impl SendQueue {
    /// A queue that has room below `cap` (at least 1) and pauses at least
    /// `min_pause` (at least 1 ms) when the link is busy.
    pub fn new(cap: usize, min_pause: Duration) -> SendQueue {
        SendQueue {
            q: VecDeque::new(),
            cap: cap.max(1),
            stalled_until: None,
            min_pause: min_pause.max(MIN_PAUSE_FLOOR),
            sent: 0,
        }
    }

    /// Queues an envelope. Never refuses: the session stops reading its
    /// mailbox while `!has_room()`.
    pub fn push(&mut self, env: Envelope) {
        self.q.push_back(env);
    }

    /// Envelopes waiting to be sent.
    pub fn len(&self) -> usize {
        self.q.len()
    }

    /// True when nothing waits.
    pub fn is_empty(&self) -> bool {
        self.q.is_empty()
    }

    /// True while fewer than `cap` envelopes wait.
    pub fn has_room(&self) -> bool {
        self.q.len() < self.cap
    }

    /// When the current stall ends, if the link last answered busy.
    pub fn stalled_until(&self) -> Option<Instant> {
        self.stalled_until
    }

    /// Envelopes the link has taken so far.
    pub fn sent(&self) -> u64 {
        self.sent
    }

    /// Sends from the front until the queue is empty, the link is busy or
    /// the link is gone. A refused envelope stays at the front.
    pub fn flush(
        &mut self,
        now: Instant,
        send: &mut dyn FnMut(Envelope) -> Result<(), LinkError>,
    ) -> Flush {
        if let Some(until) = self.stalled_until {
            if now < until {
                return Flush::Stalled(until);
            }
            self.stalled_until = None;
        }
        while let Some(front) = self.q.front() {
            match send(front.clone()) {
                Ok(()) => {
                    self.q.pop_front();
                    self.sent += 1;
                }
                Err(LinkError::Busy(wait)) => {
                    let pause = wait.max(self.min_pause).min(MAX_PAUSE);
                    // `pause <= MAX_PAUSE`, so the `None` arm is unreachable on a
                    // real clock; the `now` fallback is only a no-panic guard.
                    let until = now.checked_add(pause).unwrap_or(now);
                    self.stalled_until = Some(until);
                    return Flush::Stalled(until);
                }
                Err(LinkError::Down) => return Flush::Down,
            }
        }
        Flush::Drained
    }
}
