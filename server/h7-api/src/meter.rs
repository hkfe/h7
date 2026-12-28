//! How long a plugin's entry has run, for the budgets of both plugin
//! runtimes (h7-lua includes this file too).
//!
//! An entry is charged the CPU time of its thread, not the time on the
//! clock: on a busy computer a thread waits for its turn, and that wait is
//! not the plugin's doing. A longer limit on the clock stands behind it,
//! so an entry that waits without using the CPU ends too.

use std::cell::Cell;
use std::time::{Duration, Instant};

/// How many budgets an entry may take on the clock...
const CLOCK_BUDGETS: u32 = 10;
/// ...but no longer than this, the time H7 waits for a plugin's answer
/// (unless its budget is longer).
const CLOCK_MOST: Duration = Duration::from_secs(5);

/// The longest an entry with `budget` may take on the clock.
pub(crate) fn clock_limit(budget: Duration) -> Duration {
    (budget * CLOCK_BUDGETS).min(CLOCK_MOST).max(budget)
}

/// One running entry's limits. It stays on the thread it was made on.
#[derive(Debug, Clone, Copy)]
struct Run {
    budget: Duration,
    /// The longest it may take on the clock.
    clock: Duration,
    /// The thread's CPU time as it began; `None` where it cannot be read.
    cpu: Option<Duration>,
    /// When it is past `clock`.
    ends: Instant,
    /// Before this the budget cannot be used up: CPU time never passes
    /// faster than the clock, so there is nothing to look at yet.
    look: Instant,
}

/// Measures the entry in progress, if any.
#[derive(Default)]
pub(crate) struct Meter(Cell<Option<Run>>);

impl Meter {
    /// An entry begins: it may use `budget` of CPU time, and `clock` on
    /// the clock.
    pub fn start(&self, budget: Duration, clock: Duration) {
        let now = Instant::now();
        self.0.set(Some(Run {
            budget,
            clock,
            cpu: thread_cpu(),
            ends: now + clock,
            look: now + budget.min(clock),
        }));
    }

    pub fn running(&self) -> bool {
        self.0.get().is_some()
    }

    pub fn stop(&self) {
        self.0.set(None);
    }

    /// The limit the entry in progress is past, if it is past one. Cheap:
    /// it reads the CPU time only once the budget may be used up.
    pub fn over(&self) -> Option<Duration> {
        let mut run = self.0.get()?;
        let now = Instant::now();
        if now < run.look {
            return None;
        }
        if now >= run.ends {
            return Some(run.clock);
        }
        let used = match (run.cpu, thread_cpu()) {
            (Some(began), Some(now)) => now.saturating_sub(began),
            // No CPU time to go by: the clock is all there is.
            _ => return Some(run.budget),
        };
        if used >= run.budget {
            return Some(run.budget);
        }
        run.look = (now + (run.budget - used)).min(run.ends);
        self.0.set(Some(run));
        None
    }
}

/// The CPU time this thread has used.
#[cfg(unix)]
pub(crate) fn thread_cpu() -> Option<Duration> {
    let mut at = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: `at` is a timespec of ours that the call fills.
    if unsafe { libc::clock_gettime(libc::CLOCK_THREAD_CPUTIME_ID, &mut at) } != 0 {
        return None;
    }
    let secs = u64::try_from(at.tv_sec).ok()?;
    let nanos = u32::try_from(at.tv_nsec).ok()?;
    Some(Duration::new(secs, nanos))
}

/// The CPU time this thread has used. Windows counts it in clock ticks
/// (about 16 ms), fine enough for budgets of 200 ms and more.
#[cfg(windows)]
pub(crate) fn thread_cpu() -> Option<Duration> {
    use windows_sys::Win32::Foundation::FILETIME;
    use windows_sys::Win32::System::Threading::{GetCurrentThread, GetThreadTimes};
    const ZERO: FILETIME = FILETIME {
        dwLowDateTime: 0,
        dwHighDateTime: 0,
    };
    let (mut made, mut ended, mut kernel, mut user) = (ZERO, ZERO, ZERO, ZERO);
    // SAFETY: the handle is this thread's own pseudo-handle, and the four
    // FILETIMEs are ours for the call to fill.
    let read = unsafe {
        GetThreadTimes(
            GetCurrentThread(),
            &mut made,
            &mut ended,
            &mut kernel,
            &mut user,
        )
    };
    if read == 0 {
        return None;
    }
    // In units of 100 ns.
    let units = |t: FILETIME| (u64::from(t.dwHighDateTime) << 32) | u64::from(t.dwLowDateTime);
    Some(Duration::from_nanos(
        (units(kernel) + units(user)).saturating_mul(100),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn waiting_is_not_charged_but_work_is() {
        let meter = Meter::default();
        assert_eq!(meter.over(), None);
        let budget = Duration::from_millis(50);
        meter.start(budget, Duration::from_secs(600));
        // Three budgets on the clock, next to none of the CPU's time.
        std::thread::sleep(budget * 3);
        assert_eq!(meter.over(), None);
        // Work is charged, however long the thread waits for its turn.
        while meter.over().is_none() {
            std::hint::black_box(0);
        }
        assert_eq!(meter.over(), Some(budget));
        meter.stop();
        assert_eq!(meter.over(), None);
    }

    #[test]
    fn waiting_ends_at_the_clock_s_limit() {
        let meter = Meter::default();
        let (budget, clock) = (Duration::from_secs(600), Duration::from_millis(20));
        meter.start(budget, clock);
        std::thread::sleep(clock);
        assert_eq!(meter.over(), Some(clock));
    }

    #[test]
    fn the_clock_s_limit_is_ten_budgets_up_to_five_seconds() {
        let limit = |ms| clock_limit(Duration::from_millis(ms)).as_millis();
        assert_eq!(limit(200), 2_000);
        assert_eq!(limit(1_000), 5_000);
        assert_eq!(limit(30_000), 30_000);
    }
}
