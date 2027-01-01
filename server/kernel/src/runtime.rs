//! The kernel handle: start, register, ensure, presence, stats. Park is in
//! park.rs, timers in timer.rs, the remote link in remote.rs.

use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use ractor::{ActorRef, ActorRuntime, MessagingErr};
use tokio::sync::oneshot;
use tokio::time::Instant;

use crate::actor::Factory;
use crate::budget::RestartPolicy;
use crate::cell::Cmd;
use crate::error::KernelError;
use crate::gate::Gate;
use crate::letter::{Body, Letter};
use crate::notice::{NoticeSink, TracingNotices};
use crate::remote::RemoteLink;
use crate::router::{Router, Shared};
use crate::store::ActorStore;
use crate::supervisor::{SupMsg, Supervisor};
use crate::{AddrPattern, Address};

/// Makes the tracing span a letter is handled in. The server binary sets
/// it to Plan 11a's `CauseSpans::span`.
pub type SpanHook = Arc<dyn Fn(&Letter) -> tracing::Span + Send + Sync>;

pub struct KernelConfig {
    /// Mailbox bound per address (spec 10.1 `mailbox`).
    pub mailbox: usize,
    pub store: Arc<dyn ActorStore>,
    /// Every letter passes it (spec 2.5); there is no default.
    pub gate: Arc<dyn Gate<Body>>,
    pub notices: Arc<dyn NoticeSink>,
    /// The restart policy of routes registered without one.
    pub policy: RestartPolicy,
    pub span_hook: Option<SpanHook>,
    /// The node this kernel runs on and the link to other nodes (Task 12).
    /// `None`: every address is local; other nodes have no route.
    pub remote: Option<(Address, Arc<dyn RemoteLink>)>,
}

impl KernelConfig {
    /// Spec 10.1: `mailbox = 1024`.
    pub const DEFAULT_MAILBOX: usize = 1024;

    pub fn new(store: Arc<dyn ActorStore>, gate: Arc<dyn Gate<Body>>) -> KernelConfig {
        KernelConfig {
            mailbox: Self::DEFAULT_MAILBOX,
            store,
            gate,
            notices: Arc::new(TracingNotices),
            policy: RestartPolicy::default(),
            span_hook: None,
            remote: None,
        }
    }

    pub fn with_mailbox(mut self, mailbox: usize) -> KernelConfig {
        self.mailbox = mailbox;
        self
    }

    pub fn with_notices(mut self, notices: Arc<dyn NoticeSink>) -> KernelConfig {
        self.notices = notices;
        self
    }

    pub fn with_policy(mut self, policy: RestartPolicy) -> KernelConfig {
        self.policy = policy;
        self
    }

    pub fn with_span_hook(mut self, hook: SpanHook) -> KernelConfig {
        self.span_hook = Some(hook);
        self
    }

    /// Letters for nodes other than `local_node` (`h7://<owner>/<node>`; a
    /// longer address names its node) go to `link`.
    pub fn with_remote(mut self, local_node: Address, link: Arc<dyn RemoteLink>) -> KernelConfig {
        self.remote = Some((local_node.node_address(), link));
        self
    }
}

/// Where an address is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Presence {
    /// An incarnation is running.
    Live,
    /// An incarnation is draining (park).
    Parking,
    /// Nothing in memory (the spec 7.3 cold tier); the next letter wakes it.
    Parked,
    /// Held after too many failures (`h7/actor_cold`): letters answer busy.
    /// `None`: held until `Kernel::revive`.
    Cold { retry_after: Option<Duration> },
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct KernelStats {
    pub live: usize,
    pub parking: usize,
    /// Incarnations the supervisor may still hear about.
    pub tracked: usize,
    /// Addresses held cold.
    pub held: usize,
    pub restarts: u64,
    pub failures: u64,
    pub undelivered: u64,
    pub parks: u64,
    pub evictions: u64,
    pub park_flush_failures: u64,
}

pub struct Kernel {
    pub(crate) router: Router,
    pub(crate) sup: ActorRef<SupMsg>,
}

impl Kernel {
    /// Starts the supervisor. Call inside a tokio runtime.
    pub fn start(cfg: KernelConfig) -> Result<Kernel, KernelError> {
        let shared = Arc::new(Shared::new(cfg));
        let (sup, _join) = ActorRuntime::spawn_instant(None, Supervisor, Arc::clone(&shared))?;
        // Only this function sets it, once.
        let _ = shared.sup.set(sup.get_cell());
        Ok(Kernel {
            router: Router { shared },
            sup,
        })
    }

    /// Runs `factory`'s behaviours at addresses `pattern` matches, under the
    /// kernel's default restart policy. The first registered pattern that
    /// matches an address wins.
    pub fn register(&self, pattern: AddrPattern, factory: Arc<dyn Factory>) {
        let policy = Arc::clone(&self.router.shared.policy);
        self.router.shared.add_route(pattern, factory, policy);
    }

    /// `register` with this route's own restart policy (Plan 10:
    /// `RestartPolicy::plugin()`).
    pub fn register_with(
        &self,
        pattern: AddrPattern,
        factory: Arc<dyn Factory>,
        policy: RestartPolicy,
    ) {
        self.router
            .shared
            .add_route(pattern, factory, Arc::new(policy));
    }

    /// Removes the first route registered for `pattern`. Live incarnations
    /// run on until parked; new letters to its addresses get `NoRoute`.
    pub fn unregister(&self, pattern: &AddrPattern) -> bool {
        self.router.shared.remove_route(pattern)
    }

    /// Clears `addr`'s hold and restart history (`/plugin reload`); true
    /// when it was held.
    pub fn revive(&self, addr: &Address) -> bool {
        self.router.shared.budgets.revive(addr)
    }

    /// Letters accepted for `addr` and not finished (spec 10.1 "3 waiting").
    pub fn depth(&self, addr: &Address) -> usize {
        let dir = &self.router.shared.dir;
        if let Some(slot) = dir.slots.get(addr) {
            return slot.admission.depth();
        }
        dir.preds.get(addr).map_or(0, |pred| pred.admission.depth())
    }

    pub fn router(&self) -> Router {
        self.router.clone()
    }

    /// Wakes `addr` (if needed) and waits until its behaviour has started.
    pub async fn ensure(&self, addr: &Address) -> Result<(), KernelError> {
        let shared = &self.router.shared;
        if shared.is_stopped() {
            return Err(KernelError::Stopped);
        }
        for _ in 0..2 {
            let slot = shared.slot(addr)?;
            let (tx, rx) = oneshot::channel();
            match slot.actor.send_message(Cmd::Wake(tx)) {
                Ok(()) => {
                    return rx
                        .await
                        .map_err(|_| KernelError::WakeFailed { addr: addr.clone() });
                }
                Err(MessagingErr::SendErr(_)) => shared.dir.forget(addr, slot.actor.get_id()),
                Err(_) => return Err(KernelError::Stopped),
            }
        }
        Err(KernelError::Stopped)
    }

    pub fn presence(&self, addr: &Address) -> Presence {
        let shared = &self.router.shared;
        if shared.dir.slots.contains_key(addr) {
            Presence::Live
        } else if shared.dir.preds.contains_key(addr) {
            Presence::Parking
        } else if let Some(hold) = shared.budgets.cold(addr, Instant::now()) {
            Presence::Cold {
                retry_after: hold.left(),
            }
        } else {
            Presence::Parked
        }
    }

    pub fn stats(&self) -> KernelStats {
        let s = &self.router.shared;
        let c = &s.counters;
        KernelStats {
            live: s.dir.slots.len(),
            parking: s.dir.preds.len(),
            tracked: s.dir.by_id.len(),
            held: s.budgets.held(Instant::now()),
            restarts: c.restarts.load(Ordering::Relaxed),
            failures: c.failures.load(Ordering::Relaxed),
            undelivered: c.undelivered.load(Ordering::Relaxed),
            parks: c.parks.load(Ordering::Relaxed),
            evictions: c.evictions.load(Ordering::Relaxed),
            park_flush_failures: c.park_flush_failures.load(Ordering::Relaxed),
        }
    }
}

impl Drop for Kernel {
    /// `Router` clones outlive the kernel: mark it stopped first, so their
    /// letters get `Stopped` instead of waking under a dead supervisor, and
    /// forget every slot so no letter queues into a stopping incarnation.
    /// The remote link is told to stop (it may hold a `Router`).
    fn drop(&mut self) {
        self.router.shared.stopped.store(true, Ordering::Release);
        self.router.shared.dir.slots.clear();
        if let Some(remote) = &self.router.shared.remote {
            remote.link.stop();
        }
        self.sup.stop_children(None);
        self.sup.stop(None);
    }
}
