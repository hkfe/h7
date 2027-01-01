//! The supervisor every cell is linked to (spec 7.4). Panics and faults
//! inside a handler never reach it (the cell restarts in place); it hears
//! the escapes: a wake or rebuild that failed, or a give-up past the
//! budget. It forgets the incarnation, so the next letter wakes a new one
//! (lazy wake), and never stops on a child's exit.

use std::sync::Arc;
use std::sync::atomic::Ordering;

use h7_errors::codes;
use ractor::{Actor, ActorProcessingErr, ActorRef, SupervisionEvent};
use tokio::time::Instant;

use crate::Address;
use crate::budget::Charge;
use crate::notice::Notice;
use crate::router::{Charged, Shared};

/// Never receives messages; it only hears from its children.
pub(crate) enum SupMsg {}

pub(crate) struct Supervisor;

impl Actor for Supervisor {
    type Msg = SupMsg;
    type State = Arc<Shared>;
    type Arguments = Arc<Shared>;

    async fn pre_start(
        &self,
        _myself: ActorRef<SupMsg>,
        shared: Arc<Shared>,
    ) -> Result<Arc<Shared>, ActorProcessingErr> {
        Ok(shared)
    }

    async fn handle_supervisor_evt(
        &self,
        _myself: ActorRef<SupMsg>,
        evt: SupervisionEvent,
        shared: &mut Arc<Shared>,
    ) -> Result<(), ActorProcessingErr> {
        match evt {
            SupervisionEvent::ActorFailed(cell, err) => {
                let id = cell.get_id();
                let charged = shared.charged.remove(&id).map(|(_, c)| c);
                if let Some((_, addr)) = shared.dir.by_id.remove(&id) {
                    // Report (and charge) before forgetting, so a letter that
                    // races in after the forget already sees a hold.
                    match charged {
                        Some(Charged::GaveUp) => {}
                        Some(Charged::Rebuild) => shared.escaped(&addr, &err.to_string(), false),
                        None => shared.escaped(&addr, &err.to_string(), true),
                    }
                    shared.dir.forget(&addr, id);
                }
            }
            SupervisionEvent::ActorTerminated(cell, _, _) => {
                let id = cell.get_id();
                shared.charged.remove(&id);
                if let Some((_, addr)) = shared.dir.by_id.remove(&id) {
                    shared.dir.forget(&addr, id);
                }
            }
            _ => {}
        }
        Ok(())
    }
}

impl Shared {
    /// An incarnation failed outside its handler (wake or rebuild): count
    /// it, say so, and (unless the cell already did) charge the address's
    /// budget once, under its route's policy.
    pub(crate) fn escaped(&self, addr: &Address, what: &str, charge: bool) {
        self.counters.failures.fetch_add(1, Ordering::Relaxed);
        self.notify(Notice::kernel(
            codes::ACTOR_FAILED,
            addr.clone(),
            what.to_owned(),
        ));
        if !charge {
            return;
        }
        let policy = self.policy_for(addr);
        let now = Instant::now();
        // `charge` also answers `Cold` for a hold already in place. That
        // cannot reach here: wake checks the hold first, so no incarnation
        // of a held address runs to escape. A wake path that skips that
        // check would announce the same hold twice.
        if let Charge::Cold { until } = self.budgets.charge(addr, &policy, now) {
            let held = match until {
                Some(until) => format!("held for {:?}", until.saturating_duration_since(now)),
                None => String::from("held until revived"),
            };
            self.notify(Notice::kernel(
                codes::ACTOR_COLD,
                addr.clone(),
                format!(
                    "failed more than {} times in {:?}; {held}",
                    policy.limit, policy.window
                ),
            ));
        }
    }
}
