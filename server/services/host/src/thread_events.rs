//! The threads service's `appended` event (Plan 10 decision 10): each entry
//! a thread log of this node gets goes to `svc/threads`'s subscribers as its
//! thread, seq and kind, never its content. A subscriber reads the entry
//! with `threads.transcript`, under `threads:read`.
//!
//! The server's append hook calls [`ThreadEvents::appended`] on the append
//! path, so it never waits: [`Subscriptions::publish`] queues behind a busy
//! subscriber, and one that falls [`QUEUE`](crate::subscribe::QUEUE) events
//! behind is closed with `h7/svc_busy`.

use std::sync::Arc;

use h7_kernel::{Address, AddressError};
use h7_services_api::pb::threads::AppendedEvent;
use prost::Message;

use crate::behaviour::service_address;
use crate::subscribe::Subscriptions;

/// The event's name in `threads.toml`.
pub const APPENDED: &str = "appended";

/// Publishes `appended` from `svc/threads` on one node.
pub struct ThreadEvents {
    node: Address,
    svc: Address,
    subs: Arc<Subscriptions>,
}

impl ThreadEvents {
    pub fn new(node: &Address, subs: Arc<Subscriptions>) -> Result<ThreadEvents, AddressError> {
        Ok(ThreadEvents {
            node: node.node_address(),
            svc: service_address(&node.node_address(), "threads")?,
            subs,
        })
    }

    /// Tells the subscribers that `log` got entry `seq` of `kind`. Only a
    /// thread of this node (`thread/<id>` and the threads under it) counts:
    /// a service's or a plugin's own log is ignored. Returns how many
    /// subscribers it was sent or queued to.
    pub fn appended(&self, log: &Address, seq: u64, kind: &str) -> usize {
        if log.node_address() != self.node || log.pairs().next().map(|(k, _)| k) != Some("thread") {
            return 0;
        }
        if self.subs.count(&self.svc, APPENDED) == 0 {
            return 0;
        }
        let event = AppendedEvent {
            thread: log.to_string(),
            seq,
            kind: kind.to_owned(),
        };
        self.subs
            .publish(&self.svc, APPENDED, &event.encode_to_vec())
    }
}
