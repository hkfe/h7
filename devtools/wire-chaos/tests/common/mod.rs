#![allow(dead_code, clippy::unwrap_used, clippy::expect_used)]

use bytes::Bytes;
use h7_kernel::{Address, Envelope, Kind, MsgId};

/// Envelope number `n`: a fixed id (`n + 1`, never nil) so runs compare.
pub fn env(n: u64) -> Envelope {
    let a: Address = "h7://o/a/thread/1".parse().unwrap();
    let b: Address = "h7://o/b/thread/1".parse().unwrap();
    let mut e = Envelope::new(Kind::Event, a, b, Bytes::from(n.to_be_bytes().to_vec()));
    e.id = MsgId::from_u128(u128::from(n) + 1);
    e
}

/// The number `env` put in an envelope.
pub fn num(e: &Envelope) -> u64 {
    u64::from_be_bytes(e.payload.as_ref().try_into().unwrap())
}

/// `|count - n p| <= 3 sigma` for a binomial(n, p).
pub fn within_3_sigma(count: u64, n: u64, p: f64) -> bool {
    let mean = n as f64 * p;
    let sigma = (n as f64 * p * (1.0 - p)).sqrt();
    (count as f64 - mean).abs() <= 3.0 * sigma
}
