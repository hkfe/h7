//! Bounded per-sender dedupe window (spec 5: "receivers drop seen ids
//! (bounded dedupe window per sender)").
//!
//! Rule: a new id is never reported as seen. Delivery is at-least-once, so
//! a very late duplicate (older than the window, or from an evicted sender)
//! may be delivered again; a message is never lost to dedupe.

use std::collections::{HashMap, HashSet, VecDeque};

use h7_kernel::{Address, MsgId};

/// The last `per_sender` delivered ids of at most `max_senders` senders
/// (keyed by `from`), least recently seen sender evicted first.
///
/// Single owner (`&mut`). If it is ever shared between tasks, hold one lock
/// across `seen`, the delivery and `record`: two callers that both pass
/// `seen` before either records deliver one id twice
/// (tests/shuttle_models.rs).
pub struct DedupeWindow {
    per_sender: usize,
    max_senders: usize,
    tick: u64,
    senders: HashMap<Address, SenderWindow>,
}

#[derive(Default)]
struct SenderWindow {
    ring: VecDeque<MsgId>,
    set: HashSet<MsgId>,
    last: u64,
}

impl DedupeWindow {
    /// Both limits are clamped to at least 1.
    pub fn new(per_sender: usize, max_senders: usize) -> DedupeWindow {
        DedupeWindow {
            per_sender: per_sender.max(1),
            max_senders: max_senders.max(1),
            tick: 0,
            senders: HashMap::new(),
        }
    }

    /// True when `id` from `from` is still in the window.
    pub fn seen(&self, from: &Address, id: MsgId) -> bool {
        self.senders.get(from).is_some_and(|w| w.set.contains(&id))
    }

    /// Records a delivered id. Call only after delivery succeeded.
    pub fn record(&mut self, from: &Address, id: MsgId) {
        self.tick += 1;
        if !self.senders.contains_key(from) && self.senders.len() >= self.max_senders {
            self.evict_oldest();
        }
        let w = self.senders.entry(from.clone()).or_default();
        w.last = self.tick;
        if w.set.insert(id) {
            w.ring.push_back(id);
            if w.ring.len() > self.per_sender
                && let Some(old) = w.ring.pop_front()
            {
                w.set.remove(&old);
            }
        }
    }

    /// How many senders are remembered.
    pub fn senders(&self) -> usize {
        self.senders.len()
    }

    /// How many ids are remembered for `from`.
    pub fn remembered(&self, from: &Address) -> usize {
        self.senders.get(from).map_or(0, |w| w.ring.len())
    }

    /// Drops the least recently seen sender. This scans every sender, but
    /// only when a new sender arrives at the cap; an ordered LRU index is a
    /// later optimisation if profiles show it.
    fn evict_oldest(&mut self) {
        let oldest = self
            .senders
            .iter()
            .min_by_key(|(_, w)| w.last)
            .map(|(a, _)| a.clone());
        if let Some(oldest) = oldest {
            self.senders.remove(&oldest);
        }
    }
}
