//! The CPU time a plugin's entry used: what its budget counts. A runner
//! busy with other work, which stops this thread for a while, makes the
//! wall clock run on but not this clock, so a plugin is never blamed
//! for time it did not run.
//!
//! The same code is in `h7-lua` (`src/cpu.rs`): keep the two in step.

use std::time::{Duration, Instant};

/// The CPU time the calling thread has used so far, user and kernel;
/// `None` where the system cannot say.
pub(crate) fn thread_time() -> Option<Duration> {
    imp::thread_time()
}

/// A budget of CPU time on the thread that made it. A thread's CPU time
/// never runs faster than the wall clock, so until `budget` of wall time
/// has passed the budget cannot be spent, and only the wall clock is
/// read (cheap, as the interrupt runs often). Past that, the CPU time is
/// read: what is left of the budget becomes the next wall-clock wait.
/// Where the CPU time cannot be read, it is a plain wall-clock deadline.
#[derive(Debug, Clone, Copy)]
pub(crate) struct CpuBudget {
    budget: Duration,
    /// The thread's CPU time when it started.
    start: Option<Duration>,
    /// No check of the CPU time before this.
    next: Instant,
}

impl CpuBudget {
    /// A budget of `budget`, from now, on this thread.
    pub fn start(budget: Duration) -> CpuBudget {
        CpuBudget {
            budget,
            start: thread_time(),
            next: Instant::now() + budget,
        }
    }

    /// True once this thread used `budget` of CPU time since the start.
    pub fn spent(&mut self) -> bool {
        let now = Instant::now();
        if now < self.next {
            return false;
        }
        let (Some(start), Some(cpu)) = (self.start, thread_time()) else {
            return true;
        };
        match self.budget.checked_sub(cpu.saturating_sub(start)) {
            Some(left) if !left.is_zero() => {
                self.next = now + left;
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

    #[test]
    fn running_spends_it() {
        let mut budget = CpuBudget::start(Duration::from_millis(50));
        assert!(!budget.spent());
        spin(Duration::from_millis(80));
        assert!(budget.spent());
        assert!(budget.spent(), "it stays spent");
    }
}
