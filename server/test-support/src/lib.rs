//! Dev-only helpers for H7 0.6 tests (layer 1, the PR gate).
//!
//! - [`cases`]: the proptest case count, low in layer 1 and raised by the
//!   nightly job through `PROPTEST_CASES`.
//! - `prop::config` (feature `proptest`): a proptest config with that count
//!   and a fixed seed.
//! - `clock` (feature `tokio`): drive tokio's paused clock instead of
//!   sleeping.
//! - [`temp`]: temp folders and a throwaway `H7_HOME`.
//!
//! Use it as a dev-dependency only. It holds helpers, never fakes: a fake
//! lives in the crate that owns the boundary, behind its `testing` feature.

#[cfg(any(feature = "tokio", test))]
pub mod clock;
#[cfg(any(feature = "proptest", test))]
pub mod prop;
pub mod temp;

/// The variable that overrides the case count (the nightly job sets 20000).
pub const CASES_ENV: &str = "PROPTEST_CASES";

/// The number of property cases to run: `PROPTEST_CASES` when it holds a
/// positive integer, else `default`.
///
/// Layer-1 tests pass a low default (32 is the convention), so the PR gate
/// stays fast and the nightly job raises every property test at once.
pub fn cases(default: u32) -> u32 {
    cases_from(std::env::var(CASES_ENV).ok().as_deref(), default)
}

/// [`cases`] with the variable's value given: `value` when it parses as a
/// positive `u32` (surrounding spaces ignored), else `default`. Unset, `0`
/// and anything unparsable all fall back to `default`.
pub fn cases_from(value: Option<&str>, default: u32) -> u32 {
    value
        .and_then(|raw| raw.trim().parse::<u32>().ok())
        .filter(|n| *n > 0)
        .unwrap_or(default)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cases_from_uses_a_positive_count_and_otherwise_the_default() {
        let table: &[(Option<&str>, u32)] = &[
            (None, 32),
            (Some("20000"), 20000),
            (Some(" 64 "), 64),
            (Some("1"), 1),
            (Some("0"), 32),
            (Some(""), 32),
            (Some("-5"), 32),
            (Some("lots"), 32),
            (Some("12x"), 32),
            (Some("99999999999"), 32),
        ];
        for (value, want) in table {
            assert_eq!(cases_from(*value, 32), *want, "PROPTEST_CASES={value:?}");
        }
    }

    #[test]
    fn cases_reads_the_environment() {
        let want = cases_from(std::env::var(CASES_ENV).ok().as_deref(), 17);
        assert_eq!(cases(17), want);
    }
}
