//! The interrupt gate: time limits for plugin code, and where a host
//! function's panic waits for the host.
//!
//! Luau has no instruction-count hook, only an interrupt called at loop
//! back-edges and around calls and returns. The gate is a one-shot interrupt
//! that costs nothing while disarmed; the watchdog thread arms it for states
//! that are running plugin code. Armed and within budget it yields, which
//! under `call_async` hands the plugin thread back to the executor (so a
//! timeout around the call can fire and other tasks run). Past the budget, or
//! where Luau cannot yield for long enough, it raises, and keeps raising until
//! the host ends the job.
//!
//! A host function that panics (see `api::host_fn`) leaves the panic here
//! and poisons the gate, for good: from then on every interrupt raises,
//! between polls too, and every host function refuses to run.
//! `prelude::invoke` takes the panic and resumes it in Rust, and refuses
//! every later call (`HandlerError::Poisoned`): the host state may be broken,
//! so the plugin's state must be dropped. The plugin can catch the error the
//! host function raised, but not the panic.

use std::any::Any;
use std::future::Future;
use std::panic::AssertUnwindSafe;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock, PoisonError, Weak};
use std::task::{Context, Poll};
use std::time::{Duration, Instant};

use mlua::{Lua, VmState};

use crate::limits::{GATE_GRACE, UNRESPONSIVE_AFTER, WATCHDOG_TICK};

/// The message of the error the gate raises. It carries no position, and a
/// plugin can raise the same string: the job's `fired` flag is how the host
/// knows.
pub const BUDGET_MESSAGE: &str = "h7: time budget exceeded";

/// The message of the error a host function that panicked raises in Luau,
/// and of every error the poisoned gate raises.
pub const PANIC_MESSAGE: &str = "h7: a host function failed";

/// What a panic carries.
pub type PanicPayload = Box<dyn Any + Send + 'static>;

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
    /// "The gate raised during the current poll." When the poll ends it moves to the job's own flag
    /// (`Guarded::fired`): the raised error is a plain string with no position, so that flag is the only
    /// reliable way to tell a budget error from a plugin's own error.
    fired: AtomicBool,
    /// Set once a host function panicked, and never cleared: every interrupt raises, every host
    /// function refuses to run and `invoke` refuses every call.
    poisoned: AtomicBool,
    /// The first latched panic not yet taken by `take_panic`.
    panic: Mutex<Option<PanicPayload>>,
    /// Send + Sync even without mlua's `send` feature.
    handle: OnceLock<mlua::InterruptHandle>,
    /// The gate's registration with the watchdog, which holds the gate weakly: it ends with the gate.
    watch: OnceLock<WatchGuard>,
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
            poisoned: AtomicBool::new(false),
            panic: Mutex::new(None),
            handle: OnceLock::new(),
            watch: OnceLock::new(),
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

    /// Installs the gate as the state's one-shot interrupt, registers it with
    /// the watchdog (starting the watchdog thread if need be: its failure is
    /// this function's error), and stores it as the state's app data, where
    /// `api::host_fn` finds it.
    ///
    /// Call it once per state, before any host function is registered: a
    /// second call would replace the first gate's interrupt.
    pub fn install(lua: &Lua) -> mlua::Result<Arc<Gate>> {
        let gate = Arc::new(Gate::idle());
        // Captures the gate only, never a `Lua`.
        let g = Arc::clone(&gate);
        let handle = lua.set_interrupt_oneshot(move |_| {
            // Nothing in `interrupt` panics. Were it to, mlua would hand the
            // panic to Luau, where a plugin's `pcall` could catch it.
            match std::panic::catch_unwind(AssertUnwindSafe(|| g.interrupt())) {
                Ok(outcome) => outcome,
                Err(payload) => {
                    g.latch_panic(payload);
                    Err(mlua::Error::runtime(PANIC_MESSAGE))
                }
            }
        });
        // Set exactly once, here: the `OnceLock` is still empty.
        let _ = gate.handle.set(handle);
        let watch = Watchdog::global().register(&gate).map_err(|error| {
            mlua::Error::runtime(format!("cannot start the plugin watchdog: {error}"))
        })?;
        let _ = gate.watch.set(watch);
        lua.set_app_data(Arc::clone(&gate));
        Ok(gate)
    }

    /// The gate `install` stored in the state, if any.
    pub(crate) fn of(lua: &Lua) -> Option<Arc<Gate>> {
        lua.try_app_data_ref::<Arc<Gate>>()
            .ok()
            .flatten()
            .map(|gate| Arc::clone(&gate))
    }

    /// What the interrupt does.
    fn interrupt(&self) -> mlua::Result<VmState> {
        if self.poisoned.load(Ordering::Relaxed) {
            // Sticky, as below.
            self.arm();
            return Err(mlua::Error::runtime(PANIC_MESSAGE));
        }
        let raise_after = self.raise_after.load(Ordering::Relaxed);
        if self.expired.load(Ordering::Relaxed) || (raise_after != 0 && self.now() >= raise_after) {
            self.expired.store(true, Ordering::Relaxed);
            self.fired.store(true, Ordering::Relaxed);
            // Sticky: re-arm (it takes effect once this callback has returned), so the next loop
            // back-edge or call raises again and a `pcall` around the loop cannot swallow the budget.
            self.arm();
            return Err(mlua::Error::runtime(BUDGET_MESSAGE));
        }
        // Within budget: give the thread back to the executor. Under `call_async` this is `Pending`
        // plus an immediate wake. Ignored where Luau cannot yield; the watchdog then arms again.
        Ok(VmState::Yield)
    }

    /// Keeps the panic of a host function for `take_panic` (the first one,
    /// if several), and poisons the gate for good.
    pub(crate) fn latch_panic(&self, payload: PanicPayload) {
        let mut slot = self.panic.lock().unwrap_or_else(PoisonError::into_inner);
        let later = match *slot {
            None => {
                *slot = Some(payload);
                None
            }
            Some(_) => Some(payload),
        };
        drop(slot);
        self.poisoned.store(true, Ordering::Relaxed);
        self.arm();
        // A later panic is dropped outside the lock. (Its drop could panic
        // in turn; the gate is already poisoned by then.)
        drop(later);
    }

    /// Whether a host function of this state ever panicked. Terminal: the
    /// state refuses every call, and its owner must drop it.
    pub fn is_poisoned(&self) -> bool {
        self.poisoned.load(Ordering::Relaxed)
    }

    /// The latched panic, if not taken yet. The gate stays poisoned.
    /// `prelude::invoke` resumes what this returns.
    pub fn take_panic(&self) -> Option<PanicPayload> {
        self.panic
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
    }

    /// Wraps a future that runs plugin code: per poll it marks the gate busy, sets the deadline and the
    /// raise-after instant (`deadline + GATE_GRACE`), and on the way out puts back what it found (nothing,
    /// unless this poll runs inside another one) and disarms the interrupt.
    pub fn guard<F: Future>(self: &Arc<Self>, deadline: Instant, future: F) -> Guarded<F> {
        self.guard_with_grace(deadline, GATE_GRACE, future)
    }

    /// [`Gate::guard`] with another grace than `GATE_GRACE`. Tests use a long one, so that what
    /// they check does not depend on the watchdog thread getting the CPU within the grace.
    pub(crate) fn guard_with_grace<F: Future>(
        self: &Arc<Self>,
        deadline: Instant,
        grace: Duration,
        future: F,
    ) -> Guarded<F> {
        Guarded {
            gate: Arc::clone(self),
            deadline: self.nanos_at(deadline),
            raise_after: self.nanos_at(deadline + grace),
            fired: Arc::new(AtomicBool::new(false)),
            inner: Box::pin(future),
        }
    }

    fn arm(&self) {
        if let Some(handle) = self.handle.get() {
            handle.arm();
        }
    }
}

/// A future running plugin code under a [`Gate`]. See [`Gate::guard`].
pub struct Guarded<F> {
    gate: Arc<Gate>,
    deadline: u64,
    raise_after: u64,
    fired: Arc<AtomicBool>,
    inner: Pin<Box<F>>,
}

impl<F> Guarded<F> {
    /// This job's "the gate raised" flag: set once the gate raised during one
    /// of its polls. Another job on the same state does not set it.
    pub fn fired(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.fired)
    }
}

/// The gate as a poll found it: put back when the poll ends.
struct Saved {
    poll_started: u64,
    deadline: u64,
    raise_after: u64,
    expired: bool,
    fired: bool,
}

/// The earlier of two instants in gate nanoseconds, 0 meaning "none".
fn earlier(a: u64, b: u64) -> u64 {
    match (a, b) {
        (0, other) | (other, 0) => other,
        (a, b) => a.min(b),
    }
}

impl<F: Future> Future for Guarded<F> {
    type Output = F::Output;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<F::Output> {
        /// Ends the poll on every way out, a panic included: a gate left busy
        /// would be armed forever.
        struct EndPoll<'a> {
            gate: &'a Gate,
            outer: Saved,
            fired: &'a AtomicBool,
        }
        impl Drop for EndPoll<'_> {
            fn drop(&mut self) {
                let gate = self.gate;
                let outer = &self.outer;
                if gate.fired.swap(outer.fired, Ordering::Relaxed) {
                    self.fired.store(true, Ordering::Relaxed);
                }
                gate.poll_started
                    .store(outer.poll_started, Ordering::Relaxed);
                gate.deadline.store(outer.deadline, Ordering::Relaxed);
                gate.raise_after.store(outer.raise_after, Ordering::Relaxed);
                gate.expired.store(outer.expired, Ordering::Relaxed);
                // ALWAYS disarm between polls: an arm left over from this job would hit the next one.
                // Not inside an outer poll (it goes on, and may want its slice), and not once the gate
                // is poisoned (it must keep raising).
                if outer.poll_started == 0
                    && !gate.poisoned.load(Ordering::Relaxed)
                    && let Some(handle) = gate.handle.get()
                {
                    handle.disarm();
                }
            }
        }

        // `Guarded` is `Unpin`: its future is boxed.
        let this = self.get_mut();
        let gate: &Gate = &this.gate;
        let outer = Saved {
            poll_started: gate.poll_started.load(Ordering::Relaxed),
            deadline: gate.deadline.load(Ordering::Relaxed),
            raise_after: gate.raise_after.load(Ordering::Relaxed),
            expired: gate.expired.load(Ordering::Relaxed),
            fired: gate.fired.swap(false, Ordering::Relaxed),
        };
        // A poll inside another one (a host function calling back into the plugin) runs on the outer
        // job's time too: it gets no later deadline than the outer one.
        let (deadline, raise_after) = if outer.poll_started == 0 {
            (this.deadline, this.raise_after)
        } else {
            (
                earlier(outer.deadline, this.deadline),
                earlier(outer.raise_after, this.raise_after),
            )
        };
        gate.deadline.store(deadline, Ordering::Relaxed);
        gate.raise_after.store(raise_after, Ordering::Relaxed);
        gate.expired.store(false, Ordering::Relaxed);
        gate.poll_started.store(gate.now(), Ordering::Relaxed);
        if gate.poisoned.load(Ordering::Relaxed) {
            gate.arm();
        }
        let _end = EndPoll {
            gate,
            outer,
            fired: &this.fired,
        };
        this.inner.as_mut().poll(cx)
    }
}

struct Watched {
    id: u64,
    /// Weak: a gate unregisters itself when it is dropped (its `WatchGuard`
    /// goes with it).
    gate: Weak<Gate>,
    unresponsive_after: Duration,
    /// Taken when it is called, so it is called at most once.
    on_unresponsive: Option<Box<dyn Fn() + Send>>,
}

#[derive(Default)]
struct WatchdogState {
    next_id: u64,
    watched: Vec<Watched>,
    /// Whether the watchdog thread exists. Cleared by the thread itself if it
    /// ever ends, so that the next registration starts another.
    running: bool,
}

#[derive(Default)]
struct WatchdogShared {
    state: Mutex<WatchdogState>,
    /// Signalled when a gate is registered: the thread sleeps while there is
    /// nothing to watch.
    wake: Condvar,
}

impl WatchdogShared {
    fn lock(&self) -> MutexGuard<'_, WatchdogState> {
        // Nothing panics while holding this lock (callbacks run outside it,
        // and so do the drops of gates), and the state is consistent between
        // any two statements anyway.
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// The thread that arms the gates of busy plugin states.
pub struct Watchdog {
    shared: Arc<WatchdogShared>,
    tick: Duration,
}

impl Watchdog {
    /// One thread per process, started by the first `Gate::install`.
    pub fn global() -> &'static Watchdog {
        static GLOBAL: OnceLock<Watchdog> = OnceLock::new();
        GLOBAL.get_or_init(|| Watchdog {
            shared: Arc::default(),
            tick: WATCHDOG_TICK,
        })
    }

    /// The registration every gate gets from `Gate::install`: arming only.
    fn register(&self, gate: &Arc<Gate>) -> std::io::Result<WatchGuard> {
        let mut state = self.shared.lock();
        self.start(&mut state)?;
        Ok(self.push(state, gate, Duration::MAX, None))
    }

    /// Starts the watchdog thread unless it is running: on first use, and
    /// again should it ever have ended.
    fn start(&self, state: &mut WatchdogState) -> std::io::Result<()> {
        if !state.running {
            let shared = Arc::clone(&self.shared);
            let tick = self.tick;
            std::thread::Builder::new()
                .name("h7-plugin-watchdog".into())
                .spawn(move || run_watchdog(&shared, tick))?;
            state.running = true;
        }
        Ok(())
    }

    /// Calls `on_unresponsive` once if one poll of `gate` lasts UNRESPONSIVE_AFTER. (The gate is watched
    /// for its time limits anyway, from `Gate::install` on.)
    pub fn watch(
        &self,
        gate: &Arc<Gate>,
        on_unresponsive: Box<dyn Fn() + Send>,
    ) -> std::io::Result<WatchGuard> {
        self.watch_with(gate, UNRESPONSIVE_AFTER, on_unresponsive)
    }

    /// [`Watchdog::watch`] with another threshold than `UNRESPONSIVE_AFTER`.
    /// `on_unresponsive` runs on the watchdog thread, at most once for this
    /// registration; a panic in it is caught there. The error is that of
    /// starting the watchdog thread, should it have ended.
    pub fn watch_with(
        &self,
        gate: &Arc<Gate>,
        unresponsive_after: Duration,
        on_unresponsive: Box<dyn Fn() + Send>,
    ) -> std::io::Result<WatchGuard> {
        let mut state = self.shared.lock();
        self.start(&mut state)?;
        Ok(self.push(state, gate, unresponsive_after, Some(on_unresponsive)))
    }

    fn push(
        &self,
        mut state: MutexGuard<'_, WatchdogState>,
        gate: &Arc<Gate>,
        unresponsive_after: Duration,
        on_unresponsive: Option<Box<dyn Fn() + Send>>,
    ) -> WatchGuard {
        state.next_id += 1;
        let id = state.next_id;
        state.watched.push(Watched {
            id,
            gate: Arc::downgrade(gate),
            unresponsive_after,
            on_unresponsive,
        });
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
    /// Marks the thread as gone on every way out, a panic included.
    struct Ended<'a>(&'a WatchdogShared);
    impl Drop for Ended<'_> {
        fn drop(&mut self) {
            self.0.lock().running = false;
        }
    }
    let _ended = Ended(shared);
    let tick_nanos = u64::try_from(tick.as_nanos()).unwrap_or(u64::MAX);
    let mut pause = tick;
    loop {
        std::thread::sleep(pause);
        pause = tick;
        let mut unresponsive = Vec::new();
        // The gates looked at, dropped after the lock: the last reference
        // to a gate may be this one, and dropping a gate takes the lock.
        let mut looked_at = Vec::new();
        {
            let mut state = shared.lock();
            while state.watched.is_empty() {
                state = shared
                    .wake
                    .wait(state)
                    .unwrap_or_else(PoisonError::into_inner);
            }
            for watched in &mut state.watched {
                let Some(gate) = watched.gate.upgrade() else {
                    continue;
                };
                let started = gate.poll_started.load(Ordering::Relaxed);
                if started != 0 {
                    let now = gate.now();
                    let age = now.saturating_sub(started);
                    // A poll at least one tick old has had its slice. A poll
                    // of a job past its deadline has none left: the read of
                    // the deadline may race with the end of that poll, which
                    // costs the next job one harmless extra yield at worst.
                    let deadline = gate.deadline.load(Ordering::Relaxed);
                    if age >= tick_nanos || (deadline != 0 && now >= deadline) {
                        gate.arm();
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
                looked_at.push(gate);
            }
        }
        drop(looked_at);
        // Outside the lock: a callback may drop a `WatchGuard`. A callback
        // that panics must not end the thread that watches every plugin.
        for callback in unresponsive {
            if let Err(payload) = std::panic::catch_unwind(AssertUnwindSafe(callback)) {
                // Leaked, not dropped: a payload whose drop panics would end
                // the thread after all.
                std::mem::forget(payload);
                tracing::error!("an on_unresponsive callback of the plugin watchdog panicked");
            }
        }
    }
}

/// Unregisters from the watchdog when dropped.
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

    /// Every call runs through the shim's `xpcall`, which Luau compiles as a fast protected call,
    /// and so does a plugin's own `pcall`. The gate armed when a call starts (a slice that ended
    /// as the last job did, say) yields right at that instruction, and the call then resumes on
    /// its slow path: that must stay a protected call that can yield, or the first async host
    /// function inside fails with "attempt to yield across metamethod/C-call boundary".
    #[test]
    fn a_protected_call_resumed_after_a_slice_can_still_yield() {
        on_plugin_thread(|| async {
            let state = TestState::new();
            for (source, expected) in [
                ("h7.sleep(1) return 'ok'", "ok"),
                (
                    "local ok, e = pcall(function() h7.sleep(1) return 'ok' end) return tostring(ok) .. ' ' .. tostring(e)",
                    "true ok",
                ),
                (
                    "local function run(f) local ok, e = pcall(f) return tostring(ok) .. ' ' .. tostring(e) end
                     return run(function() h7.sleep(1) return 'ok' end)",
                    "true ok",
                ),
            ] {
                let f = state.function(source);
                state.gate.arm();
                let values = state
                    .call(&f, (), Duration::from_secs(5))
                    .await
                    .unwrap_or_else(|e| panic!("{source}: {e:?}"));
                let first = values.front().and_then(|v| v.to_string().ok());
                assert_eq!(first.as_deref(), Some(expected), "{source}");
            }
        });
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
            let guarded = state.gate.guard(deadline, call);
            let fired = guarded.fired();
            let result = tokio::time::timeout_at(deadline.into(), guarded).await;
            // (As a caught error or as an uncaught one: the sticky gate
            // usually raises again in the shim, after its `xpcall`.)
            let _ = result.expect("no timeout: the handler never yielded");
            assert!(
                started.elapsed() >= 100 * MS + GATE_GRACE,
                "{:?}",
                started.elapsed()
            );
            assert!(fired.load(Ordering::Relaxed), "the gate raised");
            // The flag is the job's: the gate's own is clear again.
            assert!(!state.gate.fired.load(Ordering::Relaxed));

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
    fn a_state_nobody_registered_with_the_watchdog_is_stopped_too() {
        on_plugin_thread(|| async {
            let dir = tempfile::tempdir().unwrap();
            let cx = std::rc::Rc::new(crate::api::ApiContext {
                name: "unwatched".into(),
                version: "0.0.0".into(),
                dir: dir.path().to_path_buf(),
                log: Box::new(|_, _| {}),
                registry: Default::default(),
                link: None,
                sends: Default::default(),
                tasks: Default::default(),
                ext: Default::default(),
                peers: None,
                system: Default::default(),
                grants: std::rc::Rc::new(crate::permissions::Grants::none("unwatched", dir.path())),
            });
            let mut shim = None;
            let (lua, gate) = sandbox::build(dir.path(), &[], 64 * 1024 * 1024, |lua| {
                let prelude = crate::api::install(lua, cx)?;
                shim = Some(prelude.invoke);
                Ok(prelude.h7)
            })
            .unwrap();
            let shim = shim.unwrap();
            let f = sandbox::load_text(&lua, SPIN.as_bytes(), "=main").unwrap();
            let started = Instant::now();
            let deadline = started + 100 * MS;
            let result = crate::prelude::invoke(&lua, &gate, &shim, &f, (), deadline).await;
            assert!(matches!(result, Err(HandlerError::Budget)), "{result:?}");
            assert!(started.elapsed() < Duration::from_secs(2));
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
            let gate = Gate::install(&lua).unwrap();
            let calls = Arc::new(AtomicUsize::new(0));
            let counter = Arc::clone(&calls);
            let _watch = Watchdog::global()
                .watch_with(
                    &gate,
                    100 * MS,
                    Box::new(move || {
                        counter.fetch_add(1, Ordering::SeqCst);
                    }),
                )
                .unwrap();
            let deadline = Instant::now() + Duration::from_secs(60);
            gate.guard(deadline, Blocks(300 * MS)).await;
            assert_eq!(calls.load(Ordering::SeqCst), 1);
            // Not again, neither for the same poll nor for a later one.
            gate.guard(deadline, Blocks(300 * MS)).await;
            assert_eq!(calls.load(Ordering::SeqCst), 1);
            // A poll shorter than the threshold is not reported.
            let quiet = Arc::new(AtomicUsize::new(0));
            let counter = Arc::clone(&quiet);
            let _watch = Watchdog::global()
                .watch_with(
                    &gate,
                    Duration::from_secs(60),
                    Box::new(move || {
                        counter.fetch_add(1, Ordering::SeqCst);
                    }),
                )
                .unwrap();
            gate.guard(deadline, Blocks(100 * MS)).await;
            assert_eq!(quiet.load(Ordering::SeqCst), 0);
        });
    }

    /// A callback that panics on the watchdog thread must not end the
    /// watchdog: every state of the process would then spin unchecked. And
    /// should the thread die anyway, the next registration starts another.
    /// In a child process: a dead watchdog hangs every later test.
    #[test]
    fn the_watchdog_outlives_a_panicking_callback() {
        /// A future whose only poll blocks its thread.
        struct Blocks(Duration);
        impl Future for Blocks {
            type Output = ();
            fn poll(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<()> {
                std::thread::sleep(self.0);
                Poll::Ready(())
            }
        }
        /// A panic payload whose drop panics too: what is left of the
        /// callback's panic takes the thread down after it was caught.
        struct PanicsOnDrop;
        impl Drop for PanicsOnDrop {
            fn drop(&mut self) {
                panic!("a panic payload that panics when dropped (this test expects it)");
            }
        }

        if !crate::test_util::in_child_process(
            "gate::tests::the_watchdog_outlives_a_panicking_callback",
        ) {
            return;
        }
        on_plugin_thread(|| async {
            let earlier = TestState::new();
            let deadline = Instant::now() + Duration::from_secs(60);
            // A callback that panics.
            let lua = sandbox::new_state().unwrap();
            let gate = Gate::install(&lua).unwrap();
            let _watch = Watchdog::global()
                .watch_with(
                    &gate,
                    50 * MS,
                    Box::new(|| {
                        panic!("an on_unresponsive callback panicked (this test expects it)")
                    }),
                )
                .unwrap();
            gate.guard(deadline, Blocks(300 * MS)).await;
            // The watchdog still arms the gates it had.
            stopped(&earlier, SPIN).await;
            // A callback whose panic cannot even be dropped.
            let _watch = Watchdog::global()
                .watch_with(
                    &gate,
                    50 * MS,
                    Box::new(|| std::panic::panic_any(PanicsOnDrop)),
                )
                .unwrap();
            gate.guard(deadline, Blocks(300 * MS)).await;
            // The next registration starts a new watchdog, which watches
            // every gate.
            let later = TestState::new();
            stopped(&later, SPIN).await;
            stopped(&earlier, SPIN).await;
        });
    }

    /// Whether `condition` holds within 2 s. The watchdog upgrades every
    /// gate it watches for a moment at each tick, so a strong count read at
    /// the wrong time can be one too high.
    fn settles(condition: impl Fn() -> bool) -> bool {
        let started = Instant::now();
        while started.elapsed() < Duration::from_secs(2) {
            if condition() {
                return true;
            }
            std::thread::sleep(MS);
        }
        false
    }

    #[test]
    fn dropping_the_state_releases_the_gate_closure() {
        on_plugin_thread(|| async {
            let lua = sandbox::new_state().unwrap();
            let gate = Gate::install(&lua).unwrap();
            // The gate is what the interrupt closure captures: its count is
            // the sentinel. (The state's app data is the third reference; the
            // watchdog holds it weakly.) A cycle through `InterruptHandle`
            // would keep the closure, and so a reference, alive.
            assert!(
                settles(|| Arc::strong_count(&gate) == 3),
                "{}",
                Arc::strong_count(&gate)
            );
            drop(lua);
            assert!(
                settles(|| Arc::strong_count(&gate) == 1),
                "{}",
                Arc::strong_count(&gate)
            );
            // Arming a gate whose state is gone is harmless.
            gate.arm();
            // And the watchdog lets go of a dropped gate.
            let weak = Arc::downgrade(&gate);
            drop(gate);
            assert!(settles(|| weak.upgrade().is_none()));
        });
    }
}
