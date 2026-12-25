//! A tiny seeded generator (SplitMix64) and the seed every chaos test prints.

use std::time::{SystemTime, UNIX_EPOCH};

/// The environment variable that replays one chaos run.
pub const SEED_VAR: &str = "H7_CHAOS_SEED";

/// SplitMix64 (Steele, Lea, Flood 2014): one `u64` of state, full period,
/// good enough statistics for fault draws. The same seed always gives the
/// same sequence on every platform.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Rng {
        Rng(seed)
    }

    pub fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    /// A value in `0..n` (0 when `n` is 0). Multiply-shift: the bias is
    /// below `n / 2^64`, far under what any chaos test can see.
    pub fn below(&mut self, n: u64) -> u64 {
        let wide = u128::from(self.next_u64()) * u128::from(n);
        // The high half of a u64 * u64 product always fits a u64.
        u64::try_from(wide >> 64).unwrap_or(0)
    }

    /// A value in `lo..=hi` (`lo` when `hi <= lo`). Always draws one
    /// value, so the sequence never depends on the bounds.
    pub fn range(&mut self, lo: u64, hi: u64) -> u64 {
        if hi <= lo {
            self.next_u64();
            return lo;
        }
        match (hi - lo).checked_add(1) {
            Some(span) => lo + self.below(span),
            None => self.next_u64(), // lo == 0, hi == u64::MAX
        }
    }

    /// A uniform float in `[0, 1)` from the top 53 bits.
    pub fn unit(&mut self) -> f64 {
        const SCALE: f64 = 1.0 / (1u64 << 53) as f64;
        (self.next_u64() >> 11) as f64 * SCALE
    }

    /// True with probability `p` (clamped to `[0, 1]`). Always draws one
    /// value, so how many draws a run makes never depends on `p`.
    pub fn chance(&mut self, p: f64) -> bool {
        let u = self.unit();
        if p.is_nan() || p <= 0.0 {
            false
        } else {
            p >= 1.0 || u < p
        }
    }

    /// An independent child generator (one per connection), so adding a
    /// connection does not shift the draws of the others.
    pub fn fork(&mut self) -> Rng {
        Rng::new(self.next_u64())
    }
}

/// Parses `H7_CHAOS_SEED` style text: decimal, or hex with `0x`.
pub fn parse_seed(text: &str) -> Option<u64> {
    let text = text.trim();
    match text.strip_prefix("0x").or_else(|| text.strip_prefix("0X")) {
        Some(hex) => u64::from_str_radix(hex, 16).ok(),
        None => text.parse().ok(),
    }
}

/// The run's seed: `H7_CHAOS_SEED` when set (decimal or `0x` hex), else a
/// fresh one from the clock. Prints `h7-chaos seed=<n>` to stderr, which
/// the test harness shows when the test fails; rerun with
/// `H7_CHAOS_SEED=<n>` to replay it.
pub fn seed_from_env() -> u64 {
    let from_env = std::env::var(SEED_VAR).ok().and_then(|v| parse_seed(&v));
    let seed = from_env.unwrap_or_else(fresh_seed);
    eprintln!("h7-chaos seed={seed}");
    seed
}

fn fresh_seed() -> u64 {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or_default();
    // Mix the clock with the process id and a stack address so two tests
    // started in the same nanosecond still get different seeds.
    let local = 0u8;
    let addr = std::ptr::addr_of!(local) as usize as u64;
    let mixed =
        (nanos as u64) ^ ((nanos >> 64) as u64) ^ (u64::from(std::process::id()) << 32) ^ addr;
    Rng::new(mixed).next_u64()
}
