//! The actor wrapper: one ractor actor per live incarnation of an address,
//! running the `Behaviour` its factory makes (spike report 3).
//!
//! A panic or fault while handling a letter is caught in place: the
//! address's restart budget is charged (under its route's policy), the
//! incarnation timers are cancelled, a fresh behaviour is made and started
//! (it rebuilds its state from the store) and the next queued letter goes
//! on, so nothing queued is lost (ractor's own crash path would drop the
//! whole mailbox). Past the budget, or when waking or rebuilding fails, the
//! handler returns `Err`: ractor stops the actor and the supervisor hears
//! `ActorFailed` (supervisor.rs). Startup itself never fails: the behaviour
//! is made and started on the first letter (lazy wake).

use std::any::Any;
use std::panic::AssertUnwindSafe;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use futures::FutureExt;
use h7_errors::codes;
use ractor::{Actor, ActorId, ActorProcessingErr, ActorRef};
use tokio::sync::oneshot;
use tokio::time::Instant;
use tracing::{Instrument, Span};

use crate::actor::{Behaviour, Ctx, Factory, Own};
use crate::budget::{Charge, RestartPolicy};
use crate::error::ActorFault;
use crate::letter::Letter;
use crate::mailbox::{Admission, Incarnation, Ticket};
use crate::notice::Notice;
use crate::router::Charged;
use crate::{Address, Grant};

/// The ractor message.
#[allow(clippy::large_enum_variant)] // a Wake is rare; boxing every letter would cost an allocation per message
pub(crate) enum Cmd {
    /// A letter and its admission ticket (dropped unhandled = one lost letter).
    Letter { letter: Letter, ticket: Ticket },
    /// `Kernel::ensure`: wake, then answer.
    Wake(oneshot::Sender<()>),
    /// An incarnation timer's letter builder panicked (Task 7): restart in
    /// place, if the timer is this behaviour's (`generation`).
    TimerPanic { generation: u64, what: String },
}

/// Why a cell stopped itself.
#[derive(Debug, thiserror::Error)]
pub(crate) enum CellFault {
    #[error("{addr} could not rebuild its state: {source}")]
    Wake {
        addr: Address,
        #[source]
        source: ActorFault,
    },
    #[error("{addr} panicked while rebuilding its state: {panic}")]
    WakePanic { addr: Address, panic: String },
    #[error("{addr} gave up after too many failures")]
    GaveUp { addr: Address },
}

pub(crate) struct Cell;

pub(crate) struct CellArgs {
    pub(crate) ctx: Ctx,
    pub(crate) factory: Arc<dyn Factory>,
    pub(crate) policy: Arc<RestartPolicy>,
    pub(crate) admission: Arc<Admission>,
    pub(crate) inc: Arc<Incarnation>,
    /// The parking incarnation's `done`: wait for it before running.
    pub(crate) prev: Option<oneshot::Receiver<()>>,
    pub(crate) started: oneshot::Sender<()>,
    pub(crate) done: oneshot::Sender<()>,
}

pub(crate) struct CellState {
    ctx: Ctx,
    factory: Arc<dyn Factory>,
    policy: Arc<RestartPolicy>,
    /// `None` until woken, and again right after a failure.
    behaviour: Option<Box<dyn Behaviour>>,
    started: Option<oneshot::Sender<()>>,
    /// Dropped with the state when this incarnation stops (after the
    /// behaviour: fields drop in order), which lets the next incarnation of
    /// the address run.
    _done: oneshot::Sender<()>,
}

impl Drop for CellState {
    /// However the incarnation ends (park, give-up, escape, shutdown), its
    /// timers end with it.
    fn drop(&mut self) {
        self.ctx.scope.cancel_all();
    }
}

pub(crate) fn panic_text(panic: &(dyn Any + Send)) -> String {
    if let Some(s) = panic.downcast_ref::<&str>() {
        (*s).to_owned()
    } else if let Some(s) = panic.downcast_ref::<String>() {
        s.clone()
    } else {
        "a panic without a message".to_owned()
    }
}

impl CellState {
    /// Makes and starts the behaviour if it is not running.
    async fn wake(&mut self) -> Result<(), ActorProcessingErr> {
        if self.behaviour.is_some() {
            return Ok(());
        }
        let addr = self.ctx.addr().clone();
        let factory = Arc::clone(&self.factory);
        let mut behaviour = match std::panic::catch_unwind(AssertUnwindSafe(|| factory.make(&addr)))
        {
            Ok(b) => b,
            Err(panic) => {
                let panic = panic_text(panic.as_ref());
                return Err(Box::new(CellFault::WakePanic { addr, panic }));
            }
        };
        // A `let`, not a match scrutinee: the start future (which borrows
        // `behaviour`) must be dropped before `behaviour` moves.
        let started = AssertUnwindSafe(behaviour.start(&self.ctx))
            .catch_unwind()
            .await;
        match started {
            Ok(Ok(())) => {
                self.behaviour = Some(behaviour);
                Ok(())
            }
            Ok(Err(source)) => Err(Box::new(CellFault::Wake { addr, source })),
            Err(panic) => {
                let panic = panic_text(panic.as_ref());
                Err(Box::new(CellFault::WakePanic { addr, panic }))
            }
        }
    }

    /// Runs one letter; `Some(what failed)` on a panic or fault.
    async fn deliver(&mut self, letter: Letter) -> Option<String> {
        let span = match &self.ctx.router().shared.span_hook {
            Some(hook) => hook(&letter),
            None => Span::none(),
        };
        self.ctx.set_current(Some(letter.id), Some(letter.trace()));
        let failed = match self.behaviour.as_mut() {
            None => Some(String::from("the behaviour was not running")),
            Some(behaviour) => {
                let outcome =
                    AssertUnwindSafe(behaviour.handle(&self.ctx, letter).instrument(span))
                        .catch_unwind()
                        .await;
                match outcome {
                    Ok(Ok(())) => None,
                    Ok(Err(fault)) => Some(fault.to_string()),
                    Err(panic) => Some(panic_text(panic.as_ref())),
                }
            }
        };
        self.ctx.set_current(None, None);
        failed
    }

    /// Restart in place, or give up past the budget.
    async fn restart(&mut self, me: ActorId, what: String) -> Result<(), ActorProcessingErr> {
        let shared = Arc::clone(&self.ctx.router().shared);
        let addr = self.ctx.addr().clone();
        let policy = Arc::clone(&self.policy);
        // The failed behaviour's incarnation timers go with it; `start` sets
        // them again (otherwise every restart would add a duplicate).
        self.ctx.scope.cancel_all();
        let now = Instant::now();
        match shared.budgets.charge(&addr, &policy, now) {
            Charge::Restart { used } => {
                shared.counters.restarts.fetch_add(1, Ordering::Relaxed);
                shared.notify(Notice::kernel(
                    codes::ACTOR_RESTARTED,
                    addr,
                    format!(
                        "{what} (restart {used} of {} in {:?})",
                        policy.limit, policy.window
                    ),
                ));
                self.behaviour = None;
                // The failed behaviour's grant goes with it too: the rebuilt
                // one sets its own in `start`, or sends with none.
                self.ctx.set_grant(Grant::None);
                let woke = self.wake().await;
                if woke.is_err() {
                    // Charged above: the supervisor reports the escape
                    // without charging it again (decision 7).
                    shared.charged.insert(me, Charged::Rebuild);
                }
                woke
            }
            Charge::Cold { until } => {
                // Charged and announced here: the supervisor stays quiet.
                shared.charged.insert(me, Charged::GaveUp);
                let held = match until {
                    Some(until) => format!("held for {:?}", until.saturating_duration_since(now)),
                    None => String::from("held until revived"),
                };
                shared.notify(Notice::kernel(
                    codes::ACTOR_COLD,
                    addr.clone(),
                    format!(
                        "{what} (more than {} failures in {:?}; {held})",
                        policy.limit, policy.window
                    ),
                ));
                Err(Box::new(CellFault::GaveUp { addr }))
            }
        }
    }
}

impl Actor for Cell {
    type Msg = Cmd;
    type State = CellState;
    type Arguments = CellArgs;

    async fn pre_start(
        &self,
        myself: ActorRef<Cmd>,
        args: CellArgs,
    ) -> Result<CellState, ActorProcessingErr> {
        // Never two incarnations of one address at once: wait for the parking one.
        if let Some(prev) = args.prev {
            let _ = prev.await;
        }
        // Set once, here; incarnation timers (Task 7) post to it.
        let _ = args.ctx.scope.own.set(Own {
            actor: myself,
            admission: args.admission,
            inc: Arc::downgrade(&args.inc),
        });
        Ok(CellState {
            ctx: args.ctx,
            factory: args.factory,
            policy: args.policy,
            behaviour: None,
            started: Some(args.started),
            _done: args.done,
        })
    }

    async fn post_start(
        &self,
        _myself: ActorRef<Cmd>,
        state: &mut CellState,
    ) -> Result<(), ActorProcessingErr> {
        if let Some(started) = state.started.take() {
            let _ = started.send(());
        }
        Ok(())
    }

    async fn handle(
        &self,
        myself: ActorRef<Cmd>,
        cmd: Cmd,
        state: &mut CellState,
    ) -> Result<(), ActorProcessingErr> {
        match cmd {
            Cmd::Wake(reply) => {
                state.wake().await?;
                let _ = reply.send(());
                Ok(())
            }
            Cmd::Letter { letter, ticket } => {
                // A failed wake drops the ticket unhandled: counted as lost.
                state.wake().await?;
                let t0 = Instant::now();
                ticket.begin();
                let failed = state.deliver(letter).await;
                ticket.done(t0.elapsed());
                match failed {
                    Some(what) => state.restart(myself.get_id(), what).await,
                    None => Ok(()),
                }
            }
            Cmd::TimerPanic { generation, what } => {
                if generation == state.ctx.scope.generation() && state.behaviour.is_some() {
                    state.restart(myself.get_id(), what).await
                } else {
                    // The timer's behaviour is already gone: nothing to
                    // restart, but the panic is still shown.
                    state.ctx.router().shared.notify(Notice::kernel(
                        codes::ACTOR_FAILED,
                        state.ctx.addr().clone(),
                        what,
                    ));
                    Ok(())
                }
            }
        }
    }
}
