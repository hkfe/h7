//! Lock-hold timing: a mutex that, while someone taps `--kind lock`, says
//! how long each caller waited for it and how long it held it, per call
//! site. `h7 debug stats` sums a recording of these up, so a lock held
//! longer than it needs shows up by its file and line.
//!
//! When nobody taps locks it is a plain mutex: no clock is read.

use std::cell::{Cell, RefCell};
use std::ops::{Deref, DerefMut};
use std::panic::Location;
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

thread_local! {
    /// Timed guards this thread holds.
    static HELD: Cell<usize> = const { Cell::new(0) };
    /// Holds let go under another timed guard: told when the outermost is
    /// let go, so telling them never counts toward an outer hold.
    static LATER: RefCell<Vec<(Sink, Held)>> = const { RefCell::new(Vec::new()) };
}

/// One time a lock was taken and let go.
#[derive(Debug, Clone, PartialEq)]
pub struct Held {
    /// Which lock (`hub.state`).
    pub lock: &'static str,
    /// Where it was taken.
    pub site: &'static Location<'static>,
    /// From asking for the lock to getting it.
    pub wait: Duration,
    /// From getting the lock to letting it go.
    pub hold: Duration,
    /// When it was let go, in Unix microseconds: a hold told later, once
    /// an outer one is let go, still keeps its own time.
    pub at_us: u64,
    /// When it was let go, from [`crate::tap::next_seq`]: orders it
    /// against a tapper's start, whatever the wall clock does.
    pub seq: u64,
}

/// Where a [`Held`] goes: the tap, or a test's list.
type Sink = fn(Held);

/// What tells the time: the real clocks ([`Clock::REAL`]), or a test's.
#[derive(Clone, Copy)]
pub(crate) struct Clock {
    /// For waits and holds.
    pub now: fn() -> Instant,
    /// When a hold is let go, in Unix microseconds.
    pub unix_us: fn() -> u64,
}

impl Clock {
    pub const REAL: Clock = Clock {
        now: Instant::now,
        unix_us: crate::tap::now_us,
    };
}

/// A mutex whose waits and holds the tap can see.
pub struct TimedMutex<T> {
    name: &'static str,
    inner: Mutex<T>,
}

impl<T> TimedMutex<T> {
    pub fn new(name: &'static str, value: T) -> TimedMutex<T> {
        TimedMutex {
            name,
            inner: Mutex::new(value),
        }
    }

    /// Takes the lock (a poisoned one too: what it guards is still used).
    /// The call site is the caller's, through any `#[track_caller]`
    /// helper in between.
    #[track_caller]
    pub fn lock(&self) -> Timed<'_, T> {
        let sink = crate::tap::locks_tapped().then_some(crate::tap::lock_held as Sink);
        self.lock_into(Location::caller(), sink, Clock::REAL)
    }

    /// Takes the lock, timing it by `clock` into `sink` if there is one.
    pub(crate) fn lock_into(
        &self,
        site: &'static Location<'static>,
        sink: Option<Sink>,
        clock: Clock,
    ) -> Timed<'_, T> {
        let asked = sink.map(|_| (clock.now)());
        let guard = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        let timing = match (sink, asked) {
            (Some(sink), Some(asked)) => {
                let got = (clock.now)();
                HELD.with(|held| held.set(held.get() + 1));
                Some(Timing {
                    lock: self.name,
                    site,
                    wait: got.saturating_duration_since(asked),
                    got,
                    sink,
                    clock,
                })
            }
            _ => None,
        };
        Timed {
            guard: Some(guard),
            timing,
        }
    }
}

struct Timing {
    lock: &'static str,
    site: &'static Location<'static>,
    wait: Duration,
    got: Instant,
    sink: Sink,
    clock: Clock,
}

/// A held [`TimedMutex`]: says how long it was held when dropped.
pub struct Timed<'a, T> {
    /// Always `Some` until dropped: taken there to let go before timing.
    guard: Option<MutexGuard<'a, T>>,
    timing: Option<Timing>,
}

impl<T> Deref for Timed<'_, T> {
    type Target = T;

    fn deref(&self) -> &T {
        self.guard.as_deref().unwrap_or_else(|| unreachable!())
    }
}

impl<T> DerefMut for Timed<'_, T> {
    fn deref_mut(&mut self) -> &mut T {
        self.guard.as_deref_mut().unwrap_or_else(|| unreachable!())
    }
}

impl<T> Drop for Timed<'_, T> {
    fn drop(&mut self) {
        // The hold ends here, before letting go; then let go, so the sink
        // never runs under the lock, nor under any other timed lock this
        // thread holds: those wait for the outermost to be let go.
        let timing = (self.timing.take()).map(|t| {
            let hold = (t.clock.now)().saturating_duration_since(t.got);
            (hold, (t.clock.unix_us)(), crate::tap::next_seq(), t)
        });
        drop(self.guard.take());
        let Some((hold, at_us, seq, t)) = timing else {
            return;
        };
        let held = Held {
            lock: t.lock,
            site: t.site,
            wait: t.wait,
            hold,
            at_us,
            seq,
        };
        let still = HELD.with(|n| {
            n.set(n.get().saturating_sub(1));
            n.get()
        });
        if still > 0 {
            LATER.with(|later| later.borrow_mut().push((t.sink, held)));
            return;
        }
        let later = LATER.with(|later| std::mem::take(&mut *later.borrow_mut()));
        for (sink, earlier) in later {
            sink(earlier);
        }
        (t.sink)(held);
    }
}

/// `file:line` of a call site, with `/` on every platform.
pub fn site_name(site: &Location<'_>) -> String {
    format!("{}:{}", site.file().replace('\\', "/"), site.line())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::{OnceLock, mpsc};
    use std::thread;

    static SEEN: Mutex<Vec<Held>> = Mutex::new(Vec::new());
    /// The tests share [`SEEN`]: one at a time.
    static ONE: Mutex<()> = Mutex::new(());

    fn keep(held: Held) {
        SEEN.lock().unwrap().push(held);
    }

    fn seen(lock: &str) -> Vec<Held> {
        let all = SEEN.lock().unwrap();
        all.iter().filter(|h| h.lock == lock).cloned().collect()
    }

    /// A test clock: it moves only when a test moves it, and counts how
    /// often it was read.
    static NOW_US: AtomicU64 = AtomicU64::new(0);
    static READS: AtomicU64 = AtomicU64::new(0);
    static START: OnceLock<Instant> = OnceLock::new();

    /// Reads the time first, then counts the read: a holder that sees
    /// the count go up moves the clock only after this read.
    fn test_now() -> Instant {
        let now =
            *START.get_or_init(Instant::now) + Duration::from_micros(NOW_US.load(Ordering::SeqCst));
        READS.fetch_add(1, Ordering::SeqCst);
        now
    }

    /// Unix time that only goes forward, a microsecond a read, whatever
    /// the wall clock does.
    fn test_unix_us() -> u64 {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        NEXT.fetch_add(1, Ordering::SeqCst)
    }

    /// The test clocks.
    const TEST: Clock = Clock {
        now: test_now,
        unix_us: test_unix_us,
    };

    /// The real clock for waits and holds, the test one for Unix time.
    const STEADY: Clock = Clock {
        now: Instant::now,
        unix_us: test_unix_us,
    };

    #[test]
    fn the_wrapper_records_wait_and_hold() {
        let _one = ONE.lock().unwrap_or_else(|p| p.into_inner());
        NOW_US.store(0, Ordering::SeqCst);
        READS.store(0, Ordering::SeqCst);
        let mutex = Arc::new(TimedMutex::new("test.wait", 0u32));
        let (taken, wait_for_it) = mpsc::channel();
        let holder_line = line!() + 4;
        let holder = {
            let mutex = Arc::clone(&mutex);
            thread::spawn(move || {
                let mut guard = mutex.lock_into(Location::caller(), Some(keep), TEST);
                *guard += 1;
                taken.send(()).unwrap();
                // The clock's third read is the other caller asking: from
                // then it waits on this hold, which lasts 60 ms more.
                while READS.load(Ordering::SeqCst) < 3 {
                    thread::yield_now();
                }
                NOW_US.fetch_add(60_000, Ordering::SeqCst);
            })
        };
        wait_for_it.recv().unwrap();
        let guard = mutex.lock_into(Location::caller(), Some(keep), TEST);
        assert_eq!(*guard, 1);
        NOW_US.fetch_add(5_000, Ordering::SeqCst);
        drop(guard);
        holder.join().unwrap();

        let held = seen("test.wait");
        assert_eq!(held.len(), 2, "{held:?}");
        let (first, second): (Vec<_>, Vec<_>) =
            held.iter().partition(|h| h.site.line() == holder_line);
        let (first, second) = (first[0], second[0]);
        assert_eq!(first.wait, Duration::ZERO, "{first:?}");
        assert_eq!(first.hold, Duration::from_millis(60), "{first:?}");
        assert_eq!(second.wait, Duration::from_millis(60), "{second:?}");
        assert_eq!(second.hold, Duration::from_millis(5), "{second:?}");
    }

    #[track_caller]
    fn through_a_helper(mutex: &TimedMutex<u32>) -> Timed<'_, u32> {
        mutex.lock_into(Location::caller(), Some(keep), STEADY)
    }

    #[test]
    fn the_site_is_the_callers_through_a_track_caller_helper() {
        let _one = ONE.lock().unwrap_or_else(|p| p.into_inner());
        let mutex = TimedMutex::new("test.site", 0u32);
        let line = line!() + 1;
        drop(through_a_helper(&mutex));
        let held = seen("test.site");
        assert_eq!(held.len(), 1);
        assert_eq!(held[0].site.line(), line);
        assert!(site_name(held[0].site).ends_with(&format!("lock_timing.rs:{line}")));
    }

    /// The holds of `lock` told so far.
    fn told(lock: &str) -> usize {
        seen(lock).len()
    }

    #[test]
    fn an_inner_hold_is_told_only_once_the_outer_is_let_go() {
        let _one = ONE.lock().unwrap_or_else(|p| p.into_inner());
        let outer = TimedMutex::new("test.outer", ());
        let inner = TimedMutex::new("test.inner", ());
        let held = outer.lock_into(Location::caller(), Some(keep), STEADY);
        drop(inner.lock_into(Location::caller(), Some(keep), STEADY));
        // Telling it now would count toward the outer hold.
        assert_eq!(told("test.inner"), 0);
        drop(held);
        assert_eq!((told("test.inner"), told("test.outer")), (1, 1));
        // Told late, the inner hold still keeps the time it was let go.
        let (inner_at, outer_at) = (seen("test.inner")[0].at_us, seen("test.outer")[0].at_us);
        assert!(inner_at < outer_at, "{inner_at} {outer_at}");
        // Nothing is left waiting: the next hold is told at once.
        drop(inner.lock_into(Location::caller(), Some(keep), STEADY));
        assert_eq!(told("test.inner"), 2);
    }

    #[test]
    fn untimed_it_records_nothing() {
        let _one = ONE.lock().unwrap_or_else(|p| p.into_inner());
        READS.store(0, Ordering::SeqCst);
        let mutex = TimedMutex::new("test.off", 0u32);
        *mutex.lock_into(Location::caller(), None, TEST) += 1;
        assert_eq!(*mutex.lock_into(Location::caller(), None, TEST), 1);
        assert!(seen("test.off").is_empty());
        // Untimed, a lock does not even read the clock.
        assert_eq!(READS.load(Ordering::SeqCst), 0);
        // `lock` itself, tapped and not: see `tap`'s tests.
    }

    #[test]
    fn a_poisoned_lock_is_still_taken() {
        let mutex = Arc::new(TimedMutex::new("test.poison", 5u32));
        let poisoner = Arc::clone(&mutex);
        let _ = thread::spawn(move || {
            let _guard = poisoner.lock();
            panic!("poison it");
        })
        .join();
        assert_eq!(*mutex.lock(), 5);
    }
}
