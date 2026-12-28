//! Percentiles over raw samples (nanoseconds). Sorting a `Vec<u64>` is
//! enough for the spike: a million samples is 8 MB.

use std::time::Duration;

/// p50, p99 and mean of a set of samples, in nanoseconds.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Summary {
    pub p50: u64,
    pub p99: u64,
    pub mean: f64,
    pub n: usize,
}

/// The nearest-rank `p`th percentile of `sorted` (ascending).
pub fn percentile(sorted: &[u64], p: f64) -> anyhow::Result<u64> {
    anyhow::ensure!(!sorted.is_empty(), "no samples");
    anyhow::ensure!(p > 0.0 && p <= 100.0, "percentile {p} out of range");
    let rank = (p / 100.0 * sorted.len() as f64).ceil() as usize;
    Ok(sorted[rank.clamp(1, sorted.len()) - 1])
}

pub fn summarize(mut samples: Vec<u64>) -> anyhow::Result<Summary> {
    samples.sort_unstable();
    let p50 = percentile(&samples, 50.0)?;
    let p99 = percentile(&samples, 99.0)?;
    let sum: u128 = samples.iter().map(|&s| u128::from(s)).sum();
    Ok(Summary {
        p50,
        p99,
        mean: sum as f64 / samples.len() as f64,
        n: samples.len(),
    })
}

/// A duration as whole nanoseconds, saturating.
pub fn nanos(d: Duration) -> u64 {
    u64::try_from(d.as_nanos()).unwrap_or(u64::MAX)
}

pub fn ms(ns: u64) -> f64 {
    ns as f64 / 1e6
}

pub fn us(ns: u64) -> f64 {
    ns as f64 / 1e3
}

/// The median of a few samples (startup runs).
pub fn median(mut samples: Vec<u64>) -> anyhow::Result<u64> {
    samples.sort_unstable();
    percentile(&samples, 50.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn percentiles_of_one_to_a_hundred() {
        let v: Vec<u64> = (1..=100).collect();
        assert_eq!(percentile(&v, 50.0).unwrap(), 50);
        assert_eq!(percentile(&v, 99.0).unwrap(), 99);
        assert_eq!(percentile(&v, 100.0).unwrap(), 100);
    }

    #[test]
    fn summary_sorts_first() {
        let v: Vec<u64> = (1..=100).rev().collect();
        let s = summarize(v).unwrap();
        assert_eq!((s.p50, s.p99, s.n), (50, 99, 100));
        assert!((s.mean - 50.5).abs() < 1e-9);
    }

    #[test]
    fn one_sample_is_every_percentile() {
        assert_eq!(percentile(&[7], 50.0).unwrap(), 7);
        assert_eq!(percentile(&[7], 99.0).unwrap(), 7);
    }

    #[test]
    fn empty_is_an_error_not_a_panic() {
        assert!(percentile(&[], 50.0).is_err());
        assert!(summarize(Vec::new()).is_err());
        assert!(median(Vec::new()).is_err());
    }

    #[test]
    fn units() {
        assert_eq!(ms(1_500_000), 1.5);
        assert_eq!(us(1_500), 1.5);
        assert_eq!(nanos(Duration::from_micros(3)), 3_000);
    }
}
