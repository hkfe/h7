//! Lock-hold timing: a mutex that, while someone taps `--kind lock`, says
//! how long each caller waited for it and how long it held it, per call
//! site. `h7 debug stats` sums a recording of these up, so a lock held
//! longer than it needs shows up by its file and line.
//!
//! When nobody taps locks it is a plain mutex: no clock is read.

use std::ops::{Deref, DerefMut};
use std::panic::Location;
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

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
}

/// Where a [`Held`] goes: the tap, or a test's list.
type Sink = fn(Held);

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
        self.lock_into(Location::caller(), sink)
    }

    /// Takes the lock, timing it into `sink` if there is one.
    fn lock_into(&self, site: &'static Location<'static>, sink: Option<Sink>) -> Timed<'_, T> {
        let asked = sink.map(|_| Instant::now());
        let guard = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        let timing = match (sink, asked) {
            (Some(sink), Some(asked)) => {
                let got = Instant::now();
                Some(Timing {
                    lock: self.name,
                    site,
                    wait: got.duration_since(asked),
                    got,
                    sink,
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
        // never runs under the lock.
        let timing = self.timing.take().map(|t| (t.got.elapsed(), t));
        drop(self.guard.take());
        if let Some((hold, t)) = timing {
            (t.sink)(Held {
                lock: t.lock,
                site: t.site,
                wait: t.wait,
                hold,
            });
        }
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
    use std::sync::mpsc;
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

    #[test]
    fn the_wrapper_records_wait_and_hold() {
        let _one = ONE.lock().unwrap_or_else(|p| p.into_inner());
        let mutex = Arc::new(TimedMutex::new("test.wait", 0u32));
        let (taken, wait_for_it) = mpsc::channel();
        let holder_line = line!() + 4;
        let holder = {
            let mutex = Arc::clone(&mutex);
            thread::spawn(move || {
                let mut guard = mutex.lock_into(Location::caller(), Some(keep));
                *guard += 1;
                taken.send(()).unwrap();
                thread::sleep(Duration::from_millis(60));
            })
        };
        wait_for_it.recv().unwrap();
        // Only what happens inside the calls is asserted, not how threads
        // are scheduled: the wait lies within the lock call, the hold
        // within the guard's life.
        let asked = Instant::now();
        let guard = mutex.lock_into(Location::caller(), Some(keep));
        let got = Instant::now();
        assert_eq!(*guard, 1);
        drop(guard);
        let let_go = Instant::now();
        holder.join().unwrap();

        let held = seen("test.wait");
        assert_eq!(held.len(), 2, "{held:?}");
        let (first, second): (Vec<_>, Vec<_>) =
            held.iter().partition(|h| h.site.line() == holder_line);
        let (first, second) = (first[0], second[0]);
        // The holder slept 60 ms with the lock held.
        assert!(first.hold >= Duration::from_millis(60), "{first:?}");
        assert!(second.wait <= got - asked, "{second:?}");
        assert!(second.hold <= let_go - got, "{second:?}");
    }

    #[track_caller]
    fn through_a_helper(mutex: &TimedMutex<u32>) -> Timed<'_, u32> {
        mutex.lock_into(Location::caller(), Some(keep))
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

    #[test]
    fn untimed_it_records_nothing() {
        let _one = ONE.lock().unwrap_or_else(|p| p.into_inner());
        let mutex = TimedMutex::new("test.off", 0u32);
        *mutex.lock_into(Location::caller(), None) += 1;
        assert_eq!(*mutex.lock_into(Location::caller(), None), 1);
        assert!(seen("test.off").is_empty());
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
