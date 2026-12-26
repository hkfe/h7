#![allow(clippy::unwrap_used, clippy::expect_used)]

use h7_kernel::{Address, MsgId};
use h7_wire::dedupe::DedupeWindow;
use proptest::prelude::*;

/// Layer-1 case count: `PROPTEST_CASES` when set (nightly), else `n`.
fn cases(n: u32) -> u32 {
    std::env::var("PROPTEST_CASES")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(n)
}

fn sender(i: u8) -> Address {
    format!("h7://o/n/thread/{i}").parse().unwrap()
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(cases(32)))]

    /// A fresh id is never reported as seen, whatever came before.
    #[test]
    fn fresh_ids_are_never_seen(ops in proptest::collection::vec((0u8..4, any::<u64>()), 1..400)) {
        let mut w = DedupeWindow::new(16, 3);
        let mut used = std::collections::HashSet::new();
        for (s, n) in ops {
            let id = MsgId::from_u128((u128::from(n) << 8) | u128::from(s));
            if used.insert(id) {
                prop_assert!(!w.seen(&sender(s), id));
                w.record(&sender(s), id);
            }
        }
    }

    /// Every id among a sender's last `per_sender` records is seen, while the sender is remembered.
    #[test]
    fn recent_ids_are_seen(n in 1usize..200, per in 1usize..64) {
        let mut w = DedupeWindow::new(per, 4);
        let ids: Vec<MsgId> = (0..n).map(|i| MsgId::from_u128(i as u128 + 1)).collect();
        for id in &ids {
            w.record(&sender(0), *id);
        }
        for (i, id) in ids.iter().enumerate() {
            let recent = i + per >= n;
            prop_assert_eq!(w.seen(&sender(0), *id), recent);
        }
        prop_assert!(w.remembered(&sender(0)) <= per);
    }

    /// Memory is bounded: never more than max_senders senders.
    #[test]
    fn senders_are_bounded(ops in proptest::collection::vec(0u8..50, 1..300)) {
        let mut w = DedupeWindow::new(4, 8);
        for (i, s) in ops.into_iter().enumerate() {
            w.record(&sender(s), MsgId::from_u128(i as u128 + 1));
            prop_assert!(w.senders() <= 8);
        }
    }
}

#[test]
fn least_recently_seen_sender_is_evicted() {
    let mut w = DedupeWindow::new(4, 2);
    let a = MsgId::from_u128(1);
    w.record(&sender(1), a);
    w.record(&sender(2), MsgId::from_u128(2));
    w.record(&sender(1), MsgId::from_u128(3)); // 1 is now more recent than 2
    w.record(&sender(3), MsgId::from_u128(4)); // evicts 2
    assert!(w.seen(&sender(1), a));
    assert!(!w.seen(&sender(2), MsgId::from_u128(2)));
    assert_eq!(w.senders(), 2);
}
