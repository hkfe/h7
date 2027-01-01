//! The threads service's `appended` event (Plan 10 decision 10): each entry
//! a thread log of this node gets goes to `svc/threads`'s subscribers as its
//! thread, seq and kind, never its content, with a position before it
//! (`from_seq`, `from_hash`). A subscriber reads the entry with
//! `threads.transcript(thread, from_seq, from_hash, seq - from_seq)`, under
//! `threads:read`.
//!
//! The server's append hook calls [`ThreadEvents::appended`] on the append
//! path, so it never waits: [`Subscriptions::publish`] queues behind a busy
//! subscriber, and one that falls [`QUEUE`](crate::subscribe::QUEUE) events
//! behind is closed with `h7/svc_busy`.

use std::sync::{Arc, Weak};

use h7_kernel::{Address, AddressError, ChainHead};
use h7_services_api::pb::threads::AppendedEvent;
use h7_services_api::{registry, rt};
use prost::Message;

use crate::behaviour::service_address;
use crate::subscribe::Subscriptions;

/// The event's name in `threads.toml`.
pub const APPENDED: &str = "appended";

/// Publishes `appended` from `svc/threads` on one node.
///
/// It holds the subscriptions weakly: it lives in the kernel's store, and
/// `Subscriptions` holds the kernel's router, so a strong hold would keep
/// the store (and its lock on the home) alive after the server stops.
pub struct ThreadEvents {
    node: Address,
    svc: Address,
    subs: Weak<Subscriptions>,
}

impl ThreadEvents {
    pub fn new(node: &Address, subs: &Arc<Subscriptions>) -> Result<ThreadEvents, AddressError> {
        Ok(ThreadEvents {
            node: node.node_address(),
            svc: service_address(&node.node_address(), "threads")?,
            subs: Arc::downgrade(subs),
        })
    }

    /// Whether an append to `log` makes an event now: `log` is a thread of
    /// this node (`thread/<id>` and the threads under it, not a service's
    /// or a plugin's own log) and `appended` has a subscriber.
    pub fn wants(&self, log: &Address) -> bool {
        log.node_address() == self.node
            && log.pairs().next().map(|(k, _)| k) == Some("thread")
            && self
                .subs
                .upgrade()
                .is_some_and(|s| s.count(&self.svc, APPENDED) > 0)
    }

    /// Tells the subscribers that `log` got entry `seq` of `kind`; `from` is
    /// a position before it on that log (the head just before the append).
    /// Does nothing unless [`wants`](Self::wants), or for an entry
    /// `threads.transcript` never shows (a server-only kind such as
    /// `thread.hook`): the event tells no more than `threads:read` reads.
    /// Returns how many subscribers it was sent or queued to.
    pub fn appended(&self, log: &Address, from: ChainHead, seq: u64, kind: &str) -> usize {
        if !self.wants(log) || !shown(kind) {
            return 0;
        }
        let Some(subs) = self.subs.upgrade() else {
            return 0;
        };
        let event = AppendedEvent {
            thread: log.to_string(),
            seq,
            kind: kind.to_owned(),
            from_seq: from.seq,
            from_hash: from.hash.as_bytes().to_vec(),
        };
        subs.publish(&self.svc, APPENDED, &event.encode_to_vec())
    }
}

/// Whether `threads.transcript` shows entries of `kind`: every kind but a
/// server-only event's.
fn shown(kind: &str) -> bool {
    registry::event_by_log_kind(kind)
        .is_none_or(|e| !matches!(e.visibility, rt::Visibility::ServerOnly))
}
