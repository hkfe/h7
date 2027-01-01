//! Helpers for tokio's paused clock (feature `tokio`).
//!
//! Layer-1 tests never sleep in real time. Start the test on a paused
//! clock (`#[tokio::test(start_paused = true)]`, or [`paused_runtime`] in a
//! sync test), then move time with [`advance`] and let woken tasks run with
//! [`settle`].

use std::time::Duration;

/// How many times [`settle`] yields.
pub const SETTLE_YIELDS: usize = 64;

/// Moves the paused clock forward by `d`, then yields so the tasks whose
/// timers fired get to run.
///
/// Panics (inside tokio) when the clock is not paused.
pub async fn advance(d: Duration) {
    tokio::time::advance(d).await;
    tokio::task::yield_now().await;
}

/// Yields [`SETTLE_YIELDS`] times so spawned tasks that are ready run, and
/// the tasks they wake or spawn run too. It never moves the clock and
/// never waits in real time; a task waiting on a timer stays parked until
/// [`advance`] moves the clock past it.
pub async fn settle() {
    for _ in 0..SETTLE_YIELDS {
        tokio::task::yield_now().await;
    }
}

/// A current-thread runtime with every driver on and the clock paused,
/// for sync tests (`paused_runtime().block_on(async { ... })`). When every
/// task is idle the paused clock jumps to the next timer, so nothing waits
/// in real time.
///
/// Panics if the runtime cannot be built.
pub fn paused_runtime() -> tokio::runtime::Runtime {
    match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .start_paused(true)
        .build()
    {
        Ok(runtime) => runtime,
        Err(err) => panic!("h7-test-support: cannot build a paused runtime: {err}"),
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};

    use super::*;

    const HOUR: Duration = Duration::from_secs(3600);

    #[tokio::test(start_paused = true)]
    async fn advance_fires_a_timer_without_real_time() {
        let fired = Arc::new(AtomicBool::new(false));
        let flag = fired.clone();
        tokio::spawn(async move {
            tokio::time::sleep(HOUR).await;
            flag.store(true, Ordering::SeqCst);
        });
        settle().await;
        assert!(
            !fired.load(Ordering::SeqCst),
            "fired before the clock moved"
        );
        advance(HOUR).await;
        assert!(fired.load(Ordering::SeqCst), "did not fire after advance");
    }

    #[tokio::test(start_paused = true)]
    async fn settle_runs_tasks_spawned_by_spawned_tasks() {
        let done = Arc::new(AtomicBool::new(false));
        let flag = done.clone();
        tokio::spawn(async move {
            tokio::spawn(async move {
                tokio::task::yield_now().await;
                flag.store(true, Ordering::SeqCst);
            });
        });
        settle().await;
        assert!(done.load(Ordering::SeqCst));
    }

    #[test]
    fn paused_runtime_moves_time_only_when_told() {
        paused_runtime().block_on(async {
            let start = tokio::time::Instant::now();
            settle().await;
            assert_eq!(start.elapsed(), Duration::ZERO);
            advance(HOUR).await;
            assert!(start.elapsed() >= HOUR);
        });
    }
}
