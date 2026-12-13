//! A sliding-window rate limiter with several windows at once (3 per 10 s and 30 per hour).
//! Time comes from the caller, so tests need no clock.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

pub struct RateLimiter {
    /// (at most this many, within this long).
    windows: Vec<(usize, Duration)>,
    /// When each allowed call happened, oldest first; none older than the longest window.
    hits: VecDeque<Instant>,
}

impl RateLimiter {
    pub fn new(windows: &[(usize, Duration)]) -> RateLimiter {
        RateLimiter {
            windows: windows.to_vec(),
            hits: VecDeque::new(),
        }
    }

    /// Counts the call and says yes, or says no and counts nothing.
    pub fn allow(&mut self, now: Instant) -> bool {
        let longest = self
            .windows
            .iter()
            .map(|(_, w)| *w)
            .max()
            .unwrap_or_default();
        while self
            .hits
            .front()
            .is_some_and(|at| now.saturating_duration_since(*at) >= longest)
        {
            self.hits.pop_front();
        }
        for (most, window) in &self.windows {
            let recent = self
                .hits
                .iter()
                .filter(|at| now.saturating_duration_since(**at) < *window)
                .count();
            if recent >= *most {
                return false;
            }
        }
        self.hits.push_back(now);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    #[test]
    fn every_window_holds() {
        let start = Instant::now();
        let at = |ms: u64| start + Duration::from_millis(ms);
        // 3 per 10 s and 5 per hour, as h7.os.notify uses (with smaller numbers).
        let mut rate =
            RateLimiter::new(&[(3, Duration::from_secs(10)), (5, Duration::from_secs(3600))]);
        assert!(rate.allow(at(0)) && rate.allow(at(1)) && rate.allow(at(2)));
        assert!(!rate.allow(at(3)), "the fourth within 10 s");
        assert!(!rate.allow(at(9_999)));
        assert!(rate.allow(at(10_000)), "the first left the 10 s window");
        assert!(rate.allow(at(10_001)));
        assert!(
            !rate.allow(at(30_000)),
            "five in the hour: the hourly window refuses"
        );
        assert!(
            rate.allow(at(3_600_000)),
            "the hour has passed for the first"
        );
    }

    #[test]
    fn a_refusal_is_not_counted() {
        let start = Instant::now();
        let mut rate = RateLimiter::new(&[(1, Duration::from_secs(1))]);
        assert!(rate.allow(start));
        for ms in 1..1000 {
            assert!(!rate.allow(start + Duration::from_millis(ms)));
        }
        assert!(rate.allow(start + Duration::from_secs(1)));
    }
}
