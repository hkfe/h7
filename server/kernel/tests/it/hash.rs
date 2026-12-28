#![allow(clippy::unwrap_used, clippy::expect_used)]

use h7_kernel::{Hash, HashError};

#[test]
fn of_is_blake3() {
    assert_eq!(
        Hash::of(b"").to_string(),
        "af1349b9f5f9a1a6a0404dea36dcc9499bcb25c9adc112b7cc9a93cae41f3262"
    );
    assert_ne!(Hash::of(b"a"), Hash::of(b"b"));
}

#[test]
fn zero() {
    assert!(Hash::ZERO.is_zero());
    assert!(!Hash::of(b"").is_zero());
    assert_eq!(Hash::default(), Hash::ZERO);
    assert_eq!(Hash::ZERO.to_string(), "0".repeat(64));
}

#[test]
fn hex_round_trips() {
    let h = Hash::of(b"h7");
    assert_eq!(h.to_string().parse::<Hash>().unwrap(), h);
    assert_eq!(format!("{h:?}"), format!("Hash({h})"));
}

#[test]
fn rejects_bad_text() {
    assert_eq!("abc".parse::<Hash>(), Err(HashError::Hex));
    assert_eq!("A".repeat(64).parse::<Hash>(), Err(HashError::Hex));
    assert_eq!("g".repeat(64).parse::<Hash>(), Err(HashError::Hex));
}

#[test]
fn from_slice_checks_length() {
    let h = Hash::of(b"x");
    assert_eq!(Hash::from_slice(h.as_bytes()).unwrap(), h);
    assert_eq!(Hash::from_slice(&[0u8; 31]), Err(HashError::Length(31)));
    assert_eq!(Hash::from_slice(&[]), Err(HashError::Length(0)));
}

#[test]
fn serde_is_the_hex_string() {
    let h = Hash::of(b"h7");
    let json = serde_json::to_string(&h).unwrap();
    assert_eq!(json, format!("\"{h}\""));
    assert_eq!(serde_json::from_str::<Hash>(&json).unwrap(), h);
    assert!(serde_json::from_str::<Hash>("\"nope\"").is_err());
}
