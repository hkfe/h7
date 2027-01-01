// server/store/tests/prop_catchup.rs
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::time::Duration;

use h7_store::catchup::*;
use h7_store::frame::{ChainStart, verify_stored};
use h7_store::kernel::{Address, Hash, genesis_hash};
use h7_store::log::*;
use proptest::prelude::*;

fn run<F: std::future::Future>(f: F) -> F::Output {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(f)
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(48))]

    /// For any history of appends and flushes, any reopen, any point k and
    /// any page size: (k, hash_k) returns exactly k+1..=n (at most max) and
    /// they chain from hash_k by their raw bytes; a wrong hash is a Fork;
    /// anything past n is Ahead.
    #[test]
    fn catch_up_is_exact(
        flushes in prop::collection::vec(any::<bool>(), 1..40),
        every in 1u64..6,
        reopen in any::<bool>(),
        at in any::<prop::sample::Index>(),
        max in 0usize..50,
    ) {
        run(async {
            let dir = tempfile::tempdir().unwrap();
            let a: Address = "h7://p/n/thread/1".parse().unwrap();
            let o = LogOptions { sync_window: Duration::from_secs(3600), max_tail_bytes: 4 << 20, checkpoint_every: every };
            let mut hashes: Vec<Hash> = vec![genesis_hash(&a)];
            {
                let s = LogStore::open(dir.path(), o).unwrap();
                for (i, flush) in flushes.iter().enumerate() {
                    let ap = s.append(&a, NewEntry::new(a.clone(), "k", vec![i as u8])).await.unwrap();
                    hashes.push(ap.hash);
                    if *flush {
                        s.flush(&a).await.unwrap();
                    }
                }
                if reopen {
                    s.flush_all().await.unwrap();
                } else {
                    check(&s, &a, &hashes, at, max).await;
                    return;
                }
            }
            let s = LogStore::open(dir.path(), o).unwrap();
            check(&s, &a, &hashes, at, max).await;
        });
    }
}

async fn check(s: &LogStore, a: &Address, hashes: &[Hash], at: prop::sample::Index, max: usize) {
    let n = hashes.len() as u64 - 1;
    let k = at.index(hashes.len()) as u64;
    match s.catch_up(a, k, hashes[k as usize], max).await.unwrap() {
        CatchUp::Entries { entries, more } => {
            let want: Vec<u64> = (k + 1..=n).take(max).collect();
            assert_eq!(
                entries.iter().map(|e| e.entry.seq).collect::<Vec<_>>(),
                want
            );
            assert_eq!(more, n - k > max as u64);
            verify_stored(
                ChainStart {
                    seq: k,
                    hash: hashes[k as usize],
                },
                &entries,
            )
            .unwrap();
            for e in &entries {
                assert_eq!(e.hash, hashes[e.entry.seq as usize]);
            }
        }
        other => panic!("k={k} n={n}: {other:?}"),
    }
    let mut wrong = hashes[k as usize];
    wrong.0[0] ^= 1;
    assert_eq!(
        s.catch_up(a, k, wrong, max).await.unwrap(),
        CatchUp::Fork {
            seq: k,
            ours: hashes[k as usize]
        }
    );
    assert_eq!(
        s.catch_up(a, n + 1, hashes[0], max).await.unwrap(),
        CatchUp::Ahead { head: n }
    );
}
