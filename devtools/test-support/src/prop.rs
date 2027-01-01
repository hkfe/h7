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

/// The seed layer 1 uses when `PROPTEST_RNG_SEED` is not set.
pub const DEFAULT_SEED: u64 = 7;

/// A proptest config for a layer-1 test: [`crate::cases`]`(default)` cases
/// and no failure persistence (no `proptest-regressions` files in the tree).
///
/// The seed follows [`seed_for`]: fixed in layer 1, so a PR run is the same
/// on every machine, and random once `PROPTEST_CASES` raises the count, so
/// each nightly run explores new inputs. `PROPTEST_RNG_SEED` always wins.
pub fn config(default: u32) -> Config {
    let base = Config::default();
    let cases_value = std::env::var(crate::CASES_ENV).ok();
    Config {
        cases: crate::cases_from(cases_value.as_deref(), default),
        rng_seed: seed_for(base.rng_seed, cases_value.as_deref()),
        failure_persistence: None,
        ..base
    }
}

/// The seed to run with, given proptest's own choice (`base`, which is
/// `Fixed` when `PROPTEST_RNG_SEED` is set) and the `PROPTEST_CASES` value.
///
/// A named seed is kept. Otherwise the seed is [`DEFAULT_SEED`] unless
/// `PROPTEST_CASES` holds a positive count (the nightly job), which keeps
/// the random seed. A failing nightly case prints its minimal input; set
/// `PROPTEST_RNG_SEED` to replay a whole run.
pub fn seed_for(base: RngSeed, cases_value: Option<&str>) -> RngSeed {
    let raised = crate::cases_from(cases_value, 0) > 0;
    match base {
        RngSeed::Random if !raised => RngSeed::Fixed(DEFAULT_SEED),
        seed => seed,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_is_layer_one_shaped() {
        let config = config(32);
        assert_eq!(config.cases, crate::cases(32));
        assert!(config.failure_persistence.is_none());
    }

    #[test]
    fn seed_is_fixed_in_layer_one_random_when_raised_and_named_seeds_win() {
        let fixed = RngSeed::Fixed(DEFAULT_SEED);
        let named = RngSeed::Fixed(99);
        let table: &[(RngSeed, Option<&str>, RngSeed)] = &[
            (RngSeed::Random, None, fixed),
            (RngSeed::Random, Some("0"), fixed),
            (RngSeed::Random, Some("lots"), fixed),
            (RngSeed::Random, Some("20000"), RngSeed::Random),
            (named, None, named),
            (named, Some("20000"), named),
        ];
        for (base, cases_value, want) in table {
            assert_eq!(
                seed_for(*base, *cases_value),
                *want,
                "base {base:?}, PROPTEST_CASES={cases_value:?}"
            );
        }
    }
}
