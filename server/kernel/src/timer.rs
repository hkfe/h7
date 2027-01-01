//! Timers (spec 3: the kernel owns timers), two kinds (Plan 1B decision 12).
//!
//! Detached timers (`Router::send_after`, `Router::every` and their `Ctx`
//! forms) are tokio tasks that send an envelope through the router when
//! they fire, so the gate and the mailbox bound apply as for any letter,
//! and a parked target wakes. A busy target is waited out (spec 10.1:
//! waiting replaces refusing); a refused or unroutable letter gives an
//! `h7/actor_undelivered` notice.
//!
//! Incarnation timers (`Ctx::timer_after`, `Ctx::timer_every`) are the
//! actor's own wake-ups: a letter from the actor to itself, posted straight
//! onto its own mailbox with an admission ticket (the bound holds), never
//! through the router or the gate (it is not an envelope between actors).
//! They end when the incarnation restarts in place, parks or stops, so a
//! heartbeat never keeps a parked actor awake (spec 7.3).
//!
//! A letter builder (`make`) is behaviour code, so a panic in it is caught
//! like a handler panic (spec 1.2: no silent failures). In an incarnation
//! timer it restarts the incarnation in place (its `start` sets the timer
//! again); in a detached timer it ends the timer with an `h7/actor_failed`
//! notice about the actor that set it.
//!
//! Cancelling a timer (`Timer::cancel`, or the incarnation's end) stops
//! further letters; one already queued on the target's mailbox is still
//! delivered.

use std::panic::AssertUnwindSafe;
use std::sync::Arc;
use std::time::Duration;

use h7_errors::codes;
use ractor::MessagingErr;
use tokio::task::AbortHandle;
use tokio::time::{Instant, Interval, MissedTickBehavior, interval_at};

use crate::actor::{Ctx, Own};
use crate::cell::{Cmd, panic_text};
use crate::error::SendError;
use crate::letter::{Body, Letter};
use crate::notice::Notice;
use crate::router::Router;
use crate::{Address, Envelope, Kind};

/// A running timer. Dropping it leaves the timer running; `cancel` stops it.
pub struct Timer {
    task: AbortHandle,
}

impl Timer {
    /// Stops further letters. A letter it already queued is still delivered.
    pub fn cancel(&self) {
        self.task.abort();
    }

    /// True once it fired for the last time, failed, or was cancelled.
    pub fn is_finished(&self) -> bool {
        self.task.is_finished()
    }
}

/// The text of a letter builder's panic.
struct Panicked(String);

/// Runs a letter builder, catching a panic (behaviour code, spec 1.2).
fn build<T>(make: &mut impl FnMut() -> T) -> Result<T, Panicked> {
    std::panic::catch_unwind(AssertUnwindSafe(make))
        .map_err(|panic| Panicked(panic_text(panic.as_ref())))
}

fn builder_panicked(panic: &str) -> String {
    format!("a timer's letter builder panicked, so the timer stopped: {panic}")
}

/// Ticks every `period` (at least 1 ms), first after one period.
fn ticker(period: Duration) -> Interval {
    let period = period.max(Duration::from_millis(1));
    let mut tick = interval_at(Instant::now() + period, period);
    tick.set_missed_tick_behavior(MissedTickBehavior::Delay);
    tick
}

impl Router {
    /// Sends `letter` once, after `delay`.
    pub fn send_after(&self, delay: Duration, letter: Letter) -> Timer {
        let router = self.clone();
        let task = tokio::spawn(async move {
            tokio::time::sleep(delay).await;
            router.timer_send(letter).await;
        });
        Timer {
            task: task.abort_handle(),
        }
    }

    /// Sends `make()` every `period`, until cancelled or a letter fails.
    /// A panic in `make` ends the timer with an `h7/actor_failed` notice
    /// about the sender of its last letter (logged when it never built one).
    pub fn every<F>(&self, period: Duration, make: F) -> Timer
    where
        F: FnMut() -> Letter + Send + 'static,
    {
        self.every_for(period, None, make)
    }

    /// `every`; a panic in `make` is announced about `owner` (the actor
    /// that set the timer), else about the sender of the last letter.
    fn every_for<F>(&self, period: Duration, owner: Option<Address>, mut make: F) -> Timer
    where
        F: FnMut() -> Letter + Send + 'static,
    {
        let router = self.clone();
        let task = tokio::spawn(async move {
            let mut about = owner;
            let mut tick = ticker(period);
            loop {
                tick.tick().await;
                let letter = match build(&mut make) {
                    Ok(letter) => letter,
                    Err(Panicked(panic)) => {
                        let detail = builder_panicked(&panic);
                        match about {
                            Some(addr) => router.shared.notify(Notice::kernel(
                                codes::ACTOR_FAILED,
                                addr,
                                detail,
                            )),
                            None => {
                                tracing::error!(code = codes::ACTOR_FAILED.as_str(), "{detail}")
                            }
                        }
                        break;
                    }
                };
                if about.is_none() {
                    about = Some(letter.from.clone());
                }
                if !router.timer_send(letter).await {
                    break;
                }
            }
        });
        Timer {
            task: task.abort_handle(),
        }
    }

    /// Sends, waiting out busy answers (spec 10.1); any other answer comes
    /// back. A busy letter is unchecked (decision 4), so each resend passes
    /// the gate once in total. Timers use it; so may Plan 3 and Plan 9.
    pub async fn send_waiting(&self, letter: Letter) -> Result<(), SendError> {
        let mut letter = letter;
        loop {
            match self.send(letter) {
                Err(SendError::Busy {
                    retry_after,
                    letter: back,
                }) => {
                    letter = *back;
                    tokio::time::sleep(retry_after).await;
                }
                other => return other,
            }
        }
    }

    /// `send_waiting`; false, with a notice, on a failure.
    async fn timer_send(&self, letter: Letter) -> bool {
        let (from, to) = (letter.from.clone(), letter.to.clone());
        match self.send_waiting(letter).await {
            Ok(()) => true,
            Err(err) => {
                self.shared.notify(Notice::kernel(
                    codes::ACTOR_UNDELIVERED,
                    to,
                    format!("a timer letter from {from} was not delivered: {err}"),
                ));
                false
            }
        }
    }
}

/// Tells the incarnation one of its timers' builders panicked: the cell
/// restarts it in place as for a handler panic, unless the timer belonged
/// to an earlier behaviour (`generation`). A notice if the cell is gone.
fn report_panic(own: &Own, router: &Router, addr: &Address, generation: u64, panic: &str) {
    let what = builder_panicked(panic);
    if let Err(err) = own.actor.send_message(Cmd::TimerPanic { generation, what }) {
        let what = match err {
            MessagingErr::SendErr(Cmd::TimerPanic { what, .. }) => what,
            _ => builder_panicked(panic),
        };
        router
            .shared
            .notify(Notice::kernel(codes::ACTOR_FAILED, addr.clone(), what));
    }
}

/// Posts `body` from the incarnation to itself, waiting while its mailbox
/// is full; false once the incarnation is gone.
async fn post(own: &Own, addr: &Address, body: Body) -> bool {
    loop {
        let Some(inc) = own.inc.upgrade() else {
            return false;
        };
        match own.admission.admit(&inc) {
            Some(ticket) => {
                let letter = Envelope::new(Kind::Event, addr.clone(), addr.clone(), body);
                return match own.actor.send_message(Cmd::Letter { letter, ticket }) {
                    Ok(()) => true,
                    Err(MessagingErr::SendErr(Cmd::Letter { ticket, .. })) => {
                        ticket.release();
                        false
                    }
                    Err(_) => false,
                };
            }
            None => {
                let wait = own.admission.retry_after();
                drop(inc);
                tokio::time::sleep(wait).await;
            }
        }
    }
}

impl Ctx {
    /// Detached: `letter(to, kind, body)` (grant, cause) after `delay`,
    /// through the router. Not cancelled by the incarnation's end: the
    /// grant and cause are the ones at this call, kept after a restart or
    /// park. For a wake-up that ends with the incarnation, use `timer_after`
    /// (or set the timer again in `start`).
    pub fn send_after(&self, delay: Duration, to: Address, kind: Kind, body: Body) -> Timer {
        self.router().send_after(delay, self.letter(to, kind, body))
    }

    /// Detached: a letter like `letter(to, kind, make())` every `period`.
    /// Like `send_after`, it keeps the grant and cause of this call after a
    /// restart or park; `timer_every` ends with the incarnation. A panic in
    /// `make` ends the timer with an `h7/actor_failed` notice about this actor.
    pub fn every<F>(&self, period: Duration, to: Address, kind: Kind, mut make: F) -> Timer
    where
        F: FnMut() -> Body + Send + 'static,
    {
        let granted = matches!(kind, Kind::Call | Kind::StreamOpen);
        let cause = if granted {
            self.trace()
        } else {
            self.current()
        };
        let (from, grant) = (self.addr().clone(), self.grant());
        let owner = Some(from.clone());
        self.router().every_for(period, owner, move || {
            let mut letter = Envelope::new(kind, from.clone(), to.clone(), make());
            if granted {
                letter = letter.with_grant(grant.clone());
            }
            if let Some(cause) = cause {
                letter = letter.caused_by(cause);
            }
            letter
        })
    }

    /// The actor's own wake-up: `body` arrives from itself after `delay`.
    /// Cancelled when this incarnation restarts in place, parks or stops.
    pub fn timer_after(&self, delay: Duration, body: Body) -> Timer {
        let (scope, addr) = (Arc::clone(&self.scope), self.addr().clone());
        let task = tokio::spawn(async move {
            tokio::time::sleep(delay).await;
            if let Some(own) = scope.own.get() {
                post(own, &addr, body).await;
            }
        });
        let handle = task.abort_handle();
        self.scope.keep(handle.clone());
        Timer { task: handle }
    }

    /// `make()` from itself every `period`, while this incarnation lives.
    /// A panic in `make` restarts the incarnation in place, as a panic in
    /// `handle` does (its `start` sets the timer again).
    pub fn timer_every<F>(&self, period: Duration, mut make: F) -> Timer
    where
        F: FnMut() -> Body + Send + 'static,
    {
        let (scope, addr) = (Arc::clone(&self.scope), self.addr().clone());
        let (router, generation) = (self.router().clone(), scope.generation());
        let task = tokio::spawn(async move {
            let mut tick = ticker(period);
            loop {
                tick.tick().await;
                let Some(own) = scope.own.get() else {
                    break;
                };
                let body = match build(&mut make) {
                    Ok(body) => body,
                    Err(Panicked(panic)) => {
                        report_panic(own, &router, &addr, generation, &panic);
                        break;
                    }
                };
                if !post(own, &addr, body).await {
                    break;
                }
            }
        });
        let handle = task.abort_handle();
        self.scope.keep(handle.clone());
        Timer { task: handle }
    }
}
