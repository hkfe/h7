//! The CPU time a plugin's entry used: what its budget counts. A runner
//! busy with other work, which stops this thread for a while, makes the
//! wall clock run on but not this clock, so a plugin is not blamed for
//! time it did not run. Only a wall-clock ceiling far past the budget
//! ([`ceiling`]) stops an entry that is blocked off the CPU.
//!
//! The same code is in `h7-lua` (`src/cpu.rs`): keep the two in step.

use std::time::{Duration, Instant};

/// The CPU time the calling thread has used so far, user and kernel;
/// `None` where the system cannot say.
pub(crate) fn thread_time() -> Option<Duration> {
    imp::thread_time()
}

/// The wall time an entry with `budget` may take, whatever CPU time it
/// used: `budget` x 10, at least 2 s. Far past anything a busy
/// machine adds, so it does not flake, but an entry blocked off the CPU
/// (a slow disk, a held lock, a host call that waits) is still stopped.
pub(crate) fn ceiling(budget: Duration) -> Duration {
    budget.saturating_mul(10).max(Duration::from_secs(2))
}

/// A budget of CPU time on the thread that made it, with a wall-clock
/// [`ceiling`] as a backstop. A thread's CPU time never runs faster than
/// the wall clock, so until `budget` of wall time has passed the budget
/// cannot be spent, and only the wall clock is read (cheap, as the
/// interrupt runs often). Past that, the CPU time is read: what is left
/// of the budget becomes the next wall-clock wait. Where the CPU time
/// cannot be read, it is a plain wall-clock deadline.
///
/// Windows counts thread CPU time in ticks of about 15.6 ms, so there a
/// budget can run up to one tick over (a 5 ms budget takes about 16 ms).
#[derive(Debug, Clone, Copy)]
pub(crate) struct CpuBudget {
    budget: Duration,
    /// The thread's CPU time when it started.
    start: Option<Duration>,
    /// No check of the CPU time before this.
    next: Instant,
    /// Spent at this wall time, whatever CPU time was used.
    ceiling: Instant,
}

impl CpuBudget {
    /// A budget of `budget`, from now, on this thread.
    pub fn start(budget: Duration) -> CpuBudget {
        CpuBudget::with_ceiling(budget, ceiling(budget))
    }

    /// A budget of `budget` that is spent after `wall` on the wall clock
    /// at the latest.
    fn with_ceiling(budget: Duration, wall: Duration) -> CpuBudget {
        let now = Instant::now();
        let ceiling = now + wall;
        CpuBudget {
            budget,
            start: thread_time(),
            next: (now + budget).min(ceiling),
            ceiling,
        }
    }

    /// True once this thread used `budget` of CPU time since the start,
    /// or the wall clock reached the ceiling.
    pub fn spent(&mut self) -> bool {
        let now = Instant::now();
        if now < self.next {
            return false;
        }
        if now >= self.ceiling {
            return true;
        }
        let (Some(start), Some(cpu)) = (self.start, thread_time()) else {
            return true;
        };
        match self.budget.checked_sub(cpu.saturating_sub(start)) {
            Some(left) if !left.is_zero() => {
                self.next = (now + left).min(self.ceiling);
                false
            }
            _ => true,
        }
    }
}

#[cfg(unix)]
mod imp {
    use std::time::Duration;

    pub fn thread_time() -> Option<Duration> {
        let mut now = libc::timespec {
            tv_sec: 0,
            tv_nsec: 0,
        };
        // SAFETY: clock_gettime only writes the timespec it is given.
        let read = unsafe { libc::clock_gettime(libc::CLOCK_THREAD_CPUTIME_ID, &mut now) };
        let secs = u64::try_from(now.tv_sec).ok()?;
        let nanos = u32::try_from(now.tv_nsec).ok()?;
        (read == 0).then(|| Duration::new(secs, nanos))
    }
}

#[cfg(windows)]
mod imp {
    use std::time::Duration;

    use windows_sys::Win32::Foundation::FILETIME;
    use windows_sys::Win32::System::Threading::{GetCurrentThread, GetThreadTimes};

    pub fn thread_time() -> Option<Duration> {
        let zero = FILETIME {
            dwLowDateTime: 0,
            dwHighDateTime: 0,
        };
        let (mut created, mut exited, mut kernel, mut user) = (zero, zero, zero, zero);
        // SAFETY: the current thread's pseudo handle needs no closing, and
        // the call only writes the four times it is given.
        let read = unsafe {
            GetThreadTimes(
                GetCurrentThread(),
                &mut created,
                &mut exited,
                &mut kernel,
                &mut user,
            )
        };
        // In 100 ns units.
        let units = |t: FILETIME| (u64::from(t.dwHighDateTime) << 32) | u64::from(t.dwLowDateTime);
        let total = units(kernel).checked_add(units(user))?;
        (read != 0).then(|| Duration::from_nanos(total.saturating_mul(100)))
    }
}

#[cfg(not(any(unix, windows)))]
mod imp {
    use std::time::Duration;

    pub fn thread_time() -> Option<Duration> {
        None
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn spin(cpu: Duration) {
        let start = thread_time().unwrap();
        while thread_time().unwrap() - start < cpu {
            std::hint::spin_loop();
        }
    }

    #[test]
    fn this_threads_cpu_time_can_be_read() {
        assert!(thread_time().is_some());
    }

    // Time the thread does not run (asleep here, or stopped by a busy
    // runner) is not spent.
    #[test]
    fn time_off_the_cpu_is_not_spent() {
        let mut budget = CpuBudget::start(Duration::from_millis(50));
        std::thread::sleep(Duration::from_millis(200));
        assert!(!budget.spent());
        std::thread::sleep(Duration::from_millis(200));
        assert!(!budget.spent());
    }

    // A thread blocked off the CPU for good (a slow disk, a held lock)
    // still has its entry stopped, at the wall-clock ceiling.
    #[test]
    fn a_blocked_thread_is_stopped_at_the_ceiling() {
        let mut budget =
            CpuBudget::with_ceiling(Duration::from_millis(50), Duration::from_millis(300));
        std::thread::sleep(Duration::from_millis(100));
        assert!(!budget.spent());
        std::thread::sleep(Duration::from_millis(250));
        assert!(budget.spent());
        assert!(budget.spent(), "it stays spent");
    }

    #[test]
    fn the_ceiling_is_ten_budgets_and_at_least_two_seconds() {
        assert_eq!(ceiling(Duration::ZERO), Duration::from_secs(2));
        assert_eq!(ceiling(Duration::from_millis(50)), Duration::from_secs(2));
        assert_eq!(ceiling(Duration::from_millis(500)), Duration::from_secs(5));
        assert_eq!(ceiling(Duration::from_secs(2)), Duration::from_secs(20));
    }

    #[test]
    fn running_spends_it() {
        let mut budget = CpuBudget::start(Duration::from_millis(50));
        assert!(!budget.spent());
        spin(Duration::from_millis(80));
        assert!(budget.spent());
        assert!(budget.spent(), "it stays spent");
    }
}
