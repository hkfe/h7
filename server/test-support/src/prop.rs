//! Proptest configuration for layer-1 property tests (feature `proptest`).
//!
//! ```ignore
//! proptest! {
//!     #![proptest_config(h7_test_support::prop::config(32))]
//!     #[test]
//!     fn round_trips(x in any::<u32>()) { /* ... */ }
//! }
//! ```

use proptest::test_runner::{Config, RngSeed};

/// The seed used when `PROPTEST_RNG_SEED` is not set.
pub const DEFAULT_SEED: u64 = 7;

/// A proptest config for a layer-1 test: [`crate::cases`]`(default)` cases,
/// no failure persistence (no `proptest-regressions` files in the tree),
/// and a fixed seed so a run is the same on every machine. Set
/// `PROPTEST_RNG_SEED` to explore other seeds, `PROPTEST_CASES` for more
/// cases.
pub fn config(default: u32) -> Config {
    let base = Config::default();
    let rng_seed = match base.rng_seed {
        RngSeed::Random => RngSeed::Fixed(DEFAULT_SEED),
        seed => seed,
    };
    Config {
        cases: crate::cases(default),
        rng_seed,
        failure_persistence: None,
        ..base
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_runs_the_layer_one_case_count() {
        assert_eq!(config(32).cases, crate::cases(32));
    }

    #[test]
    fn config_persists_no_failures() {
        assert!(config(32).failure_persistence.is_none());
    }

    #[test]
    fn config_seed_is_fixed_unless_one_is_named() {
        let named = std::env::var("PROPTEST_RNG_SEED").is_ok();
        let fixed = matches!(config(32).rng_seed, RngSeed::Fixed(DEFAULT_SEED));
        assert!(named || fixed, "seed: {:?}", config(32).rng_seed);
    }
}
