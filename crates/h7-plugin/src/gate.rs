//! The interrupt gate: time limits for plugin code.
//!
//! Luau has no instruction-count hook, only an interrupt called at loop
//! back-edges and around calls. The gate is a one-shot interrupt that costs
//! nothing while disarmed; the watchdog thread arms it for states that are
//! running plugin code. Armed and within budget it yields, which under
//! `call_async` hands the plugin thread back to the executor (so a timeout
//! around the call can fire and other tasks run). Past the budget, or where
//! Luau cannot yield for long enough, it raises, and keeps raising until the
//! host ends the job.

use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock, PoisonError};
use std::task::{Context, Poll};
use std::time::{Duration, Instant};

use mlua::{Lua, VmState};

use crate::limits::{GATE_GRACE, UNRESPONSIVE_AFTER, WATCHDOG_TICK};

/// The message of the error the gate raises. It carries no position, and a
/// plugin can raise the same string: `Gate::take_fired` is how the host knows.
pub const BUDGET_MESSAGE: &str = "h7: time budget exceeded";

pub struct Gate {
    epoch: Instant,
    /// Nanoseconds since `epoch` at which the current poll of plugin code began; 0 when none is running.
    poll_started: AtomicU64,
    /// Nanoseconds since `epoch` of the deadline of the job being polled; 0 when none is. The watchdog
    /// wakes when it passes and arms from then on, so the yield that lets the caller's timeout fire
    /// comes right after the deadline instead of up to two ticks later.
    deadline: AtomicU64,
    /// Nanoseconds since `epoch` after which the interrupt raises instead of yielding; 0 when no job is running.
    raise_after: AtomicU64,
    /// Set by the interrupt once `raise_after` has passed. While set, every interrupt raises.
    expired: AtomicBool,
    /// "The gate raised during this job." The raised error is a plain string with no position, so this flag
    /// is the only reliable way to tell a budget error from a plugin's own error.
    fired: AtomicBool,
    /// Send + Sync even without mlua's `send` feature.
    handle: OnceLock<mlua::InterruptHandle>,
}

impl Gate {
    fn idle() -> Gate {
        Gate {
            epoch: Instant::now(),
            poll_started: AtomicU64::new(0),
            deadline: AtomicU64::new(0),
            raise_after: AtomicU64::new(0),
            expired: AtomicBool::new(false),
            fired: AtomicBool::new(false),
            handle: OnceLock::new(),
        }
    }

    /// Nanoseconds from `epoch` to `instant`, never 0 (0 means "none").
    fn nanos_at(&self, instant: Instant) -> u64 {
        let nanos = instant.saturating_duration_since(self.epoch).as_nanos();
        u64::try_from(nanos).unwrap_or(u64::MAX).max(1)
    }

    fn now(&self) -> u64 {
        self.nanos_at(Instant::now())
    }

    /// Installs the gate as the state's one-shot interrupt. Call it once per
    /// state: a second call would replace the first gate's interrupt.
    pub fn install(lua: &Lua) -> Arc<Gate> {
        let gate = Arc::new(Gate::idle());
        // Captures the gate only, never a `Lua`.
        let g = Arc::clone(&gate);
        let handle = lua.set_interrupt_oneshot(move |_| {
            let raise_after = g.raise_after.load(Ordering::Relaxed);
            if g.expired.load(Ordering::Relaxed) || (raise_after != 0 && g.now() >= raise_after) {
                g.expired.store(true, Ordering::Relaxed);
                g.fired.store(true, Ordering::Relaxed);
                // Sticky: re-arm (it takes effect once this callback has returned), so the next loop
                // back-edge or call raises again and a `pcall` around the loop cannot swallow the budget.
                if let Some(handle) = g.handle.get() {
                    handle.arm();
                }
                return Err(mlua::Error::runtime(BUDGET_MESSAGE));
            }
            // Within budget: give the thread back to the executor. Under `call_async` this is `Pending`
            // plus an immediate wake. Ignored where Luau cannot yield; the watchdog then arms again.
            Ok(VmState::Yield)
        });
        // Set exactly once, here: the `OnceLock` is still empty.
        let _ = gate.handle.set(handle);
        gate
    }

    /// Wraps a future that runs plugin code: per poll it marks the gate busy, sets the raise-after instant
    /// (`deadline + GATE_GRACE`), and on the way out clears the expiry and disarms the interrupt.
    pub fn guard<F: Future>(self: &Arc<Self>, deadline: Instant, future: F) -> Guarded<F> {
        Guarded {
            gate: Arc::clone(self),
            deadline: self.nanos_at(deadline),
            raise_after: self.nanos_at(deadline + GATE_GRACE),
            inner: Box::pin(future),
        }
    }

    /// True if the gate raised since the last call; clears the flag.
    pub fn take_fired(&self) -> bool {
        self.fired.swap(false, Ordering::Relaxed)
    }

    fn arm(&self) {
        if let Some(handle) = self.handle.get() {
            handle.arm();
        }
    }

    /// The end of one poll of plugin code, also when that poll panicked.
    fn end_poll(&self) {
        self.poll_started.store(0, Ordering::Relaxed);
        self.deadline.store(0, Ordering::Relaxed);
        self.raise_after.store(0, Ordering::Relaxed);
        self.expired.store(false, Ordering::Relaxed);
        // ALWAYS disarm between polls: an arm left over from this job would hit the next one.
        if let Some(handle) = self.handle.get() {
            handle.disarm();
        }
    }
}

/// A future running plugin code under a [`Gate`]. See [`Gate::guard`].
pub struct Guarded<F> {
    gate: Arc<Gate>,
    deadline: u64,
    raise_after: u64,
    inner: Pin<Box<F>>,
}

impl<F: Future> Future for Guarded<F> {
    type Output = F::Output;

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<F::Output> {
        /// Ends the poll on every way out, a panic from a host function
        /// included: a gate left busy would be armed forever.
        struct EndPoll<'a>(&'a Gate);
        impl Drop for EndPoll<'_> {
            fn drop(&mut self) {
                self.0.end_poll();
            }
        }

        let gate = Arc::clone(&self.gate);
        gate.deadline.store(self.deadline, Ordering::Relaxed);
        gate.raise_after.store(self.raise_after, Ordering::Relaxed);
        gate.poll_started.store(gate.now(), Ordering::Relaxed);
        let _end = EndPoll(&gate);
        self.inner.as_mut().poll(cx)
    }
}

struct Watched {
    id: u64,
    gate: Arc<Gate>,
    unresponsive_after: Duration,
    /// Taken when it is called, so it is called at most once.
    on_unresponsive: Option<Box<dyn Fn() + Send>>,
}

#[derive(Default)]
struct WatchdogState {
    next_id: u64,
    watched: Vec<Watched>,
    /// Whether the watchdog thread exists.
    running: bool,
}

#[derive(Default)]
struct WatchdogShared {
    state: Mutex<WatchdogState>,
    /// Signalled when the first gate is registered: the thread sleeps while
    /// there is nothing to watch.
    wake: Condvar,
}

impl WatchdogShared {
    fn lock(&self) -> MutexGuard<'_, WatchdogState> {
        // Nothing panics while holding this lock (callbacks run outside it),
        // and the state is consistent between any two statements anyway.
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// The thread that arms the gates of busy plugin states.
pub struct Watchdog {
    shared: Arc<WatchdogShared>,
    tick: Duration,
}

impl Watchdog {
    /// One thread per process, started on first use.
    pub fn global() -> &'static Watchdog {
        static GLOBAL: OnceLock<Watchdog> = OnceLock::new();
        GLOBAL.get_or_init(|| Watchdog {
            shared: Arc::default(),
            tick: WATCHDOG_TICK,
        })
    }

    /// Arms `gate` while it is busy; calls `on_unresponsive` once if one poll lasts UNRESPONSIVE_AFTER.
    pub fn watch(&self, gate: &Arc<Gate>, on_unresponsive: Box<dyn Fn() + Send>) -> WatchGuard {
        self.watch_with(gate, UNRESPONSIVE_AFTER, on_unresponsive)
    }

    /// [`Watchdog::watch`] with another threshold than `UNRESPONSIVE_AFTER`.
    /// `on_unresponsive` runs on the watchdog thread, at most once for this
    /// registration.
    pub fn watch_with(
        &self,
        gate: &Arc<Gate>,
        unresponsive_after: Duration,
        on_unresponsive: Box<dyn Fn() + Send>,
    ) -> WatchGuard {
        let mut state = self.shared.lock();
        state.next_id += 1;
        let id = state.next_id;
        state.watched.push(Watched {
            id,
            gate: Arc::clone(gate),
            unresponsive_after,
            on_unresponsive: Some(on_unresponsive),
        });
        if !state.running {
            let shared = Arc::clone(&self.shared);
            let tick = self.tick;
            let spawned = std::thread::Builder::new()
                .name("h7-plugin-watchdog".into())
                .spawn(move || run_watchdog(&shared, tick));
            match spawned {
                Ok(_) => state.running = true,
                // Without the thread no gate is armed and no plugin is ever
                // interrupted. The next registration tries again.
                Err(error) => tracing::error!(%error, "cannot start the plugin watchdog thread"),
            }
        }
        drop(state);
        self.shared.wake.notify_all();
        WatchGuard {
            shared: Arc::clone(&self.shared),
            id,
        }
    }
}

/// The watchdog never sleeps less than this, however near a deadline is.
const SHORTEST_PAUSE: Duration = Duration::from_millis(1);

fn run_watchdog(shared: &WatchdogShared, tick: Duration) {
    let tick_nanos = u64::try_from(tick.as_nanos()).unwrap_or(u64::MAX);
    let mut pause = tick;
    loop {
        std::thread::sleep(pause);
        pause = tick;
        let mut unresponsive = Vec::new();
        {
            let mut state = shared.lock();
            while state.watched.is_empty() {
                state = shared
                    .wake
                    .wait(state)
                    .unwrap_or_else(PoisonError::into_inner);
            }
            for watched in &mut state.watched {
                let started = watched.gate.poll_started.load(Ordering::Relaxed);
                if started == 0 {
                    continue;
                }
                let now = watched.gate.now();
                let age = now.saturating_sub(started);
                // A poll at least one tick old has had its slice. A poll of
                // a job past its deadline has none left: the read of the
                // deadline may race with the end of that poll, which costs
                // the next job one harmless extra yield at worst.
                let deadline = watched.gate.deadline.load(Ordering::Relaxed);
                if age >= tick_nanos || (deadline != 0 && now >= deadline) {
                    watched.gate.arm();
                }
                // Be back when the deadline passes, not up to a tick later.
                if deadline > now {
                    pause = pause.min(Duration::from_nanos(deadline - now).max(SHORTEST_PAUSE));
                }
                if Duration::from_nanos(age) >= watched.unresponsive_after
                    && let Some(callback) = watched.on_unresponsive.take()
                {
                    unresponsive.push(callback);
                }
            }
        }
        // Outside the lock: a callback may drop a `WatchGuard`.
        for callback in unresponsive {
            callback();
        }
    }
}

/// Unregisters the gate from the watchdog when dropped.
pub struct WatchGuard {
    shared: Arc<WatchdogShared>,
    id: u64,
}

impl Drop for WatchGuard {
    fn drop(&mut self) {
        self.shared.lock().watched.retain(|w| w.id != self.id);
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;
    use crate::error::HandlerError;
    use crate::sandbox;
    use crate::test_util::{MS, TestState, on_plugin_thread};
    use std::sync::atomic::AtomicUsize;

    const SPIN: &str = "while true do end";
    const SPIN_IN_PCALL: &str = "while true do pcall(function() while true do end end) end";
    const SPIN_IN_XPCALL: &str =
        "xpcall(function() while true do end end, function() while true do end end)";
    const SPIN_IN_SORT: &str =
        "table.sort({3, 2, 1}, function(a, b) while true do end return a < b end)";

    /// Runs `source` under a 100 ms budget and expects `Budget` within 2 s.
    async fn stopped(state: &TestState, source: &str) {
        let started = Instant::now();
        let result = state.run(source, 100 * MS).await;
        assert!(
            matches!(result, Err(HandlerError::Budget)),
            "{source}: {result:?}"
        );
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "{source}: {:?}",
            started.elapsed()
        );
    }

    #[test]
    fn a_spinning_handler_is_stopped_at_its_deadline() {
        on_plugin_thread(|| async {
            stopped(&TestState::new(), SPIN).await;
        });
    }

    #[test]
    fn pcall_cannot_swallow_the_budget() {
        on_plugin_thread(|| async {
            stopped(&TestState::new(), SPIN_IN_PCALL).await;
        });
    }

    #[test]
    fn xpcall_with_a_spinning_handler_is_stopped() {
        on_plugin_thread(|| async {
            stopped(&TestState::new(), SPIN_IN_XPCALL).await;
        });
    }

    #[test]
    fn a_spin_inside_a_sort_comparator_is_stopped_by_the_gate() {
        on_plugin_thread(|| async {
            let state = TestState::new();
            // By hand first, to see the flag `invoke` consumes: Luau cannot
            // yield inside the comparator, so no timeout can fire, the call
            // comes back as an ordinary error, and only the flag says why.
            let f = state.function(SPIN_IN_SORT);
            let started = Instant::now();
            let deadline = started + 100 * MS;
            let call = state.shim.call_async::<mlua::MultiValue>(f);
            let result =
                tokio::time::timeout_at(deadline.into(), state.gate.guard(deadline, call)).await;
            // (As a caught error or as an uncaught one: the sticky gate
            // usually raises again in the shim, after its `xpcall`.)
            let _ = result.expect("no timeout: the handler never yielded");
            assert!(
                started.elapsed() >= 100 * MS + GATE_GRACE,
                "{:?}",
                started.elapsed()
            );
            assert!(state.gate.take_fired(), "the gate raised");
            assert!(!state.gate.take_fired(), "taking the flag clears it");

            stopped(&state, SPIN_IN_SORT).await;
        });
    }

    #[test]
    fn the_state_is_usable_after_a_timeout() {
        on_plugin_thread(|| async {
            let state = TestState::new();
            let two = state.function("return 1 + 1");
            for source in [SPIN, SPIN_IN_PCALL, SPIN_IN_XPCALL, SPIN_IN_SORT] {
                stopped(&state, source).await;
                // No stale arm, no stale expiry.
                for _ in 0..100 {
                    let values = state
                        .call(&two, (), Duration::from_secs(5))
                        .await
                        .expect("the state works");
                    assert_eq!(values.front().and_then(mlua::Value::as_i64), Some(2));
                }
            }
        });
    }

    #[test]
    fn a_fast_handler_is_never_interrupted() {
        on_plugin_thread(|| async {
            let state = TestState::new();
            let sum = state.function("local s = 0 for i = 1, 1000 do s += i end return s");
            for _ in 0..10_000 {
                let values = state
                    .call(&sum, (), Duration::from_secs(5))
                    .await
                    .expect("never interrupted");
                assert_eq!(values.front().and_then(mlua::Value::as_i64), Some(500_500));
            }
        });
    }

    #[test]
    fn slicing_lets_other_tasks_run() {
        on_plugin_thread(|| async {
            let state = TestState::new();
            let other = tokio::task::spawn_local(async {
                let started = Instant::now();
                tokio::time::sleep(50 * MS).await;
                started.elapsed()
            });
            let result = state.run(SPIN, Duration::from_secs(3)).await;
            assert!(matches!(result, Err(HandlerError::Budget)), "{result:?}");
            let took = other.await.expect("the other task finished");
            assert!(took < 500 * MS, "the other task took {took:?}");
        });
    }

    #[test]
    fn a_deadline_is_met_without_help_from_the_gate() {
        on_plugin_thread(|| async {
            let state = TestState::new();
            let started = Instant::now();
            let result = state.run(SPIN, 100 * MS).await;
            let took = started.elapsed();
            assert!(matches!(result, Err(HandlerError::Budget)), "{result:?}");
            // The timeout fired at a slice, not at `deadline + GATE_GRACE`.
            assert!(took >= 100 * MS, "{took:?}");
            assert!(took <= 100 * MS + 2 * WATCHDOG_TICK, "{took:?}");
        });
    }

    #[test]
    fn the_watchdog_reports_an_unresponsive_poll() {
        /// A future whose only poll blocks its thread.
        struct Blocks(Duration);
        impl Future for Blocks {
            type Output = ();
            fn poll(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<()> {
                std::thread::sleep(self.0);
                Poll::Ready(())
            }
        }

        on_plugin_thread(|| async {
            let lua = sandbox::new_state().unwrap();
            let gate = Gate::install(&lua);
            let calls = Arc::new(AtomicUsize::new(0));
            let counter = Arc::clone(&calls);
            let _watch = Watchdog::global().watch_with(
                &gate,
                100 * MS,
                Box::new(move || {
                    counter.fetch_add(1, Ordering::SeqCst);
                }),
            );
            let deadline = Instant::now() + Duration::from_secs(60);
            gate.guard(deadline, Blocks(300 * MS)).await;
            assert_eq!(calls.load(Ordering::SeqCst), 1);
            // Not again, neither for the same poll nor for a later one.
            gate.guard(deadline, Blocks(300 * MS)).await;
            assert_eq!(calls.load(Ordering::SeqCst), 1);
            // A poll shorter than the threshold is not reported.
            let quiet = Arc::new(AtomicUsize::new(0));
            let counter = Arc::clone(&quiet);
            let _watch = Watchdog::global().watch_with(
                &gate,
                Duration::from_secs(60),
                Box::new(move || {
                    counter.fetch_add(1, Ordering::SeqCst);
                }),
            );
            gate.guard(deadline, Blocks(100 * MS)).await;
            assert_eq!(quiet.load(Ordering::SeqCst), 0);
        });
    }

    #[test]
    fn dropping_the_state_releases_the_gate_closure() {
        on_plugin_thread(|| async {
            let lua = sandbox::new_state().unwrap();
            let gate = Gate::install(&lua);
            // The gate is what the interrupt closure captures: its count is
            // the sentinel. A cycle through `InterruptHandle` would keep the
            // closure, and so the second reference, alive.
            assert_eq!(Arc::strong_count(&gate), 2);
            drop(lua);
            assert_eq!(Arc::strong_count(&gate), 1);
            // Arming a gate whose state is gone is harmless.
            gate.arm();
        });
    }
}
