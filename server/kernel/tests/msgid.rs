//! MsgId layout, text forms, and property tests for ordering.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::time::{SystemTime, UNIX_EPOCH};

use h7_kernel::{MsgId, MsgIdError, MsgIdGen};
use proptest::prelude::*;

const MS_MAX: u64 = 1 << 48;

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64
}

#[test]
fn layout_is_uuid_v7() {
    let id = MsgIdGen::new().next_at(0x0123_4567_89ab);
    assert_eq!(id.unix_ms(), 0x0123_4567_89ab);
    assert_eq!((id.as_u128() >> 76) & 0xf, 7, "version 7");
    assert_eq!((id.as_u128() >> 62) & 0b11, 0b10, "RFC 9562 variant");
    assert!(id.to_string().starts_with("0123456789ab7"), "{id}");
}

#[test]
fn text_forms() {
    let id = MsgId::from_u128((1 << 80) | 5);
    assert_eq!(id.unix_ms(), 1);
    assert_eq!(id.to_string(), "00000000000100000000000000000005");
    assert_eq!(format!("{id:?}"), "MsgId(00000000000100000000000000000005)");
}

#[test]
fn nil() {
    assert!(MsgId::NIL.is_nil());
    assert_eq!(MsgId::default(), MsgId::NIL);
    assert!(!MsgId::generate().is_nil());
}

#[test]
fn text_and_bytes_round_trip() {
    let id = MsgId::generate();
    assert_eq!(id.to_string().parse::<MsgId>().unwrap(), id);
    assert_eq!(MsgId::from_bytes(id.to_bytes()), id);
    assert_eq!(MsgId::from_slice(&id.to_bytes()).unwrap(), id);
}

#[test]
fn serde_is_the_hex_string() {
    let id = MsgId::from_u128(5);
    let json = serde_json::to_string(&id).unwrap();
    assert_eq!(json, r#""00000000000000000000000000000005""#);
    assert_eq!(serde_json::from_str::<MsgId>(&json).unwrap(), id);
}

#[test]
fn rejects_bad() {
    assert_eq!(MsgId::from_slice(&[0; 15]), Err(MsgIdError::Length(15)));
    assert_eq!(MsgId::from_slice(&[]), Err(MsgIdError::Length(0)));
    assert_eq!("abc".parse::<MsgId>(), Err(MsgIdError::Hex));
    assert_eq!("A".repeat(32).parse::<MsgId>(), Err(MsgIdError::Hex));
    assert_eq!(
        format!("+{}", "0".repeat(31)).parse::<MsgId>(),
        Err(MsgIdError::Hex)
    );
}

#[test]
fn generate_uses_the_clock() {
    let now = now_ms();
    let ms = MsgId::generate().unix_ms();
    assert!(ms.abs_diff(now) < 60_000, "{ms} vs {now}");
}

#[test]
fn generate_is_increasing_per_thread() {
    let mut last = MsgId::generate();
    for _ in 0..10_000 {
        let id = MsgId::generate();
        assert!(id > last);
        last = id;
    }
}

#[test]
fn threads_do_not_collide() {
    let handles: Vec<_> = (0..4)
        .map(|_| std::thread::spawn(|| (0..2_000).map(|_| MsgId::generate()).collect::<Vec<_>>()))
        .collect();
    let mut all: Vec<MsgId> = handles
        .into_iter()
        .flat_map(|h| h.join().unwrap())
        .collect();
    let n = all.len();
    all.sort();
    all.dedup();
    assert_eq!(all.len(), n);
}

#[test]
fn one_generator_is_strictly_increasing() {
    let generator = MsgIdGen::new();
    let mut last = generator.next();
    for _ in 0..10_000 {
        let id = generator.next();
        assert!(id > last);
        last = id;
    }
}

#[test]
fn clock_going_back_still_increases() {
    let generator = MsgIdGen::default();
    let first = generator.next_at(1_000);
    let second = generator.next_at(500);
    assert!(second > first);
    assert_eq!(second.unix_ms(), 1_000);
}

#[test]
fn two_generators_differ() {
    let a = MsgIdGen::new().next_at(7);
    let b = MsgIdGen::new().next_at(7);
    assert_ne!(a, b, "random counter seed and tail");
}

#[test]
fn next_at_clamps_past_48_bits() {
    let generator = MsgIdGen::new();
    let top = generator.next_at(u64::MAX);
    assert_eq!(top.unix_ms(), MS_MAX - 1, "clamped, not wrapped");
    // A wrapped ms would poison later ids; clamped ones stay at the top.
    let after = generator.next_at(5);
    assert!(after > top);
    assert_eq!(after.unix_ms(), MS_MAX - 1);
}

#[test]
fn next_goes_through_the_same_context() {
    let generator = MsgIdGen::new();
    let ahead = now_ms() + 3_600_000;
    let first = generator.next_at(ahead);
    let second = generator.next();
    assert!(second > first);
    assert_eq!(second.unix_ms(), ahead, "the clock lags, the context holds");
}

#[test]
fn generator_is_send_not_sync() {
    fn assert_send<T: Send>() {}
    assert_send::<MsgIdGen>();

    // Ambiguous-impl trick: `some_item` resolves only if `T: !Sync`.
    trait AmbiguousIfSync<A> {
        fn some_item() {}
    }
    impl<T: ?Sized> AmbiguousIfSync<()> for T {}
    struct Invalid;
    impl<T: ?Sized + Sync> AmbiguousIfSync<Invalid> for T {}
    <MsgIdGen as AmbiguousIfSync<_>>::some_item();
}

proptest! {
    #[test]
    fn next_at_is_strictly_increasing(times in prop::collection::vec(0..MS_MAX, 1..200)) {
        let generator = MsgIdGen::new();
        let mut last = MsgId::NIL;
        for t in times {
            let id = generator.next_at(t);
            prop_assert!(id > last);
            last = id;
        }
    }

    #[test]
    fn later_ms_sorts_later(a in 0..MS_MAX, b in 0..MS_MAX, ta in any::<u128>(), tb in any::<u128>()) {
        // Order the pair instead of rejecting half the cases: with
        // prop_assume!(a < b) alone, proptest aborts on "too many global
        // rejects" from about 2000 cases (PROPTEST_CASES).
        let (a, b) = (a.min(b), a.max(b));
        prop_assume!(a < b);
        let tail = (1u128 << 80) - 1;
        let x = MsgId::from_u128((u128::from(a) << 80) | (ta & tail));
        let y = MsgId::from_u128((u128::from(b) << 80) | (tb & tail));
        prop_assert!(x < y);
        prop_assert_eq!((x.unix_ms(), y.unix_ms()), (a, b));
    }

    #[test]
    fn bytes_and_hex_sort_like_ids(x in any::<u128>(), y in any::<u128>()) {
        let (a, b) = (MsgId::from_u128(x), MsgId::from_u128(y));
        prop_assert_eq!(a.cmp(&b), a.to_bytes().cmp(&b.to_bytes()));
        prop_assert_eq!(a.cmp(&b), a.to_string().cmp(&b.to_string()));
    }

    #[test]
    fn round_trips(x in any::<u128>()) {
        let id = MsgId::from_u128(x);
        prop_assert_eq!(id.to_string().parse::<MsgId>().unwrap(), id);
        prop_assert_eq!(MsgId::from_bytes(id.to_bytes()), id);
        prop_assert_eq!(id.as_u128(), x);
    }
}
