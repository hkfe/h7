//! The clock that drives firing. The server runs on [`SystemClock`]; tests
//! and the plugin test harness run on [`FakeClock`], which moves only when
//! told to, so a job's firing is exact and fast to test.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::watch;

/// A wait that ends at some time, or when a run ends.
pub type Wait = Pin<Box<dyn Future<Output = ()> + Send + 'static>>;

pub trait Clock: Send + Sync + 'static {
    /// Ms since the epoch.
    fn now_ms(&self) -> u64;
    /// Ends at `at_ms` or later; at once when that has passed.
    fn sleep_until(&self, at_ms: u64) -> Wait;
}

/// The wall clock, and tokio's timer.
pub struct SystemClock;

impl Clock for SystemClock {
    fn now_ms(&self) -> u64 {
        h7_services_host::now_ms()
    }

    fn sleep_until(&self, at_ms: u64) -> Wait {
        let wait = at_ms.saturating_sub(self.now_ms());
        Box::pin(tokio::time::sleep(Duration::from_millis(wait)))
    }
}

/// A clock that moves only by [`FakeClock::advance`] and [`FakeClock::set`].
/// Every sleeper whose time has come wakes when it moves.
pub struct FakeClock {
    now: watch::Sender<u64>,
}

impl FakeClock {
    pub fn new(start_ms: u64) -> Arc<FakeClock> {
        Arc::new(FakeClock {
            now: watch::Sender::new(start_ms),
        })
    }

    /// Moves the clock on by `ms`.
    pub fn advance(&self, ms: u64) {
        self.now.send_modify(|now| *now = now.saturating_add(ms));
    }

    /// Moves the clock to `at_ms`. It never goes back.
    pub fn set(&self, at_ms: u64) {
        self.now.send_modify(|now| *now = (*now).max(at_ms));
    }
}

impl Clock for FakeClock {
    fn now_ms(&self) -> u64 {
        *self.now.borrow()
    }

    fn sleep_until(&self, at_ms: u64) -> Wait {
        let mut rx = self.now.subscribe();
        Box::pin(async move {
            // The sender lives as long as the clock, and the clock as long
            // as the service that sleeps on it.
            let _ = rx.wait_for(|now| *now >= at_ms).await;
        })
    }
}
